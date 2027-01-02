//! What the meters see: the last samples that were played, and the level of what came in. The audio
//! thread writes, the window reads, and neither waits. A read during a write can hold a few samples
//! of the next block, which no meter shows.

use std::{f32::consts::TAU, ops::Range, sync::{atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}}, Arc, OnceLock}};

use simd::*;

use crate::record::Tape;

/// Highest absolute sample, and the sum of the squares.
pub(crate) fn measure(x: &[f32]) -> (f32, f32) {
    let (eight, rest) = x.as_chunks::<8>();
    let zero = f32x4_splat(0.0);
    let (mut most, mut sums) = ([zero; 2], [zero; 2]);
    for x in eight {
        for i in 0..2 {
            // SAFETY: eight samples each.
            let x = unsafe { v128_load(x.as_ptr().add(4 * i).cast()) };
            most[i] = f32x4_pmax(most[i], f32x4_abs(x));
            sums[i] = f32x4_add(sums[i], f32x4_mul(x, x));
        }
    }
    // SAFETY: four numbers.
    let (most, sums): ([f32; 4], [f32; 4]) = unsafe { (std::mem::transmute(f32x4_pmax(most[0], most[1])), std::mem::transmute(f32x4_add(sums[0], sums[1]))) };
    let rest = rest.iter().fold((0f32, 0f32), |(m, s), x| (m.max(x.abs()), s + x * x));
    (most.iter().fold(rest.0, |a, b| a.max(*b)), sums.iter().sum::<f32>() + rest.1)
}

/// What came in during some time: highest sample and root mean square of each side.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Level {
    pub peak: [f32; 2],
    pub rms: [f32; 2],
}

impl Level {
    /// Several of the same length as one.
    pub fn of(all: impl Iterator<Item = Level>) -> Level {
        let (mut out, mut n) = (Level::default(), 0.0);
        for l in all {
            for side in 0..2 {
                out.peak[side] = out.peak[side].max(l.peak[side]);
                out.rms[side] += l.rms[side] * l.rms[side];
            }
            n += 1f32;
        }
        out.rms = out.rms.map(|p| (p / n.max(1.0)).sqrt());
        out
    }
}

/// Steps of a second in which `Past` holds levels.
pub const STEPS: u32 = 60;
/// Of them are held: 34 s. As much memory as a page of it.
const PAST: usize = 2048;
/// Sixteen bits up to a level of 2: above that nobody can tell.
const FINE: f32 = 32767.0;

/// The levels of what came in, by time: for a picture that goes by.
struct Past {
    /// For each side the highest sample and the root mean square in 16 bits each.
    steps: Box<[[AtomicU32; 2]]>,
    made: AtomicU64,
    /// Those before are of another time.
    from: AtomicU64,
    /// The step that is being filled: peak and sum of squares for each side, and its frames so far. Only the audio thread's.
    filling: [AtomicU32; 5],
}

impl Default for Past {
    fn default() -> Past {
        let zero = || AtomicU32::new(0);
        Past { steps: (0..PAST).map(|_| [zero(), zero()]).collect(), made: AtomicU64::new(0), from: AtomicU64::new(0), filling: [zero(), zero(), zero(), zero(), zero()] }
    }
}

impl Past {
    /// The audio thread's side. Returns the highest sample of all.
    fn write(&self, rate: u32, left: &[f32], right: &[f32]) -> f32 {
        let (whole, mut highest) = ((rate / STEPS).max(1) as usize, 0f32);
        let [lp, ls, rp, rs, done] = &self.filling;
        let of = |x: &AtomicU32| f32::from_bits(x.load(Relaxed));
        let (mut at, n) = (0, left.len().min(right.len()));
        while at < n {
            let had = done.load(Relaxed) as usize;
            let some = whole.saturating_sub(had).clamp(1, n - at);
            for (x, peak, sum) in [(left, lp, ls), (right, rp, rs)] {
                let (p, s) = measure(&x[at..at + some]);
                highest = highest.max(p);
                peak.store(of(peak).max(p).to_bits(), Relaxed);
                sum.store((of(sum) + s).to_bits(), Relaxed);
            }
            (at, _) = (at + some, done.store((had + some) as u32, Relaxed));
            if had + some < whole {
                continue;
            }
            let made = self.made.load(Relaxed);
            for (to, (peak, sum)) in self.steps[made as usize % PAST].iter().zip([(lp, ls), (rp, rs)]) {
                let fine = |x: f32| (x.min(2.0) * FINE) as u32;
                to.store(fine(of(peak)) << 16 | fine((of(sum) / whole as f32).sqrt()), Relaxed);
                peak.store(0, Relaxed);
                sum.store(0, Relaxed);
            }
            done.store(0, Relaxed);
            self.made.store(made + 1, Release);
        }
        highest
    }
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
    /// Made together with `sides`.
    past: OnceLock<Past>,
    /// Of the open output.
    rate: AtomicU32,
    /// Made with the first recording.
    tape: OnceLock<Box<Tape>>,
    /// Share of its time that the audio thread worked in the last second or two, f32 bits, and how often it was too late since the start.
    work: AtomicU32,
    gaps: AtomicU32,
}

impl Default for Scope {
    fn default() -> Scope {
        Scope { on: AtomicBool::new(false), at: AtomicUsize::new(0), sides: OnceLock::new(), input: AtomicU32::new(0), past: OnceLock::new(), rate: AtomicU32::new(0), tape: OnceLock::new(), work: AtomicU32::new(0), gaps: AtomicU32::new(0) }
    }
}

impl Scope {
    /// Hints macOS that interior pages of the idle ring buffer may be reclaimed (or reused).
    /// Must only be called while `self.on` is `false` (no audio-thread writer touches `sides`).
    pub fn rest(&self, resting: bool) {
        #[cfg(target_os = "macos")]
        if let Some(sides) = self.sides.get() {
            const MADV_FREE_REUSABLE: i32 = 7;
            const MADV_FREE_REUSE: i32 = 8;
            const _SC_PAGESIZE: i32 = 29;
            extern "C" {
                fn madvise(addr: *mut core::ffi::c_void, len: usize, advice: i32) -> i32;
                fn sysconf(name: i32) -> isize;
            }
            // SAFETY: queries system page size.
            let page = unsafe { sysconf(_SC_PAGESIZE) }.max(4096) as usize;
            let advice = if resting { MADV_FREE_REUSABLE } else { MADV_FREE_REUSE };
            for side in sides {
                let start = side.as_ptr() as usize;
                let end = start + std::mem::size_of_val(&**side);
                let lo = (start + page - 1) & !(page - 1);
                let hi = end & !(page - 1);
                if hi > lo {
                    // SAFETY: `[lo, hi)` lies strictly inside `side`'s allocation and is page-aligned.
                    unsafe { madvise(lo as *mut core::ffi::c_void, hi - lo, advice) };
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = resting;
    }

    /// Off, it costs the audio thread nothing.
    pub fn watch(&self, on: bool) {
        let was = self.on.load(Relaxed);
        if was == on {
            return;
        }
        if on {
            self.rest(false);
            self.clear();
            if let Some(p) = self.past.get() {
                p.from.store(p.made.load(Acquire), Relaxed);
            }
            self.on.store(true, Release);
        } else {
            self.on.store(false, Release);
            self.clear();
            self.rest(true);
        }
    }

    /// Nothing plays any more.
    pub fn clear(&self) {
        self.sides.get().into_iter().flatten().flat_map(|s| s.iter()).for_each(|x| x.store(0, Relaxed));
        self.input.store(0, Relaxed);
        self.work.store(0, Relaxed);
    }

    /// From the thread that looks after the route, not from the audio thread.
    pub(crate) fn worked(&self, share: f32, gaps: u32) {
        self.work.store(share.to_bits(), Relaxed);
        self.gaps.fetch_add(gaps, Relaxed);
    }

    /// The share of its time that the audio thread works, 1 for all of it, and how often sound was missing since the start.
    pub fn work(&self) -> (f32, u32) {
        (f32::from_bits(self.work.load(Relaxed)), self.gaps.load(Relaxed))
    }

    /// Of what plays, or played last; 0: nothing yet.
    pub fn rate(&self) -> u32 {
        self.rate.load(Relaxed)
    }

    /// Before the audio thread has it, for this takes memory.
    pub(crate) fn set_rate(&self, rate: f64) {
        self.sides.get_or_init(|| [(); 2].map(|_| (0..HELD).map(|_| AtomicU32::new(0)).collect()));
        self.past.get_or_init(Past::default);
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
            let highest = match self.past.get().filter(|_| !paused) {
                Some(p) => p.write(self.rate.load(Relaxed), left, right),
                None => measure(left).0.max(measure(right).0),
            };
            self.input.store(highest.to_bits(), Relaxed);
        }
    }

    /// The steps of a sixtieth of a second that can be read (`step`), counted since the start. None are missing between them, but for a
    /// pause in which nothing was open.
    pub fn steps(&self) -> Range<u64> {
        let Some(p) = self.past.get() else { return 0..0 };
        let made = p.made.load(Acquire);
        // The oldest ones may be overwritten meanwhile.
        p.from.load(Relaxed).max(made.saturating_sub(PAST as u64 - 64)).min(made)..made
    }

    /// What came in, before gain and effects, during one of them.
    pub fn step(&self, n: u64) -> Level {
        let Some(p) = self.past.get() else { return Level::default() };
        let [l, r] = p.steps[n as usize % PAST].each_ref().map(|x| x.load(Relaxed));
        let of = |x: u32| x as f32 / FINE;
        Level { peak: [of(l >> 16), of(r >> 16)], rms: [of(l & 0xffff), of(r & 0xffff)] }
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
// SAFETY: tables that are only read once they are made.
unsafe impl Send for Transform {}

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

    /// A sine whose two sides differ, in blocks that do not fit the steps.
    #[test]
    fn steps_have_the_levels_of_their_time() {
        let s = Scope::default();
        s.set_rate(48000.0);
        s.watch(true);
        let all: Vec<f32> = (0..48000).map(|i| (if i < 24000 { 0.5 } else { 1.5 }) * (TAU * (i % 40) as f32 / 40.0).sin()).collect();
        for x in all.chunks(333) {
            s.goes_in(x, &x.iter().map(|x| -0.5 * x).collect::<Vec<_>>(), false);
        }
        assert_eq!(s.steps(), 0..60);
        for n in [0, 29, 30, 59] {
            let (l, want) = (s.step(n), if n < 30 { 0.5 } else { 1.5 });
            let off = [l.peak[0] / want, l.peak[1] / want * 2.0, l.rms[0] / want * 2f32.sqrt(), l.rms[1] / want * 8f32.sqrt()];
            assert!(off.iter().all(|x| (x - 1.0).abs() < 0.001), "{n}: {off:?}");
        }
        // A pause is no silence; and after one in which nobody looked the old ones do not count.
        s.goes_in(&all[..8000], &all[..8000], true);
        assert_eq!(s.steps(), 0..60);
        s.watch(false);
        s.goes_in(&all[..8000], &all[..8000], false);
        s.watch(true);
        assert_eq!(s.steps(), 60..60);
        (0..40).for_each(|_| s.goes_in(&all, &all, false));
        assert_eq!(s.steps(), 2460 - 1984..2460);
        assert_eq!(Level::of([Level { peak: [0.1, 0.4], rms: [0.0, 0.3] }, Level { peak: [0.2, 0.3], rms: [0.1, 0.3] }].into_iter()).peak, [0.2, 0.4]);
    }

    #[test]
    fn measures_as_the_plain_loop_does() {
        let x: Vec<f32> = (0..1003).map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0).collect();
        for n in [0, 1, 7, 8, 500, 1003] {
            let (p, s) = measure(&x[..n]);
            let (want, sum) = x[..n].iter().fold((0f32, 0f64), |(m, s), x| (m.max(x.abs()), s + (*x as f64).powi(2)));
            assert!(p == want && (s as f64 - sum).abs() < 1e-3, "{n}: {p} {s} for {want} {sum}");
        }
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
