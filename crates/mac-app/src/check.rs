//! A run of the window without anybody: a pretended pointer, pictures of the window and figures.

use std::{sync::atomic::Ordering::Relaxed, time::{Duration, Instant}};

use blitz_traits::events::*;
use objc2::AnyThread;
use objc2_app_kit::{NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSDictionary};

use mac_core::simulated::Simulated;
use webish::JsValue;

use crate::window::{PageView, ZOOM};

/// Checks need files that are not in the app.
pub fn project() -> String {
    crate::places::project().unwrap_or_default().to_string_lossy().into_owned()
}

/// Lets the app live for a while.
pub fn wait(app: &NSApplication, seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        // Sleeps until something happens, as the app does by itself.
        // SAFETY: a constant of the framework.
        // What is made for an event goes after it, as in the app's own loop.
        objc2::rc::autoreleasepool(|_| {
        let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&NSDate::dateWithTimeIntervalSinceNow((end - Instant::now()).as_secs_f64().min(0.25))), unsafe { NSDefaultRunLoopMode }, true);
        if let Some(e) = event {
            app.sendEvent(&e);
        }
        });
    }
}

/// CPU seconds and memory footprint (MB) of this process so far.
pub fn usage() -> (f64, f64) {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
        fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
    }
    let (mut u, mut base) = ([0u64; 64], [0u32; 2]);
    // SAFETY: larger than the structure asked for.
    unsafe {
        proc_pid_rusage(std::process::id() as i32, 4, u.as_mut_ptr());
        mach_timebase_info(&mut base);
    }
    ((u[2] + u[3]) as f64 * base[0] as f64 / base[1] as f64 / 1e9, u[9] as f64 / 1048576.0)
}

const TOOLSET: &str = "https://raw.githubusercontent.com/ShanonPearce/ASH-Toolset/";

/// `fetch` from a local copy of ASH-Toolset's `data/`, for checks without a network.
pub fn local(data: &str, url: &str) -> webish::net::Parts {
    let (tx, rx) = futures_channel::mpsc::unbounded();
    let file = url.strip_prefix(TOOLSET).and_then(|p| p.split_once("/data/")).map(|(_, p)| format!("{data}/{p}"));
    let _ = match file.map(std::fs::read) {
        Some(Ok(b)) => tx.unbounded_send(webish::net::Part::Head { status: 200, length: Some(b.len() as u64) }).and_then(|_| tx.unbounded_send(webish::net::Part::Bytes(b))),
        _ => tx.unbounded_send(webish::net::Part::Failed(format!("not here: {url}"))),
    };
    rx
}

fn taken(view: &PageView) -> Option<CFRetained<CGImage>> {
    extern "C" {
        fn CGWindowListCreateImage(bounds: CGRect, list: u32, window: u32, image: u32) -> *mut CGImage;
    }
    let window = view.window()?;
    let null = CGRect { origin: CGPoint { x: f64::INFINITY, y: f64::INFINITY }, size: CGSize { width: 0.0, height: 0.0 } };
    // SAFETY: the function gives us the image or null.
    let image = unsafe { CGWindowListCreateImage(null, 1 << 3, window.windowNumber() as u32, 1 | 1 << 3) };
    // SAFETY: as above.
    std::ptr::NonNull::new(image).map(|i| unsafe { CFRetained::from_raw(i) })
}

/// Our own window as the window server shows it: no permission needed for that.
/// `MYBRIR_NO_PICTURES`: none, for they add 20 MB each to what is measured.
pub fn shot(view: &PageView, path: &str) {
    if std::env::var_os("MYBRIR_NO_PICTURES").is_some() {
        return;
    }
    let Some(image) = taken(view) else { return println!("no picture of the window") };
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
    // SAFETY: no properties are given.
    if let Some(png) = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) } {
        let _ = std::fs::write(path, png.to_vec());
    }
}

/// The Effects menu: add, change, move and remove, in the list, the preset and the sound.
/// The surround page: its strips, room and head, seen from the graph and from Spatial; heard on twelve simulated channels.
fn surround(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, part: &dyn Fn(&str, f64), check: &dyn Fn(bool, String)) {
    let data = format!("{}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data", project());
    if !std::path::Path::new(&data).exists() {
        return check(false, "the surround page needs the datasets: run tests/ash-golden.sh once".into());
    }
    let find = |what: &str| webish::dom::document().call("querySelector", &[what.into()]).unwrap_or_default();
    let press = |what: &str| {
        page(view, || find(what).call("click", &[])).ok();
        view.run();
        wait(app, 0.2);
    };
    let set = |what: &str, value: &str| {
        page(view, || {
            find(what).set("value", value);
            for kind in ["input", "change"] {
                find(what).call("dispatchEvent", &[webish::dom::event(kind, true)])?;
            }
            Ok::<_, JsValue>(())
        }).ok();
        view.run();
        wait(app, 0.2);
    };
    let text = |name: &str| page(view, || id(name).get("textContent").text().trim().to_string());
    let value = |what: &str| page(view, || find(what).get("value").text());
    let pressed = |what: &str| page(view, || find(what).call("getAttribute", &["aria-pressed".into()]).is_ok_and(|v| v.text() == "true"));
    let count = |what: &str| page(view, || webish::object::length(&webish::dom::document().call("querySelectorAll", &[what.into()]).unwrap_or_default()));
    let until = |seconds: f64, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end && !f() {
            wait(app, 0.03);
        }
        f()
    };
    // The power of each ear, as an amplitude.
    let ears = || {
        wait(app, 0.4);
        let mut sum = [0f32; 2];
        for _ in 0..8 {
            wait(app, 0.045);
            for (ear, sum) in sum.iter_mut().enumerate() {
                let mut x = [0f32; 2048];
                page(view, || ::page::levels(ear == 1, &mut x));
                *sum += x.iter().map(|x| x * x).sum::<f32>();
            }
        }
        sum.map(|s| (s / 16384.0).sqrt())
    };
    let db = |a: f32, b: f32| 20.0 * (a.max(1e-9) / b.max(1e-9)).log10();
    page(view, || {
        webish::net::set_network(move |url| local(&data, url));
        ::page::listen(true);
    });
    crate::logic::catch_saved();
    page(view, || id("ashSpaceSelect").set("value", "AS-043"));
    check(count("[data-ch]") == 0, "the strips are not made while nobody sees them".into());
    press("[data-drawer=surround][data-tabs=analyze]");
    wait(app, 0.6);
    let seen = |name: &str| page(view, || id(name).call("getBoundingClientRect", &[]).unwrap_or_default().get("height").number()) > 50.0;
    check(count("[data-ch]") == 12 && seen("surroundPanel") && !seen("peqWorkbenchSection"), format!("beside the EQ's tab: {} strips, {}", count("[data-ch]"), text("surroundLayout")));
    check(value("#surroundRoomSelect") == "AS-043" && count("#surroundListener option") > 0, format!("room and listener are those of the Room drawer: {} {:?}", value("#surroundRoomSelect"), value("#surroundListenerType")));
    let at = |what: &str, name: &str| page(view, || {
        // By the name on the strip, not by an order known here.
        let all = webish::dom::document().call("querySelectorAll", &["[data-ch]".into()]).unwrap_or_default();
        (0..webish::object::length(&all)).map(|i| all.get(&i.to_string())).find(|e| e.call("querySelector", &["b".into()]).unwrap_or_default().get("textContent").text() == name)
            .map_or(String::new(), |e| format!("[data-strip={what}][data-slot=\"{}\"]", e.get("dataset").get("ch").text()))
    });
    check(["FL", "FR", "C", "LFE", "SL", "SR", "RL", "RR", "TFL", "TFR", "TBL", "TBR"].iter().all(|s| !at("mute", s).is_empty()), "each speaker of 7.1.4 has a strip".into());
    shot(view, &format!("{dir}/surround.png"));
    wait(app, 4.0);
    view.state().spent.take();
    wait(app, 2.0);
    let frames = view.state().spent.take().0;
    check(frames == 0, format!("open and at rest nothing is drawn: {frames} frames"));
    // A real click.
    let (x, y) = page(view, || {
        let r = find(&at_static(2)).call("getBoundingClientRect", &[]).unwrap_or_default();
        (r.get("left").number() + r.get("width").number() / 2.0, r.get("top").number() + r.get("height").number() / 2.0)
    });
    for kind in [NSEventType::MouseMoved, NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        real(view, kind, (x, y));
    }
    wait(app, 0.3);
    check(pressed(&at_static(2)), "M is pressed by a real click".into());
    press(&at_static(2));
    set(&at("gain", "C"), "99");
    check(value(&at("gain", "C")) == "20", format!("a level stays within its limits: {}", value(&at("gain", "C"))));
    set(&at("gain", "C"), "0");
    // Heard.
    other.plays.store(true, Relaxed);
    press("#surroundSystemBtn");
    let on = until(20.0, &|| text("surroundStatus").contains("Simulated output"));
    let all = ears();
    check(on && pressed("#surroundSystemBtn") && all[0] > 0.003, format!("what other apps play, from here: {} at {all:?}", text("surroundStatus")));
    shot(view, &format!("{dir}/surround-plays.png"));
    part("the surround page with its meters, live surround playing", 4.0);
    press(&at("solo", "C"));
    // Noise: a tone alone can be anything between the ears in a room.
    other.lively.store(true, Relaxed);
    let c = ears();
    press(&at("solo", "C"));
    press(&at("solo", "SL"));
    let l = ears();
    press(&at("solo", "SL"));
    press(&at("solo", "SR"));
    let r = ears();
    press(&at("solo", "SR"));
    press(&at("solo", "C"));
    other.lively.store(false, Relaxed);
    let sides = [l, c, r].map(|e| db(e[0], e[1]));
    check(pressed(&at("solo", "C")) && sides[1].abs() < 4.0 && sides[0] > 5.0 && sides[2] < -5.0, format!("SL, C and SR alone are left, in the middle and right: {sides:.1?} dB"));
    let c = ears();
    set(&at("gain", "C"), "-20");
    let less = ears();
    check((db(less[0], c[0]) + 20.0).abs() < 0.3, format!("20 dB less: {:.2}", db(less[0], c[0])));
    set(&at("gain", "C"), "0");
    press(&at("invert", "C"));
    let turned = ears();
    check(db(turned[0], c[0]).abs() < 0.2 && pressed(&at("invert", "C")), format!("the other polarity, as loud: {:.2} dB", db(turned[0], c[0])));
    press(&at("invert", "C"));
    set(&at("delay", "C"), "5");
    wait(app, 0.5);
    let late = ears();
    check(db(late[0], c[0]).abs() < 0.2, format!("5 ms later, as loud: {:.2} dB", db(late[0], c[0])));
    set(&at("delay", "C"), "0");
    set("#surroundYaw", "90");
    let left = until(10.0, &|| {
        let e = ears();
        db(e[0], e[1]) > db(c[0], c[1]) + 10.0
    });
    let e = ears();
    check(left && text("surroundYawVal") == "90° to the right", format!("the head turned to the right, C moves to the left: {:.1} dB before, {:.1} now, {:?}, {}", db(c[0], c[1]), db(e[0], e[1]), text("surroundYawVal"), text("surroundStatus")));
    press("#surroundAhead");
    let back = until(10.0, &|| {
        let e = ears();
        db(e[0], c[0]).abs() < 0.2
    });
    check(back && text("surroundYawVal") == "straight ahead", "and straight ahead again, as before".into());
    press("#surroundClearSolo");
    press("#surroundMuteAll");
    let silent = ears();
    press("#surroundUnmuteAll");
    check(silent[0] < 1e-4 && (db(ears()[0], all[0])).abs() < 3.0, format!("all muted {:e}, and not", silent[0]));
    set("#surroundRoomSelect", "AS-006");
    let other_room = until(12.0, &|| text("surroundStatus").contains("AS-006"));
    check(other_room && page(view, || id("ashSpaceSelect").get("value").text()) == "AS-006", format!("another room, from here: {}", text("surroundStatus")));
    // The same panel on Spatial's page.
    press("#uiTabBtn-spatial");
    press("[data-drawer=surround][data-tabs=spatial]");
    wait(app, 0.6);
    check(seen("surroundPanel") && count("[data-ch]") == 12, "the same panel on the Spatial page".into());
    shot(view, &format!("{dir}/surround-spatial.png"));
    theme(view, false);
    view.run();
    wait(app, 1.0);
    shot(view, &format!("{dir}/surround-light.png"));
    theme(view, true);
    view.run();
    wait(app, 0.5);
    press("#surroundSystemBtn");
    let off = until(3.0, &|| !other.borrowed.load(Relaxed));
    set(&at("gain", "FL"), "-3");
    press("#surroundReset");
    check(value(&at("gain", "FL")) == "0" && off && !pressed("#surroundSystemBtn") && text("surroundSystemBtn").ends_with("off"), format!("switched off, the output given back, and all as it was: {:?}", text("surroundStatus")));
    other.plays.store(false, Relaxed);
    press("#uiTabBtn-analyze");
    press("[data-drawer=peq]");
    check(!seen("surroundPanel") && seen("peqWorkbenchSection"), "the EQ again".into());
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(!said.contains("Spatial:"), format!("no errors were shown {said}"));
    ::page::end();
}

/// The page in another theme, as if macOS had changed it.
fn theme(view: &PageView, dark: bool) {
    page(view, || webish::dom::document().get("documentElement").call("setAttribute", &["data-theme".into(), if dark { "dark" } else { "light" }.into()])).ok();
}

/// The mute button of a slot.
fn at_static(slot: usize) -> String {
    format!("[data-strip=mute][data-slot=\"{slot}\"]")
}

fn effects(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    use NSEventType as E;
    let find = |what: &str| webish::dom::document().call("querySelector", &[what.into()]).unwrap_or_default();
    let press = |what: &str| {
        page(view, || find(what).call("click", &[])).ok();
        view.run();
        wait(app, 0.25);
    };
    let set = |what: &str, value: JsValue| {
        page(view, || {
            let el = find(what);
            el.set(if matches!(value, JsValue::Bool(_)) { "checked" } else { "value" }, value.clone());
            el.call("dispatchEvent", &[webish::dom::event("change", true)])
        }).ok();
        view.run();
        wait(app, 0.25);
    };
    let names = || page(view, || {
        let p = webish::dom::window().get("state").get("preset").get("pipeline");
        (0..webish::object::length(&p)).map(|i| p.get(&i.to_string()).get("name").text()).collect::<Vec<_>>()
    });
    let value = |i: usize, key: &str| page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get(&i.to_string()).get("parameters").get(key));
    let rows = || page(view, || webish::object::length(&webish::dom::document().call("querySelectorAll", &["#utilityPipelineList [data-row]".into()]).unwrap_or_default()));
    let middle = |what: &str| page(view, || {
        let r = find(what).call("getBoundingClientRect", &[]).unwrap_or_default();
        (r.get("left").number() + r.get("width").number() / 2.0, r.get("top").number() + r.get("height").number() / 2.0)
    });
    // Not made while nobody sees it.
    check(rows() == 0, format!("the list is not made while the menu is closed: {} rows", rows()));
    // The three menus: opened by the pointer, a click keeps them, the pointer may go, the next click closes them.
    let menu = |name: &str| page(view, || !id(name).get("className").text().split(' ').any(|c| c == "hidden"));
    for name in ["displayPopover", "sumPopover", "effetunePopover"] {
        let (x, y) = middle(&format!("#{name}Btn"));
        real(view, E::MouseMoved, (x, y));
        wait(app, 0.5);
        let hovered = menu(name);
        let click = || for kind in [E::LeftMouseDown, E::LeftMouseUp] {
            real(view, kind, (x, y));
        };
        click();
        wait(app, 0.3);
        let clicked = menu(name);
        if name == "displayPopover" {
            shot(view, &format!("{dir}/menu-dark.png"));
            theme(view, false);
            view.run();
            wait(app, 0.6);
            shot(view, &format!("{dir}/menu-light.png"));
            theme(view, true);
            view.run();
            wait(app, 0.3);
        }
        real(view, E::MouseMoved, (900.0, 1000.0));
        wait(app, 0.6);
        let kept = menu(name);
        real(view, E::MouseMoved, (x, y));
        wait(app, 0.4);
        click();
        wait(app, 0.3);
        let closed = !menu(name);
        real(view, E::MouseMoved, (900.0, 1000.0));
        wait(app, 0.5);
        // Without a click it goes with the pointer.
        real(view, E::MouseMoved, (x, y));
        wait(app, 0.4);
        real(view, E::MouseMoved, (900.0, 1000.0));
        wait(app, 0.6);
        check(hovered && clicked && kept && closed && !menu(name), format!("{name}: opens under the pointer {hovered}, a click keeps it {clicked} {kept}, the next closes it {closed}"));
    }
    let (x, y) = middle("#effetunePopoverBtn");
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, (x, y));
    }
    wait(app, 0.6);
    check(rows() == 15, format!("opened, it has the preset's {} stages", rows()));
    shot(view, &format!("{dir}/effects.png"));
    let before = names();
    press("[data-add-stage=\"Volume\"]");
    press("[data-add-stage=\"Time Alignment\"]");
    let now = names();
    check(now.len() == before.len() + 2 && now[12] == "Volume" && now[13] == "Time Alignment" && now[14] == "Section", format!("two are added, before the section that is off: {:?}", &now[11..]));
    set("[data-act=\"param\"][data-i=\"12\"]", "-6".into());
    check(value(12, "vl").number() == -6.0, "a value is changed".into());
    set("[data-act=\"param\"][data-i=\"12\"]", "999".into());
    check(value(12, "vl").number() == 24.0, "and stays within its limits".into());
    set("[data-act=\"param\"][data-i=\"12\"]", "-6".into());
    press("[data-act=\"open\"][data-i=\"12\"]");
    set("[data-act=\"side\"][data-i=\"12\"]", "L".into());
    let side = page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get("12").get("channel").text());
    check(side == "L", format!("for one side: {side}"));
    shot(view, &format!("{dir}/effects-open.png"));
    let curve = |k: &str| page(view, || {
        let c = webish::dom::window().get("state").get("computed").get(k);
        c.get(&(webish::object::length(&c) / 2).to_string()).number()
    });
    let (l, r) = (curve("netDspL"), curve("netDspR"));
    set("[data-act=\"stage\"][data-i=\"12\"]", false.into());
    let (l0, r0) = (curve("netDspL"), curve("netDspR"));
    set("[data-act=\"stage\"][data-i=\"12\"]", true.into());
    check((l - l0 + 6.0).abs() < 0.01 && (r - r0).abs() < 0.01, format!("the graph shows it on the left only: {:.2} and {:.2} dB", l - l0, r - r0));
    // Up with its button, back by dragging it with the mouse.
    press("[data-act=\"up\"][data-i=\"13\"]");
    check(names()[12] == "Time Alignment" && names()[13] == "Volume", format!("moved up: {:?}", &names()[11..15]));
    let open = page(view, || !find("[data-row=\"13\"] .fx-body").is_null());
    check(open, "what was open stays open where it goes".into());
    let (gx, gy) = middle("[data-grip=\"12\"]");
    let to = page(view, || find("[data-row=\"13\"]").call("getBoundingClientRect", &[]).unwrap_or_default().get("bottom").number());
    real(view, E::MouseMoved, (gx, gy));
    real(view, E::LeftMouseDown, (gx, gy));
    for i in 1..=8 {
        real(view, E::LeftMouseDragged, (gx, gy + (to + 6.0 - gy) * i as f64 / 8.0));
        wait(app, 0.02);
    }
    check(view.state().doc.borrow().get_text_selection_ranges().is_empty(), "dragging selects no text".into());
    shot(view, &format!("{dir}/effects-drag.png"));
    real(view, E::LeftMouseUp, (gx, to + 6.0));
    wait(app, 0.4);
    check(names()[12] == "Volume" && names()[13] == "Time Alignment", format!("dragged below it: {:?}", &names()[11..15]));
    // In the sound: a sine through the preset without and with 6 dB less on the left.
    page(view, || ::page::listen(true));
    let level = |right: bool| page(view, || {
        let mut x = [0f32; 1024];
        ::page::levels(right, &mut x);
        x.iter().fold(0f32, |m, x| m.max(x.abs()))
    });
    other.plays.store(true, Relaxed);
    press("#liveInputToggleBtn");
    wait(app, 3.0);
    // That was a click beside the menu.
    press("#effetunePopoverBtn");
    set("[data-act=\"stage\"][data-i=\"12\"]", false.into());
    wait(app, 0.6);
    println!("     the chain: {} rows, stage 12 on: {}, DSP on: {}", rows(), page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get("12").get("enabled").is_truthy()), page(view, || webish::dom::window().get("audioEngine").get("dspActive").is_truthy()));
    let (l, r) = (level(false), level(true));
    set("[data-act=\"stage\"][data-i=\"12\"]", true.into());
    wait(app, 0.6);
    let db = |a: f32, b: f32| 20.0 * (a / b).log10();
    check((db(level(false), l) + 6.0).abs() < 0.1 && db(level(true), r).abs() < 0.1, format!("6 dB less, on the left only: {:.2} and {:.2} dB", db(level(false), l), db(level(true), r)));
    for kind in ["MS Matrix", "Polarity Inversion", "Mute", "Crossfeed Filter"] {
        press(&format!("[data-add-stage=\"{kind}\"]"));
    }
    wait(app, 0.6);
    let said = page(view, || id("liveRoutingStatusText").get("textContent").text());
    check(level(false) == 0.0 && level(true) == 0.0 && !said.contains("rror"), format!("the engine plays all of them, and Mute is silent: {said}"));
    press("#liveInputToggleBtn");
    other.plays.store(false, Relaxed);
    page(view, || ::page::listen(false));
    press("#effetunePopoverBtn");
    let many = names().len();
    press("[data-act=\"remove\"][data-i=\"12\"]");
    check(names().len() == many - 1, "removed".into());
    wait(app, 1.5);
    press("#undoBtn");
    wait(app, 0.5);
    check(names().len() == many, format!("and undo brings it back: {}", names().len()));
    press("#effetunePopoverBtn");
    wait(app, 5.0);
    view.state().spent.take();
    let spent = usage().0;
    wait(app, 3.0);
    let (cpu, frames) = (100.0 * (usage().0 - spent) / 3.0, view.state().spent.take().0);
    check(frames == 0, format!("open and at rest nothing is drawn: {frames} frames, {cpu:.1}% CPU, {:.1} MB", usage().1));
}

/// The settings page: each choice does what it says, in the page, behind it and in the sound.
fn settings(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    use NSEventType as E;
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
        wait(app, 0.3);
    };
    let choose = |kind: &str, value: &str| {
        page(view, || webish::dom::document().call("querySelector", &[format!("#settingsPanel [data-set=\"{kind}\"][data-value=\"{value}\"]").into()]).unwrap_or_default().call("click", &[])).ok();
        view.run();
        wait(app, 0.3);
    };
    let set = |name: &str, value: &str, kind: &str| {
        page(view, || {
            id(name).set("value", value);
            id(name).call("dispatchEvent", &[webish::dom::event(kind, true)])
        }).ok();
        view.run();
        wait(app, 0.2);
    };
    let root = |k: &str| page(view, || webish::dom::document().get("documentElement").get("style").call("getPropertyValue", &[k.into()]).unwrap_or_default().text().trim().to_string());
    let theme = || page(view, || webish::dom::document().get("documentElement").call("getAttribute", &["data-theme".into()]).unwrap_or_default().text());
    let at = |x: f64, y: f64| pixels(view).map(|(w, h, p)| {
        let i = 4 * ((y * h as f64) as usize * w + (x * w as f64) as usize);
        [p[i], p[i + 1], p[i + 2]]
    }).unwrap_or_default();
    // A real click on the button, which stands above the logo.
    let (x, y) = place(view, "settingsBtn", 0.5, 0.5);
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, (x, y));
    }
    wait(app, 0.6);
    let logo = page(view, || webish::dom::document().call("querySelector", &[".rail-logo".into()]).unwrap_or_default().call("getBoundingClientRect", &[]).unwrap_or_default().get("top").number());
    let shown = |name: &str| page(view, || id(name).call("getBoundingClientRect", &[]).unwrap_or_default().get("height").number()) > 0.0;
    check(shown("settingsPanel") && y < logo && logo - y < 60.0 && shown("frCanvas"), format!("its button is above the logo ({y:.0} above {logo:.0}) and opens the panel over the page"));
    shot(view, &format!("{dir}/settings-look.png"));
    choose("accent", "#38bdf8");
    check(root("--accent-pink") == "#38bdf8", format!("another accent: {}", root("--accent-pink")));
    set("settingsAccent", "nonsense", "change");
    check(root("--accent-pink") == "#38bdf8", "what is no colour changes nothing".into());
    choose("theme", "light");
    wait(app, 0.6);
    press("settingsClose");
    let light = at(0.15, 0.9);
    press("settingsBtn");
    check(theme() == "light" && light[0] > 150, format!("the light theme: {} {light:?}", theme()));
    shot(view, &format!("{dir}/settings-light.png"));
    choose("theme", "dark");
    wait(app, 0.6);
    check(theme() == "dark", format!("the dark theme: {}", theme()));
    choose("picture-dark", "none");
    set("settingsDarkColour", "#204060", "change");
    wait(app, 0.4);
    press("settingsClose");
    let plain = at(0.15, 0.9);
    press("settingsBtn");
    // Seen through the panels, of which a fifth lets it through.
    check(plain[2] > plain[0] + 8, format!("a plain colour behind the page: {plain:?}"));
    // A picture of one's own: red above, green below, larger than any screen.
    let file = format!("{dir}/own.png");
    let red = crate::screen::picture(3000, 2000, &Default::default(), |s| {
        use anyrender::PaintScene;
        for (c, y) in [(peniko::Color::from_rgb8(220, 20, 20), 0.0), (peniko::Color::from_rgb8(20, 200, 20), 1000.0)] {
            s.fill(peniko::Fill::NonZero, kurbo::Affine::IDENTITY, c, None, &kurbo::Rect::new(0.0, y, 3000.0, y + 1000.0), anyrender::AntiAliasing::Enabled);
        }
    });
    crate::page::write_png(&file, 3000, 2000, &red);
    let bytes = std::fs::read(&file).unwrap_or_default();
    page(view, || {
        let field = id("settingsDarkFile");
        let f = webish::files::file("own.png", "image/png", bytes);
        let n = webish::dom::node_of(&field).unwrap();
        webish::dom::give_files(n, vec![f]);
    });
    view.run();
    wait(app, 1.0);
    press("settingsClose");
    let own = at(0.15, 0.9);
    press("settingsBtn");
    check(own[1] > own[0] + 20 && own[1] > own[2] + 20, format!("a picture of one's own behind the page: {own:?}"));
    shot(view, &format!("{dir}/settings-picture.png"));
    set("settingsDarkStrength", "0", "input");
    wait(app, 0.3);
    press("settingsClose");
    let faint = at(0.15, 0.9);
    press("settingsBtn");
    check(faint[2] > faint[1], format!("without any strength its colour is seen: {faint:?}"));
    choose("graph", "ocean");
    // A click beside the panel closes it.
    let beside = (6.0, page(view, || webish::dom::window().get("innerHeight").number()) * 0.5);
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, beside);
    }
    wait(app, 0.4);
    check(!shown("settingsPanel"), "a click beside it closes it".into());
    page(view, || id("libFactoryBtn").call("click", &[])).ok();
    view.run();
    wait(app, 1.0);
    shot(view, &format!("{dir}/ocean.png"));
    press("settingsBtn");
    press("settingsLookReset");
    check(root("--accent-pink") == "#ff45fc" && theme() == if view.state().size.get().dark { "dark" } else { "light" }, "all of it back".into());
    // ---- the sound: a sine of -12 dB on both sides, without effects.
    choose("page", "sound");
    let same = |a: &str, b: &str| page(view, || (id(a).get("value").text(), id(b).get("value").text(), webish::object::length(&id(a).get("options"))));
    let block = same("settingsIrLatency", "liveIrLatencySelect");
    check(block.0 == block.1 && block.2 == 6, format!("the convolution's block is the Live page's: {block:?}"));
    shot(view, &format!("{dir}/settings-sound.png"));
    page(view, || ::page::listen(true));
    let level = |right: bool| page(view, || {
        let mut x = [0f32; 1024];
        ::page::levels(right, &mut x);
        x.iter().fold(0f32, |m, x| m.max(x.abs()))
    });
    press("audioDspToggleBtn");
    other.plays.store(true, Relaxed);
    press("liveInputToggleBtn");
    wait(app, 3.0);
    let bare = level(false);
    set("settingsHeadroom", "6", "change");
    wait(app, 0.5);
    let less = level(false);
    check((20.0 * (less / bare).log10() + 6.0).abs() < 0.05, format!("6 dB of headroom: {:.2} dB", 20.0 * (less / bare).log10()));
    set("settingsHeadroom", "0", "change");
    page(view, || {
        if !webish::dom::window().get("audioEngine").get("limiterEnabled").is_truthy() {
            let _ = id("settingsLimiter").call("click", &[]);
        }
    });
    view.run();
    set("settingsCeiling", "-20", "change");
    page(view, || {
        id("settingsMakeUp").set("checked", false);
        id("settingsMakeUp").call("dispatchEvent", &[webish::dom::event("change", true)])
    }).ok();
    view.run();
    wait(app, 0.6);
    let held = level(false);
    check((20.0 * held.log10() + 20.0).abs() < 1.0, format!("the limiter holds it at -20 dB: {:.1} dB", 20.0 * held.log10()));
    shot(view, &format!("{dir}/settings-sound-set.png"));
    press("settingsSoundReset");
    wait(app, 0.6);
    // The limiter is still on, with the little it makes up by itself: 0.29 dB.
    let again = 20.0 * (level(false) / bare).log10();
    check((again - 0.285).abs() < 0.03, format!("the sound engine as it was, with its limiter: {again:.2} dB"));
    press("liveInputToggleBtn");
    other.plays.store(false, Relaxed);
    page(view, || ::page::listen(false));
    choose("page", "about");
    press("settingsLicence");
    wait(app, 0.5);
    let licence = page(view, || id("settingsLicenceText").get("textContent").text());
    check(licence.contains("GNU AFFERO GENERAL PUBLIC LICENSE") && licence.len() > 30000, format!("the licence can be read: {} characters", licence.len()));
    shot(view, &format!("{dir}/settings-about.png"));
    crate::logic::catch_saved();
    press("settingsOthers");
    crate::logic::stop_catching();
}

/// Tones of a third of a second on one channel after the other, as a CAF file: their level at the start, and the layout's tag.
fn one_by_one(path: &str, channels: u32, tag: u32, level: f32) -> std::io::Result<()> {
    let mut b = b"caff\0\x01\0\0desc".to_vec();
    b.extend(32u64.to_be_bytes());
    b.extend(48000f64.to_be_bytes());
    b.extend(b"lpcm");
    for v in [3u32, 4 * channels, 1, channels, 32] {
        b.extend(v.to_be_bytes());
    }
    b.extend(b"chan");
    b.extend(12u64.to_be_bytes());
    for v in [tag, 0, 0] {
        b.extend(v.to_be_bytes());
    }
    // Half a second of nothing first, and at the end.
    let (part, quiet) = (16000u32, 24000u32);
    let frames = 2 * quiet + part * channels;
    b.extend(b"data");
    b.extend((4 + 4 * channels as u64 * frames as u64).to_be_bytes());
    b.extend(0u32.to_be_bytes());
    for i in 0..frames {
        for c in 0..channels {
            let t = i as i64 - (quiet + part * c) as i64;
            let on = (0..part as i64 * 3 / 4).contains(&t);
            let soft = (t as f32 / 480.0).min((part as f32 * 0.75 - t as f32) / 480.0).clamp(0.0, 1.0);
            let x = if on { level * soft * (t as f32 / 48000.0 * 440.0 * std::f32::consts::TAU).sin() } else { 0.0 };
            b.extend(x.to_le_bytes());
        }
    }
    std::fs::write(path, b)
}

/// Live surround with the Mac's own devices: the owner's yes is needed. Changes macOS's output and puts it back; ends with
/// waiting to be killed, which the guard has to clean up after. It never ends while macOS's question is open.
pub fn real_surround(app: &NSApplication, view: &PageView, dir: &str) {
    use mac_audio::{borrow::{self, Devices}, hal, permission};
    let check = |ok: bool, what: String| println!("{} {what}", if ok { "ok  " } else { "FAIL" });
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let text = |name: &str| page(view, || id(name).get("textContent").text().trim().to_string());
    let until = |seconds: f64, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end && !f() {
            wait(app, 0.05);
        }
        f()
    };
    let output = || hal::default_output().map_or_else(|e| e.to_string(), |d| d.uid);
    let hole = || hal::device_by_uid(borrow::BLACKHOLE).map(|d| d.id);
    let layout = || hal::Mac.layout(borrow::BLACKHOLE).unwrap_or_default();
    let (first, layout_first) = (output(), layout());
    let loud = |v: u32| {
        let _ = std::process::Command::new("osascript").args(["-e", &format!("set volume output volume {v}")]).status();
        wait(app, 0.6);
    };
    println!("before: output {first}, BlackHole's volume {:?}, permission {:?}", hole().map(hal::volume), permission::state());
    wait(app, 1.0);
    if permission::state() != Some(permission::Permission::Granted) {
        println!("macOS asks for the permission");
        // Live input that was on when the app was left has asked already; there is only one answer then, and not for us.
        permission::ask(|_| {});
        while permission::asking() {
            wait(app, 0.2);
        }
        let answer = permission::state() == Some(permission::Permission::Granted);
        println!("answered: {answer}");
        if !answer {
            return check(false, "not allowed; nothing was changed".into());
        }
    }
    crate::logic::catch_saved();
    press("uiTabBtn-spatial");
    wait(app, 0.5);
    press("spatialSystemBtn");
    let status = || text("spatialStatusLine");
    let ready = until(60.0, &|| output() == borrow::BLACKHOLE);
    wait(app, 1.0);
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(ready, format!("macOS plays to BlackHole 16ch: {:?} {said}", status()));
    check(borrow::places(&layout()).is_some(), "with the 7.1.4 layout".into());
    if !ready {
        return;
    }
    // Speakers by slot, as they answer in time; and the loudest sample that goes out.
    press("uiTabBtn-analyze");
    ::page::listen(true);
    let play = |file: &str| {
        ::page::surround_peaks();
        let mut player = std::process::Command::new("afplay").arg(file).spawn().ok()?;
        let (mut order, mut peaks, mut out) = (Vec::new(), vec![0f32; 0], 0f32);
        while player.try_wait().ok()?.is_none() {
            wait(app, 0.03);
            let now = ::page::surround_peaks();
            peaks.resize(now.len(), 0.0);
            peaks.iter_mut().zip(&now).for_each(|(p, n)| *p = p.max(*n));
            let most = (0..now.len()).max_by(|a, b| now[*a].total_cmp(&now[*b]))?;
            if now[most] > 0.003 && order.last() != Some(&most) {
                order.push(most);
            }
            out = page(view, || {
                let mut x = [0f32; 2048];
                ::page::levels(false, &mut x);
                x.iter().fold(out, |m, x| m.max(x.abs()))
            });
        }
        Some((order, peaks, out))
    };
    let file = |name: &str, n: u32, tag: u32| {
        let path = format!("{dir}/{name}.caf");
        one_by_one(&path, n, tag << 16 | n, 0.05).map(|_| path).unwrap_or_default()
    };
    let old_volume = hole().map(hal::volume).unwrap_or(1.0);
    let slider = std::process::Command::new("osascript").args(["-e", "output volume of (get volume settings)"]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let Ok(slider) = slider.parse::<u32>() else { return check(false, format!("macOS does not tell BlackHole's volume: {slider}")) };
    loud(100);
    let mut full = (0f32, 0f32);
    for (name, n, tag) in [("stereo", 2, 101), ("5.1", 6, 121), ("7.1", 8, 128), ("7.1.4", 12, 192)] {
        let Some((order, peaks, out)) = play(&file(name, n, tag)) else { check(false, format!("{name}: afplay did not start")); continue };
        let list = |v: &[f32]| v.iter().map(|x| format!("{x:.3}")).collect::<Vec<_>>().join(" ");
        println!("     {name}: slots in time {order:?}; peaks {}; out {out:.4}; {}", list(&peaks), status());
        check(order == (0..n as usize).collect::<Vec<_>>(), format!("{name}: each channel comes from its own speaker, in turn"));
        full = (peaks.iter().fold(0.0, |m, x| m.max(*x)), out);
    }
    loud(50);
    if let Some((_, peaks, out)) = play(&format!("{dir}/7.1.4.caf")) {
        let peak = peaks.iter().fold(0f32, |m, x| m.max(*x));
        let scalar = hole().map(hal::volume).unwrap_or(f32::NAN);
        println!("     at half: BlackHole's volume {scalar:.3}, arriving {:.3} of before, going out {:.3} of before", peak / full.0, out / full.1);
        check((out / full.1 / scalar - 1.0).abs() < 0.1, "macOS's volume counts once".into());
    }
    loud(slider);
    println!("     BlackHole's volume was {old_volume:.4}, is {:?}", hole().map(hal::volume));
    let noise = std::process::Command::new("afplay").arg(format!("{dir}/7.1.4.caf")).spawn();
    let (cpu, begun) = (usage().0, Instant::now());
    wait(app, 4.5);
    println!("     while it plays, Graph page shown: {:.1}% CPU, {:.1} MB", 100.0 * (usage().0 - cpu) / begun.elapsed().as_secs_f64(), usage().1);
    drop(noise);
    press("uiTabBtn-spatial");
    press("spatialFilesBtn");
    // The output goes back first, then the layout.
    let back = until(5.0, &|| output() == first && layout() == layout_first);
    check(back, format!("switched to Files: output {}, the layout {}", output(), if layout() == layout_first { "as it was" } else { "NOT AS IT WAS" }));
    wait(app, 1.0);
    press("spatialSystemBtn");
    let again = until(20.0, &|| output() == borrow::BLACKHOLE);
    check(again, "and on again".into());
    let noise = std::process::Command::new("afplay").arg(format!("{dir}/7.1.4.caf")).spawn();
    wait(app, 1.5);
    println!("KILL ME");
    wait(app, 30.0);
    drop(noise);
}

/// The window's pixels as the window server shows them: width, height, four bytes each.
fn pixels(view: &PageView) -> Option<(usize, usize, Vec<u8>)> {
    // 20 MB each: gone when this returns.
    objc2::rc::autoreleasepool(|_| pixels_of(view))
}

fn pixels_of(view: &PageView) -> Option<(usize, usize, Vec<u8>)> {
    let image = taken(view)?;
    let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let mut out = vec![0u8; 4 * w * h];
    // SAFETY: the memory is of the size given and outlives the context.
    unsafe {
        use objc2_core_graphics::*;
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
        let c = CGBitmapContextCreate(out.as_mut_ptr().cast(), w, h, 8, 4 * w, space.as_deref(), CGImageAlphaInfo::PremultipliedLast.0)?;
        CGContext::draw_image(Some(&c), CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } }, Some(&image));
    }
    Some((w, h, out))
}

/// The window has to look as if it were drawn at once. `holes`: also where live canvases are.
pub fn as_new(app: &NSApplication, view: &PageView, dir: &str, what: &str, holes: bool, check: &dyn Fn(bool, String)) {
    // Until the last frame is there and scroll bars, hints and transitions are at rest.
    wait(app, 0.7);
    // macOS may show the window smaller for a moment (all windows at once): then again.
    // Nor while it slides the desktops: a picture counts if the next one is the same, but for what moves by itself.
    let whole = || (0..20).find_map(|_| {
        let s = view.state().size.get();
        let right = |p: &(usize, usize, Vec<u8>)| p.0 == (s.width * s.scale).round() as usize;
        let first = pixels(view).filter(right);
        wait(app, 0.05);
        let p = pixels(view).filter(right).zip(first).filter(|(a, b)| {
            let lives: Vec<kurbo::Rect> = view.state().frame.borrow().lives.iter().map(|l| l.hole).collect();
            let still = |i: usize| {
                let at = kurbo::Point::new((i % a.0) as f64, (i / a.0) as f64);
                lives.iter().any(|l| l.contains(at)) || a.2[4 * i..][..3] == b.2[4 * i..][..3]
            };
            let some = || (0..a.2.len() / 4).step_by(37);
            a.2.len() == b.2.len() && some().all(still) && some().filter(|i| a.2[4 * i..][..3] != [0; 3]).count() * 37 * 4 > a.2.len() / 2
        }).map(|(a, _)| a);
        if p.is_none() {
            wait(app, 0.5);
        }
        p
    });
    let Some((w, h, a)) = whole() else { return check(false, "no picture of the window".into()) };
    let mut lives: Vec<kurbo::Rect> = view.state().frame.borrow().lives.iter().map(|l| l.hole).collect();
    if !holes {
        // Clocks that run while something plays.
        let k = view.state().size.get().scale;
        lives.extend(["audioCurrentTime", "spatialTimeLabel", "mushraCurrentTime"].iter().map(|n| {
            let (a, b) = (place(view, n, 0.0, 0.0), place(view, n, 1.0, 1.0));
            kurbo::Rect::new(a.0 * k - 4.0, a.1 * k - 4.0, b.0 * k + 4.0, b.1 * k + 4.0)
        }));
    }
    view.state().frame.take();
    view.soon();
    wait(app, 0.4);
    let Some((_, _, b)) = whole() else { return check(false, "no picture of the window".into()) };
    let (mut off, mut around, mut most) = (0usize, None::<kurbo::Rect>, 0u8);
    for i in 0..a.len().min(b.len()) / 4 {
        if (0..3).any(|k| a[4 * i + k].abs_diff(b[4 * i + k]) > 12) {
            let p = kurbo::Rect::new((i % w) as f64, (i / w) as f64, (i % w + 1) as f64, (i / w + 1) as f64);
            // macOS colours the window's buttons when it comes to the front, which a check does not decide.
            let buttons = p.y1 < 70.0 && p.x1 < 140.0;
            if !buttons && (holes || !lives.iter().any(|l| l.overlaps(p))) {
                off += 1;
                most = most.max((0..3).map(|k| a[4 * i + k].abs_diff(b[4 * i + k])).max().unwrap_or(0));
                around = Some(around.map_or(p, |r| r.union(p)));
            }
        }
    }
    // Edges of letters that lie a part of a pixel elsewhere: nobody sees that.
    if off < 1000 && most < 64 {
        off = 0;
    }
    check(off == 0, format!("{what}: {off} of {} pixels differ from a whole new drawing {around:?}", w * h));
    if off > 0 {
        let count = what.replace(|c: char| !c.is_alphanumeric(), "-");
        for (name, p) in [("was", &a), ("is", &b)] {
            let _ = std::fs::write(format!("{dir}/wrong-{count}-{name}-{w}x{h}.rgba"), p);
        }
    }
}

/// Everything is moved as fast as a hand does it; then the window has to look as if it were drawn at once.
fn drawn(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    use NSEventType as E;
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
        wait(app, 0.4);
    };
    let same = |what: &str, holes: bool| as_new(app, view, dir, what, holes, check);
    let clashes = |what: &str| {
        let twice = crate::metal::CLASHES.take();
        check(twice == 0, format!("{what}: {twice} pictures filled again before they were shown"));
    };
    let scroll = |name: &str, rounds: usize| {
        let (x, y) = place(view, name, 0.5, 0.0);
        let top = y;
        let bottom = page(view, || webish::dom::window().get("innerHeight").number());
        let y = (y + 40.0).max(bottom * 0.75).min(bottom - 60.0);
        real(view, E::MouseMoved, (x, y));
        wait(app, 0.1);
        let mut most = 0f64;
        for i in 0..rounds {
            // There, and part of the way back, at changing speeds.
            let way = if i % 50 < 32 { -1.0 } else { 1.0 };
            wheel(view, x, y, way * [9.0, 33.0, 71.0, 140.0][i / 5 % 4]);
            wait(app, 0.008);
            if i % 30 == 29 {
                shot(view, &format!("{dir}/moving-scroll-{}.png", i / 30));
            }
            most = most.max((place(view, name, 0.5, 0.0).1 - top).abs());
        }
        check(most > 200.0, format!("scrolled by up to {most:.0}"));
        // Cards that are seen have their rows.
        wait(app, 0.3);
        let bare = page(view, || {
            let all = webish::dom::document().call("querySelectorAll", &["[data-rows]".into()]).unwrap_or_default();
            (0..all.get("length").number() as usize).map(|i| {
                let r = all.get(&i.to_string()).call("getBoundingClientRect", &[]).unwrap_or_default();
                (r.get("top").number(), r.get("bottom").number())
            }).filter(|(top, end)| *end > bottom * 0.6 && *top < bottom).collect::<Vec<_>>()
        });
        check(bare.is_empty(), format!("no card in sight is without its rows: {bare:?}"));
    };
    let drag = |rounds: usize| {
        let (x, y) = place(view, "frCanvas", 0.35, 0.35);
        real(view, E::MouseMoved, (x, y));
        real(view, E::LeftMouseDown, (x, y));
        for i in 0..rounds {
            let t = i as f64 * 0.11;
            real(view, E::LeftMouseDragged, (x + 230.0 * (t * 0.7).sin(), y + 110.0 * (t * 1.3).sin()));
            wait(app, 0.008);
            if i % 30 == 29 {
                shot(view, &format!("{dir}/moving-drag-{}.png", i / 30));
            }
        }
        real(view, E::LeftMouseUp, (x, y));
        real(view, E::MouseMoved, (5.0, 700.0));
    };
    press("libFactoryBtn");
    wait(app, 3.5);
    crate::metal::CLASHES.take();
    same("at rest", true);
    for i in 1..=3 {
        scroll("peqWorkbenchSection", 90 + 7 * i);
        same(&format!("EQ scrolled, {i}"), true);
    }
    clashes("scrolling");
    for i in 1..=3 {
        drag(80);
        same(&format!("a curve dragged, {i}"), true);
    }
    clashes("dragging");
    other.plays.store(true, Relaxed);
    other.lively.store(true, Relaxed);
    press("liveInputToggleBtn");
    wait(app, 3.5);
    for i in 1..=2 {
        scroll("peqWorkbenchSection", 95);
        same(&format!("scrolled while it plays, {i}"), false);
        drag(80);
        same(&format!("dragged while it plays, {i}"), false);
    }
    clashes("both while it plays");
    press("liveInputToggleBtn");
    other.lively.store(false, Relaxed);
    other.plays.store(false, Relaxed);
}

/// The window is made smaller and larger as by hand, step by step. Each step has to fit into a frame of the display.
fn resize(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    page(view, || id("libFactoryBtn").call("click", &[])).ok();
    view.run();
    wait(app, 3.5);
    let (w, h) = (view.bounds().size.width, view.bounds().size.height);
    // SAFETY: only counted.
    let layers = || view.layer().and_then(|l| unsafe { l.sublayers() }).map_or(0, |s| s.len());
    let (spent, tiles) = (usage().0, layers());
    for (name, across, down) in [("width", 1.0, 0.0), ("height", 0.0, 1.0), ("both", 1.0, 1.0)] {
        let (mut times, mut work) = (Vec::new(), Vec::new());
        let spent_ms = |v: &PageView| { let (n, t) = v.state().spent.take(); 1e3 * t / n.max(1) as f64 };
        spent_ms(view);
        for i in 0..120 {
            let t = (1.0 - (i as f64 / 120.0 * std::f64::consts::TAU).cos()) / 2.0;
            let begun = Instant::now();
            objc2::rc::autoreleasepool(|_| window.setContentSize(CGSize { width: (w - across * 420.0 * t).round(), height: (h - down * 260.0 * t).round() }));
            times.push(begun.elapsed().as_secs_f64() * 1e3);
            work.push(spent_ms(view));
            if i == 60 && name == "both" {
                shot(view, &format!("{dir}/resized.png"));
            }
            // The next one comes with the display's next frame.
            wait(app, (1.0 / 60.0 - begun.elapsed().as_secs_f64()).max(0.001));
        }
        let behind = crate::metal::LATE.take();
        times.sort_by(f64::total_cmp);
        work.sort_by(f64::total_cmp);
        let (middle, late, most) = (times[60], times[113], times[119]);
        // Where the page changes its arrangement a frame may be left out; nothing takes two.
        check(middle < 14.0 && times[107] < 16.7 && times[118] < 33.0, format!("{name}: {middle:.1} ms a step, 90% below {:.1}, 95% below {late:.1}, at most {most:.1}; {behind} of 120 one frame behind; ours of it {:.1} and {:.1}", times[107], work[60], work[113]));
    }
    println!("CPU for 360 steps: {:.2} s, {:.1} MB right after", usage().0 - spent, usage().1);
    wait(app, 5.0);
    println!("at rest again: {:.1} MB", usage().1);
    as_new(app, view, dir, "resized", true, check);
    check(layers() == tiles, "as many layers as before".into());
}

/// CPU seconds of the window server so far: what is shown in layers costs it, not us.
fn window_server() -> f64 {
    let out = std::process::Command::new("ps").args(["-axo", "time=,comm="]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let time = out.lines().find(|l| l.ends_with("/WindowServer")).and_then(|l| l.split_whitespace().next()).unwrap_or("0").to_string();
    time.split([':', '-']).fold(0.0, |t, x| t * 60.0 + x.parse::<f64>().unwrap_or(0.0))
}

pub fn pointer(view: &PageView, x: f64, y: f64, kind: fn(BlitzPointerEvent) -> UiEventData, held: MouseEventButtons) {
    let (x, y) = (x as f32, y as f32);
    view.send(kind(BlitzPointerEvent {
        id: BlitzPointerId::mouse(), is_primary: true, coords: PointerCoords { page_x: x, page_y: y, screen_x: x, screen_y: y, client_x: x, client_y: y },
        button: MouseEventButton::Main, buttons: held, mods: Default::default(), details: Default::default(), element: Default::default(), active_pointers: Default::default(),
    }));
}

pub fn wheel(view: &PageView, x: f64, y: f64, dy: f64) {
    let (x, y) = (x as f32, y as f32);
    view.send(UiEventData::Wheel(BlitzWheelEvent {
        delta: BlitzWheelDelta::Pixels(0.0, dy), phase: Default::default(), source: Default::default(),
        coords: PointerCoords { page_x: x, page_y: y, screen_x: x, screen_y: y, client_x: x, client_y: y }, buttons: MouseEventButtons::None, mods: Default::default(), element: Default::default(),
    }));
}

/// A mouse event as macOS sends it, at a place in the page's pixels.
pub fn real(view: &PageView, kind: NSEventType, at: (f64, f64)) {
    let Some(window) = view.window() else { return };
    let p = view.convertPoint_toView(CGPoint { x: at.0 * ZOOM, y: at.1 * ZOOM }, None);
    let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, p, NSEventModifierFlags::empty(), 0.0, window.windowNumber(), None, 0, 1, 1.0,
    );
    let Some(e) = e else { return };
    match kind {
        NSEventType::LeftMouseDown => view.mouseDown(&e),
        NSEventType::LeftMouseUp => view.mouseUp(&e),
        NSEventType::LeftMouseDragged => view.mouseDragged(&e),
        _ => view.mouseMoved(&e),
    }
}

/// Asks the page.
pub fn page<T>(view: &PageView, f: impl FnOnce() -> T) -> T {
    webish::dom::enter(&mut view.state().doc.borrow_mut(), f)
}
pub fn id(name: &str) -> JsValue {
    webish::dom::document().call("getElementById", &[name.into()]).unwrap_or_default()
}
/// A place in an element, from its left and top edges as a share.
fn place(view: &PageView, name: &str, x: f64, y: f64) -> (f64, f64) {
    page(view, || {
        let r = id(name).call("getBoundingClientRect", &[]).unwrap_or_default();
        (r.get("left").number() + x * r.get("width").number(), r.get("top").number() + y * r.get("height").number())
    })
}

/// Presses a button of the real dialog that opens within the next moments. What the window does when it is no longer in
/// front, and what the page has to do meanwhile, happens while the dialog is open. The result: the dialog's text.
fn answer(view: &PageView, button: &'static str) -> std::rc::Rc<std::cell::RefCell<Option<String>>> {
    use objc2::{rc::Retained, MainThreadMarker, Message};
    use objc2_app_kit::{NSButton, NSTextField, NSView};
    fn all(v: &NSView, list: &mut Vec<Retained<NSView>>) {
        for s in v.subviews() {
            all(&s, list);
            list.push(s);
        }
    }
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (out, view, tries) = (seen.clone(), view.retain(), std::cell::Cell::new(0));
    let look = block2::RcBlock::new(move |t: std::ptr::NonNull<objc2_foundation::NSTimer>| {
        let Some(app) = MainThreadMarker::new().map(NSApplication::sharedApplication) else { return };
        tries.set(tries.get() + 1);
        let dialog = app.modalWindow();
        if dialog.is_some() || tries.get() > 50 {
            // SAFETY: the timer that calls this.
            unsafe { t.as_ref() }.invalidate();
        }
        let Some(content) = dialog.and_then(|d| d.contentView()) else { return };
        view.place_buttons();
        view.run();
        view.refresh();
        let mut parts = Vec::new();
        all(&content, &mut parts);
        let texts: Vec<String> = parts.iter().filter_map(|p| p.downcast_ref::<NSTextField>()).map(|t| t.stringValue().to_string()).collect();
        *out.borrow_mut() = Some(texts.join(" | "));
        if let Some(b) = parts.iter().filter_map(|p| p.downcast_ref::<NSButton>()).find(|b| b.title().to_string() == button) {
            // SAFETY: a click by nobody in particular.
            unsafe { b.performClick(None) };
        }
    });
    // SAFETY: the block and the run loop are the main thread's.
    unsafe {
        let timer = objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(0.1, true, &look);
        objc2_foundation::NSRunLoop::currentRunLoop().addTimer_forMode(&timer, objc2_foundation::NSRunLoopCommonModes);
    }
    seen
}

/// `other`: the simulated other app.
pub fn run(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated) {
    // Behind other windows macOS would slow it down after a while, as it does not do with the window in use.
    let _awake = objc2_foundation::NSProcessInfo::processInfo().beginActivityWithOptions_reason(objc2_foundation::NSActivityOptions::UserInitiated | objc2_foundation::NSActivityOptions::LatencyCritical, objc2_foundation::ns_string!("a check"));
    use NSEventType as E;
    let spent = || view.state().spent.take();
    let part = |name: &str, seconds: f64| {
        let server = window_server();
        let (cpu, _) = usage();
        spent();
        wait(app, seconds);
        let (after, memory) = usage();
        let server = 100.0 * (window_server() - server) / seconds;
        let (n, t) = spent();
        println!("{name}: {:.1}% CPU, {n} frames of {:.1} ms, {memory:.1} MB; window server {server:.1}%", 100.0 * (after - cpu) / seconds, 1e3 * t / n.max(1) as f64);
    };
    let check = |ok: bool, what: String| println!("{} {what}", if ok { "ok  " } else { "FAIL" });
    let click = |at: (f64, f64)| {
        for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
            real(view, kind, at);
        }
        wait(app, 0.4);
    };
    wait(app, 1.0);
    if std::env::var_os("STAGES").is_some() { wait(app, 2.0); eprintln!("stage {:>6.1} MB  shown, at rest", usage().1); }
    let width = page(view, || webish::dom::window().get("innerWidth").number());
    let real_width = view.bounds().size.width;
    check((width * ZOOM - real_width).abs() < 1.0, format!("shown at {:.0}%: a window of {real_width} holds a page of {width}", 100.0 * real_width / width));
    page(view, || id("libFactoryBtn").call("click", &[])).ok();
    view.run();
    wait(app, 1.0);
    let st = |t: &str| if std::env::var_os("STAGES").is_some() { wait(app, 2.0); eprintln!("stage {:>6.1} MB  {t}", usage().1); };
    st("factory preset, at rest");
    let bands = page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get("length").number());
    check(bands == 15.0, format!("the factory preset has {bands} stages"));
    if matches!(std::env::var("MYBRIR_PART").as_deref(), Ok("tracks" | "song")) {
        return tracks(app, view, dir, &part, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("spatial") {
        return spatial(app, view, dir, other, &part, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("tabs") {
        return tabs(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("presses") {
        return presses(app, view, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("drawn") {
        return drawn(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("effects") {
        return effects(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("sweep") {
        return crate::sweep::sweep(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("chance") {
        return crate::sweep::chance(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("surround") {
        return surround(app, view, dir, other, &part, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("settings") {
        return settings(app, view, dir, other, &check);
    }
    // The target's own case and nothing before it: live sound, graph and meters shown.
    if std::env::var("MYBRIR_PART").as_deref() == Ok("live") {
        other.plays.store(true, Relaxed);
        other.lively.store(true, Relaxed);
        page(view, || id("liveInputToggleBtn").call("click", &[])).ok();
        view.run();
        wait(app, 7.0);
        if let Some(s) = std::env::var("MYBRIR_HOLD_LIVE").ok().and_then(|s| s.parse().ok()) {
            println!("holding");
            wait(app, s);
        }
        part("live, graph and meters open", 10.0);
        // As when another window covers it.
        crate::system::seen(view, false, false);
        wait(app, 4.0);
        println!("hidden");
        part("live, the window hidden", 14.0);
        println!("seen");
        return;
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("resize") {
        return resize(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("window") {
        top_row(app, view, dir, &check);
        return closed(app, view, dir, &check);
    }
    top_row(app, view, dir, &check);
    // Only the part with the sound, for trying something out.
    if std::env::var("MYBRIR_PART").as_deref() == Ok("sound") {
        return sound(app, view, dir, other, &part, &check);
    }
    part("at rest", 3.0);
    shot(view, &format!("{dir}/rest.png"));

    let on = |name: &str| page(view, || id(name).get("checked").is_truthy());
    let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = clicks.clone();
    page(view, || webish::dom::document().call("addEventListener", &["click".into(), JsValue::function(move |_, a| {
        seen.set(seen.get() + 1);
        eprintln!("click {}", a[0].get("target").get("id").text());
        Ok(JsValue::Undefined)
    }), true.into()])).ok();
    let before = on("peq-en-5-0");
    click(place(view, "peq-en-5-0", 0.5, 0.5));
    check(on("peq-en-5-0") != before, format!("a click on a filter's box: {before} is now {}", on("peq-en-5-0")));
    let used = page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get("5").get("parameters").get("e0").is_truthy());
    check(used != before, "and the preset has it".into());
    click(place(view, "undoBtn", 0.5, 0.5));
    wait(app, 0.6);
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(on("peq-en-5-0") == before, format!("undo brings it back ({said})"));

    let value = |name: &str| page(view, || id(name).get("value").text());
    // The blind test's page has the slider.
    let tab = |name: &str| {
        page(view, || id(&format!("uiTabBtn-{name}")).call("click", &[])).ok();
        view.run();
        wait(app, 0.5);
    };
    tab("mushra");
    let (from, to) = (place(view, "audioOutputVolSlider", 0.5, 0.5), place(view, "audioOutputVolSlider", 0.0, 0.5));
    let old = value("audioOutputVolSlider");
    real(view, E::MouseMoved, from);
    real(view, E::LeftMouseDown, from);
    real(view, E::LeftMouseDragged, to);
    real(view, E::LeftMouseUp, to);
    wait(app, 0.3);
    check(value("audioOutputVolSlider") == "-60", format!("the volume slider from {old} to {}", value("audioOutputVolSlider")));
    tab("analyze");
    let shown = |name: &str| page(view, || id(name).call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number()) > 0.0;
    check(!shown("audioPlayPauseBtn") && !shown("audioOutputVolSlider") && !shown("spatialPlayPauseBtn") && shown("playerMeters") && shown("audioDspToggleBtn"), "the graph has no player, but the meters and switches".into());
    // Where they are: left, top, right, bottom.
    let area = |name: &str| page(view, || {
        let r = id(name).call("getBoundingClientRect", &[]).unwrap_or_default();
        ["left", "top", "right", "bottom"].map(|k| r.get(k).number())
    });
    let beside = || {
        let (graph, meters, dsp, limiter, undo) = (area("canvasWrapper"), area("playerMeters"), area("audioDspToggleBtn"), area("audioLimiterBtn"), area("undoBtn"));
        !shown("audioPlayerSection") && meters[0] >= graph[2] && meters[3] <= graph[3] && meters[3] - meters[1] > 3.0 * (meters[2] - meters[0])
            && dsp[2] <= limiter[0] && limiter[2] <= undo[0] && dsp[3] < graph[1]
    };
    check(beside(), format!("no bar: the meters stand beside the graph, DSP and Limiter are before undo: {:?} {:?}", area("playerMeters"), area("audioDspToggleBtn")));
    tab("live");
    let (meters, bar) = (area("playerMeters"), area("audioPlayerSection"));
    check(shown("audioPlayerSection") && meters[1] >= bar[1] && meters[2] - meters[0] > 2.0 * (meters[3] - meters[1]), format!("on the Live page they lie in the bar: {meters:?}"));
    tab("analyze");
    check(beside(), "and are back beside the graph".into());

    // The graph's own answer to a place on it: 1 kHz, 0 dB, by its fixed margins.
    let (left, top) = place(view, "frCanvas", 0.0, 0.0);
    let (right, bottom) = place(view, "frCanvas", 1.0, 1.0);
    let x = |f: f64| left + 54.0 + (right - left - 74.0) * (f / 20.0).log10() / 3.0;
    let y = |db: f64| top + 28.0 + (bottom - top - 64.0) * (30.0 - db) / 60.0;
    let band = |i: usize| page(view, || {
        let p = webish::dom::window().get("state").get("preset").get("pipeline").get("5").get("parameters");
        (p.get(&format!("f{i}")).number(), p.get(&format!("g{i}")).number())
    });
    // The first filter's node, dragged to 100 Hz and 12 dB.
    let (f, g) = band(0);
    real(view, E::MouseMoved, (x(f), y(g)));
    wait(app, 0.1);
    real(view, E::LeftMouseDown, (x(f), y(g)));
    let (cpu, _) = usage();
    spent();
    for i in 1..=30 {
        let k = i as f64 / 30.0;
        real(view, E::LeftMouseDragged, (x(f) + (x(100.0) - x(f)) * k, y(g) + (y(12.0) - y(g)) * k));
        wait(app, 1.0 / 60.0);
    }
    let (n, t) = spent();
    println!("dragging a filter for half a second: {:.0} ms CPU, {n} frames of {:.1} ms", 1e3 * (usage().0 - cpu), 1e3 * t / n.max(1) as f64);
    real(view, E::LeftMouseUp, (x(100.0), y(12.0)));
    wait(app, 0.4);
    let (f1, g1) = band(0);
    check((f1 - 100.0).abs() < 3.0 && (g1 - 12.0).abs() < 0.4, format!("a filter dragged from {f} Hz, {g} dB to 100 Hz, 12 dB: {f1} Hz, {g1} dB"));
    shot(view, &format!("{dir}/dragged.png"));

    let (sx, sy) = place(view, "effeTuneWorkbenchContainer", 0.5, 0.0);
    let at = (sx, sy + 200.0);
    let (cpu, _) = usage();
    spent();
    for _ in 0..60 {
        wheel(view, at.0, at.1, -12.0);
        wait(app, 1.0 / 60.0);
    }
    let (n, t) = spent();
    println!("scrolling for a second: {:.0} ms CPU, {n} frames of {:.1} ms", 1e3 * (usage().0 - cpu), 1e3 * t / n.max(1) as f64);
    shot(view, &format!("{dir}/scrolled.png"));
    part("at rest again", 3.0);
    if std::env::var("MYBRIR_PART").as_deref() == Ok("moves") {
        return;
    }
    sound(app, view, dir, other, &part, &check);
    tracks(app, view, dir, &part, &check);
    spatial(app, view, dir, other, &part, &check);
    // For `vmmap` and `sample` from outside.
    if let Some(s) = std::env::var("MYBRIR_HOLD").ok().and_then(|s| s.parse().ok()) {
        println!("holding");
        wait(app, s);
    }
}

/// Live input with a simulated system: the page's way to the sound and back. Nothing is heard.
fn sound(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, part: &dyn Fn(&str, f64), check: &dyn Fn(bool, String)) {
    let text = |name: &str| page(view, || id(name).get("textContent").text().split_whitespace().collect::<Vec<_>>().join(" "));
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let set = |name: &str, value: &str| {
        page(view, || {
            id(name).set("value", value);
            id(name).call("dispatchEvent", &[webish::dom::event("input", true)])
        }).ok();
        view.run();
    };
    let level = |side: &str| page(view, || {
        let mut x = [0f32; 512];
        ::page::levels(side == "right", &mut x);
        x.iter().fold(0f32, |m, x| m.max(x.abs()))
    });
    let near = |a: f32, b: f32| (a - b).abs() < 0.002 * b.max(0.01);
    // The bare signal, to know what is to be heard.
    let bypassed = || {
        if text("audioDspToggleLabel") == "DSP on" {
            press("audioDspToggleBtn");
        }
    };
    bypassed();
    press("recToggleBtn");
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(said.contains("start live input first") && text("recToggleBtn") == "Record", format!("no recording without live input: {said}"));
    press("liveInputToggleBtn");
    wait(app, 0.5);
    check(text("liveRoutingStatusText") == "Live: System audio (nothing plays)", format!("live without a player: {}", text("liveRoutingStatusText")));
    part("live, nothing plays", 3.0);
    other.plays.store(true, Relaxed);
    wait(app, 2.6);
    check(text("liveRoutingStatusText") == "Live: System audio", format!("another app plays: {}", text("liveRoutingStatusText")));
    check(near(level("left"), 0.25), format!("bypassed, it is heard as it came: {}", level("left")));
    set("liveOutVolSlider", "-20");
    wait(app, 0.3);
    check(near(level("left"), 0.025), format!("live volume at -20 dB: {}", level("left")));
    press("liveMuteBtn");
    wait(app, 0.3);
    check(level("left") == 0.0, format!("muted: {}", level("left")));
    // Muted here, but the recording has it as it came: a sine of -12 dB.
    crate::logic::catch_saved();
    press("recToggleBtn");
    wait(app, 1.5);
    press("recToggleBtn");
    wait(app, 0.6);
    let peak = crate::logic::catch_saved().pop().and_then(|(name, bytes)| {
        let mut d = mac_audio::decode::Decoder::open(std::sync::Arc::new(bytes), &name, 0.0).ok()?;
        let mut part = vec![0f32; 2 * 48000];
        let n = d.read(&mut part).ok()?;
        Some((d.seconds(), part[..2 * n].iter().fold(0f32, |m, x| m.max(x.abs()))))
    });
    check(peak.is_some_and(|(t, p)| (1.0..2.2).contains(&t) && near(p, 0.25)), format!("the live input recorded before mute and effects: {peak:?} {}", text("recStatus")));
    set("liveOutVolSlider", "0");
    wait(app, 0.3);
    let bare = level("left");
    press("audioDspToggleBtn");
    wait(app, 0.6);
    let (l, r) = (level("left"), level("right"));
    check(!near(l, bare) && l > 0.0, format!("with the effects: {l} left, {r} right; {}", text("audioDspChainSummary")));
    // The preamp of the Equalizer APO overlay is heard as it is written.
    let preamp = |db: f64| {
        page(view, || {
            let apo = webish::dom::window().get("state").get("apoOverlay");
            apo.set("enabled", true);
            apo.set("preampDb", db);
            webish::dom::window().call("recalculateAll", &[])
        }).ok();
        view.run();
        wait(app, 0.4);
        level("left")
    };
    let (a, b) = (preamp(0.0), preamp(-12.0));
    check((20.0 * (b / a).log10() + 12.0).abs() < 0.05, format!("an edit of -12 dB: {:.2} dB", 20.0 * (b / a).log10()));
    preamp(0.0);
    room(app, view, &level, check);
    // Without the messages.
    wait(app, 2.5);
    shot(view, &format!("{dir}/live-sine.png"));
    other.lively.store(true, Relaxed);
    wait(app, 0.5);
    // For `footprint`, `vmmap` and `sample` from outside.
    if let Some(s) = std::env::var("MYBRIR_HOLD_LIVE").ok().and_then(|s| s.parse().ok()) {
        println!("holding");
        wait(app, s);
    }
    part("live and heard, graph and meters open", 10.0);
    shot(view, &format!("{dir}/live.png"));
    other.lively.store(false, Relaxed);
    press("uiTabBtn-live");
    wait(app, 2.2);
    for name in ["liveInputDb", "liveLatencyReadout", "liveDetailCtx", "liveDetailInput", "liveDetailOutput", "liveDetailGraph", "liveDetailEngine", "liveDetailFps", "audioCtxRateBadge"] {
        println!("     {name}: {}", text(name));
    }
    check(text("liveInputDb") == "in -12.0 dBFS", format!("the input's level: {}", text("liveInputDb")));
    shot(view, &format!("{dir}/live-tab.png"));
    crate::system::seen(view, false, false);
    part("live, window hidden", 5.0);
    crate::system::seen(view, true, true);
    press("uiTabBtn-analyze");
    wait(app, 0.5);
    shot(view, &format!("{dir}/seen-again.png"));
    other.plays.store(false, Relaxed);
    wait(app, 5.0);
    check(text("liveRoutingStatusText") == "Live: System audio (nothing plays)", format!("the player has stopped: {}", text("liveRoutingStatusText")));
    part("live, nothing plays any more", 3.0);
    press("liveInputToggleBtn");
    wait(app, 0.5);
    check(text("liveRoutingStatusText") == "Live input idle" && text("liveInputToggleBtn") == "Start live input", format!("stopped: {}", text("liveRoutingStatusText")));
}

/// A room file loaded in the page sounds as it does in an engine made from the files themselves.
fn room(app: &NSApplication, view: &PageView, level: &dyn Fn(&str) -> f32, check: &dyn Fn(bool, String)) {
    use mac_core::{brir::Brir, mixer::mixer, simulated::LEVEL, sound::Settings};
    let folder = format!("{}/test_suite", project());
    let file = std::fs::read_dir(folder).ok().and_then(|d| d.flatten().map(|f| f.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("BRIR"))));
    let Some(bytes) = file.and_then(|p| std::fs::read(p).ok()) else { return check(false, "the reference room is not there".into()) };
    let brir = Brir::from_wav("reference", &bytes).expect("the reference room");
    page(view, || {
        let file = webish::files::file("room.wav", "audio/wav", bytes);
        if let Some(field) = webish::dom::node_of(&id("brirFileInput")) {
            webish::dom::give_files(field, vec![file]);
        }
    });
    view.run();
    wait(app, 2.5);
    let (preset, frames) = page(view, || {
        let w = webish::dom::window();
        (webish::object::to_json(&w.get("state").get("preset")).unwrap_or_default(), w.get("audioEngine").get("engineInfo").get("irFrames").number())
    });
    let settings = Settings { preset: preset.into(), brir: Some(brir.into()), limiter: false, ..Default::default() };
    let (mut engine, desk) = mixer(&settings, 48000.0, 512, None).expect("the reference chain");
    let (mut l, mut r) = (vec![0f32; 512], vec![0f32; 512]);
    for n in 0..150 {
        for (i, (l, r)) in l.iter_mut().zip(&mut r).enumerate() {
            *l = LEVEL * (std::f32::consts::TAU * ((n * 512 + i) % 48) as f32 / 48.0).sin();
            *r = *l;
        }
        engine.process(&mut l, &mut r);
    }
    let peak = |x: &[f32]| x.iter().fold(0f32, |m, x| m.max(x.abs()));
    let (want, is) = ([peak(&l), peak(&r)], [level("left"), level("right")]);
    let off = want.iter().zip(&is).map(|(a, b)| (20.0 * (b / a).log10()).abs()).fold(0.0, f32::max);
    check(frames as usize == desk.plays().1 && frames > 0.0, format!("the room has {frames} frames, by the files {}", desk.plays().1));
    check(off < 0.01, format!("with the room: {is:?}, by the files {want:?}"));
}

/// While Spatial plays, its tab opens from the other pages, by the mouse as a hand moves it.
fn tabs(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    use NSEventType as E;
    let data = format!("{}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data", project());
    if !std::path::Path::new(&data).exists() {
        return check(false, "Spatial needs the datasets: run tests/ash-golden.sh once".into());
    }
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let playing = || page(view, || !id("spatialPauseIcon").get("className").text().contains("hidden"));
    let until = |seconds: f64, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end && !f() {
            wait(app, 0.02);
        }
        f()
    };
    let song = format!("{dir}/tabs.ec3");
    std::fs::write(&song, std::fs::read(format!("{}/tests/joc/joc.lifecycle.ec3", project())).unwrap().repeat(40)).unwrap();
    page(view, || {
        webish::net::set_network(move |url| local(&data, url));
        ::page::listen(true);
        id("ashSpaceSelect").set("value", "AS-043");
    });
    press("uiTabBtn-spatial");
    wait(app, 0.5);
    let (x, y) = place(view, "spatialSpeakerStage", 0.5, 0.5);
    view.files_at(Some(CGPoint { x, y }), Some(vec![song.into()]));
    until(5.0, &|| page(view, || id("spatialDurationLabel").get("textContent").text() != "0:00"));
    press("spatialPlayPauseBtn");
    check(until(20.0, &playing), "it plays".into());
    wait(app, 1.0);
    // The same numbers on every run.
    let seed = std::cell::Cell::new(std::env::var("SEED").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(1));
    let chance = || {
        let mut s = seed.get();
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        seed.set(s);
        (s % 10_000) as f64 / 10_000.0
    };
    let tab = || page(view, || id("app").call("getAttribute", &["data-tab".into()]).unwrap_or_default().text());
    let seen = |name: &str| page(view, || {
        let r = id(name).call("getBoundingClientRect", &[]).unwrap_or_default();
        r.get("width").number() > 50.0 && r.get("height").number() > 50.0
    });
    let rounds: usize = std::env::var("ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let (mut failed, mut pictured) = (Vec::new(), 0);
    // A click as a hand does it: down, perhaps a few points of movement, a moment, up.
    let hand = |name: &str, share: (f64, f64), moves: (f64, f64), held: f64| {
        let at = place(view, name, share.0, share.1);
        real(view, E::MouseMoved, at);
        real(view, E::LeftMouseDown, at);
        wait(app, held / 2.0);
        let to = (at.0 + moves.0, at.1 + moves.1);
        if moves != (0.0, 0.0) {
            real(view, E::LeftMouseDragged, to);
        }
        wait(app, held / 2.0);
        real(view, E::LeftMouseUp, to);
    };
    for round in 0..rounds {
        // The last quarter in a narrow window.
        if round == rounds * 3 / 4 {
            if let Some(w) = view.window() {
                w.setContentSize(CGSize { width: 760.0, height: 900.0 });
                wait(app, 1.0);
            }
        }
        if !playing() {
            press("spatialPlayPauseBtn");
            until(5.0, &playing);
        }
        let from = ["analyze", "analyze", "live", "mushra"][(chance() * 4.0) as usize];
        hand(&format!("uiTabBtn-{from}"), (0.5, 0.5), (0.0, 0.0), 0.02);
        wait(app, 0.05 + 0.4 * chance());
        let left = tab() == from;
        let share = (0.1 + 0.8 * chance(), 0.1 + 0.8 * chance());
        let moves = if chance() < 0.5 { (0.0, 0.0) } else { ((chance() * 7.0).floor() - 3.0, (chance() * 7.0).floor() - 3.0) };
        let held = 0.12 * chance();
        hand("uiTabBtn-spatial", share, moves, held);
        wait(app, 0.15);
        let ok = left && tab() == "spatial" && seen("spatialSection");
        if !ok {
            let (at, under) = (place(view, "uiTabBtn-spatial", share.0, share.1), "");
            let doc = view.state().doc.borrow();
            let hit = doc.hit(at.0 as f32, at.1 as f32).and_then(|h| doc.get_node(h.node_id)).map(|n| format!("{:?}", n.element_data().map(|e| e.name.local.to_string())));
            drop(doc);
            failed.push(format!("round {round} from {from}: at {:.0}%,{:.0}% of the button, moved {moves:?}, held {:.0} ms, on {hit:?}{under}; page {}", 100.0 * share.0, 100.0 * share.1, 1e3 * held, tab()));
            press("uiTabBtn-spatial");
        } else if pictured < 3 && round % 17 == 5 {
            pictured += 1;
            // What moves while it plays would never give two pictures alike.
            press("spatialPlayPauseBtn");
            as_new(app, view, dir, &format!("round {round}, Spatial shown"), false, check);
        }
    }
    for f in &failed {
        println!("     {f}");
    }
    check(failed.is_empty(), format!("Spatial opens from the other pages while it plays: {} of {rounds} rounds failed", failed.len()));
}

/// What presses, drags and quick seconds of them do and do not do, by the mouse.
fn presses(app: &NSApplication, view: &PageView, check: &dyn Fn(bool, String)) {
    use NSEventType as E;
    let drag = |from: (f64, f64), to: (f64, f64)| {
        real(view, E::MouseMoved, from);
        real(view, E::LeftMouseDown, from);
        wait(app, 0.03);
        if to != from {
            real(view, E::LeftMouseDragged, to);
            wait(app, 0.05);
        }
        real(view, E::LeftMouseUp, to);
        wait(app, 0.05);
    };
    let at = |x: f64, y: f64| place(view, "frCanvas", x, y);
    // Every band: stage, band, frequency, gain and whether it is on.
    let bands = || page(view, || {
        let pipeline = webish::dom::window().get("state").get("preset").get("pipeline");
        let mut all = Vec::new();
        for i in 0..pipeline.get("length").number() as u32 {
            let p = pipeline.get(&i.to_string()).get("parameters");
            for b in 0..15 {
                let n = |k: &str| p.get(&format!("{k}{b}")).number();
                all.push((i, b, n("f"), n("g"), p.get(&format!("e{b}")) != false));
            }
        }
        all
    });
    let span = || page(view, || ["fMin", "fMax", "yMin", "yMax"].map(|k| webish::dom::window().get("state").get(k).number()));
    let rest = || wait(app, 0.8);
    let changed = |was: &[(u32, i32, f64, f64, bool)]| bands().into_iter().enumerate().filter(|(i, n)| was.get(*i).is_none_or(|w| format!("{w:?}") != format!("{n:?}"))).map(|(_, n)| n).collect::<Vec<_>>();
    // A new node by a drag, then a click on it and at once a drag of it: it moves and stays.
    let (a, b, c) = (at(0.37, 0.4), at(0.37, 0.25), at(0.63, 0.25));
    let start = bands();
    drag(a, b);
    rest();
    let made = changed(&start);
    check(matches!(made[..], [(.., g, true)] if g > 1.0), format!("a drag on the empty graph makes a node: {made:?}"));
    let before = bands();
    drag(b, b);
    drag(b, c);
    rest();
    let moved = changed(&before);
    check(matches!(moved[..], [(.., g, true)] if g > 1.0), format!("a click on a node and at once a drag of it moves it and leaves it: {moved:?}"));
    // Two clicks take a node away, as in the web app.
    let before = bands();
    drag(c, c);
    drag(c, c);
    rest();
    let gone = changed(&before);
    check(matches!(gone[..], [(.., g, false)] if g == 0.0), format!("two clicks on a node delete it: {gone:?}"));
    page(view, || id("toolModePanBtn").call("click", &[])).ok();
    view.run();
    rest();
    let home = span();
    drag(at(0.3, 0.5), at(0.3, 0.7));
    let once = span();
    drag(at(0.3, 0.5), at(0.3, 0.7));
    let twice = span();
    check(once != home && twice != once && twice != home, format!("two quick drags from one place pan twice: {home:?}, {once:?}, {twice:?}"));
    drag(at(0.3, 0.5), at(0.3, 0.5));
    rest();
    drag(at(0.3, 0.5), at(0.3, 0.5));
    drag(at(0.3, 0.5), at(0.3, 0.5));
    rest();
    check(span() == home, format!("two clicks on the empty graph bring the view home: {:?}", span()));
    // A button let go beside the one pressed does nothing.
    let tab = || page(view, || id("app").call("getAttribute", &["data-tab".into()]).unwrap_or_default().text());
    let (graph, live) = (tab(), place(view, "uiTabBtn-live", 0.5, 0.5));
    drag(place(view, "uiTabBtn-mushra", 0.5, 0.5), live);
    check(tab() == graph, format!("a press on one tab let go on another opens neither: {}", tab()));
    drag(live, live);
    check(tab() == "live", format!("a click opens a tab: {}", tab()));
}

/// The window's own buttons in the page's top row, in both layouts and with every tab.
fn top_row(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    use objc2_app_kit::NSWindowButton as B;
    let Some(window) = view.window() else { return };
    let Some(frame_view) = window.contentView().and_then(|v| unsafe { v.superview() }) else { return };
    let all = [B::CloseButton, B::MiniaturizeButton, B::ZoomButton];
    // In the page's pixels.
    let lights = || all.map(|b| window.standardWindowButton(b).map(|b| {
        let r = view.convertRect_fromView(b.bounds(), Some(&b));
        (r.origin.x / ZOOM, r.origin.y / ZOOM, (r.origin.x + r.size.width) / ZOOM, (r.origin.y + r.size.height) / ZOOM)
    }).unwrap_or_default());
    // Whom macOS gives a click at a place of the page.
    let hit = |x: f64, y: f64| frame_view.hitTest(frame_view.convertPoint_fromView(CGPoint { x: x * ZOOM, y: y * ZOOM }, Some(view)));
    let before = window.frame();
    for (width, name) in [(1440.0, "wide"), (760.0, "narrow")] {
        window.setContentSize(CGSize { width, height: 900.0 });
        wait(app, 0.8);
        for tab in ["analyze", "live", "mushra", "spatial", "analyze"] {
            page(view, || id(&format!("uiTabBtn-{tab}")).call("click", &[])).ok();
            view.run();
            wait(app, 0.4);
            let l = lights();
            // Nothing of the page that can be clicked or read lies under them.
            let (x0, y0, x1, y1) = (l[0].0 - 4.0, l[0].1, l[2].2 + 4.0, l[2].3);
            let under: Vec<String> = page(view, || {
                webish::object::items(&webish::dom::document().call("querySelectorAll", &["button, select, input, h2, img, .rail-group".into()]).unwrap_or_default()).into_iter().filter(|e| {
                    let r = e.call("getBoundingClientRect", &[]).unwrap_or_default();
                    let g = |k: &str| r.get(k).number();
                    g("width") > 0.0 && g("left") < x1 && g("right") > x0 && g("top") < y1 && g("bottom") > y0
                }).map(|e| format!("{} {}", e.get("tagName").text(), e.get("id").text())).collect()
            });
            let whom = |x: f64, y: f64| hit(x, y).map(|v| std::ptr::eq(&*v as *const _ as *const u8, view as *const _ as *const u8)).unwrap_or(false);
            let gets = l.iter().all(|r| !whom((r.0 + r.2) / 2.0, (r.1 + r.3) / 2.0));
            check(under.is_empty() && gets && x0 > 0.0, format!("{name}, {tab}: buttons at {x0:.0} to {x1:.0}, {y0:.0} to {y1:.0}, over {under:?}; clicks reach them: {gets}"));
            if name == "wide" {
                let (lx, ly) = page(view, || {
                    let logo = webish::dom::document().call("querySelector", &[".rail-logo img".into()]).unwrap_or_default();
                    let r = logo.call("getBoundingClientRect", &[]).unwrap_or_default();
                    (r.get("left").number(), r.get("top").number())
                });
let end = page(view, || id("rail").call("getBoundingClientRect", &[]).unwrap_or_default().get("bottom").number());
                check(lx < x1 && (44.0..60.0).contains(&(end - ly)), format!("the logo is in the lower left corner: at {lx:.0}, {ly:.0} of {end:.0}"));
            }
            if name == "wide" || tab == "analyze" {
                shot(view, &format!("{dir}/top-{name}-{tab}.png"));
            }
        }
        if name == "wide" {
            let (x, y) = place(view, "undoBtn", 0.5, 0.5);
            let page_has_it = hit(x, y).is_some_and(|v| std::ptr::eq(&*v as *const _ as *const u8, view as *const _ as *const u8));
            check(page_has_it && !view.on_bar(CGPoint { x, y }), "a button of the row still gets its clicks".into());
            check(view.on_bar(CGPoint { x: 450.0, y: 8.0 }), "an empty place of the row moves the window".into());
            check(!view.on_bar(CGPoint { x: 450.0, y: 300.0 }), "a place further down does not".into());
        }
    }
    window.setFrame_display(before, true);
    // The top edge in the other theme.
    // SAFETY: constants of the framework.
    for (name, look) in unsafe { [("light", objc2_app_kit::NSAppearanceNameAqua), ("dark", objc2_app_kit::NSAppearanceNameDarkAqua)] } {
        objc2_app_kit::NSAppearanceCustomization::setAppearance(&*window, objc2_app_kit::NSAppearance::appearanceNamed(look).as_deref());
        wait(app, 1.0);
        let l = lights();
        check((l[0].0 - crate::window::CORNER).abs() < 1.0 && ((l[0].1 + l[0].3) / 2.0 - 30.0).abs() < 1.5, format!("{name}: the buttons stay in the row: {:?}", l[0]));
        shot(view, &format!("{dir}/edge-{name}.png"));
    }
    objc2_app_kit::NSAppearanceCustomization::setAppearance(&*window, None);
    wait(app, 0.6);
}

/// The closed window gives its picture's memory back, and comes up with all of it.
fn closed(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    wait(app, 4.0);
    let before = usage().1;
    window.close();
    // Checks do not listen to macOS's notices.
    crate::window::put_away_later(view);
    wait(app, 4.0);
    let shut = usage().1;
    check(before - shut > 12.0, format!("closed: {shut:.1} MB after {before:.1}"));
    // Something changes meanwhile.
    page(view, || id("uiTabBtn-spatial").call("click", &[])).ok();
    view.run();
    wait(app, 0.5);
    let begun = Instant::now();
    view.bring_back();
    let took = begun.elapsed().as_secs_f64() * 1e3;
    window.orderBack(None);
    wait(app, 0.12);
    let first = pixels(view);
    wait(app, 1.0);
    let later = pixels(view);
    let same = first.zip(later).map(|(a, b)| (a.0 == b.0, (0..a.2.len().min(b.2.len()) / 4).filter(|i| (0..3).any(|k| a.2[4 * i + k].abs_diff(b.2[4 * i + k]) > 12)).count()));
    check(same.is_some_and(|s| s.0 && s.1 < 4000), format!("opened again after {took:.0} ms, whole from its first moment: {same:?} pixels change afterwards"));
    as_new(app, view, dir, "opened again", true, check);
}

/// The player bar with the bundled track, on a simulated output.
fn tracks(app: &NSApplication, view: &PageView, dir: &str, part: &dyn Fn(&str, f64), check: &dyn Fn(bool, String)) {
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let slide = |name: &str, value: &str| {
        page(view, || {
            id(name).set("value", value);
            id(name).call("dispatchEvent", &[webish::dom::event("input", true)])?;
            id(name).call("dispatchEvent", &[webish::dom::event("change", true)])
        }).ok();
        view.run();
    };
    let text = |name: &str| page(view, || id(name).get("textContent").text().trim().to_string());
    let el = |k: &str| page(view, || webish::dom::window().get("audioEl").get(k));
    let at = || el("currentTime").number();
    // Of half a second, for music has quiet moments.
    let loud = || (0..10).map(|_| {
        wait(app, 0.05);
        page(view, || {
            let mut x = [0f32; 2048];
            ::page::levels(false, &mut x);
            x.iter().fold(0f32, |m, x| m.max(x.abs()))
        })
    }).fold(0f32, f32::max);
    let said = || page(view, || id("toastContainer").get("textContent").text());
    press("uiTabBtn-mushra");
    page(view, || ::page::listen(true));
    wait(app, 0.6);
    // The app's own track, also where there is no project: `MYBRIR_PART=song`.
    let own = page(view, || webish::object::length(&webish::dom::window().get("audioEngine").get("tracks")));
    press("audioPlayPauseBtn");
    let end = Instant::now() + Duration::from_secs(5);
    while at() < 0.5 && Instant::now() < end {
        wait(app, 0.05);
    }
    let heard = loud().max(loud());
    check(own == 1 && at() >= 0.5 && heard > 1e-3 && el("duration").number() > 180.0, format!("the app's own track plays: {own} in the list, {:.0} s long, at {:.1}, peak {heard:.3} {}", el("duration").number(), at(), said()));
    press("audioPlayPauseBtn");
    wait(app, 0.3);
    if std::env::var("MYBRIR_PART").as_deref() == Ok("song") {
        return page(view, || ::page::listen(false));
    }
    // A file dropped on the player bar.
    let song = format!("{}/test_suite/20 - 看花.flac", project());
    let (x, y) = place(view, "audioTrackDot", 0.5, 0.5);
    let count = || page(view, || webish::object::length(&webish::dom::window().get("audioEngine").get("tracks")));
    let old = count();
    let takes = view.files_at(Some(CGPoint { x, y }), None) == objc2_app_kit::NSDragOperation::Copy;
    let marked = page(view, || id("audioPlayerSection").get("className").text().contains("lg-drop-active"));
    let refuses = view.files_at(Some(CGPoint { x: 30.0, y: 600.0 }), None) == objc2_app_kit::NSDragOperation::None;
    let unmarked = page(view, || !id("audioPlayerSection").get("className").text().contains("lg-drop-active"));
    view.files_at(Some(CGPoint { x, y }), Some(vec![song.into()]));
    wait(app, 0.4);
    check(takes && marked && refuses && unmarked && count() == old + 1, format!("a file dropped on the player: {old} tracks, then {}; takes {takes}, marked {marked}, elsewhere not {refuses}, {unmarked}", count()));
    press("unloadAudioBtn");
    // Other parts have moved it.
    slide("audioOutputVolSlider", "0");
    wait(app, 0.4);
    press("audioPlayPauseBtn");
    wait(app, 2.0);
    check(!el("paused").is_truthy() && at() > 0.8 && at() < 2.1, format!("the track plays: {} at {:.2} s of {} {}", text("audioTrackName"), at(), text("audioDuration"), said()));
    let full = loud();
    check(full > 0.001, format!("it is heard: {full}"));
    slide("audioOutputVolSlider", "-60");
    wait(app, 0.3);
    check(loud() < full * 0.02, "the player's volume works".into());
    slide("audioOutputVolSlider", "0");
    slide("audioScrubber", "500");
    wait(app, 1.0);
    let length = el("duration").number();
    check((at() - length / 2.0).abs() < 1.6, format!("a jump to the middle: {:.1} s of {length:.1}", at()));
    part("a track plays", 5.0);
    shot(view, &format!("{dir}/track.png"));
    press("audioPlayPauseBtn");
    wait(app, 0.4);
    let place = at();
    wait(app, 0.6);
    // What a room still echoes after a second is far below hearing.
    let rest = loud();
    check(el("paused").is_truthy() && at() == place && rest < 1e-4, format!("paused at {place:.2} s, silent: {rest:e}"));
    press("audioPlayPauseBtn");
    wait(app, 0.8);
    check(at() > place && at() < place + 1.2, format!("goes on from there: {:.2} s", at()));
    slide("audioScrubber", "998");
    wait(app, 1.5);
    check(el("ended").is_truthy() && el("paused").is_truthy(), format!("ends by itself at {:.1} s", at()));
    // Leaving the page stops it.
    slide("audioScrubber", "300");
    press("audioPlayPauseBtn");
    wait(app, 0.6);
    let plays = !el("paused").is_truthy();
    press("uiTabBtn-analyze");
    wait(app, 0.4);
    check(plays && el("paused").is_truthy(), "a track pauses when its page is left".into());
    page(view, || ::page::listen(false));
    wait(app, 4.0);
    part("after the track", 2.0);
}

/// Spatial with a track of 20 s: the decoder's own test stream, five times. Datasets are read from
/// where `tests/ash-golden.sh` puts them.
fn spatial(app: &NSApplication, view: &PageView, dir: &str, player: &Simulated, part: &dyn Fn(&str, f64), check: &dyn Fn(bool, String)) {
    let root = project();
    let data = format!("{root}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data");
    if !std::path::Path::new(&data).exists() {
        return check(false, "Spatial needs the datasets: run tests/ash-golden.sh once".into());
    }
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let slide = |name: &str, value: &str| {
        page(view, || {
            id(name).set("value", value);
            for kind in ["input", "change"] {
                id(name).call("dispatchEvent", &[webish::dom::event(kind, true)])?;
            }
            Ok::<_, JsValue>(())
        }).ok();
        view.run();
    };
    let text = |name: &str| page(view, || id(name).get("textContent").text().trim().to_string());
    let hidden = |name: &str| page(view, || id(name).get("className").text().split(' ').any(|c| c == "hidden"));
    let playing = || !hidden("spatialPauseIcon");
    // "0:07"
    let clock = |name: &str| text(name).split(':').filter_map(|p| p.parse::<f64>().ok()).fold(0.0, |t, p| t * 60.0 + p);
    let level = |seconds: f64| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let mut most = 0f32;
        while Instant::now() < end {
            wait(app, 0.04);
            most = page(view, || {
                let mut x = [0f32; 2048];
                ::page::levels(false, &mut x);
                x.iter().fold(most, |m, x| m.max(x.abs()))
            });
        }
        most
    };
    let until = |seconds: f64, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end && !f() {
            wait(app, 0.02);
        }
        f()
    };
    let said = || page(view, || id("toastContainer").get("textContent").text());
    let one = std::fs::read(format!("{root}/tests/joc/joc.lifecycle.ec3")).unwrap();
    let song = format!("{dir}/spatial.ec3");
    std::fs::write(&song, one.repeat(5)).unwrap();
    page(view, || {
        webish::net::set_network(move |url| local(&data, url));
        ::page::listen(true);
    });
    slide("ashSpaceSelect", "AS-043");
    press("uiTabBtn-spatial");
    wait(app, 0.5);
    // A real track instead: at several places, without a dropout.
    if let Some(track) = std::env::var_os("MYBRIR_TRACK") {
        let (x, y) = place(view, "spatialSpeakerStage", 0.5, 0.5);
        view.files_at(Some(CGPoint { x, y }), Some(vec![track.into()]));
        let known = until(5.0, &|| clock("spatialDurationLabel") > 0.0);
        let all = clock("spatialDurationLabel");
        check(known, format!("the track: {}, {} {}", text("spatialBarTrackName"), text("spatialDurationLabel"), said()));
        page(view, || {
            let open = webish::dom::document().call("querySelector", &["[data-drawer=\"spatial-details\"]".into()]).unwrap_or_default();
            open.call("click", &[])
        }).ok();
        press("spatialPlayPauseBtn");
        check(until(20.0, &|| playing() && clock("spatialTimeLabel") >= 1.0), format!("it plays: {} {}", text("spatialStatusLine"), said()));
        for i in 0..6 {
            let to = (all * (0.02 + 0.17 * i as f64)).round();
            slide("spatialSeekRange", &to.to_string());
            let there = until(3.0, &|| (to..to + 2.5).contains(&clock("spatialTimeLabel")));
            let heard = level(3.0);
            check(there && playing() && heard > 1e-3, format!("at {}: peak {heard:.3}, {}, {}", text("spatialTimeLabel"), text("spatialObjectsBtn"), text("spatialStatusLine")));
            shot(view, &format!("{dir}/track-{i}.png"));
        }
        let stats = text("spatialDecoderStats");
        part("the track plays, its stage in view", 6.0);
        press("uiTabBtn-analyze");
        wait(app, 1.0);
        press("uiTabBtn-spatial");
        wait(app, 0.5);
        check(playing(), "it goes on when another page was seen".into());
        slide("spatialSeekRange", &(all - 4.0).to_string());
        check(until(9.0, &|| !playing()), format!("it stops at its end: {}", text("spatialStatusLine")));
        return check(!said().contains("Spatial:") && stats.ends_with("Dropouts0"), format!("no errors were shown {}; {stats}", said()));
    }
    let (x, y) = place(view, "spatialSpeakerStage", 0.5, 0.5);
    view.files_at(Some(CGPoint { x, y }), Some(vec![song.into()]));
    let named = until(3.0, &|| text("spatialTimeLabel").starts_with("0") && clock("spatialDurationLabel") >= 20.0);
    check(named, format!("a file dropped on the stage: {}, {} {}", text("spatialBarTrackName"), text("spatialDurationLabel"), said()));

    let begun = Instant::now();
    press("spatialPlayPauseBtn");
    let started = until(20.0, &|| playing() && clock("spatialTimeLabel") >= 1.0);
    let took = begun.elapsed().as_secs_f64();
    check(started, format!("it plays after {:.1} s with the room generated: {} {}", took - 1.0, text("spatialStatusLine"), said()));
    let full = level(1.0);
    check(full > 1e-3, format!("it is heard: {full}"));
    let objects = text("spatialObjectsBtn");
    check(objects.contains('·'), format!("the stage shows them: {objects}"));
    shot(view, &format!("{dir}/spatial.png"));
    slide("audioOutputVolSlider", "-60");
    wait(app, 0.4);
    check(level(0.4) < full * 0.02, "the volume works".into());
    slide("audioOutputVolSlider", "0");

    slide("spatialSeekRange", "10");
    let jumped = until(3.0, &|| (10.0..12.0).contains(&clock("spatialTimeLabel")));
    check(jumped && playing(), format!("a jump: at {}", text("spatialTimeLabel")));
    part("Spatial plays, its stage in view", 4.0);
    // A recording of it, with a pause in it: two parts of a second and a half.
    crate::logic::catch_saved();
    page(view, || id("recSourceSelect").set("value", "spatial"));
    press("recToggleBtn");
    wait(app, 1.5);
    press("spatialPlayPauseBtn");
    wait(app, 1.0);
    press("spatialPlayPauseBtn");
    wait(app, 1.5);
    let status = text("recStatus");
    press("recToggleBtn");
    let mut saved = Vec::new();
    let end = Instant::now() + Duration::from_secs(4);
    while saved.is_empty() && Instant::now() < end {
        wait(app, 0.05);
        saved = crate::logic::catch_saved();
    }
    let made = saved.pop().and_then(|(name, bytes)| {
        let mut d = mac_audio::decode::Decoder::open(std::sync::Arc::new(bytes), &name, 0.0).ok()?;
        let (mut n, mut most, mut part) = (0, 0f32, vec![0f32; 8192]);
        loop {
            let k = d.read(&mut part).ok()?;
            if k == 0 {
                return Some((name, d.seconds(), n, most));
            }
            n += k;
            most = part[..2 * k].iter().fold(most, |m, x| m.max(x.abs()));
        }
    });
    check(made.as_ref().is_some_and(|m| (2.4..3.6).contains(&m.1) && m.3 > 1e-3), format!("a recording with a pause in it, saved: {made:?}; on the way {status:?} {}", said()));

    // Another room while it plays: no gap longer than a fade.
    slide("ashSpaceSelect", "AS-006");
    let other = until(8.0, &|| text("spatialStatusLine").contains("AS-006"));
    check(other && playing() && level(0.5) > 1e-3, format!("another room while it plays: {} {}", text("spatialStatusLine"), said()));

    press("spatialPlayPauseBtn");
    wait(app, 0.6);
    let at = text("spatialTimeLabel");
    let rest = level(0.5);
    check(!playing() && text("spatialTimeLabel") == at && rest < 1e-4, format!("paused at {at}, silent: {rest:e}"));
    press("spatialPlayPauseBtn");
    let on = until(3.0, &|| playing() && level(0.1) > 1e-3);
    check(on, format!("goes on: {}", text("spatialTimeLabel")));
    slide("spatialSeekRange", "19");
    check(until(6.0, &|| !playing()), format!("stops by itself at the end {}", said()));
    let late = said();
    check(!late.contains("Spatial:"), format!("no errors were shown {late}"));
    // The decoder and the speakers go again.
    wait(app, 3.0);
    part("after Spatial", 2.0);

    // What other apps play, on twelve channels.
    crate::logic::catch_saved();
    let borrowed = || player.borrowed.load(Relaxed);
    let status = || text("spatialStatusLine");
    let chosen = |name: &str| page(view, || id(name).call("getAttribute", &["aria-pressed".into()]).is_ok_and(|v| v.text() == "true"));
    // Asked once, in a real dialog, with a real click.
    crate::logic::stop_catching();
    let click = |name: &str| {
        for kind in [NSEventType::MouseMoved, NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
            real(view, kind, place(view, name, 0.5, 0.5));
        }
        wait(app, 0.5);
    };
    let lists = || page(view, || id("spatialPlaylistSelect").get("options").get("length").number());
    let before = lists();
    let asked = answer(view, "Cancel");
    page(view, || id("spatialPlaylistNewBtn").call("click", &[])).ok();
    view.run();
    wait(app, 1.0);
    check(asked.borrow().as_ref().is_some_and(|t| t.contains("Playlist name:")) && lists() == before, format!("a playlist's name is asked for, cancelled: {:?}", asked.take()));
    let asked = answer(view, "OK");
    page(view, || id("spatialPlaylistNewBtn").call("click", &[])).ok();
    view.run();
    wait(app, 1.0);
    check(asked.borrow().is_some() && lists() == before + 1.0, format!("and given: {before} playlists, then {}", lists()));
    press("spatialPlaylistDeleteBtn");
    check(lists() == before, "the empty playlist is deleted without a question".into());
    let asked = answer(view, "Cancel");
    click("spatialSystemBtn");
    check(asked.borrow().as_ref().is_some_and(|t| t.contains("BlackHole 16ch")) && !borrowed() && chosen("spatialFilesBtn"), format!("System explains itself, and nothing changes when cancelled: {:?}", asked.take().map(|t| t.chars().take(60).collect::<String>())));
    let asked = answer(view, "OK");
    click("spatialSystemBtn");
    check(asked.borrow().is_some(), "and is asked again the next time".into());
    crate::logic::catch_saved();
    let on = until(20.0, &|| status().contains("nothing plays"));
    check(on && borrowed() && chosen("spatialSystemBtn"), format!("live surround waits for an app, the output is borrowed: {} {}", status(), said()));
    player.plays.store(true, Relaxed);
    let plays = until(4.0, &|| status().contains("Simulated output"));
    let full = level(1.0);
    check(plays && full > 0.01, format!("an app plays: {} at {full}", status()));
    shot(view, &format!("{dir}/system.png"));
    part("live surround, its stage in view", 4.0);
    press("spatialMuteAllBtn");
    wait(app, 0.5);
    let muted = level(0.4);
    press("spatialUnmuteAllBtn");
    wait(app, 0.5);
    check(muted < full * 1e-3 && level(0.4) > full * 0.5, format!("all speakers muted: {muted:e}, and not"));
    slide("ashSpaceSelect", "AS-043");
    let room = until(8.0, &|| status() == "System · 7.1.4 · AS-043 · Simulated output");
    check(room && level(0.5) > 0.01 && borrowed(), format!("another room: {} {}", status(), said()));
    press("spatialFilesBtn");
    let off = until(3.0, &|| !borrowed());
    wait(app, 0.5);
    check(off && level(0.3) == 0.0 && chosen("spatialFilesBtn"), format!("switched to files, the output is given back: {:?}", status()));
    // One at a time: a file, and live input, end it.
    press("spatialSystemBtn");
    let again = until(8.0, &|| borrowed());
    press("spatialPlayPauseBtn");
    let file = until(8.0, &|| playing() && !borrowed());
    check(again && file, format!("a file ends it: {}", status()));
    press("spatialSystemBtn");
    let again = until(8.0, &|| borrowed() && !playing());
    press("uiTabBtn-live");
    press("liveInputToggleBtn");
    let live = until(4.0, &|| !borrowed() && text("liveRoutingStatusText").starts_with("Live: System audio"));
    check(again && live, format!("live input ends it: {}", text("liveRoutingStatusText")));
    press("uiTabBtn-spatial");
    press("spatialSystemBtn");
    let back = until(8.0, &|| borrowed() && text("liveRoutingStatusText") == "Live input idle");
    check(back, format!("and it ends live input: {} {}", text("liveRoutingStatusText"), status()));
    ::page::end();
    check(!borrowed(), "the app's end gives the output back".into());
    player.plays.store(false, Relaxed);
    page(view, || ::page::listen(false));
}
