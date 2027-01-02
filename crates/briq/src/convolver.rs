//! Multi-resolution uniformly-partitioned overlap-save convolver.
//!
//! Mirrors the upstream EffeTune convolution semantics:
//! - a direct time-domain head of 128 taps when the requested latency is 0
//!   (zero-latency mode), otherwise the first FFT stage starts at tap 0;
//! - a geometric stage ladder (block sizes doubling up to 16384) whose OLA
//!   outputs are written into an output ring at `block_start + offset + latency`,
//!   so the drain pointer always reads already-computed positions;
//! - in step with the host (`Timing::InStep`): every call brings whole first
//!   blocks, so the stages run before the ring is read and add no latency;
//! - IR topology paths (input -> output, IR channel) chosen by the caller.
//!
//! All storage is allocated at load time; `process_frame` never allocates.

use std::sync::Arc;
use wide::f32x4;

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
use crate::fft::Twiddles;
use crate::fft::{self, Spectra, V};

/// Shared Accelerate vDSP complex FFT setup on Apple silicon macOS.
/// Zero allocations, locks, or waits during `forward`/`inverse`.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
struct Vdsp {
    setup: *mut core::ffi::c_void,
    max_log2n: usize,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
// SAFETY: FFTSetup is immutable after creation and thread-safe for concurrent execution.
unsafe impl Send for Vdsp {}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
unsafe impl Sync for Vdsp {}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[repr(C)]
struct DSPSplitComplex {
    realp: *mut f32,
    imagp: *mut f32,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[link(name = "Accelerate", kind = "framework")]
extern "C" {
    fn vDSP_create_fftsetup(log2n: usize, radix: i32) -> *mut core::ffi::c_void;
    fn vDSP_destroy_fftsetup(setup: *mut core::ffi::c_void);
    fn vDSP_fft_zip(setup: *const core::ffi::c_void, c: *const DSPSplitComplex, stride: isize, log2n: usize, dir: i32);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl Vdsp {
    fn new(max_n: usize) -> Vdsp {
        let max_log2n = (max_n.next_power_of_two().trailing_zeros() as usize).max(4);
        // SAFETY: radix 0 selects radix-2.
        let setup = unsafe { vDSP_create_fftsetup(max_log2n, 0) };
        assert!(!setup.is_null(), "vDSP_create_fftsetup failed");
        Vdsp { setup, max_log2n }
    }

    fn shared(max_n: usize) -> Arc<Vdsp> {
        use std::sync::{Mutex, OnceLock, Weak};
        static CACHE: OnceLock<Mutex<Weak<Vdsp>>> = OnceLock::new();
        let need_log2n = (max_n.next_power_of_two().trailing_zeros() as usize).max(4);
        let mut slot = CACHE.get_or_init(|| Mutex::new(Weak::new())).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = slot.upgrade() {
            if existing.max_log2n >= need_log2n {
                return existing;
            }
        }
        let vdsp = Arc::new(Vdsp::new(1 << need_log2n));
        *slot = Arc::downgrade(&vdsp);
        vdsp
    }

    #[inline(always)]
    fn fft(&self, re: &mut [f32], im: &mut [f32], dir: i32) {
        let log2n = re.len().trailing_zeros() as usize;
        debug_assert!(re.len().is_power_of_two() && re.len() == im.len() && log2n <= self.max_log2n);
        let split = DSPSplitComplex { realp: re.as_mut_ptr(), imagp: im.as_mut_ptr() };
        // SAFETY: pointers are valid for `re.len()` floats; `setup` covers `log2n`.
        unsafe { vDSP_fft_zip(self.setup, &split, 1, log2n, dir) };
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl Drop for Vdsp {
    fn drop(&mut self) {
        // SAFETY: created by `vDSP_create_fftsetup`.
        unsafe { vDSP_destroy_fftsetup(self.setup) };
    }
}

pub const DIRECT_HEAD: usize = 128;
pub const MAX_BLOCK: usize = 16384;

/// When output is due.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Timing {
    /// This many frames after its input, for calls of any length.
    Latency(usize),
    /// With its input. Calls must be whole multiples of this many frames.
    InStep(usize),
}

impl Timing {
    /// What the wet signal is late by.
    pub fn latency(self) -> usize {
        match self {
            Timing::Latency(frames) => frames,
            Timing::InStep(_) => 0,
        }
    }

    /// How much later than its first frame the output of a block may start.
    fn slack(self) -> usize {
        match self {
            Timing::Latency(frames) | Timing::InStep(frames) => frames,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Path {
    pub input: usize,
    pub output: usize,
    pub ir_channel: usize,
}

/// One block size of the ladder. Both channels go through one complex FFT, left
/// as the real and right as the imaginary part. With Z its spectrum and
/// R[k] = conj(Z[-k]), the inputs are (Z + R) / 2 and (Z - R) / 2i, so all four
/// paths together are A Z + B R, whose inverse transform is left + i right. Since
/// B R at k is the conjugate of C Z at -k, with C[-k] = conj(B[k]), Z alone is kept:
/// the products A Z and C Z are summed side by side, and mirrored once at the end.
struct Stage {
    block: usize,
    offset: usize,
    partitions: usize,
    /// FFT size, twice the block.
    n: usize,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    twiddles: Arc<Vdsp>,
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    twiddles: Arc<Twiddles>,
    spectra: Spectra,
    counter: usize,
    block_index: u64,
}

/// For the transforms of any stage: Z and then the sums of A Z, and those of C Z. All stages share it, for memory that was not used
/// since the thread slept is far away.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
type Scratch = [Vec<f32>; 4];
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
type Scratch = [Vec<V>; 2];

impl Stage {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn new(step: Step, twiddles: Arc<Vdsp>, paths: &[Path], ir: &[f32], ir_frames: usize) -> Stage {
        let Step { block, offset, partitions, full } = step;
        let all: Vec<_> = (0..partitions).map(|p| {
            let (from, to) = ((offset + p * block).min(ir_frames), (offset + (p + 1) * block).min(ir_frames));
            let mut out = vec![[fft::zero(); 4]; block / 2];
            paths.iter().for_each(|path| add_ir_vdsp(&mut out, path, &ir[path.ir_channel * ir_frames..][from..to], &twiddles));
            out
        }).collect();
        Stage { block, offset, partitions, n: 2 * block, twiddles, spectra: Spectra::new(&all, full), counter: 0, block_index: 0 }
    }

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    fn new(step: Step, twiddles: Arc<Twiddles>, paths: &[Path], ir: &[f32], ir_frames: usize) -> Stage {
        let Step { block, offset, partitions, full } = step;
        let all: Vec<_> = (0..partitions).map(|p| {
            let (from, to) = ((offset + p * block).min(ir_frames), (offset + (p + 1) * block).min(ir_frames));
            let mut out = vec![[fft::zero(); 4]; block / 2];
            paths.iter().for_each(|path| add_ir(&mut out, path, &ir[path.ir_channel * ir_frames..][from..to], &twiddles));
            out
        }).collect();
        Stage { block, offset, partitions, n: 2 * block, twiddles, spectra: Spectra::new(&all, full), counter: 0, block_index: 0 }
    }

    fn reset(&mut self) {
        self.spectra.clear();
        self.counter = 0;
        self.block_index = 0;
    }

    /// Silence fast path: every retained input spectrum is known zero (the
    /// caller guarantees `silent_run >= (partitions + 2) * block`, so all
    /// retained windows lie inside the silent run), hence the MAC/inverse
    /// would produce exactly zero. Zero-fill the current slot (the FFT of a
    /// zero window) instead of transforming, and advance the block counter
    /// so slot rotation and ring-write positions stay aligned.
    fn skip_run(&mut self, work: &mut Scratch) {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let n = self.n;
            let [re, im, c_re, c_im] = work;
            re[..n].fill(0.0);
            im[..n].fill(0.0);
            fft::products_split(&mut re[..n], &mut im[..n], &mut c_re[..n], &mut c_im[..n], &mut self.spectra);
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let size = fft::vectors(self.n);
            let [z, c] = work;
            z[..size].fill(fft::zero());
            fft::products(&mut z[..size], &mut c[..size], &mut self.spectra);
        }
        self.block_index += 1;
    }

    /// Processes one block of `block` new input samples.
    /// `hist` holds at least the last n input samples per input channel (ring, a power of two),
    /// `end` is the number of samples received so far, `out` is the output ring.
    fn run(&mut self, hist: &[Vec<f32>; 2], end: u64, out: &mut [Vec<f32>; 2], latency: usize, work: &mut Scratch) {
        let (b, n) = (self.block, self.n);
        // The last n input samples.
        let from = (end.wrapping_sub(n as u64) as usize) & (hist[0].len() - 1);
        let first = n.min(hist[0].len() - from);
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let [re, im, c_re, c_im] = work;
            let (re, im, c_re, c_im) = (&mut re[..n], &mut im[..n], &mut c_re[..n], &mut c_im[..n]);
            for (to, at, len) in [(0, from, first), (first, 0, n - first)] {
                re[to..to + len].copy_from_slice(&hist[0][at..at + len]);
                im[to..to + len].copy_from_slice(&hist[1][at..at + len]);
            }
            self.twiddles.fft(re, im, 1);
            fft::products_split(re, im, c_re, c_im, &mut self.spectra);
            fft::add_mirrored_split(re, im, c_re, c_im);
            self.twiddles.fft(re, im, -1);

            let start = ((self.block_index as usize) * b + self.offset + latency) & (out[0].len() - 1);
            let first = b.min(out[0].len() - start);
            let [left, right] = out;
            for (from, at, len) in [(0, start, first), (first, 0, b - first)] {
                fft::unload_split(&re[b + from..b + from + len], &im[b + from..b + from + len], &mut left[at..at + len], &mut right[at..at + len]);
            }
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let size = fft::vectors(self.n);
            let [z, c] = work;
            let (z, c) = (&mut z[..size], &mut c[..size]);
            for (to, at, len) in [(0, from, first), (first, 0, n - first)] {
                fft::load(z, to / 4, &hist[0][at..at + len], &hist[1][at..at + len]);
            }
            fft::forward(z, &self.twiddles);
            fft::products(z, c, &mut self.spectra);
            fft::add_mirrored(z, c);
            fft::inverse(z, &self.twiddles);

            let start = ((self.block_index as usize) * b + self.offset + latency) & (out[0].len() - 1);
            let first = b.min(out[0].len() - start);
            let [left, right] = out;
            for (from, at, len) in [(0, start, first), (first, 0, b - first)] {
                fft::unload(z, (b + from) / 4, &mut left[at..at + len], &mut right[at..at + len]);
            }
        }
        self.block_index += 1;
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn add_ir_vdsp(out: &mut [[V; 4]], path: &Path, taps: &[f32], vdsp: &Vdsp) {
    let n = 4 * out.len();
    let scale = 0.5 / n as f32;
    let mut re = vec![0.0; n];
    let mut im = vec![0.0; n];
    for (h, &tap) in re.iter_mut().zip(taps) {
        *h = tap * scale;
    }
    vdsp.fft(&mut re, &mut im, 1);
    let (a, c) = match (path.input, path.output) {
        (0, 0) => ((1.0, 0.0), (1.0, 0.0)),
        (0, _) => ((0.0, 1.0), (0.0, -1.0)),
        (_, 0) => ((0.0, -1.0), (0.0, -1.0)),
        _ => ((1.0, 0.0), (-1.0, 0.0)),
    };
    fft::add_scaled_split(out, 0, a, &re, &im);
    fft::add_scaled_split(out, 1, c, &re, &im);
}

/// Adds one path's taps (at most a block) to the pairs of A and C of a partition.
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn add_ir(out: &mut [[V; 4]], path: &Path, taps: &[f32], twiddles: &Twiddles) {
    let n = 4 * out.len();
    let scale = 0.5 / n as f32;
    let mut padded = vec![0.0; n];
    for (h, &tap) in padded.iter_mut().zip(taps) {
        *h = tap * scale;
    }
    let mut h = vec![fft::zero(); fft::vectors(n)];
    fft::load(&mut h, 0, &padded, &vec![0.0; n]);
    fft::forward(&mut h, twiddles);
    // The right output is the imaginary part; the right input is (Z - R) / 2i. The
    // spectrum of real taps is its own conjugate mirrored, so C is H times the
    // conjugate of B's factor.
    let (a, c) = match (path.input, path.output) {
        (0, 0) => ((1.0, 0.0), (1.0, 0.0)),
        (0, _) => ((0.0, 1.0), (0.0, -1.0)),
        (_, 0) => ((0.0, -1.0), (0.0, -1.0)),
        _ => ((1.0, 0.0), (-1.0, 0.0)),
    };
    fft::add_scaled(out, 0, a, &h);
    fft::add_scaled(out, 1, c, &h);
}

/// Two channels in and out.
pub struct Convolver {
    ir_frames: usize,
    timing: Timing,
    paths: Vec<Path>,
    stages: Vec<Stage>,
    work: Scratch,
    /// Input history rings, as long as the largest transform
    hist: [Vec<f32>; 2],
    /// Output accumulation rings, as long as the furthest a stage writes ahead of the reader
    ring: [Vec<f32>; 2],
    /// [ir_channels][DIRECT_HEAD] head taps (latency 0 only)
    head_taps: Vec<f32>,
    /// [2 inputs][2 * DIRECT_HEAD] head input history (written twice so the
    /// most recent DIRECT_HEAD samples are always contiguous)
    head_hist: Vec<f32>,
    head_pos: usize,
    pos: u64,
    /// Consecutive all-zero input frames up to and including the current
    /// one (saturating). Drives the silence fast paths in `process_frame`.
    silent_run: u64,
}

impl Convolver {
    /// `ir`: [ir_channels][ir_frames]. `half`: its late part may be in half precision.
    pub fn new(ir: &[f32], ir_channels: usize, ir_frames: usize, timing: Timing, paths: Vec<Path>, half: bool) -> Convolver {
        let quiet = if half && cfg!(target_arch = "aarch64") { quiet_from(ir, ir_frames, &paths) } else { usize::MAX };
        let ladder = build_ladder(ir_frames, timing.slack(), quiet);
        let largest = ladder.iter().map(|s| 2 * s.block).max().unwrap_or(16);
        let ring_in = largest.max(2 * DIRECT_HEAD);
        let ahead = ladder.iter().map(|s| s.offset + timing.slack()).max().unwrap_or(0);
        let ring_out = ahead.max(ring_in / 2).next_power_of_two();
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let twiddles = Vdsp::shared(largest);
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        let twiddles = Arc::new(Twiddles::new(largest));
        let stages = ladder.into_iter().map(|s| Stage::new(s, twiddles.clone(), &paths, ir, ir_frames)).collect();
        // Stored reversed: the head history window is contiguous oldest->newest,
        // so taps_rev[k] = h[DIRECT_HEAD-1-k] lines up with window[k].
        let mut head_taps = vec![0.0; ir_channels * DIRECT_HEAD];
        for c in 0..ir_channels {
            for k in 0..DIRECT_HEAD {
                let tap = DIRECT_HEAD - 1 - k;
                head_taps[c * DIRECT_HEAD + k] =
                    if tap < ir_frames { ir[c * ir_frames + tap] } else { 0.0 };
            }
        }
        Convolver {
            ir_frames,
            timing,
            paths,
            stages,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            work: [(); 4].map(|_| vec![0.0; largest]),
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            work: [(); 2].map(|_| vec![fft::zero(); fft::vectors(largest)]),
            hist: [vec![0.0; ring_in], vec![0.0; ring_in]],
            ring: [vec![0.0; ring_out], vec![0.0; ring_out]],
            head_taps,
            head_hist: vec![0.0; 2 * 2 * DIRECT_HEAD],
            head_pos: 0,
            pos: 0,
            silent_run: 0,
        }
    }

    pub fn head_tap(&self, index: usize) -> f32 {
        self.head_taps[index]
    }

    pub fn path_count(&self) -> usize {
        self.paths.len()
    }

    pub fn stage_count(&self) -> usize {
        self.stages.len()
    }

    pub fn pos(&self) -> u64 {
        self.pos
    }

    /// Conservative span (frames) after which every retained spectrum, ring
    /// slot and scheduled output block is flushed by an all-zero input run:
    /// the IR tail itself, plus the widest stage's retained-window span
    /// (`(partitions + 2) * block`, cf. `skip_run`), plus latency. The extra
    /// IR-length term covers output blocks scheduled ahead by stage runs
    /// that started before the silent run. Used by the engine-level
    /// silence bypass in lib.rs; overestimating only delays the bypass.
    pub fn tail_frames(&self) -> u64 {
        let stage_span = self
            .stages
            .iter()
            .map(|s| (s.partitions as u64 + 2) * s.block as u64)
            .max()
            .unwrap_or(0);
        2 * self.ir_frames as u64 + stage_span + self.timing.latency() as u64
    }

    pub fn reset(&mut self) {
        for h in &mut self.hist {
            h.fill(0.0);
        }
        for r in &mut self.ring {
            r.fill(0.0);
        }
        for s in &mut self.stages {
            s.reset();
        }
        self.head_hist.fill(0.0);
        self.head_pos = 0;
        self.pos = 0;
        self.silent_run = 0;
    }

    /// One frame, for tests.
    #[cfg(test)]
    pub fn process_frame(&mut self, input: &[f32], out: &mut [f32]) {
        let [mut l, mut r] = [[0.0f32], [0.0f32]];
        self.process_block([&input[..1], &input[1..2]], [&mut l, &mut r]);
        (out[0], out[1]) = (l[0], r[0]);
    }

    /// The same in place, for `Timing::InStep`: all of the input is taken in before any output is written.
    pub fn process_in_step(&mut self, left: &mut [f32], right: &mut [f32]) {
        let Timing::InStep(block) = self.timing else { unreachable!("not in step") };
        for (l, r) in left.chunks_exact_mut(block).zip(right.chunks_exact_mut(block)) {
            let (at, from) = (self.pos as usize & (self.hist[0].len() - 1), self.pos as usize & (self.ring[0].len() - 1));
            self.hist[0][at..at + block].copy_from_slice(l);
            self.hist[1][at..at + block].copy_from_slice(r);
            let quiet = l.iter().zip(&*r).rev().take_while(|(l, r)| **l == 0.0 && **r == 0.0).count();
            self.silent_run = if quiet == block { self.silent_run + block as u64 } else { quiet as u64 };
            self.pos += block as u64;
            self.run_stages(block);
            for (ring, out) in self.ring.iter_mut().zip([l, r]) {
                let ring = &mut ring[from..from + block];
                out.copy_from_slice(ring);
                ring.fill(0.0);
            }
        }
    }

    /// Convolves a block of any length, two channels in and out. Runs in spans
    /// that end where the next stage is due: a stage only writes output from the
    /// frame after its block, so within a span the output ring is complete.
    pub fn process_block(&mut self, input: [&[f32]; 2], mut output: [&mut [f32]; 2]) {
        let frames = input[0].len();
        let mut done = 0;
        while done < frames {
            let (ring_in, ring_out) = (self.hist[0].len(), self.ring[0].len());
            let in_at = (self.pos as usize) & (ring_in - 1);
            let out_at = (self.pos as usize) & (ring_out - 1);
            let span = self
                .stages
                .iter()
                .map(|s| s.block - s.counter)
                .min()
                .unwrap_or(usize::MAX)
                .min(frames - done)
                .min(ring_in - in_at)
                .min(ring_out - out_at);
            let part = [&input[0][done..done + span], &input[1][done..done + span]];
            for (hist, x) in self.hist.iter_mut().zip(part) {
                hist[in_at..in_at + span].copy_from_slice(x);
            }
            // -0.0 compares equal to 0.0; NaN does not (safe).
            let quiet = (0..span).rev().take_while(|&f| part[0][f] == 0.0 && part[1][f] == 0.0).count();
            let silent_before = self.silent_run;
            self.silent_run = if quiet == span { self.silent_run + span as u64 } else { quiet as u64 };

            self.pos += span as u64;
            if let Timing::InStep(block) = self.timing {
                debug_assert_eq!(span, block);
                self.run_stages(span);
            }
            let [out_l, out_r] = &mut output;
            let out = [&mut out_l[done..done + span], &mut out_r[done..done + span]];
            for (ring, out) in self.ring.iter_mut().zip(out) {
                let ring = &mut ring[out_at..out_at + span];
                out.copy_from_slice(ring);
                ring.fill(0.0);
            }
            if self.timing == Timing::Latency(0) {
                // A window that was silent before and stays so adds nothing.
                let silent = quiet == span && silent_before >= DIRECT_HEAD as u64;
                let [out_l, out_r] = &mut output;
                self.head(part, [&mut out_l[done..done + span], &mut out_r[done..done + span]], silent);
            }
            if let Timing::Latency(_) = self.timing {
                self.run_stages(span);
            }
            done += span;
        }
    }

    /// Runs the stages whose block the last `span` frames completed.
    fn run_stages(&mut self, span: usize) {
        for stage in &mut self.stages {
            stage.counter += span;
            if stage.counter < stage.block {
                continue;
            }
            stage.counter = 0;
            // Retained spectra cover the last (depth + 1) blocks of
            // input; once the silent run covers that span every MAC
            // term is exactly zero, so skip the transforms.
            if self.silent_run >= (stage.partitions as u64 + 2) * stage.block as u64 {
                stage.skip_run(&mut self.work);
            } else {
                stage.run(&self.hist, self.pos, &mut self.ring, self.timing.latency(), &mut self.work);
            }
        }
    }

    /// Adds the direct head (zero-latency mode only).
    fn head(&mut self, input: [&[f32]; 2], output: [&mut [f32]; 2], silent: bool) {
        let [out_l, out_r] = output;
        for f in 0..input[0].len() {
            let at = self.head_pos;
            for (c, x) in input.iter().enumerate() {
                let base = c * 2 * DIRECT_HEAD;
                self.head_hist[base + at] = x[f];
                self.head_hist[base + at + DIRECT_HEAD] = x[f];
            }
            self.head_pos = (at + 1) & (DIRECT_HEAD - 1);
            if silent {
                continue;
            }
            for (o, out) in [&mut out_l[f], &mut out_r[f]].into_iter().enumerate() {
                for path in self.paths.iter().filter(|p| p.output == o) {
                    let taps = &self.head_taps[path.ir_channel * DIRECT_HEAD..][..DIRECT_HEAD];
                    let hist = &self.head_hist[path.input * 2 * DIRECT_HEAD + at + 1..][..DIRECT_HEAD];
                    *out += fir_dot(taps, hist);
                }
            }
        }
    }
}

/// 128-tap dot product using the `wide` SIMD crate (maps to wasm simd128).
/// Four independent accumulators shorten the dependency chain; the result is
/// summed lane- and accumulator-wise (float summation order only, well inside
/// the -80 dB golden gate).
#[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
#[cfg_attr(target_arch = "wasm32", target_feature(enable = "relaxed-simd"))]
unsafe fn fir_dot_relaxed(taps: &[f32], hist: &[f32]) -> f32 {
    unsafe {
        use simd::*;
        let tp = taps.as_ptr();
        let hp = hist.as_ptr();
        let mut a0 = f32x4_splat(0.0);
        let mut a1 = f32x4_splat(0.0);
        let mut a2 = f32x4_splat(0.0);
        let mut a3 = f32x4_splat(0.0);
        let mut i = 0usize;
        while i < DIRECT_HEAD {
            let t0 = v128_load(tp.add(i) as *const v128);
            let h0 = v128_load(hp.add(i) as *const v128);
            let t1 = v128_load(tp.add(i + 4) as *const v128);
            let h1 = v128_load(hp.add(i + 4) as *const v128);
            let t2 = v128_load(tp.add(i + 8) as *const v128);
            let h2 = v128_load(hp.add(i + 8) as *const v128);
            let t3 = v128_load(tp.add(i + 12) as *const v128);
            let h3 = v128_load(hp.add(i + 12) as *const v128);
            a0 = f32x4_relaxed_madd(t0, h0, a0);
            a1 = f32x4_relaxed_madd(t1, h1, a1);
            a2 = f32x4_relaxed_madd(t2, h2, a2);
            a3 = f32x4_relaxed_madd(t3, h3, a3);
            i += 16;
        }
        let acc = f32x4_add(f32x4_add(a0, a1), f32x4_add(a2, a3));
        let s = f32x4_add(acc, i32x4_shuffle::<2, 3, 0, 1>(acc, acc));
        let s = f32x4_add(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
        f32x4_extract_lane::<0>(s)
    }
}

#[inline]
fn fir_dot(taps: &[f32], hist: &[f32]) -> f32 {
    debug_assert_eq!(taps.len(), DIRECT_HEAD);
    debug_assert_eq!(hist.len(), DIRECT_HEAD);
    #[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
    if crate::relaxed_enabled() {
        return unsafe { fir_dot_relaxed(taps, hist) };
    }
    let tp = taps.as_ptr();
    let hp = hist.as_ptr();
    let mut a0 = f32x4::ZERO;
    let mut a1 = f32x4::ZERO;
    let mut a2 = f32x4::ZERO;
    let mut a3 = f32x4::ZERO;
    let mut i = 0usize;
    while i < DIRECT_HEAD {
        // DIRECT_HEAD is a multiple of 16 and both slices have that length.
        let t0 = f32x4::from_array(unsafe { *(tp.add(i) as *const [f32; 4]) });
        let h0 = f32x4::from_array(unsafe { *(hp.add(i) as *const [f32; 4]) });
        let t1 = f32x4::from_array(unsafe { *(tp.add(i + 4) as *const [f32; 4]) });
        let h1 = f32x4::from_array(unsafe { *(hp.add(i + 4) as *const [f32; 4]) });
        let t2 = f32x4::from_array(unsafe { *(tp.add(i + 8) as *const [f32; 4]) });
        let h2 = f32x4::from_array(unsafe { *(hp.add(i + 8) as *const [f32; 4]) });
        let t3 = f32x4::from_array(unsafe { *(tp.add(i + 12) as *const [f32; 4]) });
        let h3 = f32x4::from_array(unsafe { *(hp.add(i + 12) as *const [f32; 4]) });
        a0 += t0 * h0;
        a1 += t1 * h1;
        a2 += t2 * h2;
        a3 += t3 * h3;
        i += 16;
    }
    ((a0 + a1) + (a2 + a3)).reduce_add()
}

/// Partitions that begin after this tap may be in half precision: what is left from there on is 37 dB below all of it, and the error 64
/// below that, so 100 below the sound.
fn quiet_from(ir: &[f32], ir_frames: usize, paths: &[Path]) -> usize {
    let energy = |tap: usize| paths.iter().map(|p| (ir[p.ir_channel * ir_frames + tap] as f64).powi(2)).sum::<f64>();
    let all: f64 = (0..ir_frames).map(energy).sum();
    let mut left = 0.0;
    (0..ir_frames).rev().find(|&tap| {
        left += energy(tap);
        left > all * 10f64.powf(-3.7)
    }).map_or(0, |tap| tap + 1)
}

/// A stage of the ladder. A stage of block `b` can start at tap `b - latency` (its output is due right after its input block), and each
/// stage covers the taps up to the next one's start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub block: usize,
    pub offset: usize,
    pub partitions: usize,
    /// Of them in single precision, the others in half.
    pub full: usize,
}

/// What a stage and its partitions cost: cycles a frame of an audio thread, measured on an M1 right after it woke.
impl Step {
    fn cost(&self) -> f64 {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let base = 20.0 + 1.8 * (self.block as f64 / 512.0).log2();
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        let base = 36.0 + 3.5 * (self.block as f64 / 512.0).log2();
        base + 12.0 * self.full as f64 + 5.2 * (self.partitions - self.full) as f64
    }
}

/// Which block sizes to use is a trade: every stage costs its FFTs, every partition its multiply-adds. Picks the cheapest set for this
/// length. `quiet`: see `quiet_from`.
pub fn build_ladder(ir_frames: usize, latency: usize, quiet: usize) -> Vec<Step> {
    let first = latency.max(DIRECT_HEAD);
    let larger: Vec<usize> = (1..).map(|i| first << i).take_while(|&b| b <= MAX_BLOCK).collect();
    let mut best = (f64::INFINITY, Vec::new());
    for pick in 0..1u32 << larger.len() {
        let mut blocks = vec![first];
        blocks.extend(larger.iter().enumerate().filter(|(i, _)| pick >> i & 1 == 1).map(|(_, &b)| b));
        let mut ladder = Vec::new();
        for (i, &block) in blocks.iter().enumerate() {
            let offset = block - latency;
            let end = blocks.get(i + 1).map_or(ir_frames, |next| (next - latency).min(ir_frames));
            if end > offset {
                let partitions = (end - offset).div_ceil(block);
                ladder.push(Step { block, offset, partitions, full: quiet.saturating_sub(offset).div_ceil(block).min(partitions) });
            }
        }
        let cost = ladder.iter().map(Step::cost).sum();
        if cost < best.0 {
            best = (cost, ladder);
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_impulse(ir_channels: usize, ir_frames: usize, latency: usize, taps: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let paths = vec![
            Path { input: 0, output: 0, ir_channel: 0 },
            Path { input: 0, output: 1, ir_channel: 1 },
            Path { input: 1, output: 0, ir_channel: 2 },
            Path { input: 1, output: 1, ir_channel: 3 },
        ];
        let mut flat = vec![0.0f32; ir_channels * ir_frames];
        for c in 0..ir_channels {
            for (k, v) in taps.get(c).map(|t| t.iter().enumerate()).into_iter().flatten() {
                if k < ir_frames {
                    flat[c * ir_frames + k] = *v;
                }
            }
        }
        let mut conv = Convolver::new(&flat, ir_channels, ir_frames, Timing::Latency(latency), paths, false);
        let n = 16384;
        let mut out = vec![vec![0.0f32; n]; 2];
        for i in 0..n {
            let input = [if i == 0 { 1.0 } else { 0.0 }, 0.0];
            let mut o = [0.0f32; 2];
            conv.process_frame(&input, &mut o);
            out[0][i] = o[0];
            out[1][i] = o[1];
        }
        out
    }

    #[test]
    fn delta_ir_zero_latency_head() {
        let taps = vec![vec![1.0f32], vec![], vec![], vec![]];
        let out = run_impulse(4, 1, 0, &taps);
        assert_eq!(out[0][0], 1.0);
        assert_eq!(out[0][1], 0.0);
        assert_eq!(out[1][0], 0.0);
    }

    #[test]
    fn delayed_tap_fft_stage() {
        // Tap at 200 lands in the first FFT stage (offset 128..512, block 128).
        let mut t = vec![0.0f32; 300];
        t[200] = 0.5;
        let taps = vec![t, vec![], vec![], vec![]];
        let out = run_impulse(4, 300, 0, &taps);
        assert!((out[0][200] - 0.5).abs() < 1e-6, "got {}", out[0][200]);
        let mut peak = 0.0f32;
        for i in 0..16384 { if i != 200 { peak = peak.max(out[0][i].abs()); } }
        assert!(peak < 1e-6, "leak {peak}");
    }

    #[test]
    fn head_tap_order() {
        // Tap at 5 must appear 5 frames after the impulse (zero latency).
        let mut t = vec![0.0f32; 300];
        t[5] = 0.75;
        let taps = vec![t, vec![], vec![], vec![]];
        let out = run_impulse(4, 300, 0, &taps);
        assert!((out[0][5] - 0.75).abs() < 1e-6, "got {}", out[0][5]);
        for i in 0..1024 {
            if i != 5 { assert!(out[0][i].abs() < 1e-6, "leak at {i}: {}", out[0][i]); }
        }
    }

    #[test]
    fn latency_shifts_output() {
        let taps = vec![vec![1.0f32], vec![], vec![], vec![]];
        let out = run_impulse(4, 1, 128, &taps);
        assert_eq!(out[0][0], 0.0);
        assert_eq!(out[0][128], 1.0);
    }

    #[test]
    fn tail_partition_long_ir() {
        // Tap at 9000 -> final 4096-block stage (offset 8192).
        let mut t = vec![0.0f32; 10000];
        t[9000] = 0.25;
        let taps = vec![t, vec![], vec![], vec![]];
        let out = run_impulse(4, 10000, 0, &taps);
        assert!((out[0][9000] - 0.25).abs() < 1e-5, "got {}", out[0][9000]);
    }

    /// Silence fast path: an impulse after a long silent gap (long enough
    /// for every stage's retained spectra to be zero-skipped) must
    /// reproduce the first impulse's response sample-for-sample (abs diff
    /// exactly 0; signed zeros may differ).
    fn run_two_impulses(ir_frames: usize, latency: usize, taps: &[Vec<f32>], gap: usize) -> Vec<Vec<f32>> {
        let paths = vec![
            Path { input: 0, output: 0, ir_channel: 0 },
            Path { input: 0, output: 1, ir_channel: 1 },
            Path { input: 1, output: 0, ir_channel: 2 },
            Path { input: 1, output: 1, ir_channel: 3 },
        ];
        let mut flat = vec![0.0f32; 4 * ir_frames];
        for c in 0..4 {
            for (k, v) in taps.get(c).map(|t| t.iter().enumerate()).into_iter().flatten() {
                if k < ir_frames {
                    flat[c * ir_frames + k] = *v;
                }
            }
        }
        let mut conv = Convolver::new(&flat, 4, ir_frames, Timing::Latency(latency), paths, false);
        let n = gap + ir_frames + 2048;
        let mut out = vec![vec![0.0f32; n]; 2];
        for i in 0..n {
            let input = [if i == 0 || i == gap { 1.0 } else { 0.0 }, 0.0];
            let mut o = [0.0f32; 2];
            conv.process_frame(&input, &mut o);
            out[0][i] = o[0];
            out[1][i] = o[1];
        }
        out
    }

    #[test]
    fn silence_gap_preserves_response() {
        // Taps in the head, first FFT stage, and the 4096 tail stage.
        let mut t0 = vec![0.0f32; 10000];
        t0[5] = 0.75;
        t0[200] = 0.5;
        t0[9000] = 0.25;
        let mut t1 = vec![0.0f32; 10000];
        t1[3000] = -0.4;
        let taps = vec![t0, t1, vec![], vec![]];
        for latency in [0usize, 1024] {
            let gap = 22000;
            let out = run_two_impulses(10000, latency, &taps, gap);
            // Skipped zero spectra vs transformed zero windows differ only
            // by FFT roundoff (observed worst ~2.6e-8); bound at the same
            // 1e-6 the leak tests use. A stale-slot bug would be >> signal.
            let mut worst = 0.0f32;
            for i in 0..(10000 + 2048) {
                for ch in 0..2 {
                    let d = (out[ch][gap + i] - out[ch][i]).abs();
                    if d > worst { worst = d; }
                }
            }
            assert!(worst < 1e-6, "latency {latency} worst diff {worst}");
        }
    }

    #[test]
    fn ladder_shape() {
        for latency in [0, 128, 256, 512, 1024] {
            for (frames, quiet) in [(1, 1), (129, 0), (600, 600), (4096, 2000), (26424, 26424), (26424, 9000), (96000, 12000)] {
                let ladder = build_ladder(frames, latency, quiet);
                // Gapless from the head to the last tap, never due too early, and nothing loud in half precision.
                let mut next = if latency == 0 { DIRECT_HEAD } else { 0 };
                for s in ladder {
                    assert_eq!(s.offset, next);
                    assert!(s.offset + latency >= s.block && (s.full == s.partitions || s.offset + s.full * s.block >= quiet));
                    next = s.offset + s.partitions * s.block;
                }
                assert!(next >= frames);
            }
        }
        let steps = |frames, latency, quiet| build_ladder(frames, latency, quiet).iter().map(|s| (s.block, s.offset, s.partitions, s.full)).collect::<Vec<_>>();
        assert_eq!(steps(63000, 512, 12300), [(512, 0, 3, 3), (2048, 1536, 3, 3), (8192, 7680, 7, 1)]);
        // Low-latency 128- and 256-frame ladders must escalate into larger stages (no -inf cost bug).
        let l128 = build_ladder(26424, 128, 26424);
        assert!(l128.len() >= 3 && l128.last().unwrap().block >= 2048, "l128={l128:?}");
        let l256 = build_ladder(26424, 256, 26424);
        assert!(l256.len() >= 3 && l256.last().unwrap().block >= 2048, "l256={l256:?}");
    }

    /// Noise that dies away, as a long room: what is in half precision is as good as the rest, for a loud and for a soft sound, in step
    /// and not, and also after a pause.
    #[test]
    fn the_late_part_is_exact_enough() {
        let mut seed = 7u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as i32 as f32 / 2147483648.0
        };
        let frames = 40000;
        let ir: Vec<f32> = (0..4 * frames).map(|i| noise() * 0.3 * 10f32.powf(-3.5 * (i % frames) as f32 / frames as f32)).collect();
        let paths = || vec![Path { input: 0, output: 0, ir_channel: 0 }, Path { input: 0, output: 1, ir_channel: 1 }, Path { input: 1, output: 0, ir_channel: 2 }, Path { input: 1, output: 1, ir_channel: 3 }];
        let quiet = quiet_from(&ir, frames, &paths());
        assert!((8000..30000).contains(&quiet), "{quiet}");
        for (timing, loud) in [(Timing::InStep(512), 1.0f32), (Timing::InStep(512), 1e-4), (Timing::InStep(512), 30.0), (Timing::Latency(1024), 0.5)] {
            let mut c = Convolver::new(&ir, 4, frames, timing, paths(), true);
            assert!(c.stages.iter().any(|s| s.partitions * s.block + s.offset > quiet));
            // Sound, a long pause, and sound again.
            let n = 200 * 512;
            let x: Vec<[f32; 2]> = (0..n).map(|i| if (30000..85000).contains(&i) { [0.0; 2] } else { [loud * noise(), loud * 0.5 * noise()] }).collect();
            let (mut l, mut r): (Vec<f32>, Vec<f32>) = x.iter().map(|x| (x[0], x[1])).unzip();
            for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                let (a, b) = (l.to_vec(), r.to_vec());
                c.process_block([&a, &b], [l, r]);
            }
            let late = timing.latency();
            // At some places, by hand.
            let (mut off, mut all) = (0.0f64, 0.0f64);
            for at in (20000..n - late).step_by(1511) {
                for (side, out) in [&l, &r].into_iter().enumerate() {
                    let right: f64 = (0..frames.min(at + 1)).map(|k| ir[side * frames + k] as f64 * x[at - k][0] as f64 + ir[(2 + side) * frames + k] as f64 * x[at - k][1] as f64).sum();
                    off += (out[at + late] as f64 - right).powi(2);
                    all += right * right;
                }
            }
            let db = 10.0 * (off / all).log10();
            assert!(db < -100.0, "{timing:?}, {loud}: {db:.1} dB");
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn vdsp_setup_is_shared_and_released_when_idle() {
        let a = Vdsp::shared(1024);
        let b = Vdsp::shared(512);
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.setup, b.setup);
        let larger = Vdsp::shared(4096);
        assert!(!Arc::ptr_eq(&a, &larger));
        assert!(larger.max_log2n >= 12);
        let c = Vdsp::shared(2048);
        assert!(Arc::ptr_eq(&larger, &c));
        let weak = Arc::downgrade(&larger);
        drop((a, b, c, larger));
        assert!(weak.upgrade().is_none());
    }
}
