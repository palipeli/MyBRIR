//! Devices that come and go, sleep, failures and the permission, without any sound.

use std::{cell::RefCell, rc::Rc};

use mac_core::{follow::{App, Apps, Capture, Event, Follow, Output, Permission, Pulse, Status, System}, mixer::Mixer, scope::Scope, sound::{load_apo, Settings}};

struct World {
    permission: Permission,
    asked: u32,
    output: Result<Output, String>,
    /// To choose from, beside the one of macOS.
    outputs: Vec<Output>,
    playing: bool,
    /// Process, its app, whether it plays.
    processes: Vec<(u32, &'static str, bool)>,
    /// What the last route was opened for, with the processes it names.
    capture: Option<(Capture, Vec<u32>)>,
    /// How often it was asked for apps or outputs.
    looks: u32,
    /// Frames the device really gives.
    block: Option<usize>,
    refuses: u32,
    stalls: bool,
    opened: Vec<(String, usize)>,
    resized: Vec<usize>,
    open: u32,
    guarded: Option<String>,
    /// The guard's program is missing.
    unguarded: bool,
    mixer: Option<Mixer>,
    calls: u64,
    level: f32,
    gaps: u64,
    busy_share: f64,
    sound_secs: f64,
    resize_err: Option<String>,
    /// Opened without the permission: must never happen.
    broke_the_rule: bool,
}

impl World {
    /// As `apps.rs` does it.
    fn named(&self, apps: &Apps) -> Vec<(u32, bool)> {
        let wanted = matches!(apps, Apps::Only(_));
        if *apps == Apps::All { vec![] } else { self.processes.iter().filter(|p| apps.takes(p.1) == wanted).map(|p| (p.0, p.2)).collect() }
    }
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
    fn output(&mut self, wished: Option<&(String, String)>) -> Result<Output, String> {
        let w = self.0.borrow();
        let Some((uid, name)) = wished else { return w.output.clone() };
        w.outputs.iter().find(|o| o.uid == *uid).cloned().ok_or(format!("{name} is not connected."))
    }
    fn others_play(&mut self, apps: &Apps) -> bool {
        let w = self.0.borrow();
        *apps == Apps::All && w.playing || w.processes.iter().any(|p| p.2 && apps.takes(p.1))
    }
    fn outdated(&mut self, _: &Route, apps: &Apps) -> bool {
        let w = self.0.borrow();
        let named = &w.capture.as_ref().unwrap().1;
        w.named(apps).iter().any(|(id, plays)| *plays && !named.contains(id))
    }
    fn apps(&mut self) -> Vec<App> {
        self.0.borrow_mut().looks += 1;
        self.0.borrow().processes.iter().map(|p| App { id: p.1.into(), name: p.1.into(), plays: p.2 }).collect()
    }
    fn outputs(&mut self) -> (Vec<Output>, Option<String>) {
        let w = self.0.borrow();
        (w.outputs.clone(), w.output.as_ref().ok().map(|o| o.uid.clone()))
    }
    fn open(&mut self, capture: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Route, String> {
        let mixer = make(output.rate, block)?;
        let mut w = self.0.borrow_mut();
        w.broke_the_rule |= w.permission != Permission::Granted;
        if w.refuses > 0 {
            w.refuses -= 1;
            return Err("refused".into());
        }
        w.opened.push((output.name.clone(), block));
        w.capture = Some((capture.clone(), w.named(&capture.apps).into_iter().map(|n| n.0).collect()));
        w.open += 1;
        assert_eq!(w.open, 1, "two routes at once would be heard twice");
        w.mixer = Some(mixer);
        Ok(Route(self.0.clone()))
    }
    fn resize(&mut self, _: &mut Route, block: usize) -> Result<usize, String> {
        let mut w = self.0.borrow_mut();
        if let Some(e) = w.resize_err.clone() {
            return Err(e);
        }
        w.block = Some(block);
        w.resized.push(block);
        Ok(block)
    }
    fn pulse(&mut self, _: &mut Route) -> Pulse {
        let mut w = self.0.borrow_mut();
        w.sound_secs += 1.0;
        Pulse { calls: w.calls, peak: w.level, gaps: w.gaps, busy: w.sound_secs * w.busy_share, sound: w.sound_secs, ..Default::default() }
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
            permission, asked: 0, output: Ok(device("Speakers", 48000.0)), outputs: vec![device("Speakers", 48000.0), device("Headphones", 44100.0)], playing: false, processes: vec![], capture: None, looks: 0, block: None, refuses: 0, stalls: false, opened: vec![], resized: vec![], open: 0, guarded: None, unguarded: false,
            mixer: None, calls: 0, level: 0.1, gaps: 0, busy_share: 0.0, sound_secs: 0.0, resize_err: None, broke_the_rule: false,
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
                let n = w.block.unwrap_or(256);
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

fn only(apps: &[&str]) -> Apps {
    Apps::Only(apps.iter().map(|a| a.to_string()).collect())
}

#[test]
fn captures_the_chosen_apps_alone() {
    let mut s = Stage::new(Permission::Granted);
    s.world.borrow_mut().processes = vec![(1, "music", false), (2, "browser", true), (3, "browser", false)];
    s.tell(Event::Capture(Box::new(Capture { apps: only(&["music"]), ..Default::default() })));
    s.tell(Event::Enable(true));
    s.pass(5.0);
    assert_eq!((s.status(), s.world.borrow().open), (Status::Idle, 0), "another app is no reason to open a device");
    s.world.borrow_mut().processes[0].2 = true;
    s.tell(Event::Playing);
    assert!(s.plays_on().is_some());
    assert_eq!(s.world.borrow().capture.as_ref().unwrap().1, [1]);
    // The same app plays by another process, which the tap does not name: it would be heard twice or untreated.
    s.world.borrow_mut().processes.push((4, "music", false));
    s.pass(3.0);
    assert_eq!(s.world.borrow().opened.len(), 1, "silent, it changes nothing");
    s.world.borrow_mut().processes[3].2 = true;
    s.tell(Event::Playing);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().capture.as_ref().unwrap().1.clone()), (2, vec![1, 4]), "within the same turn");
    s.pass(5.0);
    assert_eq!(s.world.borrow().opened.len(), 2);
    // The chosen one ends, the other one goes on.
    s.world.borrow_mut().processes.retain(|p| p.1 != "music");
    s.pass(6.0);
    assert_eq!((s.status(), s.world.borrow().open), (Status::Idle, 0));
}

#[test]
fn leaves_out_the_chosen_apps() {
    let mut s = Stage::new(Permission::Granted);
    s.world.borrow_mut().processes = vec![(1, "calls", true), (2, "browser", false)];
    s.tell(Event::Enable(true));
    assert!(s.plays_on().is_some(), "at first everything is captured");
    assert_eq!(s.world.borrow().capture.as_ref().unwrap().0, Capture::default());
    s.tell(Event::Capture(Box::new(Capture { apps: Apps::Except(vec!["calls".into()]), ..Default::default() })));
    assert_eq!((s.status(), s.world.borrow().open), (Status::Idle, 0), "at once");
    s.world.borrow_mut().processes[1].2 = true;
    s.tell(Event::Playing);
    assert_eq!(s.world.borrow().capture.as_ref().unwrap().1, [1]);
    // A new process of the one that is left out.
    s.world.borrow_mut().processes.push((3, "calls", true));
    s.tell(Event::Playing);
    assert_eq!(s.world.borrow().capture.as_ref().unwrap().1, [1, 3]);
    // The same wish again opens nothing anew, another one does.
    let opened = s.world.borrow().opened.len();
    let same = Capture { apps: Apps::Except(vec!["calls".into()]), ..Default::default() };
    s.tell(Event::Capture(Box::new(same.clone())));
    assert_eq!(s.world.borrow().opened.len(), opened);
    s.tell(Event::Capture(Box::new(Capture { listen: true, ..same })));
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().capture.as_ref().unwrap().0.listen), (opened + 1, true));
}

#[test]
fn keeps_to_the_chosen_output() {
    let mut s = Stage::new(Permission::Granted);
    s.tell(Event::Enable(true));
    s.play(true);
    s.pass(1.0);
    s.tell(Event::Capture(Box::new(Capture { output: Some(("Headphones".into(), "Headphones".into())), ..Default::default() })));
    assert_eq!(s.status(), Status::Playing { output: "Headphones".into(), rate: 44100.0, silent: false });
    // What is chosen in macOS no longer matters.
    s.world.borrow_mut().output = Ok(device("Display", 48000.0));
    s.tell(Event::Devices);
    s.pass(1.0);
    assert_eq!(s.world.borrow().opened.len(), 2);
    // It goes: an error, and nothing on any other device.
    let phones = s.world.borrow_mut().outputs.pop().unwrap();
    s.tell(Event::Devices);
    assert_eq!(s.world.borrow().open, 0);
    s.pass(4.0);
    assert_eq!((s.status(), s.world.borrow().opened.len()), (Status::Error("Headphones is not connected.".into()), 2));
    // It comes back.
    s.world.borrow_mut().outputs.push(phones);
    s.tell(Event::Devices);
    s.pass(0.5);
    assert_eq!(s.plays_on().as_deref(), Some("Headphones"));
    s.tell(Event::Capture(Box::default()));
    assert_eq!(s.plays_on().as_deref(), Some("Display"));
}

#[test]
fn tells_what_there_is_only_while_somebody_looks() {
    let mut s = Stage::new(Permission::Unknown);
    s.world.borrow_mut().processes = vec![(1, "music", false)];
    s.pass(5.0);
    assert_eq!((s.follow.report(s.now).around, s.world.borrow().looks, s.due), (None, 0, None));
    // Also before it is switched on, and without a question to the user.
    s.tell(Event::Look(true));
    let first = s.follow.report(s.now).around.unwrap();
    assert_eq!((first.permission, first.apps.len(), first.outputs.len(), s.world.borrow().asked), (Permission::Unknown, 1, 2, 0));
    s.pass(4.1);
    assert_eq!(s.world.borrow().looks, 3);
    assert!(std::sync::Arc::ptr_eq(&first, s.follow.report(s.now).around.as_ref().unwrap()), "nothing new, nothing to redraw");
    s.world.borrow_mut().processes[0].2 = true;
    s.tell(Event::Playing);
    assert!(s.follow.report(s.now).around.unwrap().apps[0].plays, "at once");
    s.tell(Event::Look(false));
    assert_eq!((s.follow.report(s.now).around, s.due), (None, None));
    let looks = s.world.borrow().looks;
    s.pass(5.0);
    assert_eq!((s.world.borrow().looks, s.world.borrow().opened.len()), (looks, 0));
}

#[test]
fn power_efficiency_switches_background_block_after_grace() {
    let mut s = Stage::new(Permission::Granted);
    s.world.borrow_mut().playing = true;
    s.tell(Event::Enable(true));
    assert_eq!(s.world.borrow().opened.last().unwrap().1, 256);
    // Loud background mode with 1024-frame buffer: waits 5 s grace period, then resizes in place.
    s.tell(Event::Settings(Box::new(Settings { background: true, bg_block: 1024, ..Settings::default() })));
    s.pass(3.0);
    assert_eq!(s.world.borrow().resized, Vec::<usize>::new());
    assert_eq!(s.world.borrow().opened.len(), 1);
    s.pass(3.0);
    assert_eq!(s.world.borrow().resized, vec![1024]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1), "must never close/unmute route on resize");
    // Returning to foreground shrinks back to 256 in place without reopening.
    s.tell(Event::Settings(Box::new(Settings { background: false, bg_block: 1024, ..Settings::default() })));
    s.pass(0.2);
    assert_eq!(s.world.borrow().resized, vec![1024, 256]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1), "must never close/unmute route on shrink");
    // Quiet audio switches opportunistically after 2 s.
    s.world.borrow_mut().level = 0.0;
    s.tell(Event::Settings(Box::new(Settings { background: true, bg_block: 1024, ..Settings::default() })));
    s.pass(1.5);
    assert_eq!(s.world.borrow().resized, vec![1024, 256]);
    s.pass(1.0);
    assert_eq!(s.world.borrow().resized, vec![1024, 256, 1024]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1));
}

#[test]
fn shrink_waits_for_effects_ring_out_before_resizing() {
    let mut s = Stage::new(Permission::Granted);
    s.world.borrow_mut().playing = true;
    let apo = std::sync::Arc::new(load_apo("Preamp: -12 dB\nFilter 1: ON PK Fc 1000 Hz Gain 3 dB Q 1.0"));
    s.tell(Event::Settings(Box::new(Settings { apo: apo.clone(), background: false, bg_block: 1024, ..Settings::default() })));
    s.tell(Event::Enable(true));
    assert_eq!(s.world.borrow().opened.last().unwrap().1, 256);
    // Enter background and switch to 1024 in place.
    s.tell(Event::Settings(Box::new(Settings { apo: apo.clone(), background: true, bg_block: 1024, ..Settings::default() })));
    s.pass(5.5);
    assert_eq!(s.world.borrow().resized, vec![1024]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1));
    // Return to foreground: route stays open and shrinks cleanly after ring-out finishes.
    s.tell(Event::Settings(Box::new(Settings { apo, background: false, bg_block: 1024, ..Settings::default() })));
    s.pass(0.5);
    assert_eq!(s.world.borrow().resized, vec![1024, 256]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1));
}

#[test]
fn overload_gaps_step_up_block_in_place_and_restore_after_cooldown() {
    let mut s = Stage::new(Permission::Granted);
    let tick = |s: &mut Stage, secs: f64| {
        for _ in 0..secs as usize {
            s.world.borrow_mut().calls += 1;
            s.pass(1.0);
        }
    };
    s.world.borrow_mut().playing = true;
    s.tell(Event::Block(128));
    s.tell(Event::Enable(true));
    assert_eq!(s.world.borrow().opened.last().unwrap().1, 128);
    // First callback must have been seen before fault delta triggers step-up.
    tick(&mut s, 1.0);
    // Real gaps step 128 -> 256 -> 512 -> 1024 -> 2048 without closing the route.
    for (gap, want) in [(1, 256), (2, 512), (3, 1024), (4, 2048)] {
        s.world.borrow_mut().gaps = gap;
        tick(&mut s, 1.0);
        assert_eq!(*s.world.borrow().resized.last().unwrap(), want);
        assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1));
    }
    assert_eq!(s.world.borrow().resized, vec![256, 512, 1024, 2048]);
    // Each 45 s clean cooldown steps down one notch back to 128.
    for want in [1024, 512, 256, 128] {
        tick(&mut s, 48.0);
        assert_eq!(*s.world.borrow().resized.last().unwrap(), want);
    }
    assert_eq!(s.world.borrow().resized, vec![256, 512, 1024, 2048, 1024, 512, 256, 128]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1));
}

#[test]
fn resize_failure_is_reported_and_desk_stays_synced() {
    let mut s = Stage::new(Permission::Granted);
    let tick = |s: &mut Stage, secs: f64| {
        for _ in 0..secs as usize {
            s.world.borrow_mut().calls += 1;
            s.pass(1.0);
        }
    };
    s.world.borrow_mut().playing = true;
    s.world.borrow_mut().resize_err = Some("device refused".into());
    s.tell(Event::Enable(true));
    s.tell(Event::Settings(Box::new(Settings { background: true, bg_block: 1024, ..Settings::default() })));
    tick(&mut s, 6.0);
    assert!(matches!(s.follow.status(s.now), Status::Error(ref e) if e.contains("device refused")));
    assert_eq!(s.follow.report(s.now).facts.unwrap().block, 256);
    // Clearing the failure allows the retry after the 5 s backoff and clears the error status.
    s.world.borrow_mut().resize_err = None;
    tick(&mut s, 6.0);
    assert_eq!(s.world.borrow().resized, vec![1024]);
    assert_eq!(s.follow.report(s.now).facts.unwrap().block, 1024);
    assert!(matches!(s.follow.status(s.now), Status::Playing { .. }));
}

#[test]
fn folding_is_deferred_while_audio_load_is_high() {
    let mut s = Stage::new(Permission::Granted);
    s.world.borrow_mut().playing = true;
    let apo = std::sync::Arc::new(load_apo("Preamp: -6 dB\nFilter 1: ON PK Fc 1000 Hz Gain 4 dB Q 1.0"));
    s.tell(Event::Settings(Box::new(Settings { apo, ..Settings::default() })));
    s.tell(Event::Enable(true));
    // Simulate high callback load (75% CPU): folding must be deferred past CALM_IN_FRONT (4 s).
    s.world.borrow_mut().busy_share = 0.75;
    s.pass(6.0);
    assert!(matches!(s.follow.status(s.now), Status::Playing { .. }));
    assert!(s.world.borrow().resized.contains(&512), "proactive load step-up after 2 high-load pulses: {:?}", s.world.borrow().resized);
}

#[test]
fn proactive_high_load_steps_up_before_gaps_and_recovers() {
    let mut s = Stage::new(Permission::Granted);
    let tick = |s: &mut Stage, secs: f64| {
        for _ in 0..secs as usize {
            s.world.borrow_mut().calls += 1;
            s.pass(1.0);
        }
    };
    s.world.borrow_mut().playing = true;
    s.tell(Event::Settings(Box::new(Settings { background: true, bg_block: 0, ..Settings::default() })));
    s.tell(Event::Block(256));
    s.tell(Event::Enable(true));
    assert_eq!(s.world.borrow().opened.last().unwrap().1, 256);
    // One high-load pulse (>= 0.65) is not enough by itself.
    s.world.borrow_mut().busy_share = 0.70;
    tick(&mut s, 1.0);
    assert_eq!(s.world.borrow().resized, Vec::<usize>::new());
    // Polling speeds up to 1.0 s under pressure (> 0.35), so the second high-load pulse steps up promptly.
    assert!(s.due.is_some_and(|d| d - s.now <= 1.01), "expected <= 1.0 s poll under pressure, got {:?} (now={})", s.due, s.now);
    tick(&mut s, 1.0);
    assert_eq!(s.world.borrow().resized, vec![512]);
    // Dropping load lets the 45 s cooldown restore 256 in place without closing the route.
    s.world.borrow_mut().busy_share = 0.15;
    tick(&mut s, 48.0);
    assert_eq!(s.world.borrow().resized, vec![512, 256]);
    assert_eq!((s.world.borrow().opened.len(), s.world.borrow().open), (1, 1));
}
