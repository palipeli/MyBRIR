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
            // The real pointer is none of it: whoever uses the Mac meanwhile would drag what the check holds.
            use NSEventType as E;
            if matches!(e.r#type(), E::MouseMoved | E::LeftMouseDown | E::LeftMouseUp | E::LeftMouseDragged | E::RightMouseDown | E::RightMouseUp | E::MouseEntered | E::MouseExited | E::ScrollWheel) {
                REAL.set(REAL.get() + 1);
            } else {
                app.sendEvent(&e);
            }
        }
        });
    }
}

thread_local! {
    /// Events of the real pointer that came over the window meanwhile, and were left out.
    pub static REAL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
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

/// The heap: MB in use, and held for later.
pub fn heap() -> (f64, f64) {
    #[repr(C)]
    #[derive(Default)]
    struct Statistics {
        blocks: u32,
        used: usize,
        most: usize,
        held: usize,
    }
    extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, to: *mut Statistics);
    }
    let mut s = Statistics::default();
    // SAFETY: no zone stands for all of them; the structure is the one of `malloc/malloc.h`.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut s) };
    (s.used as f64 / 1048576.0, s.held as f64 / 1048576.0)
}

const TOOLSET: &str = "https://raw.githubusercontent.com/ShanonPearce/ASH-Toolset/";

/// `fetch` from a local copy of ASH-Toolset's `data/`, for checks without a network.
pub fn local(data: &str, url: &str) -> webish::net::Parts {
    let (tx, rx) = futures_channel::mpsc::unbounded();
    let file = url.strip_prefix(TOOLSET).and_then(|p| p.split_once("/data/")).map(|(_, p)| format!("{data}/{p}"));
    let _ = match file.map(std::fs::read) {
        Some(Ok(b)) => tx.unbounded_send(webish::net::Part::Head { status: 200, length: Some(b.len() as u64), tag: None, wait: None }).and_then(|_| tx.unbounded_send(webish::net::Part::Bytes(b))),
        _ => tx.unbounded_send(webish::net::Part::Failed(format!("not here: {url}"))),
    };
    rx
}

fn taken(view: &PageView) -> Option<CFRetained<CGImage>> {
    taken_of(&*view.window()?)
}

fn taken_of(window: &objc2_app_kit::NSWindow) -> Option<CFRetained<CGImage>> {
    extern "C" {
        fn CGWindowListCreateImage(bounds: CGRect, list: u32, window: u32, image: u32) -> *mut CGImage;
    }
    let null = CGRect { origin: CGPoint { x: f64::INFINITY, y: f64::INFINITY }, size: CGSize { width: 0.0, height: 0.0 } };
    // SAFETY: the function gives us the image or null.
    let image = unsafe { CGWindowListCreateImage(null, 1 << 3, window.windowNumber() as u32, 1 | 1 << 3) };
    // SAFETY: as above.
    std::ptr::NonNull::new(image).map(|i| unsafe { CFRetained::from_raw(i) })
}

/// A part of the window, in the page's pixels, as it is shown at this moment.
pub fn part_of(view: &PageView, part: kurbo::Rect) -> Option<CFRetained<CGImage>> {
    extern "C" {
        fn CGWindowListCreateImage(bounds: CGRect, list: u32, window: u32, image: u32) -> *mut CGImage;
    }
    let window = view.window()?;
    let r = CGRect { origin: CGPoint { x: part.x0 * ZOOM, y: part.y0 * ZOOM }, size: CGSize { width: part.width() * ZOOM, height: part.height() * ZOOM } };
    let r = window.convertRectToScreen(view.convertRect_toView(r, None));
    // The window server counts from the top of the first screen.
    let top = objc2_app_kit::NSScreen::screens(objc2::MainThreadMarker::new()?).firstObject()?.frame().size.height;
    let r = CGRect { origin: CGPoint { x: r.origin.x, y: top - r.origin.y - r.size.height }, size: r.size };
    // SAFETY: the function gives us the image or null.
    let image = unsafe { CGWindowListCreateImage(r, 1 << 3, window.windowNumber() as u32, 1 | 1 << 3) };
    // SAFETY: as above.
    std::ptr::NonNull::new(image).map(|i| unsafe { CFRetained::from_raw(i) })
}

/// `seconds` of a part of the window as pictures, `PATH-MILLISECONDS.png`: a movement is judged by what is seen of it. Without pictures it only waits.
pub fn film(app: &NSApplication, view: &PageView, part: kurbo::Rect, seconds: f64, path: &str) {
    if std::env::var_os("MYBRIR_NO_PICTURES").is_some() {
        return wait(app, seconds);
    }
    let (begun, mut all) = (Instant::now(), Vec::new());
    while begun.elapsed().as_secs_f64() < seconds {
        all.extend(part_of(view, part).map(|i| (begun.elapsed().as_millis(), i)));
        wait(app, 0.004);
    }
    all.iter().for_each(|(ms, i)| save_picture(i, &format!("{path}-{ms:03}.png")));
}

pub fn save_picture(image: &CGImage, path: &str) {
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    // SAFETY: no properties are given.
    if let Some(png) = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) } {
        let _ = std::fs::write(path, png.to_vec());
    }
}

/// Our own window as the window server shows it: no permission needed for that.
/// `MYBRIR_NO_PICTURES`: none, for they add 20 MB each to what is measured.
pub fn shot(view: &PageView, path: &str) {
    // `ONLY_PICTURE=NAME`: no others, for each of them takes 20 MB, which the app then shows as its own.
    if std::env::var("ONLY_PICTURE").is_ok_and(|n| !path.contains(&n)) {
        return;
    }
    if std::env::var_os("MYBRIR_NO_PICTURES").is_some() {
        return;
    }
    if let Some(w) = view.window() {
        shot_of(&w, path);
    }
}

pub fn shot_of(window: &objc2_app_kit::NSWindow, path: &str) {
    let Some(image) = taken_of(window) else { return println!("no picture of the window") };
    save_picture(&image, path);
}

/// The Effects menu: add, change, move and remove, in the list, the preset and the sound.
/// The surround page: its strips and room, under the graph, for what the Spatial player plays on the simulated output.
fn surround(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, part: &dyn Fn(&str, f64), check: &dyn Fn(bool, String)) {
    let root = project();
    let data = format!("{root}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data");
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
    let rect = |what: &str| page(view, || {
        let r = find(what).call("getBoundingClientRect", &[]).unwrap_or_default();
        ["left", "top", "width", "height"].map(|k| r.get(k).number())
    });
    // The power of each ear over one turn of the stream, as an amplitude: the same wherever in it this begins.
    let one = std::fs::read(format!("{root}/tests/joc/joc.lifecycle.ec3")).unwrap();
    let turn = std::cell::Cell::new(4.0f64);
    let ears = || {
        wait(app, 0.6);
        let (mut sum, mut n) = ([0f64; 2], 0);
        let begun = Instant::now();
        let mut next = 0.0;
        while next < turn.get() - 0.02 {
            while begun.elapsed().as_secs_f64() < next {
                wait(app, 0.004);
            }
            for (ear, sum) in sum.iter_mut().enumerate() {
                let mut x = [0f32; 2048];
                page(view, || ::page::levels(ear == 1, &mut x));
                *sum += x.iter().map(|x| f64::from(x * x)).sum::<f64>();
            }
            (n, next) = (n + 2048, next + 2048.0 / 48000.0);
        }
        sum.map(|s| (s / f64::from(n)).sqrt() as f32)
    };
    let db = |a: f32, b: f32| 20.0 * (a.max(1e-9) / b.max(1e-9)).log10();
    let both = |e: [f32; 2]| (e[0] * e[0] + e[1] * e[1]).sqrt();
    page(view, || {
        webish::net::set_network(move |url| local(&data, url));
        ::page::listen(true);
    });
    crate::logic::catch_saved();
    page(view, || id("ashSpaceSelect").set("value", "AS-043"));
    check(count("[data-ch]") == 0, "the strips are not made while nobody sees them".into());
    press("#uiTabBtn-spatial");
    wait(app, 0.5);
    press("#uiTabBtn-analyze");
    press("[data-drawer=surround][data-tabs=analyze]");
    wait(app, 4.0);
    view.state().spent.take();
    wait(app, 2.0);
    let frames = view.state().spent.take().0;
    check(frames == 0 && count("[data-ch]") == 12, format!("the strips open and nothing playing, nothing is drawn: {frames} frames"));
    press("[data-drawer=peq][data-tabs=analyze]");
    press("#uiTabBtn-spatial");
    wait(app, 0.5);
    check(count("[data-drawer=surround][data-tabs=spatial], #spatialLevelRows, #spatialLevelCanvas, #spatialSourceSeg") == 0, "Spatial's page has no second set of meters and no switch of sources".into());
    let song = format!("{dir}/surround.ec3");
    std::fs::write(&song, one.repeat(150)).unwrap();
    let (x, y) = place(view, "spatialSpeakerStage", 0.5, 0.5);
    view.files_at(Some(CGPoint { x, y }), Some(vec![song.into()]));
    let clock = |name: &str| text(name).split(':').filter_map(|p| p.parse::<f64>().ok()).fold(0.0, |t, p| t * 60.0 + p);
    check(until(5.0, &|| clock("spatialDurationLabel") > 100.0), format!("a long track: {}", text("spatialDurationLabel")));
    let mut decoder = mac_audio::decode::Decoder::open(std::sync::Arc::new(one.clone()), "one.ec3", 0.0).ok();
    if let Some(d) = decoder.as_mut() {
        turn.set(d.seconds());
    }
    press("#spatialPlayPauseBtn");
    check(until(30.0, &|| clock("spatialTimeLabel") >= 1.0), format!("it plays: {}", text("spatialStatusLine")));
    press("#uiTabBtn-analyze");
    press("[data-drawer=surround][data-tabs=analyze]");
    wait(app, 0.8);
    let seen = |name: &str| page(view, || id(name).call("getBoundingClientRect", &[]).unwrap_or_default().get("height").number()) > 50.0;
    check(count("[data-ch]") == 12 && seen("surroundPanel") && !seen("peqWorkbenchSection"), format!("beside the parametric EQ's tab: {} strips, {}", count("[data-ch]"), text("surroundLayout")));
    check(count("#surroundSystemBtn, #surroundListenerType, #surroundDataset, #surroundListener, #surroundYaw, #surroundAhead") == 0, "no live surround and no head card".into());
    check(value("#surroundRoomSelect") == "AS-043", format!("the room is the Room drawer's: {}", value("#surroundRoomSelect")));
    check(text("surroundStatus") == text("spatialStatusLine") && text("surroundStatus").contains("AS-043"), format!("it says what plays: {:?}", text("surroundStatus")));
    let at = |what: &str, name: &str| page(view, || {
        // By the name on the strip, not by an order known here.
        let all = webish::dom::document().call("querySelectorAll", &["[data-ch]".into()]).unwrap_or_default();
        (0..webish::object::length(&all)).map(|i| all.get(&i.to_string())).find(|e| e.call("querySelector", &["b".into()]).unwrap_or_default().get("textContent").text() == name)
            .map_or(String::new(), |e| format!("[data-strip={what}][data-slot=\"{}\"]", e.get("dataset").get("ch").text()))
    });
    let names = ["FL", "FR", "C", "LFE", "SL", "SR", "RL", "RR", "TFL", "TFR", "TBL", "TBR"];
    check(names.iter().all(|s| !at("mute", s).is_empty()), "each speaker of 7.1.4 has a strip".into());
    // The meters: coloured bars that move, in the place of their canvas, where all else is grey.
    let bars = || {
        let [left, top, width, height] = rect("#surroundMeters");
        let inner = page(view, || webish::dom::window().get("innerWidth").number());
        let Some((w, h, p)) = pixels(view) else { return Vec::new() };
        let k = w as f64 / inner;
        let mut found = Vec::new();
        for y in (top * k) as usize..(((top + height) * k) as usize).min(h) {
            for x in (left * k) as usize..(((left + width) * k) as usize).min(w) {
                let c = &p[4 * (y * w + x)..][..3];
                if c.iter().max().unwrap() - c.iter().min().unwrap() > 90 {
                    found.push((x, y));
                }
            }
        }
        found
    };
    let first = bars();
    check(!first.is_empty(), format!("the meters show what plays: {} coloured pixels", first.len()));
    shot(view, &format!("{dir}/surround.png"));
    part("the surround page with its meters, a track playing", 4.0);
    let all = ears();
    check(both(all) > 1e-3, format!("it is heard: {all:?}"));
    // Each speaker alone, to know which the stream plays on: it has sound on few.
    let alone: Vec<(&str, [f32; 2])> = names.iter().map(|&name| {
        press(&at("solo", name));
        let e = ears();
        press(&at("solo", name));
        (name, e)
    }).collect();
    let (name, loud) = alone.iter().copied().max_by(|a, b| both(a.1).total_cmp(&both(b.1))).unwrap_or(("C", [0.0; 2]));
    press(&at("solo", name));
    check(pressed(&at("solo", name)) && !page(view, || id("surroundClearSolo").get("className").text()).contains("hidden"), format!("{name} alone, and the button that ends it shows"));
    let before = ears();
    check(db(both(before), both(loud)).abs() < 0.5, format!("the same again: {:.2} dB", db(both(before), both(loud))));
    set(&at("gain", name), "-20");
    let less = ears();
    check((db(both(less), both(before)) + 20.0).abs() < 0.5, format!("20 dB less: {:.2}", db(both(less), both(before))));
    set(&at("gain", name), "99");
    check(value(&at("gain", name)) == "20", format!("a level stays within its limits: {}", value(&at("gain", name))));
    set(&at("gain", name), "0");
    // The meters are of what the track sends to each speaker, before the strip's level: the bar stands on the strip that sounds.
    let its = at("mute", name);
    let [left, _, width, _] = page(view, || {
        let r = find(&its).call("closest", &["[data-ch]".into()]).unwrap_or_default().call("getBoundingClientRect", &[]).unwrap_or_default();
        ["left", "top", "width", "height"].map(|k| r.get(k).number())
    });
    let to_page = page(view, || webish::dom::window().get("innerWidth").number()) / pixels(view).map_or(1.0, |p| p.0 as f64);
    let at_strip = bars();
    check(!at_strip.is_empty() && at_strip.iter().all(|p| (left..=left + width).contains(&(p.0 as f64 * to_page))), format!("{name}'s meter is the one that shows: {} pixels", at_strip.len()));
    press(&at("invert", name));
    let turned = ears();
    check(db(both(turned), both(before)).abs() < 0.5 && pressed(&at("invert", name)), format!("the other polarity, as loud: {:.2} dB", db(both(turned), both(before))));
    press(&at("invert", name));
    set(&at("delay", name), "5");
    wait(app, 1.5);
    let late = ears();
    check(db(both(late), both(before)).abs() < 0.5, format!("5 ms later, as loud: {:.2} dB", db(both(late), both(before))));
    set(&at("delay", name), "0");
    wait(app, 1.0);
    press("#surroundClearSolo");
    // A real click.
    let [x, y, w, h] = rect(&at("mute", name));
    for kind in [NSEventType::MouseMoved, NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        real(view, kind, (x + w / 2.0, y + h / 2.0));
    }
    wait(app, 0.3);
    let without = ears();
    check(pressed(&at("mute", name)) && db(both(without), both(all)) < -0.5, format!("{name} muted by a real click: {:.1} dB", db(both(without), both(all))));
    press("#surroundMuteAll");
    let silent = ears();
    press("#surroundUnmuteAll");
    let back = ears();
    check(both(silent) < 1e-4 && db(both(back), both(all)).abs() < 0.5, format!("all muted {:e}, and not: {:.2} dB", both(silent), db(both(back), both(all))));
    set("#surroundRoomSelect", "AS-006");
    let other_room = until(20.0, &|| text("surroundStatus").contains("AS-006"));
    check(other_room && page(view, || id("ashSpaceSelect").get("value").text()) == "AS-006" && both(ears()) > 1e-3, format!("another room, from the Room card: {}", text("surroundStatus")));
    set(&at("gain", "FL"), "-3");
    press(&at("mute", "FR"));
    press("#surroundReset");
    check(value(&at("gain", "FL")) == "0" && !pressed(&at("mute", "FR")), "reset: the channels as they were".into());
    theme(view, false);
    view.run();
    wait(app, 1.0);
    shot(view, &format!("{dir}/surround-light.png"));
    theme(view, true);
    view.run();
    wait(app, 0.5);
    // The widest layout.
    set("#spatialLayoutSelect", "22.2");
    let wide = until(30.0, &|| count("[data-ch]") == 24 && text("surroundStatus").contains("22.2") && seen("surroundPanel"));
    wait(app, 2.0);
    check(wide, format!("24 strips for 22.2: {} {}", count("[data-ch]"), text("surroundStatus")));
    let strips = page(view, || {
        let all = webish::dom::document().call("querySelectorAll", &["[data-ch]".into()]).unwrap_or_default();
        (0..webish::object::length(&all)).map(|i| {
            let e = all.get(&i.to_string());
            let width = |e: &JsValue| e.call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number();
            (width(&e), width(&e.call("querySelector", &["input".into()]).unwrap_or_default()))
        }).fold((f64::MAX, f64::MAX), |m, s| (m.0.min(s.0), m.1.min(s.1)))
    });
    check(strips.0 >= 48.0 && strips.1 >= 30.0, format!("none is narrower than its speaker's direction: strip {:.0}, field {:.0}", strips.0, strips.1));
    shot(view, &format!("{dir}/surround-22.2.png"));
    let board = |x: f64| page(view, || find(".sur-board").set("scrollLeft", x));
    board(9999.0);
    view.run();
    wait(app, 1.0);
    let [left, _, width, _] = rect(".sur-board");
    let end = page(view, || {
        let all = webish::dom::document().call("querySelectorAll", &["[data-ch]".into()]).unwrap_or_default();
        let last = all.get(&(webish::object::length(&all) - 1).to_string()).call("getBoundingClientRect", &[]).unwrap_or_default();
        last.get("left").number() + last.get("width").number()
    });
    check(end <= left + width + 1.0, format!("scrolled sideways, the last strip is seen: ends at {end:.0} of {:.0}", left + width));
    shot(view, &format!("{dir}/surround-22.2-end.png"));
    board(0.0);
    view.run();
    wait(app, 0.5);
    theme(view, false);
    view.run();
    wait(app, 1.0);
    shot(view, &format!("{dir}/surround-22.2-light.png"));
    theme(view, true);
    view.run();
    set("#spatialLayoutSelect", "7.1.4");
    wait(app, 1.0);
    press("[data-drawer=peq]");
    check(!seen("surroundPanel") && seen("peqWorkbenchSection"), "the parametric EQ again".into());
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(!said.contains("Spatial:"), format!("no errors were shown {said}"));
    other.plays.store(false, Relaxed);
    ::page::end();
}

/// The page in another theme, as if macOS had changed it.
pub fn theme(view: &PageView, dark: bool) {
    page(view, || webish::dom::document().get("documentElement").call("setAttribute", &["data-theme".into(), if dark { "dark" } else { "light" }.into()])).ok();
}

/// The mute button of a slot.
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
    reset(app, view, dir, check);
    press("#effetunePopoverBtn");
    wait(app, 5.0);
    view.state().spent.take();
    let spent = usage().0;
    wait(app, 3.0);
    let (cpu, frames) = (100.0 * (usage().0 - spent) / 3.0, view.state().spent.take().0);
    check(frames == 0, format!("open and at rest nothing is drawn: {frames} frames, {cpu:.1}% CPU, {:.1} MB", usage().1));
}

/// The flat template: name, side and whether it is on.
const TEMPLATE: [&str; 9] = ["Volume", "IR Reverb", "Section", "15Band PEQ", "15Band PEQ", "Section", "15Band PEQ R", "15Band PEQ L", "Stereo Balance"];

/// The preset's stages, each with its side; within the page.
fn stages() -> Vec<String> {
    let p = webish::dom::window().get("state").get("preset").get("pipeline");
    (0..webish::object::length(&p)).map(|i| {
        let s = p.get(&i.to_string());
        let side = s.get("channel").as_string().map_or(String::new(), |c| format!(" {c}"));
        format!("{}{side}{}", s.get("name").text(), if s.get("enabled").is_truthy() { "" } else { " off" })
    }).collect()
}

/// "Reset" at the end of the Effects menu: the flat template with one step of undo, which its message offers as well.
fn reset(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let press = |what: &str| {
        page(view, || webish::dom::document().call("querySelector", &[what.into()]).unwrap_or_default().call("click", &[])).ok();
        view.run();
        wait(app, 0.5);
    };
    let curve = || page(view, loudest);
    let label = || page(view, || id("undoBtn").get("title").text());
    // A BRIR, which has to stay.
    if let Some(wav) = reference_room() {
        give(view, "brirFileInput", "room.wav", wav);
        wait(app, 2.5);
    }
    let room = || page(view, || webish::dom::window().get("state").get("brirFileName").text());
    press("#libFactoryBtn");
    wait(app, 1.0);
    let (before, loud, undo) = (page(view, stages), curve(), label());
    press("#effetunePopoverBtn");
    shot(view, &format!("{dir}/reset-dark.png"));
    theme(view, false);
    view.run();
    wait(app, 0.5);
    shot(view, &format!("{dir}/reset-light.png"));
    theme(view, true);
    view.run();
    press("#effectsReset");
    let after = page(view, stages);
    check(after == TEMPLATE && room() == "room.wav" && loud - curve() > 3.0, format!("reset: {} stages, the BRIR is still {}, and all that is left in the curve: {:.1} dB (before: {} stages, {loud:.1} dB)", after.len(), room(), curve(), before.len()));
    shot(view, &format!("{dir}/reset-done.png"));
    // What follows by itself is no step of its own.
    wait(app, 2.5);
    check(label().contains("effects reset"), format!("one step: {}", label()));
    press("#undoBtn");
    wait(app, 0.6);
    check(page(view, stages) == before && (curve() - loud).abs() < 1e-9 && label() == undo, format!("undone in one step, and before it: {}", label()));
    press("#effectsReset");
    press(".toast-act");
    wait(app, 0.6);
    check(page(view, stages) == before && label() == undo, "its message takes it back as well".into());
    // Not something else that came after it.
    press("#effectsReset");
    press("[data-act=\"remove\"][data-i=\"0\"]");
    press(".toast-act");
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(page(view, stages) == TEMPLATE[1..] && said.contains("Something else"), format!("but not a later change: {said}"));
    press("#undoBtn");
    press("#undoBtn");
    wait(app, 0.6);
    check(page(view, stages) == before, "all of it undone".into());
}

/// The most that the preset and the room change on the left, in dB; within the page.
fn loudest() -> f64 {
    let c = webish::dom::window().get("state").get("computed").get("netDspL");
    (0..webish::object::length(&c)).map(|i| c.get(&i.to_string()).number()).fold(0f64, |m, x| m.max(x.abs()))
}

fn reference_room() -> Option<Vec<u8>> {
    let folder = std::fs::read_dir(format!("{}/test_suite", project())).ok()?;
    let file = folder.flatten().map(|f| f.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("BRIR")))?;
    std::fs::read(file).ok()
}

/// As chosen in the dialog of a field for files.
fn give(view: &PageView, field: &str, name: &str, bytes: Vec<u8>) {
    page(view, || if let Some(field) = webish::dom::node_of(&id(field)) {
        webish::dom::give_files(field, vec![webish::files::file(name, "", bytes)]);
    });
    view.run();
}

/// All that a snapshot is to bring back, as text: the state, the samples of the BRIR as a sum, what the settings show.
fn configuration(view: &PageView) -> String {
    page(view, || {
        let (w, all) = (webish::dom::window(), JsValue::new(webish::value::Kind::Plain));
        let s = w.get("state");
        for key in ["iemLoaded", "iemLabel", "iemPointsL", "speakerTargetId", "anchorMode", "offsetTrimDb", "preset", "presetFileName", "apoOverlay", "smoothOctaves", "brirTimeWindow",
            "brirNorm1k", "channelOrder", "spatial", "visibleCurves", "brirLoaded", "brirFileName", "brirLengthSamples", "sampleRate"] {
            all.set(key, s.get(key));
        }
        let mut samples = Vec::new();
        webish::files::pack(&s.get("brirRawChannels"), &mut samples);
        let sum = samples.iter().fold(0xcbf29ce484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        all.set("samples", format!("{} {sum:x}", samples.len()));
        for name in ["ashSpaceCategorySelect", "ashSpaceSelect", "ashListenerTypeSelect", "ashListenerSelect", "ashLoudnessSelect", "ashDirectGainSlider", "settingsHeadroom", "settingsAccent",
            "liveIrLatencySelect", "liveOutVolSlider", "liveInputGainSlider", "graphRateSelect", "spectrumDetailSelect", "recFormatSelect", "brirSlotLabel", "iemSlotLabel", "presetSlotLabel"] {
            let e = id(name);
            let v = e.get("value");
            all.set(name, if v.is_undefined() { e.get("textContent") } else { v });
        }
        let root = webish::dom::document().get("documentElement").get("style");
        all.set("accent", root.call("getPropertyValue", &["--accent-pink".into()]).unwrap_or_default());
        webish::object::to_json(&all).unwrap_or_default().to_string()
    })
}

/// The names of what differs between two of these.
fn differs(a: &str, b: &str) -> Vec<String> {
    let read = |s: &str| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).unwrap_or_default();
    let (a, b) = (read(a), read(b));
    a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))).filter(|k| a.get(*k) != b.get(*k)).cloned().collect()
}

/// Snapshots and backup files, with saved data in a folder of the check's own.
fn backup(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    let press = |what: &str, seconds: f64| {
        page(view, || webish::dom::document().call("querySelector", &[what.into()]).unwrap_or_default().call("click", &[])).ok();
        view.run();
        wait(app, seconds);
    };
    let set = |name: &str, value: &str| {
        page(view, || {
            id(name).set("value", value);
            for kind in ["input", "change"] {
                id(name).call("dispatchEvent", &[webish::dom::event(kind, true)]).ok();
            }
        });
        view.run();
        wait(app, 0.2);
    };
    let text = |name: &str| page(view, || id(name).get("textContent").text().split_whitespace().collect::<Vec<_>>().join(" "));
    let rows = || page(view, || webish::object::length(&webish::dom::document().call("querySelectorAll", &["#snapshotList .snap".into()]).unwrap_or_default()));
    let level = |right: bool| page(view, || {
        let mut x = [0f32; 1024];
        ::page::levels(right, &mut x);
        x.iter().fold(0f32, |m, x| m.max(x.abs()))
    });
    let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(&b).all(|(a, b)| (20.0 * (a / b).log10()).abs() < 0.02);
    // Done when the buttons are on again.
    let done = |most: f64| {
        let begun = std::time::Instant::now();
        while begun.elapsed().as_secs_f64() < most && page(view, || id("snapshotCreate").get("disabled").is_truthy()) {
            wait(app, 0.05);
        }
        begun.elapsed().as_secs_f64()
    };
    let saved = format!("{dir}/saved");
    let _ = std::fs::remove_dir_all(&saved);
    webish::files::keep_in(saved.clone().into());
    // A state with something of everything.
    let Some(wav) = reference_room() else { return check(false, "the reference room is not there".into()) };
    give(view, "brirFileInput", "room one.wav", wav);
    give(view, "iemFileInput", "phones.txt", b"20 3\n200 1\n1000 0\n5000 -2\n20000 -6\n".to_vec());
    wait(app, 2.5);
    let rooms = page(view, || {
        let o = id("ashSpaceSelect").get("options");
        (0..webish::object::length(&o)).map(|i| o.get(&i.to_string()).get("value").text()).collect::<Vec<_>>()
    });
    check(rooms.len() > 8, format!("{} rooms to choose from", rooms.len()));
    set("ashSpaceSelect", &rooms[7]);
    set("ashDirectGainSlider", "4");
    set("settingsAccent", "#38bdf8");
    set("settingsHeadroom", "3");
    set("liveIrLatencySelect", "512");
    set("liveOutVolSlider", "-4");
    set("spectrumDetailSelect", "3");
    page(view, || ::page::listen(true));
    other.plays.store(true, Relaxed);
    press("#liveInputToggleBtn", 3.0);
    let (first, heard) = (configuration(view), [level(false), level(true)]);
    check(heard[0] > 0.001, format!("it is heard: {heard:?}"));
    press("#settingsBtn", 0.3);
    press("#settingsPanel [data-value=\"backup\"]", 0.5);
    check(rows() == 0 && text("snapshotList").contains("No snapshots"), text("snapshotList"));
    shot(view, &format!("{dir}/backup-empty.png"));
    set("snapshotName", "With <b>room</b> & phones");
    press("#snapshotCreate", 0.05);
    let took = done(10.0);
    wait(app, 0.3);
    check(rows() == 1 && text("snapshotList").contains("With <b>room</b> & phones") && text("snapshotList").contains("BRIR: room one.wav"), format!("a snapshot in {took:.2} s: {}", text("snapshotList")));
    check(configuration(view) == first, format!("taking it changes nothing: {:?}", differs(&first, &configuration(view))));
    // Something else in all of it.
    press("#effectsReset", 0.3);
    press("#unloadBrirBtn", 0.3);
    press("#unloadIemBtn", 0.3);
    set("ashSpaceSelect", &rooms[2]);
    set("ashDirectGainSlider", "-2");
    set("settingsAccent", "#22c55e");
    set("settingsHeadroom", "0");
    set("liveIrLatencySelect", "preset");
    set("liveOutVolSlider", "0");
    set("spectrumDetailSelect", "12");
    wait(app, 2.0);
    let (second, changed) = (configuration(view), [level(false), level(true)]);
    check(!near(heard, changed) && differs(&first, &second).len() > 12, format!("another state: {:?}, heard {changed:?}", differs(&first, &second)));
    let restore = |n: usize| {
        page(view, || webish::dom::document().call("querySelectorAll", &["[data-snap=\"restore\"]".into()]).unwrap_or_default().get(&n.to_string()).call("click", &[])).ok();
        view.run();
        let took = done(20.0);
        wait(app, 3.0);
        took
    };
    let took = restore(0);
    let (now, is) = (configuration(view), [level(false), level(true)]);
    check(now == first, format!("restored in {took:.2} s, everything as it was: {:?}", differs(&first, &now)));
    check(near(heard, is), format!("and heard as before, without a restart: {is:?}"));
    check(page(view, || webish::dom::window().get("liveRoutingState").get("active").is_truthy()), "the capture went on".into());
    check(rows() == 2 && text("snapshotList").contains("Before restore"), text("snapshotList"));
    shot(view, &format!("{dir}/backup-dark.png"));
    theme(view, false);
    view.run();
    wait(app, 0.6);
    shot(view, &format!("{dir}/backup-light.png"));
    theme(view, true);
    view.run();
    // And taken back: the newest is the one the app made.
    restore(0);
    check(configuration(view) == second, format!("the restore taken back: {:?}", differs(&second, &configuration(view))));
    // A preset for the library, then all of it into a file.
    set("libNameInput", "A preset");
    press("#libSaveBtn", 1.0);
    crate::logic::catch_saved();
    let memory = usage().1;
    press("#backupSave", 0.05);
    let took = done(20.0);
    wait(app, 0.3);
    let list = crate::logic::catch_saved();
    let Some((name, bytes)) = list.into_iter().next() else { return check(false, format!("no backup: {}", text("backupStatus"))) };
    check(name.ends_with(".mybrirbackup") && bytes.starts_with(b"manifest.json"), format!("{name}: {:.1} MB in {took:.2} s, memory {memory:.0} -> {:.0} MB", bytes.len() as f64 / 1e6, usage().1));
    // To look at with other programs.
    let _ = std::fs::write(format!("{dir}/backup.tar"), &bytes);
    let kept = rows();
    // Everything goes, as on another Mac.
    for _ in 0..kept {
        press("[data-snap=\"delete\"]", 0.1);
        done(5.0);
        wait(app, 0.2);
    }
    check(rows() == 0 && std::fs::read_dir(format!("{saved}/snapshots/files")).is_ok_and(|d| d.count() == 0), "all snapshots deleted, and their files".into());
    press("[data-call=\"libraryDelete\"]", 0.5);
    press("#libFactoryBtn", 1.0);
    set("settingsAccent", "#ef4444");
    let third = configuration(view);
    // One bit in the last file in it.
    let mut damaged = bytes.clone();
    let at = damaged.iter().rposition(|&b| b != 0).unwrap_or(0);
    damaged[at] ^= 1;
    for (name, content) in [("damaged.mybrirbackup", damaged), ("cut.mybrirbackup", bytes[..bytes.len() / 2].to_vec()), ("other.mybrirbackup", b"something else".repeat(100))] {
        give(view, "backupFile", name, content);
        done(20.0);
        wait(app, 0.4);
        check(configuration(view) == third && rows() == 0 && text("backupStatus").contains("was not used"), format!("{name}: {}", text("backupStatus")));
    }
    shot(view, &format!("{dir}/backup-refused.png"));
    give(view, "backupFile", &name, bytes);
    let took = done(20.0);
    wait(app, 3.0);
    crate::logic::stop_catching();
    check(configuration(view) == second, format!("restored from the file in {took:.2} s: {:?}; {}", differs(&second, &configuration(view)), text("backupStatus")));
    check(rows() == kept + 1 && text("libList").contains("A preset"), format!("with its {kept} snapshots and its preset: {}, {}", rows(), text("libList")));
    let took = restore(rows() - 1);
    check(configuration(view) == first && near(heard, [level(false), level(true)]), format!("and its oldest snapshot can be restored, in {took:.2} s: {:?}", differs(&first, &configuration(view))));
    press("#settingsClose", 0.2);
    press("#liveInputToggleBtn", 0.5);
    other.plays.store(false, Relaxed);
    page(view, || ::page::listen(false));
    // It is on the disk: the app opened again has it.
    page(view, || webish::dom::send(&webish::dom::window(), &webish::dom::event("beforeunload", false)));
    view.run();
    wait(app, 1.5);
    let first = configuration(view);
    let opened = |folder: &str| {
        let again = format!("{dir}/again");
        let _ = std::fs::create_dir_all(&again);
        let out = std::process::Command::new(std::env::current_exe().expect("this program")).args(["--check", &again]).env("MYBRIR_PART", "opened").env("MYBRIR_SAVED", folder).output();
        out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("state ").map(String::from))).unwrap_or_default()
    };
    let again = opened(&saved);
    check(again == first, format!("opened again, the same: {:?}", differs(&first, &again)));
    // What 0.2.1a left behind without effects, on purpose: no template comes over it.
    let old = format!("{dir}/old");
    let _ = std::fs::remove_dir_all(&old);
    let _ = std::fs::create_dir_all(format!("{old}/pubicBriqPersistV1"));
    std::fs::write(format!("{old}/settings.json"), r##"{"mybrirLook":"{\"accent\":\"#38bdf8\"}"}"##).expect("the check's folder");
    webish::files::keep_in(old.clone().into());
    let history = |preset: &str| webish::object::from_json(&serde_json::from_str(&format!(
        r#"{{"undo":[],"redo":[],"savedAt":1,"current":{{"j":{{"iemLoaded":false,"iemLabel":"None loaded","speakerTargetId":"flat","preset":{preset},"presetFileName":"mine"}},"b":{{"brirLoaded":false,"sampleRate":48000}},"brirBlobId":null,"chLens":null}}}}"#
    )).expect("a history"));
    for (preset, what) in [("null", "without effects"), (r#"{"name":"Mine","pipeline":[{"name":"Volume","enabled":true,"parameters":{"vl":-7}}]}"#, "with one effect")] {
        webish::files::put("pubicBriqPersistV1", "kv", "historyV1", &history(preset)).expect("the check's folder");
        let is: serde_json::Value = serde_json::from_str(&opened(&old)).unwrap_or_default();
        let wanted: serde_json::Value = serde_json::from_str(preset).unwrap_or_default();
        check(is["preset"] == wanted && is["speakerTargetId"] == "flat" && is["accent"] == "#38bdf8", format!("a state of 0.2.1a {what} opens as it was: {}", is["preset"]));
    }
}

/// Only the logo of the theme in use has a place, and it is drawn there: a dark or a light tile with the blue and orange
/// waves on it. Gives the place as well, and says what was seen.
fn logo(app: &NSApplication, view: &PageView, light: bool) -> (bool, [f64; 4], String) {
    let places = page(view, || ["dark", "light"].map(|t| {
        let r = webish::dom::document().call("querySelector", &[format!(".rail-logo .logo-{t}").into()]).unwrap_or_default().call("getBoundingClientRect", &[]).unwrap_or_default();
        ["left", "top", "width", "height"].map(|k| r.get(k).number())
    }));
    let (at, other) = (places[light as usize], places[!light as usize]);
    let s = view.state().size.get();
    let k = s.scale;
    // macOS may show the window smaller for a moment: then again (`as_new`).
    let whole = (0..10).find_map(|_| pixels(view).filter(|p| p.0 == (s.width * k).round() as usize).or_else(|| {
        wait(app, 0.5);
        None
    }));
    let Some((w, _, p)) = whole else { return (false, at, "no whole picture of the window".into()) };
    let rgb = |x: f64, y: f64| {
        let i = 4 * (((at[1] + y * at[3]) * k) as usize * w + ((at[0] + x * at[2]) * k) as usize);
        p.get(i..i + 3).map_or([128; 3], |c| [c[0], c[1], c[2]])
    };
    // Above the waves.
    let tile = rgb(0.5, 0.12);
    let (mut blue, mut orange) = (0, 0);
    for i in 0..1600 {
        let [r, _, b] = rgb(((i % 40) as f64 + 0.5) / 40.0, ((i / 40) as f64 + 0.5) / 40.0);
        blue += (b > r.saturating_add(60)) as u32;
        orange += (r > b.saturating_add(60)) as u32;
    }
    let ground = tile.iter().all(|c| if light { *c > 220 } else { *c < 60 });
    let ok = at[2] > 0.0 && other[2] == 0.0 && ground && blue > 30 && orange > 15;
    (ok, at, format!("{:.0} px at {:.0}, {:.0}, the other {:.0} px; tile {tile:?}, {blue} blue and {orange} orange of 1600", at[2], at[0], at[1], other[2]))
}

/// The logo follows the theme while the app runs: chosen in Settings, and as macOS changes it under "system". In a wide
/// window and a narrow one, where the rail is a row.
fn logos(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua};
    let Some(window) = view.window() else { return };
    let press = |what: &str| {
        page(view, || webish::dom::document().call("querySelector", &[what.into()]).unwrap_or_default().call("click", &[])).ok();
        view.run();
        wait(app, 0.3);
    };
    let choose = |theme: &str| {
        press("#settingsBtn");
        press(&format!("#settingsPanel [data-set=\"theme\"][data-value=\"{theme}\"]"));
        press("#settingsClose");
    };
    // What the window inherits where nothing was chosen: the way of a change in macOS's own settings.
    let system = |light: bool| {
        // SAFETY: constants of the framework.
        let name = unsafe { if light { NSAppearanceNameAqua } else { NSAppearanceNameDarkAqua } };
        NSAppearanceCustomization::setAppearance(&*window, NSAppearance::appearanceNamed(name).as_deref());
    };
    let before = window.frame();
    for (width, size) in [(1440.0, "wide"), (760.0, "narrow")] {
        window.setContentSize(CGSize { width, height: 900.0 });
        wait(app, 1.0);
        let mut places = Vec::new();
        for (way, turn, light) in [("Settings", 0, false), ("Settings", 1, true), ("Settings", 2, false), ("system", 0, true), ("system", 1, false), ("system", 2, true)] {
            if way == "Settings" {
                choose(if light { "light" } else { "dark" });
            } else {
                if turn == 0 {
                    choose("system");
                }
                system(light);
            }
            wait(app, 1.0);
            let (ok, at, seen) = logo(app, view, light);
            let theme = if light { "light" } else { "dark" };
            check(ok, format!("{size}, {theme} by {way}: its logo, {seen}"));
            places.push(at);
            if turn < 2 {
                shot(view, &format!("{dir}/logo-{size}-{way}-{theme}.png"));
            }
        }
        check(places.iter().all(|p| *p == places[0]), format!("{size}: the same place and size in both themes"));
        NSAppearanceCustomization::setAppearance(&*window, None);
    }
    window.setFrame_display(before, true);
    wait(app, 0.8);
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
    logos(app, view, dir, check);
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
    check(block.0 == block.1 && block.2 == 6, format!("the convolution's block is the Capture page's: {block:?}"));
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

/// The window's pixels as the window server shows them: width, height, four bytes each.
pub fn pixels(view: &PageView) -> Option<(usize, usize, Vec<u8>)> {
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
    // All layers together against one drawing of the same frame. A few letters may be Core Graphics' own: parts of a pixel.
    match view.as_one() {
        Ok((off, far, ..)) if off < 1000 && far < 64 || off == 0 => {}
        Ok((off, far, at, slides)) => check(false, format!("{what}: in its layers it is not as drawn at once: {off} values, up to {far}, at {at:?}, {slides} lists scrolled")),
        Err(e) => check(false, e),
    }
    // The app's memory on the Capture page is another number each second.
    let k = view.state().size.get().scale;
    let (from, to) = (place(view, "liveDetailHeap", 0.0, 0.0), place(view, "liveDetailHeap", 1.0, 1.0));
    let counter = kurbo::Rect::new(from.0 * k - 80.0, from.1 * k - 4.0, to.0 * k + 4.0, to.1 * k + 4.0);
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
            if !buttons && !counter.overlaps(p) && (holes || !lives.iter().any(|l| l.overlaps(p))) {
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
        // On the way, while the list has layers of its own, all of them together look like one drawing.
        let (mut looks, mut slid, mut wrong) = (0, 0, Vec::new());
        for i in 0..rounds {
            // There, and part of the way back, at changing speeds.
            let way = if i % 50 < 32 { -1.0 } else { 1.0 };
            wheel(view, x, y, way * [9.0, 33.0, 71.0, 140.0][i / 5 % 4]);
            wait(app, 0.008);
            if i % 30 == 29 {
                shot(view, &format!("{dir}/moving-scroll-{}.png", i / 30));
            }
            if i % 6 == 5 {
                // To where the wheel has turned it by now, the way it goes there by itself, and until nothing else is due: a row that has come
                // under the pointer is lit with the frame after that.
                for _ in 0..5 {
                    view.refresh();
                    if view.waits().is_none() {
                        break;
                    }
                }
                while !crate::metal::idle() {
                    wait(app, 0.001);
                }
                match view.as_one() {
                    Ok((off, far, at, slides)) => {
                        (looks, slid) = (looks + 1, slid + slides);
                        if off > 0 {
                            wrong.push(format!("{off} values, up to {far}, at {at:?}"));
                        }
                    }
                    Err(e) => wrong.push(e),
                }
            }
            most = most.max((place(view, name, 0.5, 0.0).1 - top).abs());
        }
        check(most > 200.0, format!("scrolled by up to {most:.0}"));
        check(wrong.is_empty() && slid * 2 > looks, format!("on the way it looks as if drawn at once, {looks} times, {slid} of them in layers of its own: {:?}", wrong.iter().take(3).collect::<Vec<_>>()));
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
    // What fades in, as the light on the row under the pointer, is another shade in each frame.
    page(view, || webish::globals::set_still(true));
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
pub fn window_server() -> f64 {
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
    turned(view, x, y, BlitzWheelDelta::Pixels(0.0, dy), Default::default());
}

/// A mouse wheel that clicks, by so many lines.
pub fn clicks(view: &PageView, x: f64, y: f64, lines: f64) {
    turned(view, x, y, BlitzWheelDelta::Lines(0.0, lines), BlitzWheelSource::Wheel);
}

fn turned(view: &PageView, x: f64, y: f64, delta: BlitzWheelDelta, source: BlitzWheelSource) {
    let (x, y) = (x as f32, y as f32);
    view.send(UiEventData::Wheel(BlitzWheelEvent {
        delta, phase: Default::default(), source,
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
        NSEventType::RightMouseDown => view.rightMouseDown(&e),
        NSEventType::RightMouseUp => view.rightMouseUp(&e),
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
        let threads = std::env::var_os("MYBRIR_THREADS").map(|_| crate::threads::Threads::now());
        wait(app, seconds);
        let (after, memory) = usage();
        if let Some(before) = threads {
            println!("  {}", crate::threads::Threads::now().since(&before));
        }
        let server = 100.0 * (window_server() - server) / seconds;
        let (n, t) = spent();
        println!("{name}: {:.2}% CPU, {n} frames of {:.1} ms, {memory:.1} MB, {:.1} of it pictures; window server {server:.1}%", 100.0 * (after - cpu) / seconds, 1e3 * t / n.max(1) as f64, view.pictures() as f64 / 1048576.0);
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
    if std::env::var("MYBRIR_PART").as_deref() == Ok("opened") {
        wait(app, 2.0);
        // Its fields are filled when it is first seen.
        page(view, || id("settingsBtn").call("click", &[])).ok();
        view.run();
        wait(app, 0.5);
        return println!("state {}", configuration(view));
    }
    let first = page(view, stages);
    let curve = page(view, loudest);
    check(first == TEMPLATE && curve < 1e-9, format!("a first start opens with the flat template, {curve:.1e} dB: {first:?}"));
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
        return spatial(app, view, dir, &part, &check);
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
    if std::env::var("MYBRIR_PART").as_deref() == Ok("backup") {
        return backup(app, view, dir, other, &check);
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
    if std::env::var("MYBRIR_PART").as_deref() == Ok("reopened") {
        return reopened(app, view, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("closed") {
        return closed(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("usability") {
        return crate::journey::usability(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("motion") {
        return crate::sweep::motion(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("look") {
        return crate::sweep::look(app, view, dir);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("headphones") {
        return crate::tools_check::headphones(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("autoeqbar") {
        return crate::tools_check::auto_eq_bar(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("autoeq") {
        return crate::tools_check::auto_eq(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("capture") {
        return crate::tools_check::capture(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("icons") {
        return crate::tools_check::icons(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("longuse") {
        return crate::journey::long_use(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("gauges") {
        return crate::tools_check::gauges(app, view, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("filmed") {
        return crate::tools_check::filmed(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("smooth") {
        return crate::tools_check::smooth(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("typing") {
        return crate::tools_check::typing(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("settings") {
        return settings(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("data") {
        return data(app, view, dir, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("menubar") {
        return crate::menu_check::menubar(app, view, dir, other, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("eqmenu") {
        return eqmenu(app, view, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("preset_brir") {
        return preset_brir(app, view, &check);
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("slider_anim") {
        return slider_anim(app, view, &check);
    }
    // The target's own case and nothing before it: live sound, graph and meters shown.
    // `LIVE=open`, `hidden` or `capture`: only that, and for 6 seconds; `ROOM=1`: with the reference room.
    if std::env::var("MYBRIR_PART").as_deref() == Ok("live") {
        let only = std::env::var("LIVE").unwrap_or_default();
        let seconds = if only.is_empty() { 10.0 } else { 6.0 };
        if std::env::var_os("ROOM").is_some() {
            give(view, "brirFileInput", "room.wav", reference_room().unwrap_or_default());
        }
        other.plays.store(true, Relaxed);
        other.lively.store(true, Relaxed);
        page(view, || id("liveInputToggleBtn").call("click", &[])).ok();
        view.run();
        // As the window in front: in any other one the meters move only twice a second. `FPS`: as chosen on the Capture page.
        crate::system::seen(view, true, true);
        if let Ok(fps) = std::env::var("FPS") {
            page(view, || {
                let field = id("liveMeterRateSelect");
                field.set("value", fps.as_str());
                field.call("dispatchEvent", &[webish::dom::event("change", true)])
            }).ok();
            view.run();
        }
        // `BLOCK=playback`: 512 frames at a time.
        if let Ok(block) = std::env::var("BLOCK") {
            page(view, || {
                id("liveLatencyHintSelect").set("value", block.as_str());
                id("liveLatencyHintSelect").call("dispatchEvent", &[webish::dom::event("change", true)])
            }).ok();
            view.run();
        }
        // `POWER=off|balanced|max`: background buffer power efficiency mode.
        if let Ok(power) = std::env::var("POWER") {
            page(view, || {
                id("settingsPowerMode").set("value", power.as_str());
                id("settingsPowerMode").call("dispatchEvent", &[webish::dom::event("change", true)])
            }).ok();
            view.run();
        }
        // The effects are folded after four seconds and a little.
        wait(app, 7.0);
        if let Some(s) = std::env::var("MYBRIR_HOLD_LIVE").ok().and_then(|s| s.parse().ok()) {
            println!("holding");
            wait(app, s);
        }
        // The Capture page with its waveform, and while it records.
        if only == "capture" {
            page(view, || id("uiTabBtn-live").call("click", &[])).ok();
            view.run();
            wait(app, 4.0);
            part("live, the Capture page open", seconds);
            if let Some(s) = std::env::var("MYBRIR_HOLD_PAGE").ok().and_then(|s| s.parse().ok()) {
                println!("held");
                return wait(app, s);
            }
            crate::logic::catch_saved();
            page(view, || id("recToggleBtn").call("click", &[])).ok();
            view.run();
            // The page is arranged anew, and its picture made smaller some seconds later.
            wait(app, 7.0);
            part("and it records", seconds);
            return;
        }
        if only != "hidden" {
            part("live, graph and meters open", seconds);
            println!("     {} readings of the meters in a second", page(view, || id("liveDetailFps").get("textContent").text()));
        }
        if std::env::var_os("FPS").is_some() || only == "open" {
            return;
        }
        // For `tools/pictures.py`: what the window's picture consists of, before it is made smaller.
        if std::env::var_os("TILES").is_some() {
            crate::compact::HELD.store(true, Relaxed);
            view.state().frame.take();
            view.soon();
            wait(app, 2.0);
            return view.write_tiles(dir);
        }
        // As when another window covers it.
        crate::system::seen(view, false, false);
        // The picture goes after six seconds, and what that takes is not what it costs to stay hidden.
        wait(app, if only.is_empty() { 11.0 } else { 7.5 });
        println!("hidden");
        part("live, the window hidden", seconds);
        println!("seen");
        return;
    }
    if std::env::var("MYBRIR_PART").as_deref() == Ok("memory") {
        return memory(app, view, dir, other, &check);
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
    check(shown("audioPlayerSection") && meters[1] >= bar[1] && meters[2] - meters[0] > 2.0 * (meters[3] - meters[1]), format!("on the Capture page they lie in the bar: {meters:?}"));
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
    spatial(app, view, dir, &part, &check);
    // For `vmmap` and `sample` from outside.
    if let Some(s) = std::env::var("MYBRIR_HOLD").ok().and_then(|s| s.parse().ok()) {
        println!("holding");
        wait(app, s);
    }
}

/// The capture with a simulated system: the page's way to the sound and back. Nothing is heard.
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
    let recording = || page(view, || id("recToggleBtn").call("getAttribute", &["aria-pressed".into()]).unwrap_or_default().text()) == "true";
    // The bare signal, to know what is to be heard.
    let bypassed = || {
        if text("audioDspToggleLabel") == "DSP on" {
            press("audioDspToggleBtn");
        }
    };
    bypassed();
    press("recToggleBtn");
    let said = page(view, || id("toastContainer").get("textContent").text());
    check(said.contains("start the capture first") && !recording(), format!("no recording without a capture: {said}"));
    press("liveInputToggleBtn");
    wait(app, 0.5);
    check(text("liveRoutingStatusText") == "Capturing all apps · nothing plays", format!("captures without a player: {}", text("liveRoutingStatusText")));
    part("live, nothing plays", 3.0);
    other.plays.store(true, Relaxed);
    wait(app, 2.6);
    check(text("liveRoutingStatusText") == "Capturing all apps · to Simulated output", format!("another app plays: {}", text("liveRoutingStatusText")));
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
    check(peak.is_some_and(|(t, p)| (1.0..2.2).contains(&t) && near(p, 0.25)), format!("recorded before mute and effects: {peak:?} {}", text("recTakeAbout")));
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
    for name in ["capWork", "capGaps", "liveLatencyReadout", "liveDetailCtx", "liveDetailGraph", "liveDetailEngine", "liveDetailFps", "audioCtxRateBadge"] {
        println!("     {name}: {}", text(name));
    }
    shot(view, &format!("{dir}/live-tab.png"));
    crate::system::seen(view, false, false);
    part("live, window hidden", 5.0);
    crate::system::seen(view, true, true);
    press("uiTabBtn-analyze");
    wait(app, 0.5);
    shot(view, &format!("{dir}/seen-again.png"));
    other.plays.store(false, Relaxed);
    wait(app, 5.0);
    check(text("liveRoutingStatusText") == "Capturing all apps · nothing plays", format!("the player has stopped: {}", text("liveRoutingStatusText")));
    part("live, nothing plays any more", 3.0);
    press("liveInputToggleBtn");
    wait(app, 0.5);
    check(text("liveRoutingStatusText") == "Not capturing" && text("liveInputToggleBtn") == "Start capture", format!("stopped: {}", text("liveRoutingStatusText")));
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

/// The datasets: the question, the download of all rooms and what can go wrong with it, a room without a network, an update
/// and back, removing. Files come from a local copy of ASH-Toolset (`ASH_TOOLSET`, else beside this project).
fn data(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    use std::sync::{atomic::{AtomicBool, AtomicU64, AtomicUsize}, Mutex};
    use webish::net::{Part, Parts, Request};
    /// The simulated servers.
    #[derive(Default)]
    struct Net {
        off: AtomicBool,
        /// Milliseconds for 64 kB.
        slow: AtomicU64,
        /// Asks once to wait.
        busy: AtomicBool,
        files: AtomicUsize,
        /// Requests for the rest of a file.
        rests: AtomicUsize,
        most: AtomicUsize,
        now: AtomicUsize,
        asked: Mutex<Vec<String>>,
    }
    const LIST: &str = include_str!("../../page/src/app/datasets/files.txt");
    let newer = "b".repeat(40);
    let toolset = std::env::var("ASH_TOOLSET").unwrap_or_else(|_| format!("{}/../ASH-Toolset", project()));
    let places = [format!("{}/target/ash-data/{}", project(), LIST.lines().next().unwrap()), toolset];
    let folder = std::path::PathBuf::from(format!("{dir}/data-kept"));
    if !places.iter().all(|p| std::path::Path::new(&format!("{p}/data/interim")).is_dir()) {
        return check(false, format!("needs ASH-Toolset's files in {places:?}; tests/ash-golden.sh makes the first"));
    }
    let _ = std::fs::remove_dir_all(&folder);
    let net = std::sync::Arc::new(Net::default());
    let serve = {
        let (net, newer) = (net.clone(), newer.clone());
        move |r: &Request| -> Parts {
            let (tx, rx) = futures_channel::mpsc::unbounded();
            let say = |p: Part| drop(tx.unbounded_send(p));
            let whole = |b: Vec<u8>| {
                say(Part::Head { status: 200, length: Some(b.len() as u64), tag: None, wait: None });
                say(Part::Bytes(b));
            };
            net.asked.lock().unwrap().push(r.url.clone());
            if net.off.load(Relaxed) {
                say(Part::Failed("The Internet connection appears to be offline.".into()));
                return rx;
            }
            if r.url.ends_with("/commits/main") {
                whole(newer.clone().into_bytes());
                return rx;
            }
            // The newer version has the room AS-006 also under the name of AS-003.
            if r.url.contains("/git/trees/") {
                let of = |n: &str| LIST.lines().find(|l| l.ends_with(n)).unwrap().split(' ').collect::<Vec<_>>();
                let six = of("/AS-006.npy");
                let nodes: Vec<String> = LIST.lines().skip(1).map(|l| {
                    let f: Vec<&str> = l.splitn(3, ' ').collect();
                    let (sum, size) = if l.ends_with("/AS-003.npy") { (six[0], six[1]) } else { (f[0], f[1]) };
                    format!(r#"{{"path":"{}","sha":"{sum}","size":{size}}}"#, f[2].trim_start_matches("data/interim/"))
                }).collect();
                whole(format!(r#"{{"truncated":false,"tree":[{}]}}"#, nodes.join(",")).into_bytes());
                return rx;
            }
            let Some((commit, path)) = r.url.strip_prefix(TOOLSET).and_then(|p| p.split_once('/')) else {
                say(Part::Failed(format!("not here: {}", r.url)));
                return rx;
            };
            let path = webish::files::unescaped(path);
            let path = if commit == newer { path.replace("AS-003", "AS-006") } else { path };
            let Some(mut file) = places.iter().find_map(|p| std::fs::File::open(format!("{p}/{path}")).ok()) else {
                say(Part::Head { status: 404, length: Some(0), tag: None, wait: None });
                return rx;
            };
            if net.busy.swap(false, Relaxed) {
                say(Part::Head { status: 429, length: None, tag: None, wait: Some(1) });
                return rx;
            }
            net.files.fetch_add(1, Relaxed);
            let size = file.metadata().map_or(0, |m| m.len());
            if r.from > 0 {
                net.rests.fetch_add(1, Relaxed);
                let _ = std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(r.from));
            }
            say(Part::Head { status: if r.from > 0 { 206 } else { 200 }, length: Some(size - r.from), tag: Some("\"1\"".into()), wait: None });
            let (net, tx) = (net.clone(), tx.clone());
            std::thread::spawn(move || {
                net.most.fetch_max(net.now.fetch_add(1, Relaxed) + 1, Relaxed);
                let mut piece = vec![0; 65536];
                while let Ok(n @ 1..) = std::io::Read::read(&mut file, &mut piece) {
                    std::thread::sleep(std::time::Duration::from_millis(net.slow.load(Relaxed)));
                    if tx.unbounded_send(Part::Bytes(piece[..n].into())).is_err() {
                        break;
                    }
                }
                net.now.fetch_sub(1, Relaxed);
            });
            rx
        }
    };
    page(view, || {
        webish::files::keep_in(folder.clone());
        webish::net::set_loader(serve);
    });
    let query = |q: &str| webish::dom::document().call("querySelector", &[q.into()]).unwrap_or_default();
    let press = |q: &str| {
        page(view, || query(q).call("click", &[])).ok();
        view.run();
        wait(app, 0.4);
    };
    let text = |q: &str| page(view, || query(q).get("textContent").text());
    let shown = |q: &str| page(view, || query(q).call("getBoundingClientRect", &[]).unwrap_or_default().get("height").number()) > 0.0;
    let until = |seconds: f64, done: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(seconds);
        while !done() && std::time::Instant::now() < end {
            wait(app, 0.05);
        }
        done()
    };
    let word = |key: &str| text(&format!("[data-group=\"{key}\"] .data-state"));
    let row = |key: &str, act: &str| format!("[data-group=\"{key}\"] [data-act=\"{act}\"]");
    let both = |name: &str| for dark in [true, false] {
        theme(view, dark);
        wait(app, 0.7);
        shot(view, &format!("{dir}/data-{name}-{}.png", if dark { "dark" } else { "light" }));
    };

    // The question.
    check(!shown("#dataAskPanel"), "nothing is asked at the start".into());
    press("[data-drawer=room]");
    check(shown("#dataAskPanel") && text("#dataAskRoomsSize") == "199 files · 606.0 MB" && text("#dataAskHeadsSize") == "18 files · 66.4 MB",
        format!("the Room drawer asks once: rooms {}, heads {}", text("#dataAskRoomsSize"), text("#dataAskHeadsSize")));
    wait(app, 0.5);
    both("ask");
    press("#dataAskShow");
    wait(app, 0.3);
    shot(view, &format!("{dir}/data-ask-credits.png"));
    press("#dataAskNo");
    check(!shown("#dataAskPanel") && net.files.load(Relaxed) == 0 && !folder.join("datasets").exists(), "“Not now” downloads nothing".into());
    press("[data-drawer=files]");
    press("[data-drawer=room]");
    check(!shown("#dataAskPanel"), "and it is not asked again".into());
    press("[data-drawer=files]");

    // All rooms: cancelled in the middle, gone on with, and the server asks to wait.
    press("#settingsBtn");
    press("#settingsPages [data-value=data]");
    wait(app, 0.5);
    check(word("rooms") == "missing" && word("heads") == "missing" && page(view, || webish::dom::document().call("querySelectorAll", &["#dataSofa .data-row".into()]).unwrap_or_default().get("length").number()) > 20.0,
        "Settings, Data shows rooms, heads and the SOFA datasets as missing".into());
    both("missing");
    let asked = net.files.load(Relaxed);
    press(&row("rooms", "get"));
    check(shown("#dataAskPanel") && net.files.load(Relaxed) == asked, "without consent, “Download” asks first".into());
    page(view, || query("#dataAskHeads").set("checked", false));
    net.slow.store(12, Relaxed);
    net.busy.store(true, Relaxed);
    let (before, most, pending) = (usage(), std::cell::Cell::new(0f64), std::time::Instant::now());
    press("#dataAskYes");
    until(20.0, &|| {
        most.set(most.get().max(usage().1));
        net.files.load(Relaxed) > 45
    });
    println!("     at some 20 MB/s: {:.0}% CPU; memory {:.1} MB before, at most {:.1}", 100.0 * (usage().0 - before.0) / pending.elapsed().as_secs_f64(), before.1, most.get());
    both("loading");
    press(&row("rooms", "cancel"));
    until(3.0, &|| !shown(&row("rooms", "cancel")));
    let (half, parts) = (word("rooms"), std::fs::read_dir(folder.join("datasets/ash")).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".part")).count()));
    let asked = net.files.load(Relaxed);
    wait(app, 0.5);
    check(half.ends_with(" of 199 stored") && parts > 0 && net.files.load(Relaxed) == asked, format!("cancelled: {half}, {parts} files half there"));
    let there: usize = half.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
    net.slow.store(1, Relaxed);
    let (before, start) = (usage(), std::time::Instant::now());
    press(&row("rooms", "get"));
    let most = std::cell::Cell::new(before.1);
    until(120.0, &|| {
        most.set(most.get().max(usage().1));
        !shown(&row("rooms", "cancel"))
    });
    let most = most.get();
    let time = start.elapsed().as_secs_f64();
    check(word("rooms") == "stored" && net.files.load(Relaxed) - asked == 199 - there && net.rests.load(Relaxed) == parts && net.most.load(Relaxed) <= 4,
        format!("gone on with: {}, {} requests for the {} files left, {} of them for the rest of a file, at most {} at once", word("rooms"), net.files.load(Relaxed) - asked, 199 - there, net.rests.load(Relaxed), net.most.load(Relaxed)));
    println!("     {time:.1} s, {:.0}% CPU; memory {:.1} MB before, at most {most:.1} meanwhile", 100.0 * (usage().0 - before.0) / time, before.1);
    press(&row("heads", "get"));
    check(shown("#dataAskPanel"), "heads were not agreed to: asked".into());
    press("#dataAskYes");
    until(30.0, &|| word("heads") == "stored");
    check(word("heads") == "stored" && word("tables") == "stored", format!("heads {}, tables {}", word("heads"), word("tables")));
    press(&row("sofa:SADIE", "credits"));
    wait(app, 0.3);
    both("stored");
    let credits = text("[data-group=\"sofa:SADIE\"] .data-credits");
    check(credits.contains("Apache License"), format!("licence and credits of SADIE: {} letters", credits.len()));

    // A SOFA dataset that cannot be had, asked for twice: the first question is left with Escape.
    press(&row("sofa:THK", "get"));
    page(view, || {
        let e = webish::dom::event("keydown", true);
        e.set("key", "Escape");
        webish::dom::document().call("dispatchEvent", &[e])
    }).ok();
    wait(app, 0.3);
    check(!shown("#dataAskPanel") && shown("#settingsPanel"), "Escape closes the question, not the settings".into());
    net.off.store(true, Relaxed);
    press(&row("sofa:THK", "get"));
    check(shown("#dataAskSofa") && !shown("#dataAskAsh"), format!("a SOFA dataset has its own question: {}", text("#dataAskSofaWhat")));
    wait(app, 0.4);
    shot(view, &format!("{dir}/data-ask-sofa.png"));
    press("#dataAskYes");
    until(3.0, &|| text("[data-group=\"sofa:THK\"] .data-note").contains("offline"));
    let said = text("[data-group=\"sofa:THK\"] .data-note");
    check(said.contains("offline"), format!("the error is shown: {said}"));
    press(&row("sofa:THK", "cancel"));

    // A room without a network.
    press("#settingsClose");
    net.asked.lock().unwrap().clear();
    let made = || page(view, || webish::dom::window().get("state").get("brirProvenance").get("spaceId").text());
    let choose = |space: &str| {
        page(view, || {
            id("ashSpaceSelect").set("value", space);
            id("ashSpaceSelect").call("dispatchEvent", &[webish::dom::event("change", true)])
        }).ok();
        view.run();
    };
    choose("AS-043");
    until(15.0, &|| made() == "AS-043");
    let asked = net.asked.lock().unwrap().iter().filter(|u| u.starts_with(TOOLSET)).count();
    check(made() == "AS-043" && asked == 0, format!("a room is made without the network: {}, {asked} requests, {}", made(), text("#ashListenerStatusPill")));

    // An update, and back.
    press("#settingsBtn");
    press("#dataCheck");
    until(2.0, &|| text("#dataVersionNote").starts_with("Not checked"));
    check(text("#dataVersionNote").starts_with("Not checked"), text("#dataVersionNote"));
    net.off.store(false, Relaxed);
    press("#dataCheck");
    until(3.0, &|| text("#dataVersionNote").starts_with("Update"));
    check(text("#dataVersionNote").starts_with("Update: 1 file changed") && word("rooms") == "update" || text("#dataVersionNote").contains("0 files"), format!("{} Rooms: {}", text("#dataVersionNote"), word("rooms")));
    both("update");
    let question = answer(view, "OK");
    press("#dataUpdate");
    until(5.0, &|| text("#dataVersion").starts_with("bbbbbbb"));
    check(text("#dataVersion").starts_with("bbbbbbb") && word("rooms") == "stored", format!("after “{}”: {}", question.borrow().clone().unwrap_or_default(), text("#dataVersion")));
    until(10.0, &|| text("#ashSyncBadge").starts_with("Stored"));
    check(text("#ashSyncBadge").starts_with("Stored catalog (bbbbbbb): 199 spaces, 1171"), text("#ashSyncBadge"));
    let _question = answer(view, "OK");
    press("#dataBack");
    until(3.0, &|| text("#dataVersion").starts_with("8e36665"));
    check(text("#dataVersion").starts_with("8e36665") && word("rooms") == "stored", format!("and back: {}", text("#dataVersion")));

    // Removing asks first.
    let question = answer(view, "Cancel");
    press(&row("rooms", "remove"));
    wait(app, 0.5);
    check(word("rooms") == "stored", format!("asked “{}”, kept", question.borrow().clone().unwrap_or_default()));
    let _question = answer(view, "OK");
    press(&row("rooms", "remove"));
    until(5.0, &|| word("rooms") == "missing");
    check(word("rooms") == "missing" && word("heads") == "stored", format!("removed: rooms {}, heads {}", word("rooms"), word("heads")));
    for (name, w, h) in [("narrow", 700.0, 800.0)] {
        if let Some(window) = view.window() {
            window.setContentSize(CGSize { width: w, height: h });
        }
        wait(app, 0.8);
        shot(view, &format!("{dir}/data-{name}.png"));
    }
    press("#settingsClose");
    let _ = std::fs::remove_dir_all(&folder);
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
                    // Only the picture of the theme in use is shown; the other one has no place.
                    let light = webish::dom::document().get("documentElement").call("getAttribute", &["data-theme".into()]).unwrap_or_default().text() == "light";
                    let sel = if light { ".rail-logo .logo-light" } else { ".rail-logo .logo-dark" };
                    let logo = webish::dom::document().call("querySelector", &[sel.into()]).unwrap_or_default();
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

/// Memory after each stage of a use of all there is, about a minute. Each figure is taken when the window has been at rest for some seconds.
/// Take no pictures here: they add 20 MB each. `STAGE_HOLD=NAME` holds in a stage for a minute, for `footprint` and the like.
fn memory(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    let root = project();
    let data = format!("{root}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data");
    if !std::path::Path::new(&data).exists() {
        return check(false, "the memory part needs the datasets: run tests/ash-golden.sh once".into());
    }
    let hold = std::env::var("STAGE_HOLD").unwrap_or_default();
    println!("     {:<44} {:>9} {:>11} {:>10} {:>9}", "stage, MB", "footprint", "heap in use", "heap held", "pictures");
    let stage = |name: &str, seconds: f64| {
        wait(app, seconds);
        let ((used, held), all) = (heap(), usage().1);
        println!("     {name:<44} {all:>9.1} {used:>11.1} {held:>10.1} {:>9.1}", view.pictures() as f64 / 1048576.0);
        if std::env::var_os("DETAILS").is_some() {
            println!("       {}", view.pictures_by_part());
        }
        if !hold.is_empty() && name.contains(&hold) {
            println!("holding, process {}", std::process::id());
            wait(app, 60.0);
        }
        all
    };
    let press = |what: &str| {
        page(view, || webish::dom::document().call("querySelector", &[what.into()]).unwrap_or_default().call("click", &[])).ok();
        view.run();
        wait(app, 0.25);
    };
    page(view, || webish::net::set_network(move |url| local(&data, url)));
    give(view, "brirFileInput", "room.wav", reference_room().unwrap_or_default());
    stage("at rest, with a room", 5.0);
    other.plays.store(true, Relaxed);
    other.lively.store(true, Relaxed);
    press("#liveInputToggleBtn");
    let live = stage("live, graph and meters", 6.0);
    // `ONLY=spatial`, `room` or `window`: these stages alone, in half a minute.
    let only = std::env::var("ONLY").unwrap_or_default();
    let wanted = |part: &str| only.is_empty() || only == part;
    if only.is_empty() {
        crate::sweep::open_all(app, view);
    }
    let opened = if only.is_empty() { stage("live, all was opened once", 6.0) } else { live };

    // The largest footprint while a room is loaded and made, the window open and the sound on.
    let most = || {
        extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
            fn proc_reset_footprint_interval(pid: i32) -> i32;
        }
        let (mut u, pid) = ([0u64; 64], std::process::id() as i32);
        // SAFETY: larger than `rusage_info_v4`.
        unsafe {
            proc_pid_rusage(pid, 4, u.as_mut_ptr());
            proc_reset_footprint_interval(pid);
        }
        u[35] as f64 / 1048576.0
    };
    most();
    // `TIMELINE=1`: how it goes up and down.
    if std::env::var_os("TIMELINE").is_some() {
        // Time for `sample` to begin.
        println!("process {}", std::process::id());
        wait(app, 3.0);
        std::thread::spawn(|| {
            let begun = Instant::now();
            let mut last = 0.0;
            while begun.elapsed().as_secs_f64() < 4.0 {
                let now = usage().1;
                // `PEAK=MB`: stops all of it there, for `malloc_history` and `footprint`; `kill -CONT` goes on.
                if std::env::var("PEAK").ok().and_then(|p| p.parse::<f64>().ok()).is_some_and(|p| now > p) {
                    extern "C" {
                        fn kill(process: i32, signal: i32) -> i32;
                    }
                    println!("stopped at {now:.1} MB, {:.0} ms", begun.elapsed().as_secs_f64() * 1e3);
                    // SAFETY: SIGSTOP, to this process.
                    unsafe { kill(std::process::id() as i32, 17) };
                }
                if (now - last).abs() > 1.5 {
                    println!("     {:>6.0} ms {now:>6.1} MB", begun.elapsed().as_secs_f64() * 1e3);
                    last = now;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
    }
    if wanted("room") {
        page(view, || {
            id("ashSpaceSelect").set("value", "AS-015");
            ["input", "change"].iter().for_each(|k| drop(id("ashSpaceSelect").call("dispatchEvent", &[webish::dom::event(k, true)])));
        });
        view.run();
        wait(app, 4.0);
        println!("     while a room is made, at most                {:>9.1}", most());
        // The listener's grid goes last, 25 seconds after it.
        stage("live, 27 s after that", 23.0);
    }

    let (mut spatial, mut back) = (live, live);
    if wanted("spatial") {
    press("#liveInputToggleBtn");
    let song = format!("{dir}/spatial.ec3");
    let one = std::fs::read(format!("{root}/tests/joc/joc.lifecycle.ec3")).unwrap_or_default();
    check(!one.is_empty() && std::fs::write(&song, one.repeat(5)).is_ok(), "a track for Spatial".into());
    page(view, || {
        id("ashSpaceSelect").set("value", "AS-043");
        ["input", "change"].iter().for_each(|k| drop(id("ashSpaceSelect").call("dispatchEvent", &[webish::dom::event(k, true)])));
    });
    wait(app, 0.5);
    // The question whether to store the datasets, which comes with the first opening of the Room drawer.
    press("#dataAskNo");
    press("#uiTabBtn-spatial");
    let (x, y) = place(view, "spatialSpeakerStage", 0.5, 0.5);
    view.files_at(Some(CGPoint { x, y }), Some(vec![song.into()]));
    wait(app, 1.0);
    let plays = || page(view, || !id("spatialPauseIcon").get("className").text().split(' ').any(|c| c == "hidden"));
    press("#spatialPlayPauseBtn");
    let end = Instant::now() + Duration::from_secs(20);
    while !plays() && Instant::now() < end {
        wait(app, 0.05);
    }
    if !plays() {
        shot(view, &format!("{dir}/silent.png"));
    }
    check(plays(), format!("Spatial plays: {}", page(view, || id("spatialStatusLine").get("textContent").text())));
    spatial = stage("Spatial plays, its stage in view", 6.0);
    press("#spatialPlayPauseBtn");
    check(!plays(), "Spatial has stopped".into());
    stage("Spatial stopped", 5.0);
    press("#uiTabBtn-analyze");
    press("#liveInputToggleBtn");
    back = stage("live, back on the graph", 6.0);
    }
    if !wanted("window") {
        return;
    }
    // As macOS says it when another window covers this one.
    crate::system::seen(view, false, false);
    let covered = stage("live, covered", 10.0);
    crate::system::seen(view, true, true);
    let again = stage("live, uncovered", 6.0);
    window.close();
    crate::window::put_away_later(view);
    let closed = stage("live, closed", 5.0);
    view.bring_back();
    window.orderBack(None);
    stage("live, shown again", 5.0);
    println!("memory: live {live:.0}, all opened {opened:.0}, Spatial {spatial:.0}, back {back:.0}, covered {covered:.0}, uncovered {again:.0}, closed {closed:.0} MB");
}

/// Memory without what the heap only holds back: the pictures that a check takes of the window are 20 MB each.
fn settled() -> f64 {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: all zones, as much as there is.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    usage().1
}

/// Closed and opened again many times, each time with another page: whole from its first moment, and its layers show what was drawn.
fn reopened(app: &NSApplication, view: &PageView, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    wait(app, 1.0);
    let mut wrong = Vec::new();
    const ROUNDS: usize = 12;
    for round in 0..ROUNDS {
        window.orderOut(None);
        view.put_away();
        wait(app, 0.1);
        let to = ["spatial", "analyze", "live", "mushra"][round % 4];
        page(view, || id(&format!("uiTabBtn-{to}")).call("click", &[])).ok();
        view.run();
        // Not always as long: what the page does by its clocks falls before, into and after the opening.
        wait(app, 0.05 + 0.07 * (round % 5) as f64);
        crate::window::FRAMES.set(Some(Vec::new()));
        view.bring_back();
        window.orderBack(None);
        wait(app, 0.12);
        let running = view.layer().map_or(0, |l| crate::motion::running(&l));
        let first = view.as_one();
        wait(app, 0.5);
        let later = view.as_one();
        let frames = crate::window::FRAMES.take().map_or(0, |f| f.len());
        let bad = |r: &Result<(usize, u32, [usize; 2], usize), String>| !matches!(r, Ok((off, far, ..)) if *off < 1000 && *far < 64 || *off == 0);
        if running > 0 || bad(&first) || bad(&later) {
            wrong.push(format!("{round} {to}: {running} movements, {first:?}, then {later:?}, {frames} frames"));
        }
    }
    check(wrong.is_empty(), format!("closed and opened again {ROUNDS} times, whole at once: {wrong:?}"));
}

/// The closed window gives its picture's memory back, and comes up with all of it.
fn closed(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    wait(app, 4.0);
    let before = settled();
    // macOS itself composes a window that is at rest for some seconds a little differently (up to 8 of 255, also with one and the same
    // picture of ours), and when it begins to is not ours to know. So both are looked at after the same rest, and again if need be:
    // they are never the same by chance.
    let rested = |whole: bool| {
        crate::compact::HELD.store(whole, Relaxed);
        view.state().frame.take();
        view.soon();
        wait(app, 6.0);
        (view.pictures(), pixels(view), view.own_pixels())
    };
    let (mut off, mut sizes, mut own, mut apart) = (None, (0, 0), true, 0);
    for _ in 0..std::env::var("ONLY").map_or(3, |_| 1) {
        let (whole, compact) = (rested(true), rested(false));
        own &= whole.2 == compact.2 && whole.2.iter().any(|p| *p != 0);
        if let (Some(a), Some(b)) = (&whole.1, &compact.1) {
            // How far apart, and where: for finding out what it is.
            let most = a.2.iter().zip(&b.2).map(|(a, b)| a.abs_diff(*b)).max();
            let mut cells = std::collections::BTreeMap::<(usize, usize), usize>::new();
            a.2.chunks(4).zip(b.2.chunks(4)).enumerate().filter(|(_, (a, b))| a != b).for_each(|(i, _)| *cells.entry((i % a.0 / 256, i / a.0 / 256)).or_default() += 1);
            apart = most.unwrap_or(0);
            if most > Some(0) {
                println!("     at most {most:?} of 255 apart; in {} squares of 256 pixels", cells.len());
            }
        }
        off = whole.1.zip(compact.1).map(|(a, b)| a.2.chunks(4).zip(b.2.chunks(4)).filter(|(a, b)| a != b).count());
        sizes = (compact.0, whole.0);
        if off == Some(0) {
            break;
        }
    }
    check(own, "what the layers at rest show is the picture as it was drawn, pixel by pixel".into());
    // Exact as far as it is ours; macOS's own ways to put layers together are up to 8 of 255 apart (2027-01-01: also those of 0.2.1a).
    check(off == Some(0) || own && off.is_some() && apart <= 8, format!("as macOS shows it, {} pixels differ, by at most {apart} of 255", off.map_or("all".into(), |n| n.to_string())));
    check(sizes.0 < sizes.1 * 5 / 8, format!("at rest the window's picture takes {:.1} for {:.1} MB", sizes.0 as f64 / 1048576.0, sizes.1 as f64 / 1048576.0));
    if std::env::var_os("ONLY").is_some() {
        return;
    }
    wait(app, 5.0);
    // Covered for a moment: nothing happens. For longer: a small picture is left, and the large one is back at once.
    crate::system::seen(view, false, false);
    wait(app, 3.0);
    crate::system::seen(view, true, false);
    let kept = view.pictures();
    crate::system::seen(view, false, false);
    wait(app, 8.0);
    let (under, left) = (settled(), view.pictures());
    // As much as its pictures took, nearly: they are smaller at rest than they were (20 MB, then 14, now 10).
    let gives = |before: f64, after: f64, pictures: usize| before - after > 0.8 * pictures as f64 / 1048576.0;
    check(kept > 5 << 20 && left == 0 && gives(before, under, sizes.0), format!("covered: {under:.1} MB after {before:.1}; its picture {:.1}, then {:.1}", kept as f64 / 1048576.0, left as f64 / 1048576.0));
    shot(view, &format!("{dir}/covered.png"));
    let begun = Instant::now();
    crate::system::seen(view, true, false);
    println!("     uncovered: drawn after {:.0} ms", begun.elapsed().as_secs_f64() * 1e3);
    as_new(app, view, dir, "uncovered", true, check);
    wait(app, 4.0);
    let (before, pictures) = (settled(), view.pictures());
    // `HOLD=before,after`: some seconds then, for `footprint`.
    let hold = |when: &str| if std::env::var("HOLD").is_ok_and(|h| h.contains(when)) {
        println!("holding {when}, process {}", std::process::id());
        wait(app, 6.0);
    };
    hold("before");
    window.close();
    // Checks do not listen to macOS's notices.
    crate::window::put_away_later(view);
    wait(app, 4.0);
    let shut = settled();
    hold("after");
    check(pictures > 5 << 20 && view.pictures() == 0 && gives(before, shut, pictures), format!("closed: {shut:.1} MB after {before:.1}, {:.1} of it pictures", pictures as f64 / 1048576.0));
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
    // Earlier parts of the full check drag this slider to -60 dB.
    slide("audioOutputVolSlider", "0");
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
fn spatial(app: &NSApplication, view: &PageView, dir: &str, part: &dyn Fn(&str, f64), check: &dyn Fn(bool, String)) {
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
    // For a profile.
    if let Some(s) = std::env::var("MYBRIR_HOLD_LIVE").ok().and_then(|s| s.parse().ok()) {
        println!("holding");
        // From the beginning, for it is a short track.
        slide("spatialSeekRange", "0");
        wait(app, s);
        return;
    }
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

    // Asked in a real dialog.
    crate::logic::stop_catching();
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
    ::page::end();
    page(view, || ::page::listen(false));
}

fn eqmenu(app: &NSApplication, view: &PageView, check: &dyn Fn(bool, String)) {
    use objc2_app_kit::NSEventType as E;
    let _ = std::fs::create_dir_all("/tmp/mybrir-043b");
    wait(app, 0.5);
    let (left, top) = place(view, "frCanvas", 0.0, 0.0);
    let (right, bottom) = place(view, "frCanvas", 1.0, 1.0);
    let x = |f: f64| left + 54.0 + (right - left - 74.0) * (f / 20.0).log10() / 3.0;
    let y = |db: f64| top + 28.0 + (bottom - top - 64.0) * (30.0 - db) / 60.0;
    let band = || page(view, || {
        let p = webish::dom::window().get("state").get("preset").get("pipeline").get("5").get("parameters");
        (p.get("e0").is_truthy(), p.get("t0").text(), p.get("f0").number(), p.get("g0").number())
    });
    let menu_open = || page(view, || !id("eqDotTypeMenu").get("classList").call("contains", &["hidden".into()]).unwrap_or_default().is_truthy());
    let menu_width = || page(view, || id("eqDotTypeMenu").call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number());
    let click_sel = |sel: &str| {
        let pt = page(view, || {
            let el = webish::dom::document().call("querySelector", &[sel.into()]).unwrap_or_default();
            let r = el.call("getBoundingClientRect", &[]).unwrap_or_default();
            (r.get("left").number() + r.get("width").number() * 0.5, r.get("top").number() + r.get("height").number() * 0.5)
        });
        real(view, E::LeftMouseDown, pt);
        real(view, E::LeftMouseUp, pt);
        view.run();
        wait(app, 0.25);
    };

    let (e_init, t_init, f, g) = band();
    check(e_init && f > 0.0, format!("band 0 starts enabled: e={e_init} t={t_init} f={f} g={g}"));
    // Use real right-click on the active EQ handle.
    real(view, E::RightMouseDown, (x(f), y(g)));
    real(view, E::RightMouseUp, (x(f), y(g)));
    view.run();
    wait(app, 0.25);
    let open = menu_open();
    let w = menu_width();
    check(open, "right-clicking EQ handle opens #eqDotTypeMenu".into());
    check((160.0..=190.0).contains(&w), format!("#eqDotTypeMenu width is compact: {w:.1} px (expected ~176 px)"));
    shot(view, "/tmp/mybrir-043b/eqmenu-dark.png");

    // Light theme screenshot for visual verification.
    page(view, || webish::dom::document().get("documentElement").call("setAttribute", &["data-theme".into(), "light".into()]).ok());
    view.run();
    wait(app, 0.25);
    shot(view, "/tmp/mybrir-043b/eqmenu-light.png");
    page(view, || webish::dom::document().get("documentElement").call("setAttribute", &["data-theme".into(), "dark".into()]).ok());
    view.run();
    wait(app, 0.2);

    // Click High shelf (`hs`).
    click_sel(r#"#eqDotTypeMenuList [data-filter-type="hs"]"#);
    let (e_hs, t_hs, _, _) = band();
    check(!menu_open() && e_hs && t_hs == "hs", format!("clicking High shelf updates type and closes menu: open={} e={e_hs} t={t_hs}", menu_open()));

    // Re-open and click Delete.
    real(view, E::RightMouseDown, (x(f), y(g)));
    real(view, E::RightMouseUp, (x(f), y(g)));
    view.run();
    wait(app, 0.25);
    check(menu_open(), "right-clicking EQ handle re-opens #eqDotTypeMenu".into());
    click_sel("#eqDotTypeMenuList [data-filter-delete]");
    let (e_del, _, _, g_del) = band();
    check(!menu_open() && !e_del && g_del == 0.0, format!("clicking Delete disables band 0 and resets gain: open={} e={e_del} g={g_del}", menu_open()));
}

fn preset_brir(app: &NSApplication, view: &PageView, check: &dyn Fn(bool, String)) {
    let wait_for = |secs: f64, cond: &dyn Fn() -> bool| -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
        while std::time::Instant::now() < end {
            if cond() {
                return true;
            }
            wait(app, 0.1);
        }
        cond()
    };
    let st_bool = |k: &str| page(view, || webish::dom::window().get("state").get(k).is_truthy());
    let st_str = |k: &str| page(view, || webish::dom::window().get("state").get(k).text());
    let st_num = |k: &str| page(view, || webish::dom::window().get("state").get(k).number());
    let val = |el: &str| page(view, || id(el).get("value").text());
    let chk = |el: &str| page(view, || id(el).get("checked").is_truthy());
    let set_val = |el: &str, v: &str| {
        page(view, || {
            let e = id(el);
            e.set("value", v);
            e.call("dispatchEvent", &[webish::dom::event("change", true)]).ok();
        });
        view.run();
    };
    let set_chk = |el: &str, on: bool| {
        page(view, || {
            let e = id(el);
            e.set("checked", on);
            e.call("dispatchEvent", &[webish::dom::event("change", true)]).ok();
        });
        view.run();
    };
    let set_quiet = |el: &str, v: &str| {
        page(view, || id(el).set("value", v));
        view.run();
    };
    let set_quiet_chk = |el: &str, on: bool| {
        page(view, || id(el).set("checked", on));
        view.run();
    };
    let clear_toasts = || {
        page(view, || id("toastContainer").set("textContent", ""));
        view.run();
    };
    let said = || page(view, || id("toastContainer").get("textContent").text());
    let lib_len = || page(view, || webish::dom::window().get("presetLibraryState").get("entries").get("length").number() as usize);
    let last_id = || page(view, || {
        let es = webish::dom::window().get("presetLibraryState").get("entries");
        let n = es.get("length").number() as usize;
        if n == 0 { String::new() } else { es.get(&(n - 1).to_string()).get("id").text() }
    });

    // 1. Load reference BRIR WAV and customize BRIR + room settings.
    let Some(wav) = reference_room() else {
        return check(false, "reference BRIR WAV missing in test_suite/".into());
    };
    let wav_len = wav.len();
    give(view, "brirFileInput", "ref_room.wav", wav);
    check(wait_for(8.0, &|| st_bool("brirLoaded") && st_num("brirLengthSamples") > 0.0), format!("reference BRIR loaded ({wav_len} bytes): loaded={} len={}", st_bool("brirLoaded"), st_num("brirLengthSamples")));
    let ref_frames = st_num("brirLengthSamples");

    set_val("brirTimeWindow", "20ms");
    set_val("brirSumMode", "coherent");
    set_val("channelMapSelect", "LL_RL_LR_RR");
    set_chk("brirNorm1kToggle", false);
    set_quiet("ashDirectGainSlider", "-4.5");
    set_quiet_chk("ashLfAutoCheck", false);
    set_quiet("ashLfXoverSlider", "95");
    wait(app, 0.2);

    // Save Profile A (with BRIR + custom room config).
    let before = lib_len();
    set_quiet("libNameInput", "Profile A");
    clear_toasts();
    page(view, || webish::dom::window().call("saveCurrentToLibrary", &[]).ok());
    view.run();
    check(wait_for(5.0, &|| lib_len() == before + 1), format!("Profile A saved to library: count={}", lib_len()));
    let id_a = last_id();
    let toast_a = said();
    check(toast_a.contains("with BRIR"), format!("Profile A save toast mentions BRIR: {toast_a:?}"));

    // 2. Unload BRIR and change settings; save Profile B (dry).
    page(view, || id("unloadBrirBtn").call("click", &[]).ok());
    view.run();
    check(wait_for(3.0, &|| !st_bool("brirLoaded")), "BRIR unloaded before Profile B".into());
    set_val("brirTimeWindow", "full");
    set_val("brirSumMode", "power");
    set_val("channelMapSelect", "LL_LR_RL_RR");
    set_chk("brirNorm1kToggle", true);
    set_quiet("ashDirectGainSlider", "0");
    set_quiet("ashLfXoverSlider", "80");
    set_quiet_chk("ashLfAutoCheck", true);
    wait(app, 0.2);

    set_quiet("libNameInput", "Profile B");
    page(view, || webish::dom::window().call("saveCurrentToLibrary", &[]).ok());
    view.run();
    check(wait_for(5.0, &|| lib_len() == before + 2), format!("Profile B saved to library: count={}", lib_len()));
    let id_b = last_id();

    // 3. Load Profile A: verify NO "File is too small" error, full BRIR restored, and room config restored.
    clear_toasts();
    page(view, || webish::dom::window().call("libraryLoad", &[id_a.as_str().into()]).ok());
    view.run();
    check(wait_for(8.0, &|| st_bool("brirLoaded") && st_num("brirLengthSamples") == ref_frames), format!("Profile A restored BRIR: loaded={} len={} (want {ref_frames})", st_bool("brirLoaded"), st_num("brirLengthSamples")));
    wait(app, 0.3);
    let load_toast_a = said();
    check(!load_toast_a.contains("File is too small") && !load_toast_a.to_lowercase().contains("error"), format!("Profile A load has no error toast: {load_toast_a:?}"));
    check(
        st_str("brirTimeWindow") == "20ms"
            && st_str("brirSumMode") == "coherent"
            && st_str("channelOrder") == "LL_RL_LR_RR"
            && !st_bool("brirNorm1k"),
        format!("Profile A restored BRIR settings: tw={} sum={} ch={} norm={}", st_str("brirTimeWindow"), st_str("brirSumMode"), st_str("channelOrder"), st_bool("brirNorm1k")),
    );
    check(
        val("ashDirectGainSlider") == "-4.5"
            && val("ashLfXoverSlider") == "95"
            && !chk("ashLfAutoCheck"),
        format!("Profile A restored ASH room settings: dg={} xover={} auto={}", val("ashDirectGainSlider"), val("ashLfXoverSlider"), chk("ashLfAutoCheck")),
    );

    // 4. Load Profile B (dry): verify BRIR is cleared and Profile B room settings are restored.
    clear_toasts();
    page(view, || webish::dom::window().call("libraryLoad", &[id_b.as_str().into()]).ok());
    view.run();
    check(wait_for(5.0, &|| !st_bool("brirLoaded")), format!("Profile B cleared BRIR: loaded={}", st_bool("brirLoaded")));
    check(
        st_str("brirTimeWindow") == "full"
            && st_str("brirSumMode") == "power"
            && st_str("channelOrder") == "LL_LR_RL_RR"
            && st_bool("brirNorm1k")
            && val("ashDirectGainSlider") == "0",
        format!("Profile B restored dry settings: tw={} sum={} ch={} norm={} dg={}", st_str("brirTimeWindow"), st_str("brirSumMode"), st_str("channelOrder"), st_bool("brirNorm1k"), val("ashDirectGainSlider")),
    );

    // 5. Verify IndexedDB persistence round-trip for Profile A's blob and roomConfig.
    let done = std::rc::Rc::new(std::cell::RefCell::new(None::<(f64, String)>));
    let slot = done.clone();
    let id_a_copy = id_a.clone();
    page(view, || {
        let p = webish::dom::window().call("persistIdbGet", &["kv".into(), "presetLibraryV1".into()]).unwrap_or_default();
        let cb = JsValue::function(move |_, a| {
            let rec = a.first().cloned().unwrap_or_default();
            let es = rec.get("entries");
            let n = es.get("length").number() as usize;
            for i in 0..n {
                let e = es.get(&i.to_string());
                if e.get("id").text() == id_a_copy {
                    let blob_size = e.get("brirBlob").get("size").number();
                    let tw = e.get("roomConfig").get("brir").get("timeWindow").text();
                    *slot.borrow_mut() = Some((blob_size, tw));
                    return Ok(JsValue::Undefined);
                }
            }
            *slot.borrow_mut() = Some((-1.0, String::new()));
            Ok(JsValue::Undefined)
        });
        let _ = p.call("then", &[cb]);
    });
    check(wait_for(5.0, &|| done.borrow().is_some()), "IndexedDB read completed".into());
    let (blob_size, tw) = done.borrow().clone().unwrap_or((-1.0, String::new()));
    check(blob_size > 1000.0 && tw == "20ms", format!("IndexedDB persisted Profile A brirBlob ({blob_size} bytes) and roomConfig (tw={tw})"));
}

/// Verifies segmented-slider spring animation triggers on click, settles to 0 frames, and respects Reduce Motion.
fn slider_anim(app: &NSApplication, view: &PageView, check: &dyn Fn(bool, String)) {
    let click = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let is_anim = || view.state().doc.borrow().is_animating();

    // Ensure settled at rest first.
    wait(app, 0.5);
    click("toolModePanBtn");
    wait(app, 0.5);
    let settled_before = view.state().spent.get().0;
    wait(app, 0.3);
    let idle_frames = view.state().spent.get().0 - settled_before;
    check(idle_frames == 0, format!("idle before click draws 0 frames (got {idle_frames})"));

    // Click to toggle EQ tool mode: spring transition must animate, then settle to 0 frames after 0.5 s.
    click("toolModeEqBtn");
    view.refresh();
    let started = is_anim();
    check(started, "clicking #toolModeEqBtn starts segmented thumb animation".into());
    wait(app, 0.6);
    let ended = !is_anim();
    let settled_after = view.state().spent.get().0;
    wait(app, 0.3);
    let post_frames = view.state().spent.get().0 - settled_after;
    check(ended && post_frames == 0, format!("segmented thumb settled cleanly: animating={} post_frames={post_frames}", !ended));

    // Toggle back with Reduce Motion enabled: must not start an animation or draw extra frames after the click.
    page(view, || webish::globals::set_still(true));
    view.run();
    wait(app, 0.2);
    click("toolModePanBtn");
    view.refresh();
    let still_anim = is_anim();
    let before_still = view.state().spent.get().0;
    wait(app, 0.3);
    let still_frames = view.state().spent.get().0 - before_still;
    page(view, || webish::globals::set_still(false));
    view.run();
    check(!still_anim && still_frames == 0, format!("Reduce Motion skips slider animation: animating={still_anim} frames={still_frames}"));
}
