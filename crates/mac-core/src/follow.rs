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

/// What an open route reports.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Pulse {
    /// Callbacks so far.
    pub calls: u64,
    /// Highest input sample since the last report.
    pub peak: f32,
    /// Milliseconds from an app's sound to us, and from us to the ear, as far as Core Audio tells.
    pub delay: [f32; 2],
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
}

/// Core Audio, or a stand-in.
pub trait System {
    /// Closes when it is dropped.
    type Route;
    fn permission(&mut self) -> Permission;
    /// Shows macOS's question and returns at once.
    fn ask(&mut self);
    /// The device the system plays to, unless it is one of ours or there is none.
    fn output(&mut self) -> Result<Output, String>;
    /// Another process has a sound output open.
    fn others_play(&mut self) -> bool;
    /// Taps the others and plays to `output`. `make` gets the rate and the frames of a call.
    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Self::Route, String>;
    fn pulse(&mut self, route: &mut Self::Route) -> Pulse;
    /// Tells the guard which device to restart if we die, or that there is none.
    fn guard(&mut self, uid: Option<&str>);
    /// Something changed: listen to what there is now.
    fn refresh(&mut self) {}
    /// Allowed and switched on, before anything is opened and at every step after it.
    fn ready(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Switched off.
    fn rest(&mut self) {}
}

#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    Settings(Box<Settings>),
    /// The user's switch.
    Enable(bool),
    /// Frames of a callback.
    Block(usize),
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
    delay: [f32; 2],
    /// When calls last came, and when a sound.
    alive: f64,
    heard: f64,
    /// Since when nobody plays.
    quiet: Option<f64>,
}

pub struct Follow<S: System> {
    pub system: S,
    settings: Settings,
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
    chain_error: Option<String>,
    scope: Arc<Scope>,
}

/// Seconds without a player until the device is given back.
const IDLE: f64 = 3.0;
/// In the background without a change until the effects are folded.
const CALM: f64 = 2.0;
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
const LOOK_OFTEN: f64 = 0.1;
const LOOK: f64 = 2.0;

impl<S: System> Follow<S> {
    /// `scope` sees all that is played.
    pub fn new(system: S, settings: Settings, scope: Arc<Scope>) -> Follow<S> {
        Follow {
            system, settings, enabled: false, asleep: false, block: 512, forced: None, misfits: 0, open: None, memo: None, alert: 0.0, wait: 0.0, failures: 0, tried: None, hurry: 0.0, error: None,
            pending: false, calm: 0.0, chain_error: None, scope,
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
        Report { status: self.status(now), facts }
    }

    fn close(&mut self) {
        if let Some(o) = self.open.take() {
            drop(o.route);
            self.memo = o.desk.into_memo();
            self.system.guard(None);
            self.scope.clear();
        }
    }

    /// Takes in what happened. Returns the seconds until the next `Tick` is due; `None`: only
    /// an event can change anything.
    pub fn step(&mut self, event: Event, now: f64) -> Option<f64> {
        match event {
            Event::Settings(s) => {
                self.settings = *s;
                self.pending = true;
                self.calm = now + CALM;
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
                self.close();
            }
            // Off or asleep: asking could itself cause notices, and switching on looks anew.
            Event::Devices if !self.listens(false) => {}
            Event::Devices => {
                // Only a change of the device in use matters.
                let now_out = self.system.output();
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
            Event::Playing => self.alert = now + ALERT,
            Event::Tick => {}
        }
        self.settle(now)
    }

    fn settle(&mut self, now: f64) -> Option<f64> {
        if !self.enabled || self.asleep || self.system.permission() != Permission::Granted {
            self.close();
            if !self.enabled {
                self.system.rest();
            }
            // The answer to macOS's question brings no event.
            return (self.enabled && !self.asleep && self.system.permission() == Permission::Asked).then_some(0.5);
        }
        self.watch(now);
        if self.open.is_some() || now >= self.wait {
            if let Err(e) = self.system.ready() {
                self.close();
                self.fail(e.clone(), now);
                // It needs somebody to do something: said at once.
                self.error = Some(e);
                return Some((self.wait - now).max(0.01));
            }
        }
        if self.open.is_none() {
            if !self.system.others_play() {
                self.error = None;
                return Some(if now < self.alert { LOOK_OFTEN } else { LOOK });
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
        // Folded in the background, and back at once when somebody may turn something.
        let fold = self.settings.background;
        if let Some(o) = self.open.as_mut().filter(|o| !self.pending && o.desk.restless(fold)) {
            if fold && now < self.calm {
                return Some((self.calm - now).max(0.01));
            }
            match o.desk.rest(fold) {
                Ok(true) => {}
                Ok(false) => return Some(0.02),
                Err(e) => self.chain_error = Some(e),
            }
        }
        match (&self.open, self.pending) {
            (Some(_), true) => Some(0.02),
            (Some(_), false) => Some(1.0),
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
        if pulse.peak > 0.0 {
            o.heard = now;
        }
        let playing = self.system.others_play();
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
        let output = self.system.output();
        self.tried = output.as_ref().ok().cloned();
        let output = match output {
            Ok(output) => output,
            Err(e) => return self.fail(e, now),
        };
        let (settings, forced, mut memo, mut made) = (&self.settings, self.forced, self.memo.take(), None);
        let (mut chain_error, mut frames, scope) = (None, 0, &self.scope);
        // Told before: the others are muted as soon as the tap is read, and opening may never return.
        self.system.guard(Some(&output.uid));
        let route = self.system.open(&output, self.block, &mut |rate, block| {
            let step = forced.unwrap_or(block);
            let (mixer, desk) = mixer(settings, rate, step, memo.take()).or_else(|e| {
                // The sound must go on, plain.
                chain_error = Some(e);
                mixer(&Settings { on: false, ..settings.clone() }, rate, step, None)
            })?;
            (made, frames) = (Some(desk), block);
            Ok(mixer.seen_by(scope.clone(), rate))
        });
        match (route, made) {
            (Ok(route), Some(desk)) => {
                self.open = Some(Open { route, desk, output, calls: 0, block: frames, delay: [0.0; 2], alive: now, heard: now, quiet: None });
                (self.error, self.pending, self.chain_error) = (None, false, chain_error);
                self.calm = now + CALM;
                self.failures = 0;
            }
            (route, _) => {
                let why = route.err().unwrap_or_else(|| "No engine was made.".into());
                self.system.guard(None);
                self.fail(why, now);
            }
        }
    }
}
