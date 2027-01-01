//! Devices that come and go, sleep, failures and the permission, without any sound.

use std::{cell::RefCell, rc::Rc};

use mac_core::{follow::{Event, Follow, Output, Permission, Pulse, Status, System}, mixer::Mixer, scope::Scope, sound::{load_apo, Settings}};

struct World {
    permission: Permission,
    asked: u32,
    output: Result<Output, String>,
    playing: bool,
    /// Frames the device really gives.
    block: Option<usize>,
    refuses: u32,
    stalls: bool,
    opened: Vec<(String, usize)>,
    open: u32,
    guarded: Option<String>,
    /// The guard's program is missing.
    unguarded: bool,
    mixer: Option<Mixer>,
    calls: u64,
    level: f32,
    /// Opened without the permission: must never happen.
    broke_the_rule: bool,
}

struct Fake(Rc<RefCell<World>>);
struct Route(Rc<RefCell<World>>);

impl Drop for Route {
    fn drop(&mut self) {
        let mut w = self.0.borrow_mut();
        w.open -= 1;
        w.mixer = None;
    }
}

impl System for Fake {
    type Route = Route;
    fn permission(&mut self) -> Permission {
        self.0.borrow().permission
    }
    fn ask(&mut self) {
        let mut w = self.0.borrow_mut();
        (w.asked, w.permission) = (w.asked + 1, Permission::Asked);
    }
    fn output(&mut self) -> Result<Output, String> {
        self.0.borrow().output.clone()
    }
    fn others_play(&mut self) -> bool {
        self.0.borrow().playing
    }
    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Route, String> {
        let mixer = make(output.rate, block)?;
        let mut w = self.0.borrow_mut();
        w.broke_the_rule |= w.permission != Permission::Granted;
        if w.refuses > 0 {
            w.refuses -= 1;
            return Err("refused".into());
        }
        w.opened.push((output.name.clone(), block));
        w.open += 1;
        assert_eq!(w.open, 1, "two routes at once would be heard twice");
        w.mixer = Some(mixer);
        Ok(Route(self.0.clone()))
    }
    fn pulse(&mut self, _: &mut Route) -> Pulse {
        let w = self.0.borrow();
        Pulse { calls: w.calls, peak: w.level, ..Default::default() }
    }
    fn guard(&mut self, uid: Option<&str>) -> Result<(), String> {
        let mut w = self.0.borrow_mut();
        if w.unguarded && uid.is_some() {
            return Err("no guard".into());
        }
        w.guarded = uid.map(Into::into);
        Ok(())
    }
}

fn device(name: &str, rate: f64) -> Output {
    Output { id: name.len() as u32, uid: name.into(), name: name.into(), rate }
}

struct Stage {
    world: Rc<RefCell<World>>,
    follow: Follow<Fake>,
    now: f64,
    due: Option<f64>,
}

impl Stage {
    fn new(permission: Permission) -> Stage {
        let world = World {
            permission, asked: 0, output: Ok(device("Speakers", 48000.0)), playing: false, block: None, refuses: 0, stalls: false, opened: vec![], open: 0, guarded: None, unguarded: false,
            mixer: None, calls: 0, level: 0.1, broke_the_rule: false,
        };
        let world = Rc::new(RefCell::new(world));
        Stage { follow: Follow::new(Fake(world.clone()), Settings::default(), Scope::default().into()), world, now: 0.0, due: None }
    }
    fn tell(&mut self, e: Event) {
        self.due = self.follow.step(e, self.now).map(|s| self.now + s);
    }
    /// Time goes by: callbacks come, ticks when they are due.
    fn pass(&mut self, seconds: f64) {
        let end = self.now + seconds;
        while self.now < end {
            self.now += 0.01;
            {
                let mut w = self.world.borrow_mut();
                let n = w.block.unwrap_or(512);
                if !w.stalls {
                    if let Some(m) = &mut w.mixer {
                        m.process(&mut vec![0.1; n], &mut vec![0.1; n]);
                        w.calls += 1;
                    }
                }
            }
            if self.due.is_some_and(|d| d <= self.now) {
                self.tell(Event::Tick);
            }
        }
        assert!(!self.world.borrow().broke_the_rule);
        assert_eq!(self.world.borrow().guarded.is_some(), self.world.borrow().open == 1);
    }
    fn status(&mut self) -> Status {
        self.follow.status(self.now)
    }
    fn plays_on(&mut self) -> Option<String> {
        match self.status() {
            Status::Playing { output, .. } => Some(output),
            _ => None,
        }
    }
    fn play(&mut self, on: bool) {
        self.world.borrow_mut().playing = on;
        self.tell(Event::Playing);
    }
}

#[test]
fn asks_first_and_touches_nothing_until_allowed() {
    let mut s = Stage::new(Permission::Unknown);
    s.play(true);
    s.tell(Event::Enable(true));
    s.pass(30.0);
    assert_eq!((s.status(), s.world.borrow().asked, s.world.borrow().opened.len()), (Status::Asked, 1, 0));
    s.world.borrow_mut().permission = Permission::Granted;
    s.pass(1.0);
    assert_eq!(s.plays_on().as_deref(), Some("Speakers"));
    // Taken back in the settings.
    s.world.borrow_mut().permission = Permission::Denied;
    s.pass(1.5);
    assert_eq!((s.status(), s.world.borrow().open), (Status::Denied, 0));
}

#[test]
fn opens_with_the_first_sound_and_rests_after_the_last() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    assert_eq!(s.status(), Status::Idle);
    s.pass(3.0);
    s.tell(Event::Tick);
    assert!(s.due.unwrap() - s.now >= 2.0, "at rest little wakes us");
    s.play(true);
    assert_eq!(s.plays_on().as_deref(), Some("Speakers"), "at once");
    s.play(false);
    s.pass(1.0);
    s.play(true);
    s.pass(10.0);
    assert_eq!(s.world.borrow().opened.len(), 1, "a short pause closes nothing");
    s.play(false);
    s.pass(5.0);
    assert_eq!((s.status(), s.world.borrow().open), (Status::Idle, 0));
    s.play(true);
    s.tell(Event::Enable(false));
    assert_eq!((s.status(), s.world.borrow().open), (Status::Off, 0));
}

#[test]
fn follows_the_output() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    s.play(true);
    s.pass(1.0);
    // Something else in the list changed.
    s.tell(Event::Devices);
    s.pass(1.0);
    assert_eq!(s.world.borrow().opened.len(), 1);
    // Headphones, then Bluetooth, which needs a few tries, then nothing at all, then back.
    for (name, rate, refuses) in [("Headphones", 44100.0, 0), ("Bluetooth", 48000.0, 3), ("Speakers", 96000.0, 0)] {
        s.world.borrow_mut().output = Ok(device(name, rate));
        s.world.borrow_mut().refuses = refuses;
        s.tell(Event::Devices);
        assert_eq!(s.world.borrow().open, 0, "not a moment longer on the old device");
        s.pass(3.0);
        assert_eq!(s.status(), Status::Playing { output: name.into(), rate, silent: false });
    }
    s.world.borrow_mut().output = Err("There is no output.".into());
    s.tell(Event::Devices);
    s.pass(5.0);
    assert_eq!(s.status(), Status::Error("There is no output.".into()));
    s.world.borrow_mut().output = Ok(device("Speakers", 48000.0));
    s.tell(Event::Devices);
    s.pass(0.5);
    assert_eq!(s.plays_on().as_deref(), Some("Speakers"));
    // Only its rate.
    s.world.borrow_mut().output = Ok(device("Speakers", 44100.0));
    s.tell(Event::Devices);
    s.pass(0.5);
    assert_eq!(s.status(), Status::Playing { output: "Speakers".into(), rate: 44100.0, silent: false });
}

#[test]
fn survives_sleep_stalls_and_a_restart_of_core_audio() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    s.play(true);
    s.pass(1.0);
    s.tell(Event::Sleep);
    assert_eq!((s.world.borrow().open, s.due), (0, None));
    s.pass(1.0);
    s.tell(Event::Restarted);
    s.pass(0.5);
    assert_eq!(s.world.borrow().opened.len(), 2);
    s.world.borrow_mut().stalls = true;
    s.pass(4.0);
    s.world.borrow_mut().stalls = false;
    s.pass(4.0);
    assert!(s.world.borrow().opened.len() >= 3 && s.plays_on().is_some());
}

#[test]
fn takes_the_blocks_as_they_come() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    s.play(true);
    s.world.borrow_mut().block = Some(480);
    s.pass(4.0);
    let opened = s.world.borrow().opened.len();
    s.pass(10.0);
    assert_eq!(s.world.borrow().opened.len(), opened, "it settles");
    assert!(opened <= 3 && s.plays_on().is_some());
}

#[test]
fn says_when_only_silence_arrives_and_when_a_chain_fails() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    s.play(true);
    s.world.borrow_mut().level = 0.0;
    s.pass(7.0);
    assert!(matches!(s.status(), Status::Playing { silent: true, .. }));
    s.world.borrow_mut().level = 0.1;
    s.pass(1.5);
    assert!(matches!(s.status(), Status::Playing { silent: false, .. }));
    let bad = Settings { preset: serde_json::json!({ "pipeline": [{ "name": "Unknown", "enabled": true }] }).into(), ..Default::default() };
    s.tell(Event::Settings(Box::new(bad)));
    assert!(matches!(s.status(), Status::Error(_)));
    assert_eq!(s.world.borrow().open, 1, "the old chain goes on");
    let good = Settings { apo: load_apo("Preamp: -3 dB").into(), ..Default::default() };
    s.tell(Event::Settings(Box::new(good)));
    assert!(s.plays_on().is_some());
}

#[test]
fn hears_of_a_player_that_is_announced_too_early_or_never() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    s.pass(5.0);
    // The notice first, the sound a little later.
    s.tell(Event::Playing);
    s.pass(0.4);
    s.world.borrow_mut().playing = true;
    s.pass(0.2);
    assert!(s.plays_on().is_some());
    s.world.borrow_mut().playing = false;
    s.pass(6.0);
    assert_eq!(s.status(), Status::Idle);
    // No notice at all.
    s.world.borrow_mut().playing = true;
    s.pass(2.1);
    assert!(s.plays_on().is_some());
}

/// Muted by us and with nobody to end that if we die: rather not at all, and said.
#[test]
fn opens_nothing_without_a_guard() {
    let mut s = Stage::new(Permission::Granted);
    s.world.borrow_mut().unguarded = true;
    s.tell(Event::Enable(true));
    s.play(true);
    s.pass(3.0);
    assert_eq!(s.status(), Status::Error("no guard".into()));
    assert!(s.world.borrow().opened.is_empty());
    s.world.borrow_mut().unguarded = false;
    s.pass(6.0);
    assert!(s.plays_on().is_some());
}
