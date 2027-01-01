//! What the meters see: the last samples that were played, and the level of what came in. The audio
//! thread writes, the window reads, and neither waits. A read during a write can hold a few samples
//! of the next block, which no meter shows.

use std::{f32::consts::TAU, sync::{atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::{Acquire, Relaxed, Release}}, Arc, OnceLock}};

use crate::record::Tape;
use realfft::{num_complex::Complex, RealFftPlanner, RealToComplex};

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
            let peak = left.iter().chain(right).fold(0f32, |m, x| m.max(x.abs()));
            self.input.store(peak.to_bits(), Relaxed);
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
            side[at % HELD..].iter().zip(first).chain(side.iter().zip(rest)).for_each(|(to, x)| to.store(x.to_bits(), Relaxed));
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
            to.iter_mut().zip(held).for_each(|(x, h)| *x += f32::from_bits(h.load(Relaxed)));
        }
    }
}

/// Levels by frequency as Web Audio's AnalyserNode defines them: both sides mixed, a Blackman
/// window, amplitudes smoothed from one read to the next, in dB.
pub struct Analyser {
    scopes: Vec<Arc<Scope>>,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    side: Vec<f32>,
    mixed: Vec<f32>,
    bins: Vec<Complex<f32>>,
    /// The transform's own work space: without it each read would allocate one.
    scratch: Vec<Complex<f32>>,
    smooth: Vec<f32>,
}

impl Analyser {
    /// Of all these together.
    pub fn new(scopes: Vec<Arc<Scope>>, size: usize) -> Analyser {
        let fft = RealFftPlanner::new().plan_fft_forward(size);
        let window = (0..size).map(|i| {
            let x = TAU * i as f32 / size as f32;
            0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos()
        });
        Analyser { scopes, window: window.collect(), side: vec![0.0; size], mixed: vec![0.0; size], bins: fft.make_output_vec(), scratch: fft.make_scratch_vec(), smooth: vec![0.0; size / 2], fft }
    }

    /// `keep`: share of the last read that stays.
    pub fn read(&mut self, keep: f32, to: &mut [f32]) {
        self.mixed.fill(0.0);
        self.side.fill(0.0);
        for s in &self.scopes {
            s.add_last(0, &mut self.mixed);
            s.add_last(1, &mut self.side);
        }
        for ((x, r), w) in self.mixed.iter_mut().zip(&self.side).zip(&self.window) {
            *x = 0.5 * (*x + r) * w;
        }
        let scale = 1.0 / self.mixed.len() as f32;
        // Fails only for buffers of another length.
        if self.fft.process_with_scratch(&mut self.mixed, &mut self.bins, &mut self.scratch).is_err() {
            return to.fill(f32::NEG_INFINITY);
        }
        for ((s, c), out) in self.smooth.iter_mut().zip(&self.bins).zip(to) {
            // Not `norm`: that takes care of numbers that do not come here, and a third of the time.
            *s = keep * *s + (1.0 - keep) * (c.re * c.re + c.im * c.im).sqrt() * scale;
            *out = db(*s);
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
    }
}
