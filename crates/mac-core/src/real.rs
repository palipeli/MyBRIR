//! Core Audio as the controller (`follow`) sees it.

use std::time::{Duration, Instant};

use mac_audio::{guard::Guard, hal, permission, output::{Output as Playing, Play}, route::{Mute, Process, Route, Source, Wiring}, watch::{Notice, Watch}};

use crate::{apps::Owners, deck::{Deck, Feed}, follow::{App, Apps, Capture, Event, Output, Permission, Pulse, System}, mixer::Mixer, service::Tell};

impl Process for Mixer {
    fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
        if channels == 2 {
            use simd::*;
            let n = left.len().min(right.len()).min(input.len() / 2);
            let src = input.as_ptr();
            let lp = left.as_mut_ptr();
            let rp = right.as_mut_ptr();
            let mut i = 0;
            while i + 4 <= n {
                // SAFETY: `i + 4 <= n` ensures 8 input floats and 4 left/right floats are in bounds.
                unsafe {
                    let a = v128_load(src.add(2 * i).cast());
                    let b = v128_load(src.add(2 * i + 4).cast());
                    v128_store(lp.add(i).cast(), i32x4_shuffle::<0, 2, 4, 6>(a, b));
                    v128_store(rp.add(i).cast(), i32x4_shuffle::<1, 3, 5, 7>(a, b));
                }
                i += 4;
            }
            while i < n {
                left[i] = input[2 * i];
                right[i] = input[2 * i + 1];
                i += 1;
            }
            return Mixer::process(self, left, right);
        }
        let second = (channels > 1) as usize;
        for ((frame, l), r) in input.chunks_exact(channels).zip(&mut *left).zip(&mut *right) {
            (*l, *r) = (frame[0], frame[second]);
        }
        Mixer::process(self, left, right);
    }

    fn process_fast<'a>(&'a mut self, input: &[f32], channels: usize, frames: usize) -> Option<(f32, &'a [f32], &'a [f32])> {
        if channels != 2 {
            return None;
        }
        self.process_interleaved_stereo(input, frames)
    }
}

pub struct Real {
    guard: Guard,
    /// The answer and when it was asked for: it takes a message to another process.
    known: Option<(Permission, Instant)>,
    tell: Tell,
    watch: Watch,
    owners: Owners,
    /// At the last look at the route sound came in: so somebody plays, and is allowed to be heard.
    sounds: bool,
}

impl Real {
    /// Ours and the guard's.
    fn own(&self) -> [i32; 2] {
        [std::process::id() as i32, self.guard.pid().unwrap_or(-1)]
    }

    pub fn new(tell: Tell) -> Real {
        let notices = tell.clone();
        let watch = Watch::new(move |n| notices.event(match n {
            Notice::Devices => Event::Devices,
            Notice::Playing => Event::Playing,
            Notice::Restarted => Event::Restarted,
        }));
        Real { guard: Guard::default(), known: None, tell, watch, owners: Owners::default(), sounds: false }
    }
}

/// A route, what the device adds to the delay, in milliseconds, and the processes that its tap names.
pub struct Opened(Route, f32, Vec<u32>);

impl System for Real {
    type Route = Opened;

    fn permission(&mut self) -> Permission {
        if permission::asking() {
            return Permission::Asked;
        }
        if let Some((p, at)) = self.known {
            // Taken away while it plays, only silence comes, which is told anyway.
            let good = if p == Permission::Granted { 10_000 } else { 900 };
            if at.elapsed() < Duration::from_millis(good) || self.sounds && p == Permission::Granted {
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

    fn output(&mut self, wished: Option<&(String, String)>) -> Result<Output, String> {
        self.watch.choose(wished.map(|w| w.0.as_str()));
        let Some((uid, name)) = wished else { return output() };
        // Not the one of macOS instead: who has chosen headphones does not want to hear it from the speakers.
        let d = hal::device_by_uid(uid).ok().filter(|d| d.outputs > 0).ok_or_else(|| format!("{name} is not connected."))?;
        Ok(Output { id: d.id, uid: d.uid, name: d.name, rate: d.rate })
    }

    /// All processes are asked only while nothing is heard: some dozen questions to another process, and this is looked at every second or two.
    fn others_play(&mut self, apps: &Apps) -> bool {
        std::mem::take(&mut self.sounds) || self.owners.plays(&self.own(), apps)
    }

    fn outdated(&mut self, Opened(_, _, named): &Opened, apps: &Apps) -> bool {
        self.owners.named(&self.own(), apps).iter().any(|(id, plays)| *plays && !named.contains(id))
    }

    fn apps(&mut self) -> Vec<App> {
        self.owners.list(&self.own())
    }

    fn outputs(&mut self) -> (Vec<Output>, Option<String>) {
        (hal::outputs().unwrap_or_default().into_iter().map(|d| Output { id: d.id, uid: d.uid, name: d.name, rate: d.rate }).collect(), output().ok().map(|o| o.uid))
    }

    fn open(&mut self, capture: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Opened, String> {
        let device = hal::device(output.id).map_err(|e| e.to_string())?;
        let mut why = None;
        // Split: the tap alone in its aggregate device. With the output device in it, one that has
        // a microphone too would need the permission for that as well.
        let named: Vec<u32> = self.owners.named(&self.own(), &capture.apps).into_iter().map(|n| n.0).collect();
        let source = match &capture.apps {
            Apps::All => Source::Everything,
            Apps::Only(_) => Source::Processes(named.clone()),
            Apps::Except(_) => Source::Except(named.clone()),
        };
        let mute = if capture.listen { Mute::Never } else { Mute::WhileRead };
        let route = Route::start(source, mute, &device, block as u32, Wiring::Split, |rate, block| match make(rate, block) {
            Ok(mixer) => Some(Box::new(mixer)),
            Err(e) => {
                why = Some(e);
                None
            }
        });
        let route = route.map_err(|e| why.unwrap_or_else(|| e.to_string()))?;
        let after = 1e3 * (route.buffer + hal::output_latency(device.id)) as f64 / route.rate;
        Ok(Opened(route, after as f32, named))
    }

    fn resize(&mut self, Opened(route, after, _): &mut Opened, block: usize) -> Result<usize, String> {
        let actual = route.resize(block as u32).map_err(|e| e.to_string())?;
        *after = (1e3 * (route.buffer + hal::output_latency(route.out_id())) as f64 / route.rate) as f32;
        Ok(actual as usize)
    }

    fn pulse(&mut self, Opened(route, after, _): &mut Opened) -> Pulse {
        let p = pulse(route, *after);
        self.sounds = p.peak > 0.0;
        p
    }

    fn guard(&mut self, uid: Option<&str>) -> Result<(), String> {
        // Closed: what was heard says nothing about now.
        self.sounds &= uid.is_some();
        self.guard.set(uid)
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
            Notice::Playing => {}
        });
        Tracks { deck, watch }
    }
}

impl System for Tracks {
    type Route = (Playing, u32, f32);

    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn ask(&mut self) {}
    fn output(&mut self, _: Option<&(String, String)>) -> Result<Output, String> {
        output()
    }
    fn others_play(&mut self, _: &Apps) -> bool {
        self.deck.playing()
    }
    fn open(&mut self, _: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Self::Route, String> {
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
        Ok((route, device.id, after as f32))
    }
    fn resize(&mut self, (route, device_id, after): &mut Self::Route, block: usize) -> Result<usize, String> {
        let actual = route.resize(block as u32).map_err(|e| e.to_string())?;
        *after = (1e3 * (route.buffer + hal::output_latency(*device_id)) as f64 / route.rate) as f32;
        Ok(actual as usize)
    }
    fn pulse(&mut self, (route, _, after): &mut Self::Route) -> Pulse {
        // The deck's silence is no fault, so it always counts as heard.
        Pulse { calls: route.stats.calls.load(std::sync::atomic::Ordering::Relaxed), peak: 1.0, delay: [0.0, *after], ..Default::default() }
    }
    fn guard(&mut self, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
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

fn pulse(route: &Route, after: f32) -> Pulse {
    use std::sync::atomic::Ordering::Relaxed;
    let s = &route.stats;
    let calls = s.calls.load(Relaxed);
    let queued = s.waiting.load(Relaxed) as f64 / calls.max(1) as f64 / route.rate * 1e3;
    let before = hal::ticks_to_ms(s.age.load(Relaxed)) + queued;
    Pulse {
        calls, peak: f32::from_bits(s.peak.swap(0, Relaxed)), delay: [before as f32, after],
        busy: hal::ticks_to_ms(s.ticks.load(Relaxed)) / 1e3, sound: s.frames.load(Relaxed) as f64 / route.rate, gaps: s.gaps.load(Relaxed),
        underruns: s.underruns.load(Relaxed), overruns: s.overruns.load(Relaxed), reserve: s.reserve.load(Relaxed) as usize,
    }
}
