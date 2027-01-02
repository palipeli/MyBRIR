//! When the system's sound goes through the chain, and through which device. All decisions are
//! here, apart from Core Audio (`System`), so that they can be tested without any sound.
//!
//! Rules that phases 0 and 1 taught:
//! - No audio device is touched before macOS has given the permission: while its question is
//!   open, or if the app dies meanwhile, nobody can start the device any more.
//! - While nothing plays nothing is open, so the device can sleep.
//! - Whatever goes wrong ends with the others being heard: closing the route unmutes them.

use std::sync::Arc;

use crate::{mixer::{mixer, Desk, Mixer}, scope::Scope, sound::{Memo, Settings}};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Permission {
    Unknown,
    /// macOS shows its question.
    Asked,
    Granted,
    Denied,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Output {
    pub id: u32,
    pub uid: String,
    pub name: String,
    pub rate: f64,
}

/// An app that uses sound.
#[derive(Clone, PartialEq, Debug)]
pub struct App {
    /// Its bundle ID.
    pub id: String,
    pub name: String,
    pub plays: bool,
}

/// Which apps are captured, by their bundle IDs.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Apps {
    #[default]
    All,
    Only(Vec<String>),
    Except(Vec<String>),
}

impl Apps {
    pub fn takes(&self, id: &str) -> bool {
        match self {
            Apps::All => true,
            Apps::Only(list) => list.iter().any(|x| x == id),
            Apps::Except(list) => !list.iter().any(|x| x == id),
        }
    }
}

/// How the sound of other apps is captured, and where it goes.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Capture {
    pub apps: Apps,
    /// For meters and recordings alone: the apps are heard as ever, and nothing of ours. Else they are silent, and heard through the
    /// effects.
    pub listen: bool,
    /// UID and name of the output to play to; `None`: the one that is chosen in macOS.
    pub output: Option<(String, String)>,
}

/// For whoever chooses: what there is.
#[derive(Clone, PartialEq, Debug)]
pub struct Around {
    pub permission: Permission,
    pub apps: Vec<App>,
    pub outputs: Vec<Output>,
    /// The UID of the one that is chosen in macOS.
    pub standard: Option<String>,
}

/// What an open route reports.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Pulse {
    /// Callbacks so far.
    pub calls: u64,
    /// Highest input sample since the last report.
    pub peak: f32,
    /// Milliseconds from an app's sound to us, and from us to the ear, as far as Core Audio tells.
    pub delay: [f32; 2],
    /// Seconds that the callbacks took, and seconds of sound that they handled, so far.
    pub busy: f64,
    pub sound: f64,
    /// Calls so far that came too late or had no sound to take.
    pub gaps: u64,
    /// Split-queue underruns (output starved) and overruns (tap dropped a buffer).
    pub underruns: u64,
    pub overruns: u64,
    /// Current adaptive split-queue reserve, in frames.
    pub reserve: usize,
}

/// About the open route, for whoever wants details.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Facts {
    /// Frames of a callback.
    pub block: usize,
    pub effects: usize,
    /// Frames of the room, at the output's rate.
    pub room: usize,
    /// As in `Pulse`, when the route had settled.
    pub delay: [f32; 2],
}

#[derive(Clone, PartialEq, Debug)]
pub struct Report {
    pub status: Status,
    /// While a route is open.
    pub facts: Option<Facts>,
    /// While somebody looks (`Event::Look`).
    pub around: Option<Arc<Around>>,
}

/// Core Audio, or a stand-in.
pub trait System {
    /// Closes when it is dropped.
    type Route;
    fn permission(&mut self) -> Permission;
    /// Shows macOS's question and returns at once.
    fn ask(&mut self);
    /// The device to play to: the one that is wished for, by UID and name, or the one the system plays to, unless it is one of ours or
    /// there is none.
    fn output(&mut self, wished: Option<&(String, String)>) -> Result<Output, String>;
    /// One of these apps has a sound output open.
    fn others_play(&mut self, apps: &Apps) -> bool;
    /// Taps the others and plays to `output`. `make` gets the rate and the frames of a call.
    fn open(&mut self, capture: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Self::Route, String>;
    /// Resizes an open route's buffer frame size in place without closing or unmuting it.
    fn resize(&mut self, _route: &mut Self::Route, _block: usize) -> Result<usize, String> {
        Err("in-place buffer resize is not supported".into())
    }
    /// A process that the route would have to name has come since it was opened, and plays.
    fn outdated(&mut self, _route: &Self::Route, _apps: &Apps) -> bool {
        false
    }
    /// For the lists to choose from. Opens nothing.
    fn apps(&mut self) -> Vec<App> {
        Vec::new()
    }
    /// All there are, and the UID of the one that is chosen in macOS.
    fn outputs(&mut self) -> (Vec<Output>, Option<String>) {
        (Vec::new(), None)
    }
    fn pulse(&mut self, route: &mut Self::Route) -> Pulse;
    /// Tells the guard which device to restart if we die, or that there is none. On an error nothing may be opened.
    fn guard(&mut self, uid: Option<&str>) -> Result<(), String>;
    /// Something changed: listen to what there is now.
    fn refresh(&mut self) {}
}

#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    Settings(Box<Settings>),
    /// The user's switch.
    Enable(bool),
    /// Frames of a callback.
    Block(usize),
    /// Which apps, and to which output.
    Capture(Box<Capture>),
    /// Somebody looks at what there is to choose from, or no longer.
    Look(bool),
    /// The default output, a device list, a sample rate or the permission may have changed.
    Devices,
    /// Another process began or ended.
    Playing,
    /// Core Audio restarted, or the Mac woke up: nothing that was open is to be trusted.
    Restarted,
    Sleep,
    /// Time has passed.
    Tick,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Off,
    /// The first thing to do: the user has to allow it.
    NeedsPermission,
    Asked,
    Denied,
    /// Nothing plays.
    Idle,
    Playing {
        output: String,
        rate: f64,
        /// Others have an output open, but only silence arrives. Paused, or not allowed.
        silent: bool,
    },
    Error(String),
}

struct Open<R> {
    route: R,
    desk: Desk,
    output: Output,
    calls: u64,
    block: usize,
    requested_block: usize,
    delay: [f32; 2],
    /// When calls last came, and when a sound.
    alive: f64,
    heard: f64,
    /// Since when nobody plays.
    quiet: Option<f64>,
    /// Most recent input peak reported by `pulse`.
    last_peak: f32,
    /// `busy`, `sound` and `gaps` as they were told last.
    work: (f64, f64, u64),
    /// `(gaps, underruns, overruns)` seen on the last pulse.
    last_faults: (u64, u64, u64),
    /// Most recent callback CPU share (`busy / sound`).
    recent_load: f32,
    /// Consecutive pulses at or above `PROTECT_LOAD`.
    high_load_streak: u8,
    /// Timestamp of most recent fault (defers folding under load).
    last_gap_at: Option<f64>,
    /// Gap-triggered in-place block-size protection (`512 -> 1024 -> 2048`), `None` when clean.
    protect_block: Option<usize>,
    /// When faults stopped while `protect_block` is active.
    protect_calm_since: Option<f64>,
    /// Do not retry a failed `System::resize` before this timestamp.
    resize_retry_at: f64,
}

pub struct Follow<S: System> {
    pub system: S,
    settings: Settings,
    capture: Capture,
    /// Since when it was last looked around, while somebody does.
    looking: Option<f64>,
    around: Option<Arc<Around>>,
    enabled: bool,
    asleep: bool,
    /// Asked for, and as it was found necessary.
    block: usize,
    forced: Option<usize>,
    misfits: u32,
    open: Option<Open<S::Route>>,
    memo: Option<Memo>,
    /// Until then it is looked often whether somebody plays.
    alert: f64,
    /// Not before: a device that changed needs a moment, a failure more.
    wait: f64,
    failures: u32,
    /// The output of the last attempt to open, and from when a notice may hurry the next one again.
    tried: Option<Output>,
    hurry: f64,
    error: Option<String>,
    /// A change the mixer had no room for.
    pending: bool,
    /// Nothing is folded before.
    calm: f64,
    /// When to switch the open route to the background power-efficiency block size.
    bg_due: Option<f64>,
    chain_error: Option<String>,
    scope: Arc<Scope>,
}

/// Seconds without a player until the device is given back.
const IDLE: f64 = 3.0;
/// Without a change until the effects are folded: in the background, and with the window in front, where the next one is likely.
const CALM: f64 = 2.0;
const CALM_IN_FRONT: f64 = 4.0;
/// Grace period in background before switching to the power-efficiency block size.
const BG_WAIT: f64 = 5.0;
/// Earlier opportunistic switch when audio has gone quiet.
const BG_QUIET_WAIT: f64 = 2.0;
/// Roughly -54 dBFS.
const QUIET_PEAK: f32 = 0.002;
/// Without a callback until the route is opened anew.
const STALLED: f64 = 2.0;
/// Of silence until it is reported.
const SILENT: f64 = 5.0;
const SETTLE: f64 = 0.15;
/// Between notices that may have a failed output tried again at once.
const HURRY: f64 = 5.0;
/// Core Audio's notice that a process plays can come before the process is seen to play, or not at
/// all (2026-12-31: 66 s of a browser's sound were missed). So it is looked again for this long
/// after a notice, and now and then without one.
const ALERT: f64 = 1.5;
/// Between two looks at apps and outputs for somebody who chooses: some milliseconds of questions to Core Audio.
const LOOK_AROUND: f64 = 2.0;
const LOOK_OFTEN: f64 = 0.1;
const LOOK: f64 = 2.0;
/// While hidden and actively playing, poll less often (Core Audio `Watch` still pushes notices immediately).
const LOOK_BG: f64 = 5.0;
/// Clean seconds required before stepping gap-triggered `protect_block` back down one notch.
const PROTECT_COOLDOWN: f64 = 45.0;
/// Seconds after a fault before allowing `Desk::rest()` (folding) to run.
const FOLD_GAP_COOL: f64 = 10.0;
/// Callback CPU share above which `Desk::rest()` is deferred to avoid doubling RT load.
const FOLD_MAX_LOAD: f32 = 0.50;
/// Proactive step-up threshold: two consecutive pulses at or above this share raise `protect_block`.
const PROTECT_LOAD: f32 = 0.65;
/// Poll faster (`1.0 s`) while load exceeds this threshold or `protect_block` is active.
const PRESSURE_LOAD: f32 = 0.35;
/// Backoff before retrying a failed `System::resize`.
const RESIZE_RETRY: f64 = 5.0;

fn step_up_block(current: usize) -> Option<usize> {
    match current {
        ..=127 => Some(128),
        128..=255 => Some(256),
        256..=511 => Some(512),
        512..=1023 => Some(1024),
        1024..=2047 => Some(2048),
        _ => None,
    }
}

fn step_down_block(current: usize, floor: usize) -> Option<usize> {
    let next = match current {
        1025.. => 1024,
        513..=1024 => 512,
        257..=512 => 256,
        129..=256 => 128,
        _ => return None,
    };
    (next > floor).then_some(next)
}

impl<S: System> Follow<S> {
    /// `scope` sees all that is played.
    pub fn new(system: S, settings: Settings, scope: Arc<Scope>) -> Follow<S> {
        Follow {
            system, settings, capture: Capture::default(), looking: None, around: None, enabled: false, asleep: false, block: 256, forced: None, misfits: 0, open: None, memo: None, alert: 0.0, wait: 0.0, failures: 0, tried: None, hurry: 0.0, error: None,
            pending: false, calm: 0.0, bg_due: None, chain_error: None, scope,
        }
    }

    /// Switched on and awake: else nothing is asked of the system. `wakes`: it is about to be told.
    pub fn listens(&self, wakes: bool) -> bool {
        self.enabled && (wakes || !self.asleep)
    }

    /// Closes before all is dropped: `system` with its guard would go first, and the guard must know of the
    /// device for as long as a route may still be open, also if closing it never returns.
    pub fn end(&mut self) {
        self.close();
    }

    pub fn status(&mut self, now: f64) -> Status {
        if !self.enabled {
            return Status::Off;
        }
        match self.system.permission() {
            Permission::Unknown => return Status::NeedsPermission,
            Permission::Asked => return Status::Asked,
            Permission::Denied => return Status::Denied,
            Permission::Granted => {}
        }
        match (&self.open, self.chain_error.as_ref().or(self.error.as_ref())) {
            (_, Some(e)) => Status::Error(e.clone()),
            (Some(o), None) => Status::Playing { output: o.output.name.clone(), rate: o.output.rate, silent: now - o.heard >= SILENT },
            (None, None) => Status::Idle,
        }
    }

    pub fn report(&mut self, now: f64) -> Report {
        let facts = self.open.as_ref().map(|o| {
            let (effects, room) = o.desk.plays();
            Facts { block: o.block, effects, room, delay: o.delay }
        });
        Report { status: self.status(now), facts, around: self.around.clone() }
    }

    /// Apps and outputs for who looks at them. Asks nothing of Core Audio while nobody does.
    fn look_around(&mut self, now: f64) {
        let Some(last) = self.looking else { return };
        if now - last < LOOK_AROUND {
            return;
        }
        self.looking = Some(now);
        let (outputs, standard) = self.system.outputs();
        let seen = Around { permission: self.system.permission(), apps: self.system.apps(), outputs, standard };
        if self.around.as_deref() != Some(&seen) {
            self.around = Some(Arc::new(seen));
        }
    }

    fn close(&mut self) {
        if let Some(o) = self.open.take() {
            drop(o.route);
            self.memo = o.desk.into_memo();
            // Without a guard there is none to tell.
            let _ = self.system.guard(None);
            self.scope.clear();
        }
    }

    /// Takes in what happened. Returns the seconds until the next `Tick` is due; `None`: only
    /// an event can change anything.
    pub fn step(&mut self, event: Event, now: f64) -> Option<f64> {
        match event {
            Event::Settings(s) => {
                let was_bg = self.settings.background;
                let was_bg_block = self.settings.bg_block;
                self.settings = *s;
                self.pending = true;
                self.calm = now + self.calm();
                if self.settings.background && self.settings.bg_block > self.block {
                    if !was_bg || was_bg_block != self.settings.bg_block {
                        self.bg_due = Some(now + BG_WAIT);
                    }
                } else {
                    self.bg_due = None;
                }
            }
            Event::Enable(on) => {
                self.enabled = on;
                (self.failures, self.wait) = (0, 0.0);
                if on && self.system.permission() == Permission::Unknown {
                    self.system.ask();
                }
            }
            Event::Block(n) => {
                (self.block, self.forced, self.misfits) = (n, None, 0);
                if !(n.is_power_of_two() && n <= briq::MAX_FRAMES) {
                    self.close();
                }
            }
            Event::Capture(c) => {
                let c = *c;
                if c != self.capture {
                    self.capture = c;
                    // All of it is fixed when a route is opened. What was captured is heard by itself for that moment.
                    self.close();
                    (self.failures, self.wait, self.error) = (0, 0.0, None);
                }
            }
            Event::Look(on) => {
                self.looking = on.then_some(f64::NEG_INFINITY);
                if !on {
                    self.around = None;
                }
            }
            // Off or asleep: asking could itself cause notices, and switching on looks anew.
            Event::Devices if !self.listens(false) => {}
            Event::Devices => {
                // Only a change of the device in use matters.
                let now_out = self.system.output(self.capture.output.as_ref());
                if self.open.as_ref().is_some_and(|o| now_out.as_ref().ok() != Some(&o.output)) {
                    self.close();
                    self.wait = now + SETTLE;
                } else if self.open.is_none() && (now_out.as_ref().ok() != self.tried.as_ref() || now >= self.hurry) {
                    // Another output at once. The same one only now and then, or a flood of notices
                    // would have a failing device opened over and over.
                    self.wait = self.wait.min(now + SETTLE);
                    (self.failures, self.hurry) = (0, now + HURRY);
                }
            }
            Event::Restarted => {
                self.close();
                self.asleep = false;
                (self.failures, self.wait) = (0, now + SETTLE);
            }
            Event::Sleep => self.asleep = true,
            Event::Playing => {
                self.alert = now + ALERT;
                // Who looks sees it at once.
                self.looking = self.looking.map(|_| now - LOOK_AROUND);
            }
            Event::Tick => {}
        }
        let due = self.settle(now);
        self.look_around(now);
        if self.looking.is_some() { Some(due.map_or(LOOK_AROUND, |d| d.min(LOOK_AROUND))) } else { due }
    }

    fn calm(&self) -> f64 {
        if self.settings.background { CALM } else { CALM_IN_FRONT }
    }

    fn desired_block(&self) -> usize {
        if self.settings.background && self.settings.bg_block > self.block {
            self.settings.bg_block
        } else {
            self.block
        }
    }

    fn effective_block(&self) -> usize {
        let base = self.desired_block();
        self.open.as_ref().and_then(|o| o.protect_block).map_or(base, |p| p.max(base))
    }

    fn settle(&mut self, now: f64) -> Option<f64> {
        if !self.enabled || self.asleep || self.system.permission() != Permission::Granted {
            self.close();
            // The answer to macOS's question brings no event.
            return (self.enabled && !self.asleep && self.system.permission() == Permission::Asked).then_some(0.5);
        }
        self.watch(now);
        if self.open.is_none() {
            if !self.system.others_play(&self.capture.apps) {
                self.error = None;
                return Some(if now < self.alert { LOOK_OFTEN } else if self.settings.background { LOOK_BG } else { LOOK });
            }
            if now < self.wait {
                return Some(self.wait - now);
            }
            self.start(now);
        }
        if self.pending {
            if let Some(o) = &mut self.open {
                match o.desk.apply(&self.settings) {
                    Ok(done) => (self.pending, self.chain_error) = (!done, None),
                    // What plays goes on.
                    Err(e) => (self.pending, self.chain_error) = (false, Some(e)),
                }
            }
        }
        // Power efficiency & gap-triggered overload protection: resize open route in place
        // without dropping the tap or unmuting tapped apps.
        let mut shrink_wait = None;
        let want = self.effective_block();
        if let Some(o) = &mut self.open {
            let protect_grow = o.protect_block.is_some_and(|p| p >= want && p > o.requested_block);
            if o.requested_block != want && now >= o.resize_retry_at {
                if want > o.requested_block {
                    let ready = if protect_grow {
                        // Emergency gap-triggered step-up applies immediately (actively reduces DSP CPU).
                        self.bg_due = None;
                        true
                    } else {
                        let due = *self.bg_due.get_or_insert(now + BG_WAIT);
                        let quiet_due = due - (BG_WAIT - BG_QUIET_WAIT);
                        now >= due || (now >= quiet_due && o.last_peak < QUIET_PEAK)
                    };
                    if ready && o.desk.ready_for_block(want) {
                        self.bg_due = None;
                        match self.system.resize(&mut o.route, want) {
                            Ok(actual) => {
                                o.block = actual;
                                o.requested_block = if actual.is_power_of_two() && actual <= briq::MAX_FRAMES { want } else { actual };
                                if o.desk.block() != actual {
                                    match o.desk.reblock(&self.settings, actual) {
                                        Ok(true) => {}
                                        Ok(false) => return Some(0.02),
                                        Err(e) => self.chain_error = Some(e),
                                    }
                                }
                                self.error = None;
                            }
                            Err(e) => {
                                self.error = Some(e);
                                o.resize_retry_at = now + RESIZE_RETRY;
                                o.requested_block = o.block;
                                // Grace period already elapsed; retry right after backoff expires.
                                self.bg_due = Some(now + RESIZE_RETRY);
                            }
                        }
                    }
                } else {
                    self.bg_due = None;
                    if o.desk.block() != want {
                        match o.desk.reblock(&self.settings, want) {
                            Ok(true) => {}
                            Ok(false) => return Some(0.02),
                            Err(e) => self.chain_error = Some(e),
                        }
                    }
                    if o.desk.ready_for_block(want) {
                        match self.system.resize(&mut o.route, want) {
                            Ok(actual) => {
                                o.block = actual;
                                o.requested_block = if actual.is_power_of_two() && actual <= briq::MAX_FRAMES { want } else { actual };
                                if o.desk.block() != actual {
                                    match o.desk.reblock(&self.settings, actual) {
                                        Ok(true) => {}
                                        Ok(false) => return Some(0.02),
                                        Err(e) => self.chain_error = Some(e),
                                    }
                                }
                                self.error = None;
                            }
                            Err(e) => {
                                self.error = Some(e);
                                o.resize_retry_at = now + RESIZE_RETRY;
                                o.requested_block = o.block;
                                // Re-sync desk back to the actual hardware block size so they never disagree.
                                if o.desk.block() != o.block {
                                    match o.desk.reblock(&self.settings, o.block) {
                                        Ok(true) => {}
                                        Ok(false) => return Some(0.02),
                                        Err(re) => self.chain_error = Some(re),
                                    }
                                }
                            }
                        }
                    } else {
                        shrink_wait = Some(0.05);
                    }
                }
            } else if o.requested_block == want {
                self.bg_due = None;
            }
            if o.requested_block == want && o.desk.block() != o.block && self.forced.is_none() {
                match o.desk.reblock(&self.settings, o.block) {
                    Ok(true) => {}
                    Ok(false) => return Some(0.02),
                    Err(e) => self.chain_error = Some(e),
                }
            }
        }
        let bg_wait = self.bg_due.map(|d| {
            let quiet_due = d - (BG_WAIT - BG_QUIET_WAIT);
            let next = if now < quiet_due { quiet_due } else { d };
            (next - now).max(0.01)
        }).or(shrink_wait);
        // Folded until the next change, which unfolds them by itself.
        // Defer folding while audio is under pressure so crossfading does not double RT DSP CPU.
        if let Some(o) = self.open.as_mut().filter(|o| !self.pending && o.desk.restless()) {
            let under_pressure = o.recent_load > FOLD_MAX_LOAD || o.last_gap_at.is_some_and(|t| now - t < FOLD_GAP_COOL);
            if under_pressure {
                self.calm = now + 5.0;
                let look = if self.settings.background && o.quiet.is_none() && o.protect_block.is_none() && o.recent_load <= PRESSURE_LOAD { LOOK_BG } else { 1.0 };
                return Some(bg_wait.map_or(look, |w| look.min(w)));
            }
            if now < self.calm {
                // Not longer than the usual look at what plays, nor past a pending block switch.
                let wait = (self.calm - now).clamp(0.01, 1.0);
                return Some(bg_wait.map_or(wait, |w| wait.min(w)));
            }
            match o.desk.rest() {
                Ok(true) => {}
                Ok(false) => return Some(0.02),
                Err(e) => self.chain_error = Some(e),
            }
        }
        match (&self.open, self.pending) {
            (Some(_), true) => Some(0.02),
            (Some(o), false) => {
                let look = if self.settings.background && o.quiet.is_none() && o.protect_block.is_none() && o.recent_load <= PRESSURE_LOAD { LOOK_BG } else { 1.0 };
                Some(bg_wait.map_or(look, |w| look.min(w)))
            }
            (None, _) => Some((self.wait - now).max(0.01)),
        }
    }

    /// Looks after the open route.
    fn watch(&mut self, now: f64) {
        let Some(o) = &mut self.open else { return };
        o.desk.tidy();
        let pulse = self.system.pulse(&mut o.route);
        if pulse.calls != o.calls {
            (o.calls, o.alive) = (pulse.calls, now);
        }
        // It varies by a little all the time; that is no news.
        if pulse.delay.iter().zip(&o.delay).any(|(a, b)| (a - b).abs() > 3.0) {
            o.delay = pulse.delay;
        }
        o.last_peak = pulse.peak;
        if pulse.peak > 0.0 {
            o.heard = now;
        }
        let (busy, sound) = (pulse.busy - o.work.0, pulse.sound - o.work.1);
        // Less says little.
        if sound > 0.5 {
            let load = (busy / sound) as f32;
            o.recent_load = load;
            o.high_load_streak = if load >= PROTECT_LOAD { o.high_load_streak.saturating_add(1) } else { 0 };
            self.scope.worked(load, (pulse.gaps - o.work.2) as u32);
            o.work = (pulse.busy, pulse.sound, pulse.gaps);
        }
        // Gap-triggered and proactive high-load in-place overload protection (zero cost when clean).
        let faults = (pulse.gaps, pulse.underruns, pulse.overruns);
        let saw_fault = o.calls > 0 && (faults.0 > o.last_faults.0 || faults.1 > o.last_faults.1 || faults.2 > o.last_faults.2);
        o.last_faults = faults;
        if saw_fault || o.high_load_streak >= 2 {
            if saw_fault {
                o.last_gap_at = Some(now);
            }
            o.high_load_streak = 0;
            o.protect_calm_since = None;
            let floor = if self.settings.background && self.settings.bg_block > self.block { self.settings.bg_block } else { self.block };
            let current = o.protect_block.unwrap_or(o.block).max(floor);
            if let Some(next) = step_up_block(current) {
                o.protect_block = Some(next);
            }
        } else if let Some(pb) = o.protect_block {
            let calm_since = *o.protect_calm_since.get_or_insert(now);
            if now - calm_since >= PROTECT_COOLDOWN {
                let floor = if self.settings.background && self.settings.bg_block > self.block { self.settings.bg_block } else { self.block };
                o.protect_block = step_down_block(pb, floor);
                o.protect_calm_since = o.protect_block.map(|_| now);
            }
        }
        if self.system.outdated(&o.route, &self.capture.apps) {
            // At once: it would be heard by itself until then, or be heard here although it is left out.
            self.close();
            self.wait = now;
            return;
        }
        let playing = self.system.others_play(&self.capture.apps);
        o.quiet = if playing { None } else { o.quiet.or(Some(now)) };
        if let Some(frames) = o.desk.misfit() {
            // The next size is taken as it is; if that changes too, any.
            self.misfits += 1;
            self.forced = Some(if self.misfits > 1 { 0 } else { frames });
            self.close();
        } else if o.quiet.is_some_and(|since| now - since >= IDLE) {
            self.close();
        } else if now - o.alive >= STALLED {
            self.close();
            self.fail("The audio device stopped calling.".into(), now);
        }
    }

    fn fail(&mut self, why: String, now: f64) {
        self.wait = now + (0.25 * f64::from(1u32 << self.failures.min(5))).min(5.0);
        self.failures += 1;
        // A single failure is part of a device change.
        self.error = (self.failures > 2).then_some(why);
    }

    fn start(&mut self, now: f64) {
        let output = self.system.output(self.capture.output.as_ref());
        self.tried = output.as_ref().ok().cloned();
        let output = match output {
            Ok(output) => output,
            Err(e) => return self.fail(e, now),
        };
        // Told before: the others are muted as soon as the tap is read, and opening may never return.
        if let Err(e) = self.system.guard(Some(&output.uid)) {
            return self.fail(e, now);
        }
        let (settings, forced, mut memo, mut made) = (&self.settings, self.forced, self.memo.take(), None);
        let (mut chain_error, mut frames, scope, listen) = (None, 0, &self.scope, self.capture.listen);
        let open_block = self.desired_block();
        let route = self.system.open(&self.capture, &output, open_block, &mut |rate, block| {
            let step = forced.unwrap_or(block);
            let (mixer, desk) = mixer(settings, rate, step, memo.take()).or_else(|e| {
                // The sound must go on, plain.
                chain_error = Some(e);
                mixer(&Settings { on: false, ..settings.clone() }, rate, step, None)
            })?;
            (made, frames) = (Some(desk), block);
            Ok(mixer.seen_by(scope.clone(), rate).unheard(listen))
        });
        match (route, made) {
            (Ok(route), Some(desk)) => {
                self.open = Some(Open {
                    route, desk, output, calls: 0, block: frames, requested_block: open_block, delay: [0.0; 2], alive: now, heard: now, quiet: None, last_peak: 0.0, work: (0.0, 0.0, 0),
                    last_faults: (0, 0, 0), recent_load: 0.0, high_load_streak: 0, last_gap_at: None, protect_block: None, protect_calm_since: None, resize_retry_at: 0.0,
                });
                (self.error, self.pending, self.chain_error) = (None, false, chain_error);
                self.calm = now + self.calm();
                self.failures = 0;
            }
            (route, _) => {
                let why = route.err().unwrap_or_else(|| "No engine was made.".into());
                let _ = self.system.guard(None);
                self.fail(why, now);
            }
        }
    }
}
