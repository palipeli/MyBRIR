//! The part on the audio thread: the engines, and changing them while they play. It neither
//! allocates nor frees nor waits. Engines come and go through queues; the control side makes
//! and drops them.

use std::sync::{atomic::{AtomicUsize, Ordering::Relaxed}, Arc};

use briq::{Engine, MAX_CHANNELS, MAX_FRAMES};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::{scope::Scope, sound::{Change, Memo, Patch, Program, Settings}};

/// Seconds of a crossfade between engines, as in the web app, and of a change of the gain.
const FADE: f64 = 0.025;
/// The most parameters of an op: a 15-band EQ's.
const VALUES: usize = 76;
const QUEUE: usize = 64;

type Buffer = [f32; MAX_CHANNELS * MAX_FRAMES];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    Effects,
    Output,
}

fn step_of(block: usize) -> usize {
    if block.is_power_of_two() && block <= MAX_FRAMES { block } else { 0 }
}

enum Command {
    /// It hears this many frames before anybody hears it.
    Engine(Place, Option<Box<Engine>>, usize, usize),
    /// It takes over at once, and what plays now rings out for this many frames.
    Instead(Place, Option<Box<Engine>>, usize, usize),
    Patch(Place, usize, usize, [f64; VALUES]),
    Gain(f32),
}

/// The gain between effects and limiter, on its way from one value to the next.
struct Gain {
    now: f32,
    to: f32,
    step: f32,
}

impl Gain {
    fn apply(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.now == self.to {
            let g = self.now;
            if g != 1.0 {
                #[cfg(target_arch = "aarch64")]
                {
                    use simd::*;
                    let gv = f32x4_splat(g);
                    for buf in [left, right] {
                        let ptr = buf.as_mut_ptr();
                        let n = buf.len();
                        let mut i = 0;
                        while i + 4 <= n {
                            // SAFETY: `i + 4 <= n` covers 4 contiguous floats in `buf`.
                            unsafe { v128_store(ptr.add(i).cast(), f32x4_mul(v128_load(ptr.add(i).cast()), gv)) };
                            i += 4;
                        }
                        while i < n {
                            buf[i] *= g;
                            i += 1;
                        }
                    }
                }
                #[cfg(not(target_arch = "aarch64"))]
                left.iter_mut().chain(right).for_each(|x| *x *= g);
            }
            return;
        }
        for (l, r) in left.iter_mut().zip(right) {
            let left_over = self.to - self.now;
            self.now = if left_over.abs() <= self.step.abs() { self.to } else { self.now + self.step };
            *l *= self.now;
            *r *= self.now;
        }
    }
}

/// An engine and the one that takes over from it. No engine: the sound passes.
#[derive(Default)]
struct Slot {
    now: Option<Box<Engine>>,
    now_step: usize,
    next: Option<Option<Box<Engine>>>,
    next_step: usize,
    warm: usize,
    faded: usize,
    ringing: Option<Ringing>,
}

/// An engine that gets no more sound: its input goes over to the next one, its output stays. Both are linear, so together they
/// are what either alone would be, also for two with the same effects; and nobody waits until the new one has heard enough.
struct Ringing {
    engine: Box<Engine>,
    step: usize,
    /// Of the input.
    faded: usize,
    left: usize,
}

impl Ringing {
    /// Adds what is still to be heard of it. `side`: what it gets.
    fn ring(&mut self, work: &mut Buffer, side: &mut Buffer, n: usize) {
        if self.left == 0 {
            return;
        }
        self.engine.process(side, n);
        for c in 0..MAX_CHANNELS {
            work[c * MAX_FRAMES..][..n].iter_mut().zip(&side[c * MAX_FRAMES..][..n]).for_each(|(a, b)| *a += b);
        }
        self.left = self.left.saturating_sub(n);
    }
}

/// Runs the engines. Belongs to the audio thread.
pub struct Mixer {
    slots: [Slot; 2],
    gain: Gain,
    scope: Option<Arc<Scope>>,
    commands: Consumer<Command>,
    retired: Producer<Box<Engine>>,
    /// Waits for room in `retired`.
    leaving: Option<Box<Engine>>,
    fade: usize,
    work: Box<Buffer>,
    side: Box<Buffer>,
    /// Last output stereo sample (for smooth ramp-out on unexpected `misfit` block sizes).
    last_out: [f32; 2],
    /// Required `InStep` block divisor across all live engines in the Effects slot (0 = any length).
    /// Since all valid steps are powers of two, `max` is their exact LCM.
    active_step: Arc<AtomicUsize>,
    /// The length of a call that broke the step.
    misfit: Arc<AtomicUsize>,
    /// What comes in is a player's pause.
    pub(crate) paused: bool,
    unheard: bool,
}

impl Mixer {
    /// Lets the meters see what goes in and out, at `rate`.
    pub fn seen_by(mut self, scope: Arc<Scope>, rate: f64) -> Mixer {
        scope.set_rate(rate);
        self.scope = Some(scope);
        self
    }

    /// For the meters alone: what comes out is silence.
    pub fn unheard(mut self, unheard: bool) -> Mixer {
        self.unheard = unheard;
        self
    }

    fn required_step(&self) -> usize {
        let fx = &self.slots[Place::Effects as usize];
        let now = if fx.now.is_some() { fx.now_step } else { 0 };
        let next = if fx.next.as_ref().is_some_and(Option::is_some) { fx.next_step } else { 0 };
        let ring = fx.ringing.as_ref().map_or(0, |r| r.step);
        now.max(next).max(ring)
    }

    fn sync_active_step(&self) {
        let req = self.required_step();
        if self.active_step.load(Relaxed) != req {
            self.active_step.store(req, Relaxed);
        }
    }

    fn take_commands(&mut self) {
        while self.slots.iter().all(|s| s.next.is_none()) && self.leaving.is_none() {
            // One rings out at a time, and has to have given its input away before another change of engines.
            let waits = match self.commands.peek() {
                Ok(Command::Instead(place, ..)) => self.slots[*place as usize].ringing.is_some(),
                Ok(Command::Engine(place, ..)) => self.slots[*place as usize].ringing.as_ref().is_some_and(|r| r.faded < self.fade),
                _ => false,
            };
            if waits {
                return;
            }
            let Ok(command) = self.commands.pop() else { return };
            match command {
                Command::Instead(place, engine, frames, step) => {
                    let slot = &mut self.slots[place as usize];
                    let old_step = std::mem::replace(&mut slot.now_step, if engine.is_some() { step } else { 0 });
                    slot.ringing = std::mem::replace(&mut slot.now, engine).map(|engine| Ringing { engine, step: old_step, faded: 0, left: frames });
                    self.sync_active_step();
                }
                Command::Engine(place, engine, warm, step) => {
                    let slot = &mut self.slots[place as usize];
                    slot.next_step = if engine.is_some() { step } else { 0 };
                    (slot.next, slot.warm, slot.faded) = (Some(engine), warm, 0);
                    self.sync_active_step();
                }
                Command::Gain(to) => {
                    self.gain.to = to;
                    self.gain.step = (to - self.gain.now) / self.fade as f32;
                }
                Command::Patch(place, op, count, values) => {
                    if let Some(engine) = &mut self.slots[place as usize].now {
                        engine.patch(op, 0, &values[..count]);
                    }
                }
            }
        }
    }

    /// Fused zero-copy fast path for interleaved stereo callbacks (`channels == 2`, `frames <= MAX_FRAMES`).
    /// Deinterleaves directly into `self.work` while computing peak input amplitude in the same SIMD pass,
    /// processes in place, and returns output slices without extra copy passes.
    pub fn process_interleaved_stereo(&mut self, input: &[f32], frames: usize) -> Option<(f32, &[f32], &[f32])> {
        if frames > MAX_FRAMES || input.len() != 2 * frames {
            return None;
        }
        if let Some(engine) = self.leaving.take() {
            self.leaving = self.retired.push(engine).err().map(|rtrb::PushError::Full(e)| e);
        }
        self.take_commands();
        let req = self.required_step();
        if req != 0 && (frames == 0 || frames % req != 0) {
            self.misfit.store(frames, Relaxed);
            let (l, r) = self.work.split_at_mut(MAX_FRAMES);
            fade_out_misfit(self.last_out, &mut l[..frames], &mut r[..frames]);
            self.last_out = [0.0; 2];
            return Some((0.0, &self.work[..frames], &self.work[MAX_FRAMES..][..frames]));
        }
        let peak = {
            use simd::*;
            let src = input.as_ptr();
            let lp = self.work.as_mut_ptr();
            let rp = unsafe { self.work.as_mut_ptr().add(MAX_FRAMES) };
            let mut max_v = f32x4_splat(0.0);
            let mut i = 0;
            while i + 4 <= frames {
                // SAFETY: `i + 4 <= frames <= MAX_FRAMES` and `input.len() == 2 * frames`.
                unsafe {
                    let a = v128_load(src.add(2 * i).cast());
                    let b = v128_load(src.add(2 * i + 4).cast());
                    max_v = f32x4_pmax(max_v, f32x4_pmax(f32x4_abs(a), f32x4_abs(b)));
                    v128_store(lp.add(i).cast(), i32x4_shuffle::<0, 2, 4, 6>(a, b));
                    v128_store(rp.add(i).cast(), i32x4_shuffle::<1, 3, 5, 7>(a, b));
                }
                i += 4;
            }
            let s = f32x4_pmax(max_v, i32x4_shuffle::<2, 3, 0, 1>(max_v, max_v));
            let s = f32x4_pmax(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
            let mut p = f32x4_extract_lane::<0>(s);
            while i < frames {
                let l = input[2 * i];
                let r = input[2 * i + 1];
                p = p.max(l.abs()).max(r.abs());
                self.work[i] = l;
                self.work[MAX_FRAMES + i] = r;
                i += 1;
            }
            p
        };
        if let Some(s) = &self.scope {
            s.goes_in(&self.work[..frames], &self.work[MAX_FRAMES..][..frames], self.paused);
        }
        self.process_work(frames);
        if let Some(s) = &self.scope {
            s.goes_out(&self.work[..frames], &self.work[MAX_FRAMES..][..frames]);
        }
        if self.unheard {
            self.work[..frames].fill(0.0);
            self.work[MAX_FRAMES..][..frames].fill(0.0);
        }
        if frames > 0 {
            self.last_out = [self.work[frames - 1], self.work[MAX_FRAMES + frames - 1]];
        }
        Some((peak, &self.work[..frames], &self.work[MAX_FRAMES..][..frames]))
    }

    fn process_work(&mut self, n: usize) {
        if self.gain.now == 1.0
            && self.gain.to == 1.0
            && self.slots.iter().all(|s| s.now.is_none() && s.next.is_none() && s.ringing.is_none())
        {
            return;
        }
        for (place, slot) in self.slots.iter_mut().enumerate() {
            if place == Place::Output as usize {
                let (a, b) = self.work.split_at_mut(MAX_FRAMES);
                self.gain.apply(&mut a[..n], &mut b[..n]);
            }
            let Some(next) = &mut slot.next else {
                if let Some(r) = &mut slot.ringing {
                    // What it no longer gets, the other one does.
                    let step = 1.0 / self.fade as f32;
                    for c in 0..MAX_CHANNELS {
                        let (a, b) = (&mut self.work[c * MAX_FRAMES..][..n], &mut self.side[c * MAX_FRAMES..][..n]);
                        if r.faded >= self.fade {
                            b.fill(0.0);
                            continue;
                        }
                        for (i, (a, b)) in a.iter_mut().zip(b).enumerate() {
                            let k = ((r.faded + i) as f32 * step).min(1.0);
                            *b = *a * (1.0 - k);
                            *a *= k;
                        }
                    }
                    r.faded += n;
                }
                if let Some(engine) = &mut slot.now {
                    engine.process(&mut self.work, n);
                }
                if let Some(r) = &mut slot.ringing {
                    r.ring(&mut self.work, &mut self.side, n);
                }
                if slot.ringing.as_ref().is_some_and(|r| r.left == 0) && self.leaving.is_none() {
                    self.leaving = slot.ringing.take().map(|r| r.engine);
                }
                continue;
            };
            for c in 0..MAX_CHANNELS {
                self.side[c * MAX_FRAMES..][..n].copy_from_slice(&self.work[c * MAX_FRAMES..][..n]);
            }
            if let Some(engine) = &mut slot.now {
                engine.process(&mut self.work, n);
            }
            if let Some(engine) = next {
                engine.process(&mut self.side, n);
            }
            if slot.warm > 0 {
                slot.warm = slot.warm.saturating_sub(n);
                if let Some(r) = &mut slot.ringing {
                    self.side.fill(0.0);
                    r.ring(&mut self.work, &mut self.side, n);
                }
                continue;
            }
            let step = 1.0 / self.fade as f32;
            for c in 0..MAX_CHANNELS {
                let (a, b) = (&mut self.work[c * MAX_FRAMES..][..n], &self.side[c * MAX_FRAMES..][..n]);
                for (i, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let k = ((slot.faded + i) as f32 * step).min(1.0);
                    *a += (b - *a) * k;
                }
            }
            slot.faded += n;
            if let Some(r) = &mut slot.ringing {
                self.side.fill(0.0);
                r.ring(&mut self.work, &mut self.side, n);
            }
            // Only one slot fades at a time; but one may have rung out just now.
            if slot.faded >= self.fade && self.leaving.is_none() {
                slot.now_step = slot.next_step;
                slot.next_step = 0;
                self.leaving = std::mem::replace(&mut slot.now, slot.next.take().flatten());
            }
        }
        self.sync_active_step();
    }

    /// Filters `left` and `right`, any length, in place.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        // Another block incompatible with the active step: fade to silence until the desk's side handles it.
        let req = self.required_step();
        if req != 0 && (left.is_empty() || left.len() % req != 0) {
            self.misfit.store(left.len(), Relaxed);
            fade_out_misfit(self.last_out, left, right);
            self.last_out = [0.0; 2];
            return;
        }
        if let Some(s) = &self.scope {
            s.goes_in(left, right, self.paused);
        }
        for (l, r) in left.chunks_mut(MAX_FRAMES).zip(right.chunks_mut(MAX_FRAMES)) {
            if let Some(engine) = self.leaving.take() {
                self.leaving = self.retired.push(engine).err().map(|rtrb::PushError::Full(e)| e);
            }
            self.take_commands();
            let n = l.len();
            let req = self.required_step();
            if req != 0 && n % req != 0 {
                self.misfit.store(n, Relaxed);
                fade_out_misfit(self.last_out, l, r);
                self.last_out = [0.0; 2];
                continue;
            }
            self.work[..n].copy_from_slice(l);
            self.work[MAX_FRAMES..][..n].copy_from_slice(r);
            self.process_work(n);
            l.copy_from_slice(&self.work[..n]);
            r.copy_from_slice(&self.work[MAX_FRAMES..][..n]);
            if n > 0 {
                self.last_out = [l[n - 1], r[n - 1]];
            }
        }
        if let Some(s) = &self.scope {
            s.goes_out(left, right);
        }
        if self.unheard {
            left.fill(0.0);
            right.fill(0.0);
        }
    }
}

/// The other side: turns settings into commands. Belongs to any one thread.
pub struct Desk {
    commands: Producer<Command>,
    retired: Consumer<Box<Engine>>,
    size: (f64, usize),
    effects: Option<Program>,
    output: Option<Program>,
    level: f32,
    memo: Option<Memo>,
    active_step: Arc<AtomicUsize>,
    misfit: Arc<AtomicUsize>,
    /// The effects play as one convolution of this many frames; 0: it is not worth it for them.
    folded: Option<usize>,
}

/// A mixer that plays `settings` from its first frame on, for callbacks of `block` frames, or of
/// any length (0), which delays the room by the preset's latency.
pub fn mixer(settings: &Settings, rate: f64, block: usize, memo: Option<Memo>) -> Result<(Mixer, Desk), String> {
    let mut memo = memo;
    let effects = Program::effects(settings, rate, block, &mut memo)?;
    let output = Program::output(settings, rate, block)?;
    let fx_step = if effects.is_some() { step_of(block) } else { 0 };
    let slot = |now, now_step| Slot { now, now_step, ..Default::default() };
    let slots = [
        slot(effects.as_ref().map(Program::engine).transpose()?, fx_step),
        slot(output.as_ref().map(Program::engine).transpose()?, 0),
    ];
    let ((commands, orders), (retired, back)) = (RingBuffer::new(QUEUE), RingBuffer::new(8));
    let empty = || Box::new([0.0; MAX_CHANNELS * MAX_FRAMES]);
    let fade = (FADE * rate) as usize;
    let level = settings.level();
    let gain = Gain { now: level, to: level, step: 0.0 };
    let misfit = Arc::<AtomicUsize>::default();
    let active_step = Arc::new(AtomicUsize::new(fx_step));
    Ok((
        Mixer { slots, gain, scope: None, commands: orders, retired, leaving: None, fade, work: empty(), side: empty(), last_out: [0.0; 2], active_step: active_step.clone(), misfit: misfit.clone(), paused: false, unheard: false },
        Desk { commands, retired: back, size: (rate, block), effects, output, level, memo, active_step, misfit, folded: None },
    ))
}

impl Desk {
    /// Frees engines that are no longer heard.
    pub fn tidy(&mut self) {
        while self.retired.pop().is_ok() {}
    }

    /// Brings what plays up to date. On an error the old chain goes on. `false`: the mixer has not
    /// taken the last changes yet, try again.
    pub fn apply(&mut self, settings: &Settings) -> Result<bool, String> {
        self.tidy();
        let (rate, block) = self.size;
        let effects = Program::effects(settings, rate, block, &mut self.memo)?;
        let output = Program::output(settings, rate, block)?;
        let level = settings.level();
        let mut all = steps(Place::Effects, effects.as_ref(), self.effects.as_ref(), step_of(block))?;
        let changed = !all.is_empty();
        if changed && self.folded.is_some_and(|n| n > 0) {
            // What plays is not the old chain but its fold, and nothing in that can be turned. The change is heard at once all the same.
            let rings = self.folded.unwrap_or(0) + (FADE * rate) as usize;
            let fx = effects.as_ref().map(Program::engine).transpose()?;
            all = vec![Command::Instead(Place::Effects, fx, rings, step_of(block))];
        }
        if level != self.level {
            all.push(Command::Gain(level));
        }
        all.extend(steps(Place::Output, output.as_ref(), self.output.as_ref(), 0)?);
        if self.commands.slots() < all.len() {
            return Ok(false);
        }
        for command in all {
            let _ = self.commands.push(command);
        }
        (self.effects, self.output, self.level) = (effects, output, level);
        if changed {
            self.folded = None;
        }
        Ok(true)
    }

    /// Whether `rest` would change anything.
    pub fn restless(&self) -> bool {
        self.effects.is_some() && self.folded.is_none()
    }

    /// The same effects as one convolution, which costs about half, until the next change of them. It is not heard, for the fold has
    /// heard what came before when it takes over. `false`: the mixer has not taken the last changes yet.
    pub fn rest(&mut self) -> Result<bool, String> {
        self.tidy();
        let Some(effects) = self.effects.as_ref().filter(|_| self.restless()) else { return Ok(true) };
        if self.commands.slots() < QUEUE {
            return Ok(false);
        }
        // It has to be worth the change.
        let next = match effects.folded()?.map(|f| Ok::<_, String>((f.cost()?, effects.cost()?, f))).transpose()? {
            Some((after, before, f)) if after < 0.85 * before => Some((f.engine()?, f.room())),
            _ => None,
        };
        self.folded = Some(next.as_ref().map_or(0, |n| n.1));
        if let Some((engine, frames)) = next {
            let _ = self.commands.push(Command::Engine(Place::Effects, Some(engine), frames, step_of(self.size.1)));
        }
        Ok(true)
    }

    pub fn block(&self) -> usize {
        self.size.1
    }

    /// True when every live engine in the Effects slot can safely process callbacks of `block` frames.
    pub fn ready_for_block(&self, block: usize) -> bool {
        let active = self.active_step.load(Relaxed);
        active == 0 || (block > 0 && block % active == 0)
    }

    /// Crossfades the Effects engine in place to `block` frames per callback without closing the route
    /// or touching the Output/Limiter slot (preserving limiter envelope and tap mute state).
    pub fn reblock(&mut self, settings: &Settings, block: usize) -> Result<bool, String> {
        self.tidy();
        if self.size.1 == block {
            return Ok(true);
        }
        if self.commands.slots() < 1 {
            return Ok(false);
        }
        let rate = self.size.0;
        let effects = Program::effects(settings, rate, block, &mut self.memo)?;
        let output = Program::output(settings, rate, block)?;
        let was_folded = self.folded.is_some_and(|n| n > 0);
        let old_tail = self.folded.unwrap_or(0).max(self.effects.as_ref().map_or(0, Program::room));
        let old_block = self.size.1;
        let (engine, folded) = if was_folded {
            if let Some(ref eff) = effects {
                if block >= old_block {
                    // Growing a folded engine always reduces per-frame work; skip the ~300 ms cost benchmark.
                    match eff.folded()? {
                        Some(f) => (Some(f.engine()?), Some(f.room())),
                        None => (Some(eff.engine()?), None),
                    }
                } else {
                    match eff.folded()?.map(|f| Ok::<_, String>((f.cost()?, eff.cost()?, f))).transpose()? {
                        Some((after, before, f)) if after < 0.85 * before => (Some(f.engine()?), Some(f.room())),
                        _ => (Some(eff.engine()?), None),
                    }
                }
            } else {
                (None, None)
            }
        } else {
            (effects.as_ref().map(Program::engine).transpose()?, None)
        };
        let fade = (FADE * rate) as usize;
        let rings = if self.effects.is_some() { old_tail.max(2048) + fade } else { 0 };
        let step = if engine.is_some() { step_of(block) } else { 0 };
        let _ = self.commands.push(Command::Instead(Place::Effects, engine, rings, step));
        self.size.1 = block;
        self.effects = effects;
        self.output = output;
        self.folded = folded;
        Ok(true)
    }

    /// The length of calls, if it is not the announced one: a new mixer is needed.
    pub fn misfit(&self) -> Option<usize> {
        Some(self.misfit.load(Relaxed)).filter(|&n| n != 0)
    }

    /// The effects play as one convolution of this many frames.
    pub fn folded(&self) -> Option<usize> {
        self.folded.filter(|&n| n > 0)
    }

    /// What plays: the number of effects, and the frames of the room.
    pub fn plays(&self) -> (usize, usize) {
        self.effects.as_ref().map_or((0, 0), |p| (p.stages().len(), p.room()))
    }

    /// The prepared room, for the next mixer.
    pub fn into_memo(self) -> Option<Memo> {
        self.memo
    }
}

/// From one program of a place to the next. Without one the sound passes.
fn steps(place: Place, new: Option<&Program>, old: Option<&Program>, step: usize) -> Result<Vec<Command>, String> {
    let Some(new) = new else {
        return Ok(old.map(|_| Command::Engine(place, None, 0, 0)).into_iter().collect());
    };
    Ok(match new.change_from(old)? {
        Change::None => vec![],
        Change::Engine(engine) => vec![Command::Engine(place, Some(engine), 0, step)],
        Change::Patches(all) => all.iter().map(|p| patch(place, p)).collect(),
    })
}

/// Smoothly fades out from `last_out` over up to 64 frames when an unexpected `misfit` block occurs.
fn fade_out_misfit(last_out: [f32; 2], left: &mut [f32], right: &mut [f32]) {
    let n = left.len().min(right.len());
    let fade = n.min(64);
    if (last_out[0] != 0.0 || last_out[1] != 0.0) && fade > 0 {
        for f in 0..fade {
            let g = 0.5 + 0.5 * (std::f32::consts::PI * (f as f32 + 0.5) / fade as f32).cos();
            left[f] = last_out[0] * g;
            right[f] = last_out[1] * g;
        }
        left[fade..n].fill(0.0);
        right[fade..n].fill(0.0);
    } else {
        left[..n].fill(0.0);
        right[..n].fill(0.0);
    }
}

fn patch(place: Place, p: &Patch) -> Command {
    let mut values = [0.0; VALUES];
    values[..p.values.len()].copy_from_slice(&p.values);
    Command::Patch(place, p.op, p.values.len(), values)
}

/// A whole track through the effects, in step with it and without volume or limiter.
pub fn render(settings: &Settings, rate: f64, left: &[f32], right: &[f32]) -> Result<[Vec<f32>; 2], String> {
    let Some(effects) = Program::effects(settings, rate, 0, &mut None)? else { return Ok([left.to_vec(), right.to_vec()]) };
    let mut engine = effects.engine()?;
    let (late, all) = (engine.latency(), left.len());
    let mut out = [Vec::with_capacity(all + MAX_FRAMES), Vec::with_capacity(all + MAX_FRAMES)];
    let mut work: Box<Buffer> = Box::new([0.0; MAX_CHANNELS * MAX_FRAMES]);
    let mut at = 0;
    while out[0].len() < all + late {
        for (c, from) in [left, right].into_iter().enumerate() {
            let to = &mut work[c * MAX_FRAMES..][..MAX_FRAMES];
            let part = from.get(at..(at + MAX_FRAMES).min(all)).unwrap_or(&[]);
            to[..part.len()].copy_from_slice(part);
            to[part.len()..].fill(0.0);
        }
        engine.process(&mut work, MAX_FRAMES);
        for (c, o) in out.iter_mut().enumerate() {
            o.extend_from_slice(&work[c * MAX_FRAMES..][..MAX_FRAMES]);
        }
        at += MAX_FRAMES;
    }
    for o in &mut out {
        o.drain(..late);
        o.truncate(all);
    }
    Ok(out)
}
