//! What the meters see: the last samples that were played, and the level of what came in. The audio
//! thread writes, the window reads, and neither waits. A read during a write can hold a few samples
//! of the next block, which no meter shows.

use std::{f32::consts::TAU, sync::{atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::{Acquire, Relaxed, Release}}, Arc, OnceLock}};

use simd::*;

use crate::record::Tape;

/// Highest absolute sample.
fn peak(x: &[f32]) -> f32 {
    let (four, rest) = x.as_chunks::<4>();
    // SAFETY: four samples each.
    let m = four.iter().fold(f32x4_splat(0.0), |m, x| f32x4_pmax(m, f32x4_abs(unsafe { v128_load(x.as_ptr().cast()) })));
    let m: [f32; 4] = unsafe { std::mem::transmute(m) };
    rest.iter().chain(&m).fold(0.0, |m, x| m.max(x.abs()))
}

/// Four samples of a ring that the other side may be at: volatile, as a device's memory. Apple's processors read and write aligned
/// vectors in one piece, and no meter shows more than the samples themselves.
unsafe fn take(from: *const AtomicU32) -> v128 {
    from.cast::<v128>().read_volatile()
}
unsafe fn put(to: *const AtomicU32, x: v128) {
    to.cast_mut().cast::<v128>().write_volatile(x)
}

/// Twice what the largest reader takes, so that it reads behind the writer.
const HELD: usize = 16384;

pub struct Scope {
    on: AtomicBool,
    /// Frames written so far.
    at: AtomicUsize,
    /// Made with the first mixer: most scopes never see one.
    sides: OnceLock<[Box<[AtomicU32]>; 2]>,
    input: AtomicU32,
    /// Of the open output.
    rate: AtomicU32,
    /// Made with the first recording.
    tape: OnceLock<Box<Tape>>,
}

impl Default for Scope {
    fn default() -> Scope {
        Scope { on: AtomicBool::new(false), at: AtomicUsize::new(0), sides: OnceLock::new(), input: AtomicU32::new(0), rate: AtomicU32::new(0), tape: OnceLock::new() }
    }
}

impl Scope {
    /// Off, it costs the audio thread nothing.
    pub fn watch(&self, on: bool) {
        if self.on.swap(on, Relaxed) != on {
            self.clear();
        }
    }

    /// Nothing plays any more.
    pub fn clear(&self) {
        self.sides.get().into_iter().flatten().flat_map(|s| s.iter()).for_each(|x| x.store(0, Relaxed));
        self.input.store(0, Relaxed);
    }

    /// Before the audio thread has it, for this takes memory.
    pub(crate) fn set_rate(&self, rate: f64) {
        self.sides.get_or_init(|| [(); 2].map(|_| (0..HELD).map(|_| AtomicU32::new(0)).collect()));
        self.rate.store(rate.round() as u32, Relaxed);
    }

    pub(crate) fn tape(&self) -> &Tape {
        self.tape.get_or_init(Box::default)
    }

    /// `paused`: a pause of a player, which no recording gets.
    pub(crate) fn goes_in(&self, left: &[f32], right: &[f32], paused: bool) {
        if let Some(tape) = self.tape.get().filter(|_| !paused) {
            tape.write(self.rate.load(Relaxed), left, right);
        }
        if self.on.load(Relaxed) {
            self.input.store(peak(left).max(peak(right)).to_bits(), Relaxed);
        }
    }

    pub(crate) fn goes_out(&self, left: &[f32], right: &[f32]) {
        if !self.on.load(Relaxed) {
            return;
        }
        let Some(sides) = self.sides.get() else { return };
        let at = self.at.load(Relaxed);
        for (side, from) in sides.iter().zip([left, right]) {
            let (first, rest) = from.split_at(from.len().min(HELD - at % HELD));
            for (to, from) in [(&side[at % HELD..], first), (&side[..], rest)] {
                let (four, end) = from.as_chunks::<4>();
                // SAFETY: as many places as samples.
                to.chunks_exact(4).zip(four).for_each(|(to, x)| unsafe { put(to.as_ptr(), v128_load(x.as_ptr().cast())) });
                to[4 * four.len()..].iter().zip(end).for_each(|(to, x)| to.store(x.to_bits(), Relaxed));
            }
        }
        self.at.store(at.wrapping_add(left.len()), Release);
    }

    /// Highest sample of the last block that came in, before effects and gain.
    pub fn input(&self) -> f32 {
        f32::from_bits(self.input.load(Relaxed))
    }

    /// The last samples of a side, oldest first.
    pub fn last(&self, side: usize, to: &mut [f32]) {
        to.fill(0.0);
        self.add_last(side, to);
    }

    /// The same, added to what is in `to`: several players are heard together.
    pub fn add_last(&self, side: usize, to: &mut [f32]) {
        let (at, n) = (self.at.load(Acquire), to.len());
        // Nothing has played here yet.
        let Some(sides) = self.sides.get().filter(|_| at != 0) else { return };
        // The ring's end lies in the middle of them, or not.
        let from = at.wrapping_sub(n) % HELD;
        let (first, rest) = to.split_at_mut(n.min(HELD - from));
        for (to, held) in [(first, &sides[side][from..]), (rest, &sides[side][..])] {
            let (four, end) = to.as_chunks_mut::<4>();
            let from = 4 * four.len();
            // SAFETY: as many places as samples.
            four.iter_mut().zip(held.chunks_exact(4)).for_each(|(x, h)| unsafe { v128_store(x.as_mut_ptr().cast(), f32x4_add(v128_load(x.as_ptr().cast()), take(h.as_ptr()))) });
            end.iter_mut().zip(&held[from..]).for_each(|(x, h)| *x += f32::from_bits(h.load(Relaxed)));
        }
    }
}

/// Real and imaginary parts apart, as Accelerate has them.
#[repr(C)]
struct Split {
    re: *mut f32,
    im: *mut f32,
}

#[link(name = "Accelerate", kind = "framework")]
extern "C" {
    fn vDSP_DFT_zrop_CreateSetup(other: *mut std::ffi::c_void, n: usize, direction: i32) -> *mut std::ffi::c_void;
    fn vDSP_DFT_DestroySetup(setup: *mut std::ffi::c_void);
    fn vDSP_DFT_Execute(setup: *const std::ffi::c_void, re: *const f32, im: *const f32, to_re: *mut f32, to_im: *mut f32);
    fn vDSP_ctoz(from: *const f32, step: isize, to: *const Split, stride: isize, n: usize);
}

/// The transform of real numbers. Accelerate's takes a quarter of the instructions of `realfft` and less than half of the time
/// (8,192 points: 49,700 for 189,300, and 6.9 us for 16.7). Its older `vDSP_fft_zrip` is 2 us faster, for 0.6 MB more of tables.
struct Transform(*mut std::ffi::c_void, usize);

impl Transform {
    fn new(size: usize) -> Transform {
        assert!(size.is_power_of_two() && size >= 16);
        // SAFETY: shares its tables with none; 1 is forward.
        let setup = unsafe { vDSP_DFT_zrop_CreateSetup(std::ptr::null_mut(), size, 1) };
        assert!(!setup.is_null(), "no memory");
        Transform(setup, size)
    }

    /// Twice the bins below the middle one, which takes the place of the imaginary part of the first.
    fn run(&self, x: &[f32], re: &mut [f32], im: &mut [f32]) {
        let n = self.1;
        assert!(x.len() == n && re.len() == n / 2 && im.len() == n / 2);
        let z = Split { re: re.as_mut_ptr(), im: im.as_mut_ptr() };
        // SAFETY: the lengths were just looked at.
        unsafe {
            vDSP_ctoz(x.as_ptr(), 2, &z, 1, n / 2);
            // In place, which it allows.
            vDSP_DFT_Execute(self.0, z.re, z.im, z.re, z.im);
        }
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        // SAFETY: made by `new`, once.
        unsafe { vDSP_DFT_DestroySetup(self.0) }
    }
}

/// Levels by frequency as Web Audio's AnalyserNode defines them: both sides mixed, a Blackman
/// window, amplitudes smoothed from one read to the next.
pub struct Analyser {
    scopes: Vec<Arc<Scope>>,
    fft: Transform,
    window: Vec<f32>,
    /// What is heard, both sides together.
    mixed: Vec<f32>,
    bins: [Vec<f32>; 2],
    smooth: Vec<f32>,
}

impl Analyser {
    /// Of all these together.
    pub fn new(scopes: Vec<Arc<Scope>>, size: usize) -> Analyser {
        // What makes amplitudes of the transform, and the mean of two sides, are in it.
        let scale = 0.25 / size as f32;
        let window = (0..size).map(|i| {
            let x = TAU * i as f32 / size as f32;
            scale * (0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos())
        });
        Analyser { scopes, fft: Transform::new(size), window: window.collect(), mixed: vec![0.0; size], bins: [vec![0.0; size / 2], vec![0.0; size / 2]], smooth: vec![0.0; size / 2] }
    }

    /// In dB. `keep`: share of the last read that stays.
    pub fn read(&mut self, keep: f32, to: &mut [f32]) {
        self.amplitudes(keep);
        to.iter_mut().zip(&self.smooth).for_each(|(to, s)| *to = db(*s));
    }

    /// The same as power, 1 for 0 dB: for whoever sums it up.
    pub fn read_power(&mut self, keep: f32, to: &mut [f32]) {
        self.amplitudes(keep);
        to.iter_mut().zip(&self.smooth).for_each(|(to, s)| *to = s * s);
    }

    fn amplitudes(&mut self, keep: f32) {
        self.mixed.fill(0.0);
        for s in &self.scopes {
            s.add_last(0, &mut self.mixed);
            s.add_last(1, &mut self.mixed);
        }
        self.mixed.iter_mut().zip(&self.window).for_each(|(x, w)| *x *= w);
        let [re, im] = &mut self.bins;
        self.fft.run(&self.mixed, re, im);
        // In its place is the middle bin, which nobody reads.
        im[0] = 0.0;
        for ((s, re), im) in self.smooth.iter_mut().zip(&*re).zip(&*im) {
            // Not `hypot`: that takes care of numbers that do not come here, and a third of the time.
            *s = keep * *s + (1.0 - keep) * (re * re + im * im).sqrt();
        }
    }
}

/// `20 * log10(x)` within 0.001 dB, for many at once.
#[inline(always)]
fn db(x: f32) -> f32 {
    let bits = x.to_bits();
    // The exponent, and the number between 2/3 and 4/3 that is left.
    let e = (bits as i32 - 0x3f2a_aaab) >> 23;
    let m = f32::from_bits((bits as i32 - (e << 23)) as u32) - 1.0;
    let ln = m * (1.0 + m * (-0.5 + m * (0.333_333_33 + m * (-0.25 + m * (0.2 + m * (-0.166_666_67 + m * (0.142_857_15 - 0.125 * m)))))));
    let out = (e as f32 * std::f32::consts::LN_2 + ln) * (20.0 / std::f32::consts::LN_10);
    if x < 1e-30 { f32::NEG_INFINITY } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_last_samples_and_only_when_watched() {
        let s = Scope::default();
        s.set_rate(48000.0);
        let ramp = |from: usize| (0..500).map(|i| (from + i) as f32).collect::<Vec<_>>();
        s.goes_out(&ramp(0), &ramp(0));
        let mut out = [1.0; 4];
        s.last(0, &mut out);
        assert_eq!(out, [0.0; 4]);
        s.watch(true);
        for i in 0..100 {
            s.goes_out(&ramp(i * 500), &ramp(i * 500 + 1));
        }
        s.last(0, &mut out);
        assert_eq!(out, [49996.0, 49997.0, 49998.0, 49999.0]);
        s.last(1, &mut out);
        assert_eq!(out[3], 50000.0);
    }

    #[test]
    fn decibels_are_close() {
        let worst = (0..200_000).map(|i| 10f32.powf(-9.0 + 9.5 * i as f32 / 200_000.0)).map(|x| (db(x) - 20.0 * x.log10()).abs()).fold(0.0, f32::max);
        assert!(worst < 0.001 && db(0.0) == f32::NEG_INFINITY, "{worst}");
    }

    /// A sine in the middle of a bin: half its amplitude times the window's mean, 0.42.
    #[test]
    fn a_sine_has_the_level_of_the_web_audio_analyser() {
        let scope = Arc::new(Scope::default());
        scope.set_rate(48000.0);
        scope.watch(true);
        let sine: Vec<f32> = (0..8192).map(|i| 0.5 * (TAU * 171.0 * (i % 8192) as f32 / 8192.0).sin()).collect();
        scope.goes_out(&sine, &sine);
        let (mut a, mut out) = (Analyser::new(vec![scope], 8192), vec![0.0; 4096]);
        a.read(0.0, &mut out);
        let want = 20.0 * (0.5f32 * 0.5 * 0.42).log10();
        assert!((out[171] - want).abs() < 0.01 && out[400] < -120.0, "{} for {want}, {}", out[171], out[400]);
        a.read(0.5, &mut out);
        assert!((out[171] - want).abs() < 0.01);
        let mut power = vec![0.0; 4096];
        a.read_power(0.5, &mut power);
        assert!((10.0 * power[171].log10() - want).abs() < 0.01 && power[400] < 1e-12);
    }
}
