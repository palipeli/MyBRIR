//! What is to be heard, and the engines that play it.

use std::sync::Arc;

use crate::chain::{self, needs_rebuild, Options};
use briq::{compiler::{compile_program, Compiled}, Engine};
use serde_json::{json, Value};

use crate::brir::{Brir, Impulse, Reading, Window};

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
    pub limiter: bool,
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
            limiter: true,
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
        let (channels, frames) = impulse.as_ref().map_or((0, 0), |i| (4, i.frames as i32));
        let compiled = compile_program(doc.as_bytes(), rate, channels, frames, -1).ok_or("The chain has an effect that cannot be played.")?;
        Ok(Program { stages, compiled, size: (rate, block), impulse })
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

    /// The limiter, after effects and gain. `None`: it is off.
    pub fn output(s: &Settings, rate: f64, block: usize) -> Result<Option<Program>, String> {
        if !s.limiter {
            return Ok(None);
        }
        // The web app's (`limiter` in ui-core `src/app/briq.rs`).
        let stage = json!({ "id": "limiter", "type": "Limiter", "channel": "all", "parameters": { "threshold": -0.5, "ratio": 20, "attack": 0.001, "release": 0.06 } });
        Program::new(vec![stage], None, rate, block).map(Some)
    }

    pub fn engine(&self) -> Result<Box<Engine>, String> {
        let samples = self.impulse.as_ref().map_or(&[][..], |i| &i.samples);
        Engine::new(&self.compiled.bytes, samples, self.size.1).map(Box::new).ok_or_else(|| "The core refused the chain.".into())
    }

    /// From what plays now (`None`: nothing) to `self`.
    pub fn change_from(&self, old: Option<&Program>) -> Result<Change, String> {
        let same = old.filter(|old| {
            old.size == self.size
                && old.stages.len() == self.stages.len()
                && !old.stages.iter().zip(&self.stages).any(|(a, b)| needs_rebuild(a, b))
                && match (&old.impulse, &self.impulse) {
                    (Some(a), Some(b)) => Arc::ptr_eq(&a.samples, &b.samples),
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
