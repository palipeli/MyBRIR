//! Core Audio as the controller (`follow`) sees it.

use std::time::{Duration, Instant};

use mac_audio::{borrow::{self, Borrow}, guard::Guard, hal, permission, output::{Output as Playing, Play}, route::{Mute, Process, Route, Source, Wiring}, watch::{Notice, Watch}};

use crate::{deck::{Deck, Feed}, follow::{Event, Output, Permission, Pulse, System}, mixer::Mixer, service::Tell, surround};

impl Process for Mixer {
    fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
        let second = (channels > 1) as usize;
        for ((frame, l), r) in input.chunks_exact(channels).zip(&mut *left).zip(&mut *right) {
            (*l, *r) = (frame[0], frame[second]);
        }
        Mixer::process(self, left, right);
    }
}

pub struct Real {
    guard: Guard,
    /// The answer and when it was asked for: it takes a message to another process.
    known: Option<(Permission, Instant)>,
    tell: Tell,
    watch: Watch,
}

impl Real {
    pub fn new(tell: Tell) -> Real {
        let notices = tell.clone();
        let watch = Watch::new(move |n| notices.event(match n {
            Notice::Devices => Event::Devices,
            Notice::Playing => Event::Playing,
            Notice::Restarted => Event::Restarted,
            Notice::Volume => Event::Tick,
        }));
        Real { guard: Guard::default(), known: None, tell, watch }
    }
}

/// A route, and what the device adds to the delay, in milliseconds.
pub struct Opened(Route, f32);

impl System for Real {
    type Route = Opened;

    fn permission(&mut self) -> Permission {
        if permission::asking() {
            return Permission::Asked;
        }
        if let Some((p, at)) = self.known {
            if at.elapsed() < Duration::from_millis(900) {
                return p;
            }
        }
        let p = match permission::state() {
            Some(permission::Permission::Denied) => Permission::Denied,
            Some(permission::Permission::Unknown) => Permission::Unknown,
            // `None`: this macOS does not tell, and asks by itself when the tap is read.
            Some(permission::Permission::Granted) | None => Permission::Granted,
        };
        self.known = Some((p, Instant::now()));
        p
    }

    fn ask(&mut self) {
        let tell = self.tell.clone();
        self.known = None;
        permission::ask(move |_| {
            tell.event(Event::Tick);
        });
    }

    fn output(&mut self) -> Result<Output, String> {
        output()
    }

    fn others_play(&mut self) -> bool {
        hal::others_play(&[std::process::id() as i32, self.guard.pid().unwrap_or(-1)])
    }

    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Opened, String> {
        let device = hal::device(output.id).map_err(|e| e.to_string())?;
        let mut why = None;
        // Split: the tap alone in its aggregate device. With the output device in it, one that has
        // a microphone too would need the permission for that as well.
        let route = Route::start(Source::Everything, Mute::WhileRead, &device, block as u32, Wiring::Split, |rate, block| match make(rate, block) {
            Ok(mixer) => Some(Box::new(mixer)),
            Err(e) => {
                why = Some(e);
                None
            }
        });
        let route = route.map_err(|e| why.unwrap_or_else(|| e.to_string()))?;
        let after = 1e3 * (route.buffer + hal::output_latency(device.id)) as f64 / route.rate;
        Ok(Opened(route, after as f32))
    }

    fn pulse(&mut self, Opened(route, after): &mut Opened) -> Pulse {
        pulse(route, *after)
    }

    fn guard(&mut self, uid: Option<&str>) {
        self.guard.set(uid);
    }

    fn refresh(&mut self) {
        self.watch.refresh();
    }
}

impl Play for Feed {
    fn play(&mut self, left: &mut [f32], right: &mut [f32]) {
        Feed::play(self, left, right);
    }
}

/// The same for tracks of our own: "others play" is that the deck does. No tap, so no permission and
/// nobody to unmute.
pub struct Tracks {
    deck: Deck,
    watch: Watch,
}

impl Tracks {
    pub fn new(tell: Tell, deck: Deck) -> Tracks {
        let watch = Watch::new(move |n| match n {
            Notice::Devices => tell.event(Event::Devices),
            Notice::Restarted => tell.event(Event::Restarted),
            Notice::Playing | Notice::Volume => {}
        });
        Tracks { deck, watch }
    }
}

impl System for Tracks {
    type Route = (Playing, f32);

    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn ask(&mut self) {}
    fn output(&mut self) -> Result<Output, String> {
        output()
    }
    fn others_play(&mut self) -> bool {
        self.deck.playing()
    }
    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Self::Route, String> {
        let device = hal::device(output.id).map_err(|e| e.to_string())?;
        let mut why = None;
        let route = Playing::start(&device, block as u32, |rate, block| match make(rate, block) {
            Ok(mixer) => Some(Box::new(self.deck.feed(rate, mixer))),
            Err(e) => {
                why = Some(e);
                None
            }
        });
        let route = route.map_err(|e| why.unwrap_or_else(|| e.to_string()))?;
        let after = 1e3 * (route.buffer + hal::output_latency(device.id)) as f64 / route.rate;
        Ok((route, after as f32))
    }
    fn pulse(&mut self, (route, after): &mut Self::Route) -> Pulse {
        // The deck's silence is no fault, so it always counts as heard.
        Pulse { calls: route.stats.calls.load(std::sync::atomic::Ordering::Relaxed), peak: 1.0, delay: [0.0, *after] }
    }
    fn guard(&mut self, _: Option<&str>) {}
    fn refresh(&mut self) {
        self.watch.refresh();
    }
}

fn output() -> Result<Output, String> {
    let d = hal::default_output().map_err(|e| e.to_string())?;
    if d.outputs == 0 || d.uid.starts_with("eu.kamikami.mybrir.") {
        return Err("There is no sound output.".into());
    }
    Ok(Output { id: d.id, uid: d.uid, name: d.name, rate: d.rate })
}

/// Live surround: macOS plays to BlackHole 16ch, whose channels go through the room to the device that
/// was in use before.
pub struct Surround {
    real: Real,
    borrow: Borrow<hal::Mac>,
    link: surround::Link,
}

/// A route, the service's side of its speakers, and the delay the device adds.
pub struct Heard(Route, surround::Side, f32);

impl Process for surround::Live {
    fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
        surround::Live::process(self, input, channels, left, right);
    }
}

impl Surround {
    /// `path`: where it is written down what has to be given back.
    pub fn new(tell: Tell, link: surround::Link, path: std::path::PathBuf) -> Surround {
        Surround { real: Real::new(tell), borrow: Borrow::new(hal::Mac, path), link }
    }

    fn device(&mut self) -> Result<hal::Device, String> {
        let uid = self.borrow.take()?;
        hal::device_by_uid(&uid).map_err(|e| e.to_string())
    }
}

impl System for Surround {
    type Route = Heard;

    fn permission(&mut self) -> Permission {
        self.real.permission()
    }
    fn ask(&mut self) {
        self.real.ask();
    }

    fn ready(&mut self) -> Result<(), String> {
        if !self.link.has_room() {
            return Err("The room's speakers are not ready.".into());
        }
        if !self.borrow.active() {
            // Told before anything is changed.
            let path = self.borrow.path().to_path_buf();
            self.real.guard.borrowed(Some(&path));
        }
        let heard = self.device()?;
        let hole = hal::device_by_uid(borrow::BLACKHOLE).map_err(|e| e.to_string())?;
        self.real.watch.also([Some(heard.id), Some(hole.id)]);
        self.link.set_volume(hal::volume(hole.id));
        Ok(())
    }

    fn rest(&mut self) {
        if !self.borrow.active() {
            return;
        }
        self.real.watch.also([None; 2]);
        match self.borrow.rest() {
            Ok(()) => self.real.guard.borrowed(None),
            // The guard, or the next start, tries it again.
            Err(e) => eprintln!("The sound output was not put back: {e}"),
        }
    }

    fn output(&mut self) -> Result<Output, String> {
        let d = self.device()?;
        Ok(Output { id: d.id, uid: d.uid, name: d.name, rate: d.rate })
    }

    fn others_play(&mut self) -> bool {
        self.real.others_play()
    }

    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Heard, String> {
        let device = hal::device(output.id).map_err(|e| e.to_string())?;
        let layout = borrow::Devices::layout(&hal::Mac, borrow::BLACKHOLE)?;
        let places = borrow::places(&layout).ok_or("BlackHole 16ch did not take the 7.1.4 speaker layout.")?;
        let source = Source::Stream { uid: borrow::BLACKHOLE.into(), stream: 0 };
        let (mut why, mut side, link) = (None, None, &self.link);
        // Nobody has to be muted: BlackHole makes no sound of its own.
        let route = Route::start(source, Mute::Never, &device, block as u32, Wiring::Split, |rate, block| {
            let made = make(rate, block).and_then(|mixer| surround::live(link, mixer, rate, block, places));
            match made {
                Ok((live, s)) => {
                    side = Some(s);
                    Some(Box::new(live))
                }
                Err(e) => {
                    why = Some(e);
                    None
                }
            }
        });
        let route = route.map_err(|e| why.unwrap_or_else(|| e.to_string()))?;
        if route.channels < 12 {
            return Err(format!("BlackHole 16ch gives {} channels, not 12.", route.channels));
        }
        let after = 1e3 * (route.buffer + hal::output_latency(device.id)) as f64 / route.rate;
        Ok(Heard(route, side.ok_or("No engine was made.")?, after as f32))
    }

    fn pulse(&mut self, route: &mut Heard) -> Pulse {
        route.1.update(&self.link);
        pulse(&route.0, route.2)
    }

    fn guard(&mut self, _: Option<&str>) {}
    fn refresh(&mut self) {
        self.real.refresh();
    }
}

fn pulse(route: &Route, after: f32) -> Pulse {
    use std::sync::atomic::Ordering::Relaxed;
    let s = &route.stats;
    let calls = s.calls.load(Relaxed);
    let queued = s.waiting.load(Relaxed) as f64 / calls.max(1) as f64 / route.rate * 1e3;
    let before = hal::ticks_to_ms(s.age.load(Relaxed)) + queued;
    Pulse { calls, peak: f32::from_bits(s.peak.swap(0, Relaxed)), delay: [before as f32, after] }
}
