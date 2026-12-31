//! The controller (`follow`) on a thread of its own: a device can take seconds to start, and nothing
//! else may wait for that.

use std::{
    sync::{atomic::{AtomicBool, Ordering::Relaxed}, mpsc::{channel, Receiver, RecvTimeoutError}, Arc, Condvar, Mutex, OnceLock, Weak},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};

use crate::{follow::{Event, Follow, Report, Status, System}, scope::Scope, sound::Settings};

/// Seconds between two turns that only notices ask for.
const GAP: f64 = 0.1;
/// Seconds from asking a service to quit until its thread is given up.
const PATIENCE: f64 = 2.0;

/// What waits for the thread. It is merged as it comes in, so a flood of notices takes no room and no time.
#[derive(Default)]
struct Inbox {
    /// Only the newest matter.
    settings: Option<Box<Settings>>,
    /// Switch, block, sleep and restart, in their order.
    ordered: Vec<Event>,
    devices: bool,
    playing: bool,
    tick: bool,
}

impl Inbox {
    /// Whether there is something new to wake for.
    fn put(&mut self, event: Event) -> bool {
        let restarts = self.ordered.contains(&Event::Restarted);
        match event {
            Event::Settings(s) => self.settings = Some(s),
            // A restart covers it.
            Event::Devices => return !restarts && !std::mem::replace(&mut self.devices, true),
            Event::Playing => return !std::mem::replace(&mut self.playing, true),
            Event::Tick => return !std::mem::replace(&mut self.tick, true),
            e if self.ordered.last() == Some(&e) => return false,
            e => {
                if e == Event::Restarted {
                    self.ordered.retain(|x| *x != Event::Restarted);
                    self.devices = false;
                }
                self.ordered.push(e);
            }
        }
        true
    }

    /// The user waits for these.
    fn urgent(&self) -> bool {
        self.settings.is_some() || self.ordered.iter().any(|e| *e != Event::Restarted)
    }

    fn noticed(&self) -> bool {
        self.devices || self.playing || self.tick || !self.ordered.is_empty()
    }
}

#[derive(Default)]
struct Shared {
    inbox: Mutex<Inbox>,
    wake: Condvar,
    /// Since when it is to quit, which goes before everything that waits.
    quit: OnceLock<Instant>,
}

impl Shared {
    fn quit(&self) {
        let _ = self.quit.set(Instant::now());
        // With the lock, so that the thread is not between looking and waiting.
        drop(self.inbox.lock().unwrap());
        self.wake.notify_one();
    }
}

/// All services that were started.
static ALL: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// Tells every service to quit, without waiting. Before the app drops several, one after the other: their
/// limits then run together and do not add up.
pub fn quit_all() {
    ALL.lock().unwrap().iter().filter_map(Weak::upgrade).for_each(|s| s.quit());
}

static LEFT: AtomicBool = AtomicBool::new(false);

/// Whether a thread was left behind in a call to Core Audio.
pub fn left_behind() -> bool {
    LEFT.load(Relaxed)
}

/// Tells the service what happened, from any thread.
#[derive(Clone)]
pub struct Tell(Arc<Shared>);

impl Tell {
    pub fn event(&self, event: Event) {
        if self.0.inbox.lock().unwrap().put(event) {
            self.0.wake.notify_one();
        }
    }
}

/// The running service. Dropping it gives the others their sound back and waits for that, for a while.
pub struct Service {
    tell: Tell,
    report: Arc<Mutex<Report>>,
    thread: Option<JoinHandle<()>>,
    done: Receiver<()>,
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
        let tell = Tell(Arc::default());
        let mut all = ALL.lock().unwrap();
        all.retain(|s| s.strong_count() > 0);
        all.push(Arc::downgrade(&tell.0));
        drop(all);
        let report = Arc::new(Mutex::new(Report { status: Status::Off, facts: None }));
        let (told, shown, shared) = (tell.clone(), report.clone(), tell.0.clone());
        let (finished, done) = channel();
        let thread = std::thread::Builder::new().name("sound".into()).spawn(move || {
            let mut follow = Follow::new(system(told), settings, scope);
            let begun = Instant::now();
            let (mut due, mut slept) = (None::<f64>, SleepClock::new());
            // Not before: a turn for notices alone.
            let mut gate = 0.0f64;
            'run: loop {
                let mut inbox = shared.inbox.lock().unwrap();
                let (mut taken, told_tick, now) = loop {
                    if shared.quit.get().is_some() {
                        break 'run;
                    }
                    let now = begun.elapsed().as_secs_f64();
                    let ticks = due.is_some_and(|d| d <= now);
                    let noticed = inbox.noticed();
                    if inbox.urgent() || noticed && now >= gate {
                        let mut taken = std::mem::take(&mut *inbox);
                        // A tick that was sent is a notice too: it shares their turn.
                        let told = taken.tick;
                        taken.tick |= ticks;
                        break (taken, told, now);
                    }
                    // Time alone: what was noticed waits for its turn.
                    if ticks {
                        break (Inbox { tick: true, ..Default::default() }, false, now);
                    }
                    let until = due.into_iter().chain(noticed.then_some(gate)).reduce(f64::min);
                    inbox = match until {
                        None => shared.wake.wait(inbox).unwrap(),
                        Some(t) => shared.wake.wait_timeout(inbox, Duration::from_secs_f64((t - now).max(0.0))).unwrap().0,
                    };
                };
                drop(inbox);
                if taken.tick && slept.has_slept() {
                    taken.put(Event::Restarted);
                    taken.tick = false;
                }
                let restarted = taken.ordered.contains(&Event::Restarted);
                let switched_on = taken.ordered.contains(&Event::Enable(true));
                let notices = restarted || taken.devices || taken.playing;
                if notices || told_tick {
                    gate = now + GAP;
                }
                // Off, nothing is listened to anew; switching on does it once.
                if switched_on || notices && follow.listens(restarted) {
                    follow.system.refresh();
                }
                let events = taken.settings.map(Event::Settings).into_iter()
                    .chain(taken.devices.then_some(Event::Devices))
                    .chain(taken.playing.then_some(Event::Playing))
                    .chain(taken.ordered)
                    .chain(taken.tick.then_some(Event::Tick));
                for event in events {
                    if shared.quit.get().is_some() {
                        break 'run;
                    }
                    let now = begun.elapsed().as_secs_f64();
                    due = follow.step(event, now).map(|s| begun.elapsed().as_secs_f64() + s);
                }
                let report = follow.report(begun.elapsed().as_secs_f64());
                let mut last = shown.lock().unwrap();
                if *last != report {
                    *last = report.clone();
                    drop(last);
                    changed(&report);
                }
            }
            follow.end();
            drop(follow);
            let _ = finished.send(());
        });
        Service { tell, report, thread: thread.ok(), done }
    }

    /// Asks the thread to quit and returns at once. Dropping still waits for it.
    pub fn quit(&self) {
        self.tell.0.quit();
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
        self.quit();
        let Some(t) = self.thread.take() else { return };
        let asked = self.tell.0.quit.get().map_or(Duration::ZERO, Instant::elapsed);
        if self.done.recv_timeout(Duration::from_secs_f64(PATIENCE).saturating_sub(asked)) == Err(RecvTimeoutError::Timeout) {
            // Stuck in a call to Core Audio. It is left behind and ends with the process. Its guard was not
            // told that there is nothing to do (`Follow::end`), so when our end closes the guard's input it
            // restarts the device, and the others are heard again.
            eprintln!("The sound thread does not answer. It is left behind.");
            LEFT.store(true, Relaxed);
            return;
        }
        let _ = t.join();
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
