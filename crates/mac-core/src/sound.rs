//! What is to be heard, and the engines that play it.

use std::sync::Arc;

use crate::chain::{self, needs_rebuild, Options};
use briq::{compiler::{compile_program, Compiled}, Engine, MAX_CHANNELS, MAX_FRAMES};
use serde_json::{json, Value};

/// Output limiter look-ahead delay in milliseconds (single source of truth with `briq`).
pub const LIMITER_MS: f64 = briq::LIMITER_DELAY_SECONDS * 1e3;

use crate::brir::{Brir, Impulse, Reading, Samples, Window};

/// Everything the sound depends on. Cheap to clone.
#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// An EffeTune preset, as `load_preset` returns it.
    pub preset: Arc<Value>,
    /// `{enabled, preampDb, filters}`, or null.
    pub apo: Arc<Value>,
    pub brir: Option<Arc<Brir>>,
    pub reading: Reading,
    pub options: Options,
    /// Off: the sound passes unchanged.
    pub on: bool,
    /// Before the limiter. The effects are linear, so an input gain is part of it.
    pub gain_db: f64,
    pub muted: bool,
    /// Nobody looks at the window, so nobody turns anything: the effects are folded sooner (`Program::folded`), and it is looked less often
    /// whether others still play.
    pub background: bool,
    /// Optional larger callback block size while in background (0 = keep foreground block size).
    pub bg_block: usize,
    pub limiter: bool,
    pub output: Output,
}

/// What comes after the effects and the gain, also with the effects off.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Output {
    /// Decibels taken off before the limiter.
    pub headroom_db: f64,
    pub mono: bool,
    pub swap: bool,
    /// Left and right turned over.
    pub invert: [bool; 2],
    /// Milliseconds that left and right come later.
    pub delay_ms: [f64; 2],
    pub limit: Limit,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Limit {
    pub threshold_db: f64,
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    /// Gives back what it takes from a full signal, by six tenths of the decibels, as browsers do.
    pub make_up: bool,
}

impl Limit {
    fn made_up_db(&self) -> f64 {
        -0.6 * self.threshold_db * (1.0 - 1.0 / self.ratio)
    }
}

/// The web app's (`limiter` in ui-core `src/app/briq.rs`).
impl Default for Limit {
    fn default() -> Limit {
        Limit { threshold_db: -0.5, ratio: 20.0, attack_ms: 1.0, release_ms: 60.0, make_up: true }
    }
}

impl Default for Output {
    fn default() -> Output {
        Output { headroom_db: 0.0, mono: false, swap: false, invert: [false; 2], delay_ms: [0.0; 2], limit: Limit::default() }
    }
}

impl Output {
    /// Each part only if it does something: a chain that is empty costs nothing.
    fn stages(&self, limiter: bool) -> Vec<Value> {
        let mut out = Vec::new();
        let mut add = |id: &str, kind: &str, channel: &str, parameters: Value| out.push(json!({ "id": id, "type": kind, "channel": channel, "parameters": parameters }));
        if self.headroom_db != 0.0 {
            add("out-headroom", "Volume", "all", json!({ "volume": -self.headroom_db.abs() }));
        }
        // Sides added up, or their difference turned over, which is the sides exchanged.
        if self.mono || self.swap {
            add("out-sides", "StereoBlend", "all", json!({ "stereo": if self.mono { 0 } else { -100 } }));
        }
        for (side, (on, ms)) in ["left", "right"].into_iter().zip(self.invert.into_iter().zip(self.delay_ms)) {
            if on {
                add(&format!("out-polarity-{side}"), "PolarityInversion", side, json!({}));
            }
            if ms > 0.0 {
                add(&format!("out-delay-{side}"), "TimeAlignment", side, json!({ "delay": ms }));
            }
        }
        if limiter {
            let l = &self.limit;
            add("limiter", "Limiter", "all", json!({ "threshold": l.threshold_db, "ratio": l.ratio, "attack": l.attack_ms / 1e3, "release": l.release_ms / 1e3 }));
            if !l.make_up {
                add("out-level", "Volume", "all", json!({ "volume": -l.made_up_db() }));
            }
        }
        out
    }
}

impl Settings {
    /// The gain as a factor.
    pub fn level(&self) -> f32 {
        if self.muted { 0.0 } else { 10f64.powf(self.gain_db / 20.0) as f32 }
    }
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            preset: Arc::new(json!({ "name": "", "pipeline": [] })),
            apo: Arc::new(Value::Null),
            brir: None,
            reading: Reading { left_first: true, window: Window::Full },
            options: Options::default(),
            on: true,
            gain_db: 0.0,
            muted: false,
            background: false,
            bg_block: 0,
            limiter: true,
            output: Output::default(),
        }
    }
}

/// An `.effetune_preset` file, repaired as the web app does.
pub fn load_preset(text: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(text).map_err(|e| format!("This is not a preset: {e}"))?;
    app_core::parsers::preset_load_transform(&parsed).map(|p| p.0).map_err(|_| "This preset has no pipeline.".into())
}

/// An Equalizer APO configuration as an overlay that is switched on.
pub fn load_apo(text: &str) -> Value {
    let mut apo = app_core::parsers::parse_apo(text);
    apo["enabled"] = json!(true);
    apo
}

/// A chain and what it was compiled to.
pub struct Program {
    stages: Vec<Value>,
    compiled: Compiled,
    size: (f64, usize),
    impulse: Option<Impulse>,
    /// It is a fold: with the next change it goes, and is never changed itself.
    fixed: bool,
}

/// New parameters of one op.
#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub op: usize,
    pub values: Vec<f64>,
}

/// How to get from one program to the next.
pub enum Change {
    None,
    /// By parameters, which fade in.
    Patches(Vec<Patch>),
    /// By a new engine.
    Engine(Box<Engine>),
}

impl Program {
    fn new(stages: Vec<Value>, impulse: Option<Impulse>, rate: f64, block: usize) -> Result<Program, String> {
        let doc = json!({ "version": 1, "chain": stages }).to_string();
        let (channels, frames) = impulse.as_ref().map_or((0, 0), |i| ((i.samples.len() / i.frames.max(1)) as i32, i.frames as i32));
        let compiled = compile_program(doc.as_bytes(), rate, channels, frames, -1).ok_or("The chain has an effect that cannot be played.")?;
        Ok(Program { stages, compiled, size: (rate, block), impulse, fixed: false })
    }

    /// The effects and the room. `None` while the sound passes unchanged.
    pub fn effects(s: &Settings, rate: f64, block: usize, memo: &mut Option<Memo>) -> Result<Option<Program>, String> {
        if !s.on {
            return Ok(None);
        }
        let chain = chain::chain(&s.preset, s.brir.is_some(), &s.apo, s.options).ok_or("The preset has an effect that cannot be played.")?;
        let impulse = match s.brir.as_ref().filter(|_| chain.has_ir) {
            Some(brir) => Some(Memo::impulse(memo, brir, s, rate)?),
            None => None,
        };
        Program::new(chain.stages, impulse, rate, block).map(Some)
    }

    /// What follows effects and gain, with the limiter at the end. `None`: nothing does.
    pub fn output(s: &Settings, rate: f64, block: usize) -> Result<Option<Program>, String> {
        let stages = s.output.stages(s.limiter);
        if stages.is_empty() {
            return Ok(None);
        }
        Program::new(stages, None, rate, block).map(Some)
    }

    pub fn engine(&self) -> Result<Box<Engine>, String> {
        let samples = self.impulse.as_ref().map_or(&[][..], |i| &*i.samples);
        let make = if self.fixed { Engine::fixed } else { Engine::new };
        make(&self.compiled.bytes, samples, self.size.1).map(Box::new).ok_or_else(|| "The core refused the chain.".into())
    }

    /// From what plays now (`None`: nothing) to `self`.
    pub fn change_from(&self, old: Option<&Program>) -> Result<Change, String> {
        let same = old.filter(|old| {
            old.size == self.size
                && old.stages.len() == self.stages.len()
                && !old.stages.iter().zip(&self.stages).any(|(a, b)| needs_rebuild(a, b))
                && match (&old.impulse, &self.impulse) {
                    (Some(a), Some(b)) => a.samples.is(&b.samples),
                    (a, b) => a.is_none() && b.is_none(),
                }
                && old.compiled.ops.len() == self.compiled.ops.len()
                && old.compiled.ops.iter().zip(&self.compiled.ops).all(|(a, b)| a[0] == b[0] && a[3] == b[3])
        });
        let Some(old) = same else { return self.engine().map(Change::Engine) };
        let part = |c: &Compiled, op: &[u32; 4]| c.params[op[2] as usize..(op[2] + op[3]) as usize].to_vec();
        let patches: Vec<Patch> = old
            .compiled
            .ops
            .iter()
            .zip(&self.compiled.ops)
            .enumerate()
            .filter_map(|(op, (a, b))| {
                let (was, values) = (part(&old.compiled, a), part(&self.compiled, b));
                // By bits: a dry signal that is off is NaN.
                let differs = was.iter().zip(&values).any(|(x, y)| x.to_bits() != y.to_bits());
                differs.then_some(Patch { op, values })
            })
            .collect();
        Ok(if patches.is_empty() { Change::None } else { Change::Patches(patches) })
    }

    /// The same sound from one convolution: all of the effects are linear, and what they do together fits into the
    /// room's own work. `None`: they ring too long for that, or calls are not in step. Below -100 dB from `self`.
    /// Takes 30 to 70 ms on an efficiency core, for the service's thread.
    pub fn folded(&self) -> Result<Option<Program>, String> {
        let (rate, step) = self.size;
        if !step.is_power_of_two() || step > MAX_FRAMES || self.stages.iter().any(|s| s["type"] == "Limiter") {
            return Ok(None);
        }
        // What each side gives on both, as long as anything can still be heard of it: the room, and two seconds for filters that ring.
        let most = (self.room() + 2 * rate as usize).next_multiple_of(step);
        let mut paths: Vec<Vec<f32>> = Vec::with_capacity(4);
        let mut work = Box::new([0.0; MAX_CHANNELS * MAX_FRAMES]);
        for side in 0..2 {
            // A new one each time: nothing is left of the other side.
            let mut engine = self.engine()?;
            let mut out = [Vec::with_capacity(most), Vec::with_capacity(most)];
            for at in 0..most / step {
                work.fill(0.0);
                if at == 0 {
                    work[side * MAX_FRAMES] = 1.0;
                }
                engine.process(&mut work, step);
                out.iter_mut().enumerate().for_each(|(c, o)| o.extend_from_slice(&work[c * MAX_FRAMES..][..step]));
            }
            paths.extend(out);
        }
        // The energy of what is left out, against all of it: -115 dB.
        let energy = |p: &[f32]| p.iter().map(|&x| x as f64 * x as f64).sum::<f64>();
        let all: f64 = paths.iter().map(|p| energy(p)).sum();
        let frames = paths.iter().map(|p| {
            let mut left = 0.0;
            p.iter().rposition(|&x| {
                left += x as f64 * x as f64;
                left > all * 10f64.powf(-11.5)
            }).map_or(1, |i| i + 1)
        }).max().unwrap_or(1).max(1);
        if frames > most * 9 / 10 {
            return Ok(None);
        }
        let both_ways = paths[1].iter().chain(&paths[2]).any(|&x| x != 0.0);
        paths.iter_mut().for_each(|p| p.truncate(frames));
        let (mode, samples) = if both_ways {
            ("trueStereo", paths.concat())
        } else if paths[0] == paths[3] {
            ("mono", paths[0].clone())
        } else {
            ("independent", [&paths[0][..], &paths[3]].concat())
        };
        Ok(Some(Program { fixed: true, ..Program::new(chain::folded(mode, step as i64), Some(Impulse { samples: Samples::aside(samples), frames }), rate, step)? }))
    }

    /// Processor time for a tenth of a second of sound, the best of some tries.
    pub fn cost(&self) -> Result<f64, String> {
        extern "C" {
            fn clock_gettime_nsec_np(clock: u32) -> u64;
        }
        /// `CLOCK_THREAD_CPUTIME_ID`
        const OF_THREAD: u32 = 16;
        let step = self.size.1.clamp(1, MAX_FRAMES);
        let mut engine = self.engine()?;
        let mut seed = Box::new([0.0; MAX_CHANNELS * MAX_FRAMES]);
        seed.iter_mut().enumerate().for_each(|(i, x)| *x = if i % 7 < 3 { 0.1 } else { -0.05 });
        let mut work = Box::new([0.0; MAX_CHANNELS * MAX_FRAMES]);
        // One warmup pass so caches/branch predictors settle before timing 3 x 50 ms windows (4x smaller spike).
        work.copy_from_slice(&*seed);
        engine.process(&mut work, step);
        let blocks = (self.size.0 as usize / 20).div_ceil(step).max(1);
        Ok((0..3).map(|_| {
            // SAFETY: a clock of the system.
            let begun = unsafe { clock_gettime_nsec_np(OF_THREAD) };
            for _ in 0..blocks {
                // Silence would cost nothing; copy from pre-filled buffer so filling is not timed.
                work.copy_from_slice(&*seed);
                engine.process(&mut work, step);
            }
            unsafe { clock_gettime_nsec_np(OF_THREAD) - begun }
        }).min().unwrap_or(0) as f64 * 1e-9)
    }

    pub fn stages(&self) -> &[Value] {
        &self.stages
    }

    /// Frames of the room as it is played.
    pub fn room(&self) -> usize {
        self.impulse.as_ref().map_or(0, |i| i.frames)
    }
}

/// The last prepared impulse response: it takes some milliseconds, and an edit of the EQ must
/// find the same one.
pub struct Memo {
    brir: Arc<Brir>,
    key: (Reading, chain::Shape, f64),
    impulse: Impulse,
}

impl Memo {
    fn impulse(memo: &mut Option<Memo>, brir: &Arc<Brir>, s: &Settings, rate: f64) -> Result<Impulse, String> {
        let shape = chain::ir_stage(&s.preset).map_or_else(Default::default, |i| i.shape);
        let key = (s.reading, shape, rate);
        if let Some(m) = memo.as_ref().filter(|m| m.key == key && Arc::ptr_eq(&m.brir, brir)) {
            return Ok(m.impulse.clone());
        }
        let impulse = brir.impulse(s.reading, shape, rate)?;
        *memo = Some(Memo { brir: brir.clone(), key, impulse: impulse.clone() });
        Ok(impulse)
    }
}
