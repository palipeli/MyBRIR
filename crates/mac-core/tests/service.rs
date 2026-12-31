//! The whole service on its own thread, with a simulated system: no sound.

use std::{sync::{atomic::{AtomicBool, Ordering::Relaxed}, mpsc::channel, Arc}, time::{Duration, Instant}};

use mac_core::{follow::{Event, Status}, scope::Scope, service::Service, simulated::{Simulated, LEVEL}, sound::Settings};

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
