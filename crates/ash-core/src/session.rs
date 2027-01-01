//! Resident ASH synthesis session (one per worker instance).
//!
//! Key algorithmic & memory optimizations (all strictly preserving <= -80 dB
//! rel. RMS equivalence vs upstream golden fixtures):
//! - Linearity decomposition for `df_calib`, `post_peak`, and `compute_pairs`:
//!   Room sector IRs + LF crossover + sub IR (+ EQ + legacy biquads) are
//!   precomputed ONCE per sector/ear (2..14 channels instead of 1,800..3,600).
//!   Per-direction work processes only the 256-sample HRIR via sparse SOS
//!   ring-down (`sos_filter_sparse_pair`), pruned 256->65536 RFFT (when LF
//!   inactive), and small-FFT EQ convolution (typically 8192 instead of 65536/131072).
//! - Precomputed sector-EQ suffix maxima allow `post_peak` to scan only the
//!   active cell-EQ prefix instead of the full cropped tail.
//! - `room_base_fft` (Stage 5) and `room_base_eq` (Stage 6) never coexist in
//!   memory, and `Session::reset_data` frees large arrays while keeping light
//!   FFT plans warm.


#[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
use crate::dfsoa::DfSoa;
use crate::dsp::*;
use crate::fft::*;

pub const ELEVS: usize = 25; // -60..60 step 5
pub const AZIMS: usize = 72; // 0..355 step 5
pub const HRIR: usize = 256;
pub const DF_NF: usize = 65536;
pub const DF_HALF: usize = DF_NF / 2 + 1;

#[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
#[derive(Default)]
pub struct DfSoaState {
    pub fft: DfSoa,
    /// Closed form of the last high-pass, and its `DfSoa::lf_basis` tables.
    pub model: Option<crate::cells::HpModel>,
    pub lf: Vec<Vec<[simd::v128; 2]>>,
}

/// All state of the core. Any number of them can work side by side, each on one thread
/// at a time.
pub struct Session {
    pub fft_cache: FftCache,
    pub fft64_cache: Fft64Cache,
    /// Distinct measurements in use, `[n][ear][256]` (grid.rs).
    pub pairs: Vec<f32>,
    /// Main-thread chain state (chain.rs).
    pub chain: crate::chain::Chain,
    pub engine: crate::engine::Engine,
    /// High-pass of the last `filter_pairs`.
    pub cell_model: Option<crate::cells::HpModel>,
    // Reusable hot-loop scratch
    pub sos_scratch: Vec<f32>,
    #[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
    pub df_soa: Option<DfSoaState>,
    pub full_scratch: Vec<f32>,
    /// Export resampler (dsp.rs).
    pub phases: Phases,
    // gaussian
    smooth: Vec<f32>,
    // CTF reference matrix
    ctf_ref: Vec<f32>,
    ctf_nch: usize,
    ctf_nsamp: usize,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            fft_cache: FftCache::default(),
            fft64_cache: Fft64Cache::default(),
            pairs: Vec::new(),
            chain: Default::default(),
            engine: Default::default(),
            cell_model: None,
            sos_scratch: Vec::new(),
            #[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
            df_soa: None,
            full_scratch: Vec::new(),
            phases: Phases::default(),
            smooth: Vec::new(),
            ctf_ref: Vec::new(),
            ctf_nch: 0,
            ctf_nsamp: 0,
        }
    }
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    /// A session for another thread that shares the tables of the transforms.
    pub fn sharing(&self) -> Session {
        Session { fft_cache: self.fft_cache.sharing(), ..Default::default() }
    }

    /// Release all session datasets & scratch buffers while keeping cached FFT
    /// plans warm across consecutive syntheses.
    pub fn reset_data(&mut self) {
        self.pairs = Vec::new();
        self.sos_scratch = Vec::new();
        self.full_scratch = Vec::new();
        self.smooth = Vec::new();
        self.ctf_ref = Vec::new();
        self.ctf_nch = 0;
        self.ctf_nsamp = 0;
        self.fft_cache.shrink_scratch();
        self.fft64_cache.shrink_scratch();
    }

    pub fn set_smooth(&mut self, data: &[f32]) {
        self.smooth.clear();
        self.smooth.extend_from_slice(data);
    }

    pub fn set_ctf_ref(&mut self, data: &[f32], nch: usize, nsamp: usize) {
        self.ctf_ref.clear();
        self.ctf_ref.extend_from_slice(data);
        self.ctf_nch = nch;
        self.ctf_nsamp = nsamp;
    }

    /// Partial dB sums over reference-matrix dirs (pruned 256->65536 when nsamp <= 256).
    pub fn ctf_db_sum_dirs(&mut self, dirs: &[i32], out: &mut [f32]) {
        let mut cache = std::mem::take(&mut self.fft_cache);
        if self.ctf_nsamp <= 256 {
            let pruned = cache.pruned_256();
            let mut sum_db_t = Box::new([0.0f64; 32769]);
            for &d in dirs {
                let d = d.max(0) as usize;
                for ch in 0..self.ctf_nch {
                    let base = (d * self.ctf_nch + ch) * self.ctf_nsamp;
                    if base + self.ctf_nsamp > self.ctf_ref.len() {
                        continue;
                    }
                    pruned.accum_pow_db_transposed(
                        &self.ctf_ref[base..base + self.ctf_nsamp],
                        &mut sum_db_t,
                    );
                }
            }
            Pruned256To65536::untranspose_db(&sum_db_t, 1.0, out);
        } else {
            let mut spec = vec![Complex::new(0.0f32, 0.0f32); DF_HALF];
            let mut sum_db = vec![0.0f64; DF_HALF];
            for &d in dirs {
                let d = d.max(0) as usize;
                for ch in 0..self.ctf_nch {
                    let base = (d * self.ctf_nch + ch) * self.ctf_nsamp;
                    if base + self.ctf_nsamp > self.ctf_ref.len() {
                        continue;
                    }
                    cache.rfft_c(&self.ctf_ref[base..base + self.ctf_nsamp], DF_NF, &mut spec);
                    accum_spec_pow_db(&spec, &mut sum_db);
                }
            }
            for b in 0..DF_HALF {
                out[b] = sum_db[b] as f32;
            }
        }
        self.fft_cache = cache;
    }

    pub fn gaussian_chunk(&mut self, kernel: &[f32], start: usize, end: usize, out: &mut [f32]) {
        let radius = (kernel.len() / 2).min((kernel.len() - 1) / 2);
        let mut ext: Vec<f32> = Vec::new();
        gaussian_range(&self.smooth, kernel, radius, start, end, out, &mut ext);
    }

}

/// Whole-buffer reflective Gaussian smoothing via FFT convolution.
pub fn gaussian_fft(cache: &mut FftCache, data: &[f32], kernel: &[f32], radius: usize, out: &mut [f32]) {
    let mut ext: Vec<f32> = Vec::new();
    gaussian_ext(data, radius, &mut ext);
    let krev: Vec<f32> = kernel.iter().rev().copied().collect();
    let total = ext.len() + krev.len() - 1;
    let n = next_pow2(total.max(2));
    let plan = ConvPlan::build(cache, &krev, n);
    let mut full = vec![0f32; n];
    cache.convolve_real_c(&ext, &plan, &mut full);
    let off = 2 * radius;
    let take = data.len().min(out.len()).min(full.len().saturating_sub(off));
    out[..take].copy_from_slice(&full[off..off + take]);
}

#[cfg(test)]
mod tests {
    use super::*;

    const _: fn() = || {
        fn moves<T: Send>() {}
        moves::<Session>();
    };

    /// Sessions with different rooms, on threads of their own, give what each gives alone.
    #[test]
    fn sessions_do_not_share_anything() {
        fn render(k: usize) -> Vec<f32> {
            const NFFT: usize = 65536;
            let mut s = Session::new();
            let noise = |i: usize| ((i * (7919 + 2 * k)) % 1013) as f32 / 1013.0 - 0.5;
            for (i, v) in s.engine.grid_mut().iter_mut().enumerate() {
                *v = noise(i) * (-((i % HRIR) as f32) / 30.0).exp();
            }
            let group: Vec<u8> = (0..AZIMS).map(|a| (a >= 36) as u8).collect();
            for (i, v) in s.engine.room_mut(2, NFFT, &group).iter_mut().enumerate() {
                *v = 0.1 * noise(i + 5) * (-((i % NFFT) as f32) / 2500.0).exp();
            }
            let room = s.engine.room[..NFFT].to_vec();
            s.engine.sample.copy_from_slice(&room);
            s.engine.set_room_gain(0.5);
            let (level, _) = s.engine_prepare(-1.5, 0, None, &vec![1.0; NFFT], -90.0, 1 << 12, false);
            assert!(level > 0.0);
            s.chain.set_part(0, (0..700).map(|i| noise(i) * (-(i as f32) / 40.0).exp()).collect());
            s.eq_combine();
            let mut out = vec![0.0; 4 * 3000];
            let peak = s.engine_render(&[12, 6, 12, 66], 3000, &[], Some(&mut out));
            assert_eq!(peak, max_abs_f32(&out));
            out
        }
        let alone: Vec<_> = (0..4).map(render).collect();
        let together: Vec<_> = (0..4).map(|k| std::thread::spawn(move || render(k))).collect();
        for (alone, together) in alone.iter().zip(together) {
            assert!(*alone == together.join().unwrap());
        }
        assert!(alone[0] != alone[1]);
    }
}
