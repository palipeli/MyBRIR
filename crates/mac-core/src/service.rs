//! The controller (`follow`) on a thread of its own: a device can take seconds to start, and nothing
//! else may wait for that.

use std::{
    sync::{mpsc::{channel, RecvTimeoutError, Sender}, Arc, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};

use crate::{follow::{Event, Follow, Report, Status, System}, scope::Scope, sound::Settings};

enum Message {
    Event(Event),
    Quit,
}

/// Tells the service what happened, from any thread.
#[derive(Clone)]
pub struct Tell(Sender<Message>);

impl Tell {
    pub fn event(&self, event: Event) {
        let _ = self.0.send(Message::Event(event));
    }
}

/// The running service. Dropping it gives the others their sound back and waits for that.
pub struct Service {
    tell: Tell,
    report: Arc<Mutex<Report>>,
    thread: Option<JoinHandle<()>>,
}

impl Service {
    /// With the real Core Audio. No device is touched before `Event::Enable`. `changed` is called on
    /// the service's thread whenever the report is another one.
    #[cfg(target_os = "macos")]
    pub fn start(settings: Settings, scope: Arc<Scope>, changed: impl Fn(&Report) + Send + 'static) -> Service {
        Service::with(crate::real::Real::new, settings, scope, changed)
    }

    /// For the tracks of a deck, with the real output.
    #[cfg(target_os = "macos")]
    pub fn tracks(deck: crate::deck::Deck, settings: Settings, scope: Arc<Scope>, changed: impl Fn(&Report) + Send + 'static) -> Service {
        Service::with(move |tell| crate::real::Tracks::new(tell, deck), settings, scope, changed)
    }

    /// Live surround, with the real Core Audio.
    #[cfg(target_os = "macos")]
    pub fn surround(link: crate::surround::Link, path: std::path::PathBuf, settings: Settings, scope: Arc<Scope>, changed: impl Fn(&Report) + Send + 'static) -> Service {
        Service::with(move |tell| crate::real::Surround::new(tell, link, path), settings, scope, changed)
    }

    /// With any system, which is made on the service's thread.
    pub fn with<S: System>(system: impl FnOnce(Tell) -> S + Send + 'static, settings: Settings, scope: Arc<Scope>, changed: impl Fn(&Report) + Send + 'static) -> Service {
        let (sender, inbox) = channel();
        let tell = Tell(sender);
        let report = Arc::new(Mutex::new(Report { status: Status::Off, facts: None }));
        let (told, shown) = (tell.clone(), report.clone());
        let thread = std::thread::Builder::new().name("sound".into()).spawn(move || {
            let mut follow = Follow::new(system(told), settings, scope);
            let begun = Instant::now();
            let (mut due, mut slept) = (None::<f64>, SleepClock::new());
            loop {
                let now = begun.elapsed().as_secs_f64();
                let message = match due {
                    None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    Some(due) => inbox.recv_timeout(Duration::from_secs_f64((due - now).max(0.0))),
                };
                let event = match message {
                    Ok(Message::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                    Ok(Message::Event(e)) => e,
                    Err(RecvTimeoutError::Timeout) => Event::Tick,
                };
                if matches!(event, Event::Devices | Event::Playing | Event::Restarted) {
                    follow.system.refresh();
                }
                let event = if event == Event::Tick && slept.has_slept() { Event::Restarted } else { event };
                let now = begun.elapsed().as_secs_f64();
                due = follow.step(event, now).map(|s| begun.elapsed().as_secs_f64() + s);
                let report = follow.report(now);
                let mut last = shown.lock().unwrap();
                if *last != report {
                    *last = report.clone();
                    drop(last);
                    changed(&report);
                }
            }
        });
        Service { tell, report, thread: thread.ok() }
    }

    pub fn send(&self, event: Event) {
        self.tell.event(event);
    }

    pub fn report(&self) -> Report {
        self.report.lock().unwrap().clone()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.tell.0.send(Message::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// `Instant` stands still while the Mac sleeps, the time of day does not.
struct SleepClock(Instant, SystemTime);

impl SleepClock {
    fn new() -> SleepClock {
        SleepClock(Instant::now(), SystemTime::now())
    }

    /// Since the last call.
    fn has_slept(&mut self) -> bool {
        let awake = self.0.elapsed();
        let day = self.1.elapsed().unwrap_or_default();
        *self = SleepClock::new();
        day > awake + Duration::from_secs(3)
    }
}
