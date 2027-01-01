//! The whole service on its own thread, with a simulated system: no sound.

use std::{sync::{atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}, mpsc::channel, Arc, Mutex}, time::{Duration, Instant}};

use mac_core::{follow::{Apps, Capture, Event, Output, Permission, Pulse, Status, System}, mixer::Mixer, scope::Scope, service::{Service, Tell}, simulated::{Simulated, LEVEL}, sound::Settings};

fn peak(scope: &Scope) -> f32 {
    let mut x = [0.0; 512];
    scope.last(0, &mut x);
    x.iter().fold(0.0, |m, x| m.max(x.abs()))
}

/// Looks again until it is so.
fn soon(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_edit_is_heard_while_it_plays() {
    let (playing, scope, (tell, reports)) = (Arc::new(AtomicBool::new(true)), Arc::new(Scope::default()), channel());
    let system = Simulated { plays: playing.clone(), ..Default::default() };
    let plain = Settings { limiter: false, ..Default::default() };
    let service = Service::with(move |_| system, plain.clone(), scope.clone(), move |r| tell.send(r.clone()).unwrap_or(()));
    scope.watch(true);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!((service.report().status, peak(&scope)), (Status::Off, 0.0));
    service.send(Event::Enable(true));
    soon("it plays", || matches!(service.report().status, Status::Playing { .. }) && (peak(&scope) - LEVEL).abs() < 0.001);
    assert!((scope.input() - LEVEL).abs() < 0.001);
    let sent = Instant::now();
    service.send(Event::Settings(Box::new(Settings { gain_db: -6.0, ..plain.clone() })));
    let want = LEVEL * 10f32.powf(-0.3);
    soon("the edit is heard", || (peak(&scope) - want).abs() < 0.001);
    assert!(sent.elapsed() < Duration::from_millis(300), "{:?}", sent.elapsed());
    playing.store(false, Relaxed);
    soon("it rests", || service.report().status == Status::Idle);
    assert_eq!((service.report().facts, peak(&scope), scope.input()), (None, 0.0, 0.0));
    drop(service);
    let seen: Vec<Status> = reports.iter().map(|r| r.status).collect();
    assert_eq!(seen.last(), Some(&Status::Idle));
}

/// Only listening in: the meters and a recording have the sound, and what goes to the output is silence. The work is told as well.
#[test]
fn listening_in_adds_nothing() {
    let (scope, system) = (Arc::new(Scope::default()), Simulated::default());
    system.plays.store(true, Relaxed);
    let (out, simulated) = (system.out.clone(), system.clone());
    let service = Service::with(move |_| simulated, Settings { limiter: false, ..Default::default() }, scope.clone(), |_| {});
    scope.watch(true);
    service.send(Event::Enable(true));
    soon("it is heard", || (f32::from_bits(out.load(Relaxed) as u32) - LEVEL).abs() < 0.001);
    soon("the work is told", || scope.work().0 > 0.0);
    assert!(scope.work().0 < 0.5 && scope.work().1 == 0, "{:?}", scope.work());
    service.send(Event::Capture(Box::new(Capture { listen: true, ..Default::default() })));
    soon("nothing of it goes out", || out.load(Relaxed) == 0 && (peak(&scope) - LEVEL).abs() < 0.001);
    assert!(system.opened.lock().unwrap().as_ref().is_some_and(|o| o.0.listen));
}

/// Counts what is asked of it. Like live surround once did, it sends a notice of its own when asked for the
/// output or to listen anew, and each of these calls takes a moment, as with Core Audio.
#[derive(Default)]
struct Seen {
    outputs: AtomicUsize,
    refreshes: AtomicUsize,
    /// What was opened and switched, in order.
    log: Mutex<Vec<String>>,
    /// Never to return from the next look.
    stuck: AtomicBool,
}

struct Noisy(Arc<Seen>, Tell);

impl Noisy {
    fn costly(&self) {
        std::thread::sleep(Duration::from_micros(100));
        self.1.event(Event::Devices);
    }
}

impl System for Noisy {
    type Route = ();
    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn ask(&mut self) {}
    fn output(&mut self, _: Option<&(String, String)>) -> Result<Output, String> {
        self.0.outputs.fetch_add(1, Relaxed);
        self.costly();
        Ok(Output { id: 1, uid: "noisy".into(), name: "Noisy".into(), rate: 48000.0 })
    }
    fn others_play(&mut self, _: &Apps) -> bool {
        while self.0.stuck.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
    fn open(&mut self, _: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<(), String> {
        make(output.rate, block)?;
        self.0.log.lock().unwrap().push(format!("open {block}"));
        Ok(())
    }
    fn pulse(&mut self, _: &mut ()) -> Pulse {
        Pulse { calls: self.0.outputs.load(Relaxed) as u64 + Instant::now().elapsed().subsec_nanos() as u64 + 1, peak: 1.0, ..Default::default() }
    }
    fn guard(&mut self, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn refresh(&mut self) {
        self.0.refreshes.fetch_add(1, Relaxed);
        self.costly();
    }
}

fn noisy() -> (Arc<Seen>, Service, Tell) {
    let (seen, (tell, told)) = (Arc::new(Seen::default()), channel());
    let system = seen.clone();
    let service = Service::with(move |t| { tell.send(t.clone()).unwrap(); Noisy(system, t) }, Settings::default(), Arc::new(Scope::default()), |_| ());
    (seen, service, told.recv().unwrap())
}

fn flood(tell: &Tell) {
    for i in 0..100_000 {
        tell.event(if i % 2 == 0 { Event::Devices } else { Event::Playing });
    }
}

#[test]
fn a_flood_of_notices_asks_little() {
    let (seen, service, tell) = noisy();
    service.send(Event::Enable(true));
    soon("it plays", || matches!(service.report().status, Status::Playing { .. }));
    let (outputs, refreshes, begun) = (seen.outputs.load(Relaxed), seen.refreshes.load(Relaxed), Instant::now());
    flood(&tell);
    std::thread::sleep(Duration::from_secs(1));
    let most = (begun.elapsed().as_secs_f64() * 10.0) as usize + 3;
    let (outputs, refreshes) = (seen.outputs.load(Relaxed) - outputs, seen.refreshes.load(Relaxed) - refreshes);
    assert!(outputs <= most && refreshes <= most, "{outputs} {refreshes} {most}");
    // Its own notices keep coming: the last is not lost.
    assert!(refreshes >= 5, "{refreshes}");
}

#[test]
fn quitting_overtakes_a_flood() {
    let (_, service, tell) = noisy();
    service.send(Event::Enable(true));
    soon("it plays", || matches!(service.report().status, Status::Playing { .. }));
    flood(&tell);
    let begun = Instant::now();
    drop(service);
    assert!(begun.elapsed() < Duration::from_millis(500), "{:?}", begun.elapsed());
}

#[test]
fn quitting_does_not_wait_for_ever() {
    let (seen, service, _) = noisy();
    seen.stuck.store(true, Relaxed);
    service.send(Event::Enable(true));
    std::thread::sleep(Duration::from_millis(100));
    let begun = Instant::now();
    drop(service);
    let took = begun.elapsed();
    seen.stuck.store(false, Relaxed);
    assert!(took >= Duration::from_millis(1900) && took < Duration::from_secs(4), "{took:?}");
}

#[test]
fn off_asks_nothing() {
    let (seen, service, tell) = noisy();
    flood(&tell);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((seen.outputs.load(Relaxed), seen.refreshes.load(Relaxed)), (0, 0));
    service.send(Event::Enable(true));
    soon("it plays", || matches!(service.report().status, Status::Playing { .. }));
    assert!(seen.refreshes.load(Relaxed) >= 1);
}

#[test]
fn the_switch_keeps_its_order() {
    let (seen, service, _) = noisy();
    for on in [true, false, true, false] {
        service.send(Event::Enable(on));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(service.report().status, Status::Off);
    for e in [Event::Block(256), Event::Enable(true), Event::Enable(false), Event::Block(1024), Event::Enable(true)] {
        service.send(e);
    }
    soon("it plays", || matches!(service.report().status, Status::Playing { .. }));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(seen.log.lock().unwrap().last().unwrap(), "open 1024");
}

#[test]
fn the_last_settings_win() {
    let (plays, scope) = (Arc::new(AtomicBool::new(true)), Arc::new(Scope::default()));
    let system = Simulated { plays, ..Default::default() };
    let service = Service::with(move |_| system, Settings { limiter: false, ..Default::default() }, scope.clone(), |_| ());
    scope.watch(true);
    for gain_db in (0..1000).map(|i| -12.0 - f64::from(i % 3)).chain([-6.0]) {
        service.send(Event::Settings(Box::new(Settings { limiter: false, gain_db: gain_db as _, ..Default::default() })));
    }
    service.send(Event::Enable(true));
    let want = LEVEL * 10f32.powf(-0.3);
    soon("the last is heard", || (peak(&scope) - want).abs() < 0.001);
}

#[test]
fn several_stuck_services_share_one_limit() {
    let ((a_seen, a, _), (b_seen, b, _)) = (noisy(), noisy());
    for (seen, service) in [(&a_seen, &a), (&b_seen, &b)] {
        seen.stuck.store(true, Relaxed);
        service.send(Event::Enable(true));
    }
    std::thread::sleep(Duration::from_millis(100));
    let begun = Instant::now();
    a.quit();
    b.quit();
    drop(a);
    drop(b);
    let took = begun.elapsed();
    a_seen.stuck.store(false, Relaxed);
    b_seen.stuck.store(false, Relaxed);
    assert!(took >= Duration::from_millis(1900) && took < Duration::from_secs(3), "{took:?}");
}
