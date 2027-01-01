//! The app as a person uses it, with the mouse, the wheel and the keyboard, while its memory and processor time are written down
//! twenty times a second: `MYBRIR_PART=usability`. Each step says how soon it was answered, what it cost, and what was wrong with it
//! for whoever wanted to do it: a control that is not there, not in sight, covered or too small, or that shows nothing for a click.
//! The sound is simulated. In DIR: `usage.csv` (each sample) and `steps.csv`. `JOURNEY=NAME`: only that one, and the first look.
//! `tools/usage.py DIR` draws both.

use std::{sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc, Mutex}, time::{Duration, Instant}};

use mac_core::simulated::Simulated;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType as E};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::NSString;
use webish::{dom::{document, window}, JsValue};

use crate::{check::{id, page, real, usage, wait, wheel}, window::PageView};

/// Seconds since the beginning, MB, processor seconds so far.
type Sample = [f64; 3];

struct Recorder {
    begun: Instant,
    samples: Arc<Mutex<Vec<Sample>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    fn new() -> Recorder {
        let (begun, samples, stop) = (Instant::now(), Arc::<Mutex<Vec<Sample>>>::default(), Arc::<AtomicBool>::default());
        let (to, stopped) = (samples.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("recorder".into()).spawn(move || {
            // `PEAK=MB STEP=NAME`: stops all of it as soon as such a step takes more, for `footprint` and `malloc_history`; `kill -CONT` goes on.
            let env = |k: &str| std::env::var(k).ok();
            let mut peak = env("PEAK").and_then(|p| p.parse::<f64>().ok()).zip(env("STEP"));
            while !stopped.load(Relaxed) {
                let (cpu, memory) = usage();
                to.lock().unwrap().push([begun.elapsed().as_secs_f64(), memory, cpu]);
                if peak.as_ref().is_some_and(|(most, step)| memory > *most && NOW.lock().unwrap().contains(step.as_str())) {
                    extern "C" {
                        fn kill(process: i32, signal: i32) -> i32;
                    }
                    println!("stopped at {memory:.1} MB, process {}", std::process::id());
                    peak = None;
                    // SAFETY: SIGSTOP, to this process.
                    unsafe { kill(std::process::id() as i32, 17) };
                }
                std::thread::sleep(Duration::from_millis(if peak.is_some() { 4 } else { 50 }));
            }
        });
        Recorder { begun, samples, stop, thread: thread.ok() }
    }

    fn end(&mut self) -> Vec<Sample> {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        std::mem::take(&mut self.samples.lock().unwrap())
    }
}

/// The step that is being done.
pub static NOW: Mutex<String> = Mutex::new(String::new());

struct Step {
    journey: &'static str,
    name: String,
    from: f64,
    to: f64,
    /// Milliseconds until the picture of what it does was made, and the longest frame after it.
    answer: Option<f64>,
    longest: f64,
    frames: u32,
    /// Of the heap what is in use at its end, in MB: the rest of what it takes is free and not given back yet.
    used: f64,
}

struct Person<'a> {
    app: &'a NSApplication,
    view: &'a PageView,
    recorder: Recorder,
    steps: Vec<Step>,
    /// What was not as a person needs it, and where.
    trouble: Vec<String>,
    journey: &'static str,
    /// Of the present step.
    answer: Option<f64>,
}

/// The first of them that is shown, or else the first.
fn find(what: &str) -> JsValue {
    let all = document().call("querySelectorAll", &[what.into()]).unwrap_or_default();
    let all: Vec<JsValue> = (0..webish::object::length(&all)).map(|i| all.get(&i.to_string())).collect();
    let shown = |e: &&JsValue| e.call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number() > 0.0;
    all.iter().find(shown).or(all.first()).cloned().unwrap_or_default()
}

impl Person<'_> {
    fn says(&mut self, what: String) {
        let what = format!("{}: {what}", self.journey);
        if !self.trouble.contains(&what) {
            self.trouble.push(what);
        }
    }

    /// The part of an element that is in the window; `None` and a note if a person could not use it there.
    fn place(&mut self, what: &str) -> Option<kurbo::Rect> {
        let seen = page(self.view, || {
            let e = find(what);
            if !e.is_truthy() {
                return None;
            }
            // With a label around it that can be clicked as well.
            let label = e.call("closest", &[".tick".into()]).ok().filter(JsValue::is_truthy);
            let r = label.as_ref().unwrap_or(&e).call("getBoundingClientRect", &[]).unwrap_or_default();
            let n = |k: &str| r.get(k).number();
            let all = kurbo::Rect::new(n("left"), n("top"), n("right"), n("bottom"));
            let mut seen = all.intersect(kurbo::Rect::new(0.0, 0.0, window().get("innerWidth").number(), window().get("innerHeight").number()));
            // Nor is it seen outside of what scrolls or cuts off around it.
            for p in std::iter::successors(Some(e.get("parentElement")), |p| Some(p.get("parentElement"))).take_while(JsValue::is_truthy) {
                let style = window().call("getComputedStyle", &[p.clone()]).unwrap_or_default();
                if ["overflow-x", "overflow-y"].iter().any(|k| !["visible", ""].contains(&style.call("getPropertyValue", &[(*k).into()]).unwrap_or_default().text().as_str())) {
                    let r = p.call("getBoundingClientRect", &[]).unwrap_or_default();
                    let r = kurbo::Rect::new(r.get("left").number(), r.get("top").number(), r.get("right").number(), r.get("bottom").number());
                    // One that is only its contents has no box.
                    if r.width() > 0.0 || r.height() > 0.0 {
                        seen = seen.intersect(r);
                    }
                }
            }
            Some((all, seen, webish::dom::node_of(&e), e.get("disabled").is_truthy()))
        });
        let Some((all, seen, node, off)) = seen else {
            self.says(format!("there is no {what}"));
            return None;
        };
        if seen.width() < 2.0 || seen.height() < 2.0 {
            self.says(format!("{what} is not in sight"));
            return None;
        }
        if off {
            self.says(format!("{what} is switched off"));
        }
        // Points on the screen: macOS's own small controls are 16 to 20 high.
        let small = all.height().min(all.width()) * crate::window::ZOOM;
        if small < 15.0 {
            self.says(format!("{what} is only {small:.0} points wide or high"));
        }
        let p = seen.center();
        let doc = self.view.state().doc.borrow();
        let hit = doc.hit(p.x as f32, p.y as f32).map(|h| h.node_id);
        let up = std::iter::successors(hit, |n| doc.get_node(*n).and_then(|n| n.parent));
        let there = up.clone().any(|n| Some(n) == node) || up.clone().any(|n| doc.get_node(n).and_then(|n| n.element_data()).is_some_and(|e| &*e.name.local == "label"));
        let by = up.filter_map(|n| doc.get_node(n).and_then(|n| n.element_data()).and_then(|e| e.id.as_ref().map(|i| i.to_string()))).next();
        drop(doc);
        if !there {
            self.says(format!("{what} is covered by {}", by.unwrap_or_else(|| "something".into())));
        }
        Some(seen)
    }

    /// A press of the mouse in its middle, and how long the answer's picture takes.
    fn click(&mut self, what: &str) {
        let Some(r) = self.place(what) else { return };
        self.click_at(r.center());
    }

    fn click_at(&mut self, p: kurbo::Point) {
        real(self.view, E::MouseMoved, (p.x, p.y));
        wait(self.app, 0.03);
        let begun = Instant::now();
        real(self.view, E::LeftMouseDown, (p.x, p.y));
        real(self.view, E::LeftMouseUp, (p.x, p.y));
        self.view.refresh();
        let took = begun.elapsed().as_secs_f64() * 1e3;
        self.answer = Some(self.answer.map_or(took, |a| a.max(took)));
        wait(self.app, 0.25);
    }

    /// At 60 steps a second, as a hand with a mouse.
    fn drag(&mut self, from: kurbo::Point, to: kurbo::Point, seconds: f64) {
        real(self.view, E::MouseMoved, (from.x, from.y));
        wait(self.app, 0.05);
        real(self.view, E::LeftMouseDown, (from.x, from.y));
        let n = (seconds * 60.0) as usize;
        for i in 1..=n {
            // Slow at both ends.
            let k = 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / n as f64).cos();
            let p = from.lerp(to, k);
            real(self.view, E::LeftMouseDragged, (p.x, p.y));
            wait(self.app, 1.0 / 60.0);
        }
        real(self.view, E::LeftMouseUp, (to.x, to.y));
    }

    /// A slider from where it is to this share of its length. Its value has to be another one then.
    fn slide(&mut self, what: &str, share: f64, seconds: f64) {
        let Some(r) = self.place(what) else { return };
        let value = |p: &Person| page(p.view, || { let e = find(what); let n = |k: &str| e.get(k).text().parse::<f64>().unwrap_or(0.0); (n("value"), n("min"), n("max")) });
        let (before, min, max) = value(self);
        // The knob's middle moves within the slider by its own width less.
        let at = |k: f64| kurbo::Point::new(r.x0 + 12.0 + (r.width() - 24.0) * k, r.center().y);
        self.drag(at(((before - min) / (max - min).max(1e-9)).clamp(0.0, 1.0)), at(share), seconds);
        if value(self).0 == before {
            self.says(format!("{what} stays at {before} when it is dragged"));
        }
    }

    fn scroll(&mut self, what: &str, by: f64, seconds: f64) {
        let Some(r) = self.place(what) else { return };
        let (p, n) = (r.center(), (seconds * 60.0) as usize);
        real(self.view, E::MouseMoved, (p.x, p.y));
        for _ in 0..n {
            wheel(self.view, p.x, p.y, -by / n as f64);
            wait(self.app, 1.0 / 60.0);
        }
    }

    /// What is in a field is written over by what comes next.
    fn choose_all(&mut self, what: &str) {
        self.click(what);
        page(self.view, || {
            let e = find(what);
            e.set("value", "");
            let _ = e.call("dispatchEvent", &[webish::dom::event("input", true)]);
        });
    }

    /// With the keyboard, into the field that was clicked.
    fn write(&mut self, text: &str) {
        for c in text.chars() {
            let (s, code) = (NSString::from_str(&c.to_string()), if c == '\r' { 36 } else { 0 });
            let Some(number) = self.view.window().map(|w| w.windowNumber()) else { return };
            let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                E::KeyDown, CGPoint { x: 0.0, y: 0.0 }, NSEventModifierFlags::empty(), 0.0, number, None, &s, &s, false, code,
            );
            if let Some(e) = e {
                self.view.keyDown(&e);
            }
            wait(self.app, 0.07);
        }
    }

    /// Something is done, and then looked at for some seconds.
    fn step(&mut self, name: &str, look: f64, f: impl FnOnce(&mut Self)) {
        let from = self.recorder.begun.elapsed().as_secs_f64();
        *NOW.lock().unwrap() = name.into();
        crate::window::LONGEST.set(0.0);
        self.view.state().spent.take();
        self.answer = None;
        f(self);
        wait(self.app, look);
        let to = self.recorder.begun.elapsed().as_secs_f64();
        self.steps.push(Step { journey: self.journey, name: name.into(), from, to, answer: self.answer, longest: crate::window::LONGEST.get() * 1e3, frames: self.view.state().spent.take().0, used: crate::check::heap().0 });
    }

    /// The question whether to store the datasets, if it is there.
    fn not_now(&mut self) {
        if page(self.view, || id("dataAskNo").call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number()) > 1.0 {
            self.click("#dataAskNo");
        }
    }

    /// Whether the page says an error, or what it says has to be.
    fn errors(&mut self) {
        let said = page(self.view, || {
            let l = document().call("querySelectorAll", &["#toastContainer > *".into()]).unwrap_or_default();
            (0..webish::object::length(&l)).map(|i| l.get(&i.to_string())).filter(|t| t.get("className").text().contains("rose")).map(|t| t.get("textContent").text().trim().to_string()).collect::<Vec<_>>()
        });
        said.into_iter().for_each(|t| self.says(format!("the page says \"{t}\"")));
    }
}

/// `dir`: for the two tables.
pub fn usability(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    let Some(frame) = view.window() else { return };
    let root = crate::check::project();
    let data = format!("{root}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data");
    if !std::path::Path::new(&data).exists() {
        return check(false, "the usability test needs the datasets: run tests/ash-golden.sh once".into());
    }
    page(view, || webish::net::set_network(move |url| crate::check::local(&data, url)));
    // Nobody answers dialogs of macOS here.
    crate::logic::catch_saved();
    let only = std::env::var("JOURNEY").unwrap_or_default();
    let wanted = |name: &str| only.is_empty() || only == name;
    let mut p = Person { app, view, recorder: Recorder::new(), steps: Vec::new(), trouble: Vec::new(), journey: "start", answer: None };

    p.step("at rest", 4.0, |_| ());
    other.plays.store(true, Relaxed);
    other.lively.store(true, Relaxed);
    p.step("the capture on", 1.0, |p| {
        p.click("#uiTabBtn-live");
        p.click("#liveInputToggleBtn");
    });
    p.step("the graph, looked at", 7.0, |p| p.click("#uiTabBtn-analyze"));

    if wanted("eq") {
        p.journey = "eq";
        p.step("a filter dragged on the graph", 0.5, |p| {
            let Some(r) = p.place("#frCanvas") else { return };
            let at = |x: f64, y: f64| kurbo::Point::new(r.x0 + 54.0 + (r.width() - 74.0) * x, r.y0 + 28.0 + (r.height() - 64.0) * y);
            p.drag(at(0.3, 0.5), at(0.55, 0.3), 1.5);
        });
        p.step("the list of filters scrolled", 0.5, |p| p.scroll("#effeTuneWorkbenchContainer", 900.0, 1.5));
        p.step("and back", 0.3, |p| p.scroll("#effeTuneWorkbenchContainer", -900.0, 0.8));
        p.step("a filter off and on", 0.3, |p| {
            // All the way up, as a hand turns the wheel until nothing moves any more.
            p.scroll("#bottomDrawer", -6000.0, 0.5);
            p.click("#peq-en-5-0");
            p.click("#peq-en-5-0");
        });
        p.step("undo and redo", 0.5, |p| {
            p.click("#undoBtn");
            p.click("#redoBtn");
        });
        p.step("DSP off and on", 0.5, |p| {
            p.click("#audioDspToggleBtn");
            p.click("#audioDspToggleBtn");
        });
        p.step("at rest after it", 6.0, |_| ());
        p.errors();
    }

    if wanted("room") {
        p.journey = "room";
        p.step("the drawer opened", 1.0, |p| p.click("[data-drawer=room]"));
        // The question about the datasets comes with its first opening.
        p.step("asked once, answered", 0.6, |p| p.not_now());
        p.step("the list of rooms", 0.8, |p| p.click("[data-room-open=space]"));
        p.step("searched by name", 0.8, |p| {
            p.click("#roomSearch");
            p.write("AS-015");
        });
        // Only rooms that the tests have on this Mac: nothing comes from the network here.
        p.step("a room chosen", 2.5, |p| p.click("#roomList button"));
        p.step("another one", 2.5, |p| {
            p.choose_all("#roomSearch");
            p.write("AS-043");
            wait(p.app, 0.4);
            p.click("#roomList button");
        });
        p.step("back", 0.4, |p| p.click("#roomBack"));
        p.step("the direct sound made louder", 1.5, |p| p.slide("#ashDirectGainSlider", 0.8, 1.2));
        p.step("speakers wider apart", 1.5, |p| {
            p.click("[data-room-open=speakers]");
            p.click("#roomBack");
        });
        p.step("the drawer closed, listened", 8.0, |p| p.click("[data-drawer=files]"));
        p.errors();
    }

    if wanted("effects") {
        p.journey = "effects";
        p.step("the menu opened", 0.6, |p| p.click("#effetunePopoverBtn"));
        p.step("an effect added", 0.8, |p| p.click("#effectAddList button"));
        p.step("the menu scrolled", 0.3, |p| p.scroll("#effetunePopover", 500.0, 0.8));
        p.step("closed", 0.5, |p| p.click("#effetunePopoverBtn"));
        p.step("undone", 0.5, |p| p.click("#undoBtn"));
        p.step("curves chosen", 0.5, |p| {
            p.click("#displayPopoverBtn");
            p.click("#displayPopoverBtn");
        });
        p.errors();
    }

    if wanted("spatial") {
        p.journey = "spatial";
        let song = format!("{dir}/spatial.ec3");
        let one = std::fs::read(format!("{root}/tests/joc/joc.lifecycle.ec3")).unwrap_or_default();
        let _ = std::fs::write(&song, one.repeat(5));
        p.step("the page opened", 1.0, |p| p.click("#uiTabBtn-spatial"));
        p.step("a track dropped and played", 6.0, |p| {
            let Some(r) = p.place("#spatialSpeakerStage") else { return };
            let c = r.center();
            p.view.files_at(Some(CGPoint { x: c.x, y: c.y }), Some(vec![song.into()]));
            wait(p.app, 1.0);
            let plays = |p: &Person| page(p.view, || !id("spatialPauseIcon").get("className").text().split(' ').any(|c| c == "hidden"));
            if !plays(p) {
                p.click("#spatialPlayPauseBtn");
            }
            let end = Instant::now() + Duration::from_secs(15);
            while !plays(p) && Instant::now() < end {
                wait(p.app, 0.05);
            }
            if !plays(p) {
                p.says("the track does not play".into());
            }
        });
        // It may come here as well, if the room's part was left out.
        p.not_now();
        wait(p.app, 0.4);
        p.step("the stage turned", 1.0, |p| {
            let Some(r) = p.place("#spatialSpeakerStage") else { return };
            let c = r.center();
            p.drag(c + (-250.0, 180.0), c + (200.0, 120.0), 1.5);
        });
        p.step("its drawers", 0.6, |p| {
            p.click("[data-drawer=renderer]");
            p.click("[data-drawer=playlist]");
        });
        p.step("listened", 5.0, |_| ());
        p.step("paused", 5.0, |p| p.click("#spatialPlayPauseBtn"));
        p.errors();
    }

    if wanted("settings") {
        p.journey = "settings";
        p.step("opened", 0.8, |p| p.click("#settingsBtn"));
        p.step("all its pages", 0.4, |p| {
            let n = page(p.view, || webish::object::length(&document().call("querySelectorAll", &["#settingsPages button".into()]).unwrap_or_default()));
            (1..=n).for_each(|i| p.click(&format!("#settingsPages button:nth-of-type({i})")));
            p.click("#settingsPages button:nth-of-type(1)");
        });
        p.step("the light theme", 1.0, |p| p.click("#settingsPanel [data-set=theme][data-value=light]"));
        p.step("and the dark one", 1.0, |p| p.click("#settingsPanel [data-set=theme][data-value=dark]"));
        p.step("closed", 0.6, |p| p.click("#settingsClose"));
        p.errors();
    }

    if wanted("window") {
        p.journey = "window";
        p.step("back to the graph", 1.0, |p| p.click("#uiTabBtn-analyze"));
        let size = |w: f64, h: f64| frame.setContentSize(CGSize { width: w, height: h });
        p.step("made smaller by its edge", 1.0, |p| (0..60).for_each(|i| {
            size(1440.0 - 9.0 * i as f64, 900.0 - 3.0 * i as f64);
            wait(p.app, 1.0 / 60.0);
        }));
        p.step("and large again", 1.0, |p| (0..60).rev().for_each(|i| {
            size(1440.0 - 9.0 * i as f64, 900.0 - 3.0 * i as f64);
            wait(p.app, 1.0 / 60.0);
        }));
        p.step("covered by another", 9.0, |p| crate::system::seen(p.view, false, false));
        p.step("in front again", 1.0, |p| {
            let begun = Instant::now();
            crate::system::seen(p.view, true, true);
            p.answer = Some(begun.elapsed().as_secs_f64() * 1e3);
        });
    }

    p.journey = "end";
    p.step("the graph after all of it", 9.0, |p| if page(p.view, || id("uiTabBtn-analyze").get("getBoundingClientRect").is_truthy()) { p.click("#uiTabBtn-analyze") });
    p.step("nothing plays any more", 8.0, |_| {
        other.plays.store(false, Relaxed);
    });

    let samples = p.recorder.end();
    let table: String = samples.iter().map(|[t, m, c]| format!("{t:.3},{m:.2},{c:.4}\n")).collect();
    let _ = std::fs::write(format!("{dir}/usage.csv"), format!("seconds,megabytes,processor_seconds\n{table}"));
    let mut lines = String::from("journey,step,from,to,answer_ms,longest_frame_ms,frames,processor_percent,megabytes_most,megabytes_end\n");
    println!("     {:<10} {:<32} {:>9} {:>9} {:>7} {:>8} {:>8} {:>8} {:>8}", "journey", "step", "answer ms", "frame ms", "frames", "CPU %", "MB most", "MB end", "of heap");
    for s in &p.steps {
        let within: Vec<&Sample> = samples.iter().filter(|x| x[0] >= s.from && x[0] <= s.to).collect();
        let (Some(a), Some(b)) = (within.first(), within.last()) else { continue };
        let (cpu, most) = (100.0 * (b[2] - a[2]) / (b[0] - a[0]).max(1e-3), within.iter().map(|x| x[1]).fold(0.0, f64::max));
        let answer = s.answer.map_or("-".into(), |a| format!("{a:.0}"));
        println!("     {:<10} {:<32} {:>9} {:>9.0} {:>7} {:>8.1} {:>8.1} {:>8.1} {:>8.1}", s.journey, s.name, answer, s.longest, s.frames, cpu, most, b[1], s.used);
        lines += &format!("{},\"{}\",{:.3},{:.3},{},{:.1},{},{cpu:.2},{most:.1},{:.1}\n", s.journey, s.name, s.from, s.to, s.answer.map_or(String::new(), |a| format!("{a:.1}")), s.longest, s.frames, b[1]);
    }
    let _ = std::fs::write(format!("{dir}/steps.csv"), lines);
    p.trouble.iter().for_each(|t| println!("     trouble: {t}"));
    check(p.trouble.is_empty(), format!("{} things in the way of who uses it", p.trouble.len()));
    let slow: Vec<String> = p.steps.iter().filter(|s| s.answer.is_some_and(|a| a > 50.0)).map(|s| format!("{} {} ({:.0} ms)", s.journey, s.name, s.answer.unwrap_or(0.0))).collect();
    check(slow.is_empty(), format!("every click shows its answer within 50 ms; not {slow:?}"));
}

/// Used for a long time: rounds of all that takes memory, each followed by a rest. What it holds then must not grow, and has to be little.
/// `ROUNDS=4`. `ONLY=eq`, `headphones`, `room`, `effects`, `settings`, `spatial`, `capture` or `window`: rounds of that alone, to find what stays.
/// `HOLD=1`: waits at the end, for `footprint`, `heap` and `malloc_history`.
pub fn long_use(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    let Some(frame) = view.window() else { return };
    let root = crate::check::project();
    let data = format!("{root}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data");
    if !std::path::Path::new(&data).exists() {
        return check(false, "long use needs the datasets: run tests/ash-golden.sh once".into());
    }
    page(view, || webish::net::set_network(move |url| crate::check::local(&data, url)));
    crate::logic::catch_saved();
    let only = std::env::var("ONLY").unwrap_or_default();
    let wanted = |name: &str| only.is_empty() || only == name;
    let rounds = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(4);
    let mut p = Person { app, view, recorder: Recorder::new(), steps: Vec::new(), trouble: Vec::new(), journey: "long use", answer: None };
    // A paused track is held for 15 seconds, the tables of an analysis for 20.
    let rest = |name: &str| {
        wait(app, if name == "at first" { 8.0 } else { 22.0 });
        let ((used, held), all) = (crate::check::heap(), usage().1);
        println!("     {name:<12} {all:>6.1} MB: heap {used:>5.1} in use, {held:>5.1} held, pictures {:>5.1}", view.pictures() as f64 / 1048576.0);
        // `BOXES=1`: how many nodes of each part of the page have styles and boxes.
        if std::env::var_os("BOXES").is_some() {
            let doc = view.state().doc.borrow();
            let mut parts: Vec<([usize; 3], String)> = doc.tree().iter().filter_map(|(k, n)| n.element_data().and_then(|e| e.id.as_ref().map(|i| (k, i.to_string())))).map(|(k, id)| {
                let (mut c, mut open) = ([0; 3], vec![k]);
                while let Some(n) = open.pop().and_then(|n| doc.get_node(n)) {
                    let (styles, boxes) = n.is_laid_out();
                    c = [c[0] + 1, c[1] + styles as usize, c[2] + boxes as usize];
                    open.extend(n.children.iter().copied());
                }
                (c, id)
            }).collect();
            parts.sort_by_key(|p| std::cmp::Reverse(p.0[1]));
            println!("BOXES {name}: {}", parts.iter().filter(|p| p.0[0] > 12).map(|(c, id)| format!("{id} {} {} {}", c[0], c[1], c[2])).collect::<Vec<_>>().join("; "));
        }
        if std::env::var_os("DETAILS").is_some() {
            let (used, pages) = crate::memory::held();
            println!("       MB: {}; small blocks {:.1} in {:.1}", view.pictures_by_part(), used as f64 / 1048576.0, pages as f64 / 1048576.0);
        }
        all
    };
    other.plays.store(true, Relaxed);
    other.lively.store(true, Relaxed);
    p.click("#uiTabBtn-live");
    p.click("#liveInputToggleBtn");
    p.click("#uiTabBtn-analyze");
    crate::system::seen(view, true, true);
    // The question about the datasets comes with the first opening of the drawer.
    p.click("[data-drawer=room]");
    wait(app, 0.4);
    p.not_now();
    p.click("[data-drawer=files]");
    let song = format!("{dir}/spatial.ec3");
    let _ = std::fs::write(&song, std::fs::read(format!("{root}/tests/joc/joc.lifecycle.ec3")).unwrap_or_default().repeat(5));
    let first = rest("at first");
    let mut after = Vec::new();
    // Each action's name, and from when to when it was done.
    let parts = std::cell::RefCell::new(Vec::<(&str, f64, f64)>::new());
    let begun = p.recorder.begun;
    let done = |name: &'static str| {
        let from = parts.borrow().last().map_or(0.0, |x| x.2);
        parts.borrow_mut().push((name, from, begun.elapsed().as_secs_f64()));
    };
    for round in 0..rounds {
        // As in the app, where each event has a pool of its own; and what a round saved is not ours to keep.
        objc2::rc::autoreleasepool(|_| {
        crate::logic::catch_saved();
        if wanted("eq") {
            *NOW.lock().unwrap() = "eq".into();
            p.click("#uiTabBtn-analyze");
            if let Some(r) = p.place("#frCanvas") {
                let at = |x: f64, y: f64| kurbo::Point::new(r.x0 + 54.0 + (r.width() - 74.0) * x, r.y0 + 28.0 + (r.height() - 64.0) * y);
                let (a, b) = (at(0.3 + 0.05 * round as f64, 0.5), at(0.55, 0.3));
                p.drag(a, b, 0.8);
            }
            p.scroll("#effeTuneWorkbenchContainer", 900.0, 0.6);
            p.scroll("#effeTuneWorkbenchContainer", -900.0, 0.4);
            p.click("#undoBtn");
            p.click("#redoBtn");
            p.click("#undoBtn");
            done("eq");
        }
        if wanted("headphones") {
            *NOW.lock().unwrap() = "headphones".into();
            p.click("#uiTabBtn-analyze");
            p.click("[data-drawer=headphones]");
            p.choose_all("#hpSearch");
            p.write(["hd 600", "blessing", "dt 990", "sundara"][round % 4]);
            wait(app, 0.3);
            p.click("#hpRows [data-model]");
            p.scroll("#hpList", 2000.0, 0.5);
            p.click("#hpAutoEq");
            wait(app, 0.5);
            p.click("#undoBtn");
            p.click("[data-drawer=files]");
            done("headphones");
        }
        if wanted("room") {
            *NOW.lock().unwrap() = "room".into();
            p.click("#uiTabBtn-analyze");
            p.click("[data-drawer=room]");
            p.click("[data-room-open=space]");
            for room in [["AS-015", "AS-043"], ["AS-006", "AS-015"]][round % 2] {
                p.choose_all("#roomSearch");
                p.write(room);
                wait(app, 0.4);
                p.click("#roomList button");
                wait(app, 1.8);
            }
            p.click("#roomBack");
            p.slide("#ashDirectGainSlider", [0.8, 0.4][round % 2], 0.6);
            wait(app, 1.0);
            p.click("[data-drawer=files]");
            done("room");
        }
        if wanted("effects") {
            *NOW.lock().unwrap() = "effects".into();
            p.click("#uiTabBtn-analyze");
            p.click("#effetunePopoverBtn");
            p.click("#effectAddList button");
            p.scroll("#effetunePopover", 500.0, 0.4);
            p.click("#effetunePopoverBtn");
            p.click("#undoBtn");
            done("effects");
        }
        if wanted("settings") {
            *NOW.lock().unwrap() = "settings".into();
            p.click("#settingsBtn");
            let n = page(view, || webish::object::length(&document().call("querySelectorAll", &["#settingsPages button".into()]).unwrap_or_default()));
            (1..=n).for_each(|i| p.click(&format!("#settingsPages button:nth-of-type({i})")));
            p.click("#settingsPages button:nth-of-type(1)");
            p.click("#settingsPanel [data-set=theme][data-value=light]");
            wait(app, 0.5);
            p.click("#settingsPanel [data-set=theme][data-value=dark]");
            p.click("#settingsClose");
            done("settings");
        }
        if wanted("spatial") {
            *NOW.lock().unwrap() = "spatial".into();
            p.click("#uiTabBtn-spatial");
            if let Some(r) = p.place("#spatialSpeakerStage") {
                let c = r.center();
                if round == 0 {
                    p.view.files_at(Some(CGPoint { x: c.x, y: c.y }), Some(vec![song.clone().into()]));
                    wait(app, 1.0);
                }
                p.click("#spatialPlayPauseBtn");
                wait(app, 2.5);
                p.drag(c + (-250.0, 180.0), c + (200.0, 120.0), 0.8);
                wait(app, 1.0);
                p.click("#spatialPlayPauseBtn");
            }
            p.click("#uiTabBtn-analyze");
            done("spatial");
        }
        if wanted("capture") {
            *NOW.lock().unwrap() = "capture".into();
            p.click("#uiTabBtn-live");
            p.click("#recToggleBtn");
            wait(app, 1.5);
            p.click("#recToggleBtn");
            wait(app, 0.5);
            p.scroll("#liveRoutingPanel", 600.0, 0.4);
            p.scroll("#liveRoutingPanel", -600.0, 0.3);
            p.click("#uiTabBtn-analyze");
            done("capture");
        }
        if wanted("window") {
            *NOW.lock().unwrap() = "window".into();
            let size = |w: f64, h: f64| frame.setContentSize(CGSize { width: w, height: h });
            for i in (0..30).chain((0..30).rev()) {
                size(1440.0 - 18.0 * i as f64, 900.0 - 6.0 * i as f64);
                wait(app, 1.0 / 60.0);
            }
            crate::system::seen(view, false, false);
            wait(app, 7.0);
            crate::system::seen(view, true, true);
            done("window");
        }
        p.errors();
        crate::logic::catch_saved();
        });
        *NOW.lock().unwrap() = "rest".into();
        after.push(rest(&format!("round {}", round + 1)));
        done("rest");
    }
    let samples = p.recorder.end();
    let most = samples.iter().map(|s| s[1]).fold(0.0, f64::max);
    let mut peaks: Vec<(&str, f64)> = Vec::new();
    for (name, from, to) in parts.borrow().iter() {
        let most = samples.iter().filter(|s| s[0] >= *from && s[0] <= *to).map(|s| s[1]).fold(0.0, f64::max);
        match peaks.iter_mut().find(|p| p.0 == *name) {
            Some(p) => p.1 = p.1.max(most),
            None => peaks.push((name, most)),
        }
    }
    println!("     at most, MB: {}", peaks.iter().map(|(n, m)| format!("{n} {m:.0}")).collect::<Vec<_>>().join(", "));
    p.trouble.iter().for_each(|t| println!("     trouble: {t}"));
    let (one, last) = (after.first().copied().unwrap_or(0.0), after.last().copied().unwrap_or(0.0));
    check(last - one < 2.0, format!("it does not grow with use: {first:.1} MB at first, {one:.1} after one round, {last:.1} after {rounds}; at most {most:.1} on the way"));
    check(last < 45.0, format!("and comes back to {last:.1} MB"));
    // `NODES=1`: how many elements and texts each part of the page has, and what was taken out and is still held.
    if std::env::var_os("NODES").is_some() {
        let mut held = page(view, webish::dom::held);
        held.sort_by_key(|h| std::cmp::Reverse(h.1));
        println!("     held, though not in the page: {} with {} of MB", held.len(), held.iter().map(|h| h.1).sum::<usize>());
        held.iter().take(12).for_each(|(what, n)| println!("       {n} of MB: {what}"));
        let doc = view.state().doc.borrow();
        println!("     {} nodes of {} bytes, MB", doc.tree().len(), std::mem::size_of::<blitz_dom::Node>());
        let count = |n: blitz_traits::node_id::NodeId| {
            let (mut all, mut open) = (0, vec![n]);
            while let Some(n) = open.pop() {
                all += 1;
                open.extend(doc.get_node(n).into_iter().flat_map(|n| n.children.iter().copied()));
            }
            all
        };
        let mut parts: Vec<(usize, String)> = doc.tree().iter().filter_map(|(k, n)| n.element_data().and_then(|e| e.id.as_ref().map(|i| (count(k), i.to_string())))).collect();
        parts.sort_by_key(|p| std::cmp::Reverse(p.0));
        parts.iter().take(70).for_each(|(n, id)| println!("     {n:>6} of MB {id}"));
    }
    if std::env::var_os("HOLD").is_some() {
        println!("holding, process {}", std::process::id());
        wait(app, 600.0);
    }
}
