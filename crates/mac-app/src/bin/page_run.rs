//! `page-run WIDTH HEIGHT dark|light SECONDS OUT.rgba [ID...]`: the page with its logic, without a
//! window or sound. Clicks the given elements one after the other, says what the state is, and
//! draws the page, 2 device pixels to a CSS pixel.
use std::time::{Duration, Instant};

use blitz_paint::paint_scene;
use kurbo::Rect;
use mac_app::{frame::{Frame, Which}, page::{load, Size}, screen::{picture, Resources}};
use webish::{dom, promise};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let ui = concat!(env!("CARGO_MANIFEST_DIR"), "/ui");
    let read = |n: &str| std::fs::read_to_string(format!("{ui}/{n}")).unwrap();
    let html = read("index.html").replacen("</head>", &format!("<style>{}{}</style></head>", read("style.css"), read("app.css")), 1);
    let fonts = mac_app::page::fonts(&format!("{ui}/fonts")).unwrap();
    let (width, height): (f64, f64) = (a[0].parse().unwrap(), a[1].parse().unwrap());
    // The window shows the page at 1.6 device pixels to a CSS pixel.
    let scale: f64 = std::env::var("SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.0);
    let begun = Instant::now();
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    let mut doc = load(&html, ui.into(), fonts, Size { width, height, scale, dark: a[2] == "dark" });
    let root = doc.root_element().id;
    doc.mutate().set_attribute(root, mac_app::page::name("data-theme"), &a[2]);
    println!("page loaded in {:.0} ms", ms(begun));
    let t = Instant::now();
    dom::enter(&mut doc, || {
        webish::globals::install(vec![ui.into(), concat!(env!("CARGO_MANIFEST_DIR"), "/../..").into()]);
        page::start();
        promise::run_ready();
    });
    println!("logic started in {:.0} ms", ms(t));
    let seconds: f64 = a[3].parse().unwrap();
    let mut live = |doc: &mut blitz_dom::BaseDocument, seconds: f64| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            dom::enter(doc, || {
                promise::run_ready();
                dom::run_frames();
                dom::show_menus();
            });
            doc.handle_messages();
            doc.resolve_frame(blitz_traits::time::Timestamp::from_duration(begun.elapsed()));
            dom::enter(doc, page::laid_out);
            std::thread::sleep(Duration::from_millis(16));
        }
    };
    live(&mut doc, seconds);
    for id in &a[5..] {
        dom::enter(&mut doc, || {
            let e = dom::document().call("getElementById", &[id.as_str().into()]).unwrap();
            println!("click {id}: {}", if e.is_null() { "not there" } else { "ok" });
            let _ = e.call("click", &[]);
        });
        live(&mut doc, 1.0);
    }
    dom::enter(&mut doc, || {
        let s = dom::window().get("state");
        // For `tests/mac-page-logic.py`: the curves, and what every element with an ID shows.
        if let Ok(path) = std::env::var("DUMP") {
            let out = webish::JsValue::new(webish::value::Kind::Plain);
            let curves = webish::JsValue::new(webish::value::Kind::Plain);
            let computed = dom::window().get("state").get("computed");
            for k in webish::object::keys(&computed) {
                let v = computed.get(&k);
                curves.set(&k, if webish::object::length(&v) > 0 { webish::JsValue::array(webish::object::items(&v)) } else { v });
            }
            out.set("computed", curves);
            out.set("preset", dom::window().get("state").get("preset"));
            let shown = webish::JsValue::new(webish::value::Kind::Plain);
            for e in webish::object::items(&dom::document().call("querySelectorAll", &["[id]".into()]).unwrap()) {
                let r = e.call("getBoundingClientRect", &[]).unwrap();
                let field = ["INPUT", "SELECT", "TEXTAREA"].contains(&e.get("tagName").text().as_str());
                let own = if field { if ["checkbox", "radio"].contains(&e.get("type").text().as_str()) { e.get("checked") } else { e.get("value") } }
                    else if e.get("childElementCount").number() == 0.0 { e.get("textContent").text().split_whitespace().collect::<Vec<_>>().join(" ").into() } else { webish::JsValue::Null };
                let place: Vec<webish::JsValue> = ["left", "top", "width", "height"].iter().map(|k| r.get(k)).collect();
                shown.set(&e.get("id").text(), webish::JsValue::array(vec![own, e.get("className"), e.get("disabled").is_truthy().into(), webish::JsValue::array(place)]));
            }
            out.set("shown", shown);
            std::fs::write(path, webish::object::to_json(&out).unwrap().to_string()).unwrap();
        }
        if let Ok(code) = std::env::var("ASK") {
            for path in code.split(',') {
                let v = path.split('.').fold(dom::window(), |v, k| match k.strip_prefix('#') {
                    Some(id) => dom::document().call("getElementById", &[id.into()]).unwrap(),
                    None => v.get(k),
                });
                println!("{path} = {}", webish::object::to_json(&v).map_or("undefined".into(), |v| v.to_string()).chars().take(200).collect::<String>());
            }
        }
        // The places of everything inside of the element a selector finds.
        if let Ok(s) = std::env::var("BOXES") {
            for e in webish::object::items(&dom::document().call("querySelectorAll", &[s.as_str().into()]).unwrap()) {
                let r = e.call("getBoundingClientRect", &[]).unwrap();
                println!("{} .{} {:?}", e.get("tagName").text(), e.get("className").text(), ["left", "top", "width", "height"].map(|k| (r.get(k).number() * 100.0).round() / 100.0));
            }
        }
        println!("state: {} values; preset {:?}; target {:?}; curves {:?}", webish::object::keys(&s).len(), s.get("presetFileName"), s.get("targetKey"), webish::js::JSON::stringify(&s.get("visibleCurves")).map(String::from));
    });
    let (w, h) = ((width * scale).round() as usize, (height * scale).round() as usize);
    let t = Instant::now();
    let mut frame = Frame::record(|s| paint_scene(s, &mut doc, 1.0, w as u32, h as u32, 0, 0));
    println!("recorded {} commands in {:.1} ms", frame.len(), ms(t));
    frame.count().into_iter().for_each(|(what, n)| println!("  {n:5} {what}"));
    std::fs::write(&a[4], picture(w, h, &mut Resources::default(), |s| frame.draw(s, Rect::new(0.0, 0.0, w as f64, h as f64)))).unwrap();
    // `TILES`: tile by tile, as the window does it, against all at once with nothing left out. Rounding at a
    // tile's edge gives up to 3 of 255; something missing gives far more.
    if std::env::var_os("TILES").is_some() {
        let res = Resources::default();
        frame.all = true;
        let whole = picture(w, h, &res, |s| frame.draw(s, Rect::new(0.0, 0.0, w as f64, h as f64)));
        frame.all = false;
        let (mut far, mut off, side) = (0u8, 0usize, 512usize);
        for y in (0..h).step_by(side) {
            for x in (0..w).step_by(side) {
                let (tw, th) = (side.min(w - x), side.min(h - y));
                let area = Rect::new(x as f64, y as f64, (x + tw) as f64, (y + th) as f64);
                let part = picture(tw, th, &res, |s| s.shifted(-area.x0, -area.y0, |s| frame.draw(s, area)));
                for row in 0..th {
                    let a = &whole[((y + row) * w + x) * 4..][..tw * 4];
                    let b = &part[row * tw * 4..][..tw * 4];
                    for (p, q) in a.iter().zip(b) {
                        far = far.max(p.abs_diff(*q));
                        off += (p.abs_diff(*q) > 4) as usize;
                    }
                }
            }
        }
        println!("{} tiles against whole: at most {far} of 255 apart, {off} values by more than 4", if off == 0 { "ok  " } else { "FAIL" });
    }
    // `AT=x,y`: which commands draw there.
    if let Some((x, y)) = std::env::var("AT").ok().and_then(|a| a.split_once(',').map(|(x, y)| (x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap()))) {
        let mut times = Vec::new();
        let area = Rect::new(x, y, x + 1.0, y + 1.0);
        picture(w, h, &Resources::default(), |s| frame.draw_timed(s, area, Which::ALL, Some(&mut times)));
        times.iter().for_each(|(_, r, what)| println!("at {r:?} {what}"));
    }
    // `METAL=FILE`: the same by the GPU, in the window's tiles, compared and written there.
    if let Ok(path) = std::env::var("METAL") {
        use mac_app::{metal::Metal, tiles::surface};
        let t = Instant::now();
        let mut gpu = Metal::new().unwrap();
        println!("Metal ready in {:.1} ms", ms(t));
        let res = Resources::default();
        let right = picture(w, h, &res, |s| frame.draw(s, Rect::new(0.0, 0.0, w as f64, h as f64)));
        let side = 512usize;
        let tiles: Vec<_> = (0..h).step_by(side).flat_map(|y| (0..w).step_by(side).map(move |x| (x, y))).map(|(x, y)| {
            let (tw, th) = (side.min(w - x), side.min(h - y));
            (surface(tw as u32, th as u32).unwrap(), Rect::new(x as f64, y as f64, (x + tw) as f64, (y + th) as f64))
        }).collect();
        for round in 0..4 {
            let t = Instant::now();
            let ready = gpu.prepare(&frame, &res, &[Rect::new(0.0, 0.0, w as f64, h as f64)]);
            let cut = ms(t);
            let parts: Vec<_> = tiles.iter().map(|(_, r)| vec![(*r, Which::ALL)]).collect();
            let list: Vec<_> = tiles.iter().zip(&parts).map(|((s, r), parts)| mac_app::metal::To { surface: s, area: *r, parts, onto: false }).collect();
            gpu.draw(&frame, &ready, &list).unwrap();
            println!("round {round}: cut in {cut:.2} ms, all drawn after {:.2} ms", ms(t));
        }
        let mut made = vec![0u8; w * h * 4];
        for (s, r) in &tiles {
            // SAFETY: read between lock and unlock, within the surface.
            unsafe {
                s.lock(objc2_io_surface::IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
                for y in 0..s.height() {
                    let from = std::slice::from_raw_parts((s.base_address().as_ptr() as *const u8).add(y * s.bytes_per_row()), 4 * s.width());
                    let at = ((r.y0 as usize + y) * w + r.x0 as usize) * 4;
                    for (to, p) in made[at..][..4 * s.width()].chunks_exact_mut(4).zip(from.chunks_exact(4)) {
                        to.copy_from_slice(&[p[2], p[1], p[0], p[3]]);
                    }
                }
                s.unlock(objc2_io_surface::IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            }
        }
        let far = |k: u8| made.iter().zip(&right).filter(|(a, b)| a.abs_diff(**b) > k).count();
        println!("against Core Graphics, of {} values more than 2 apart: {}, 8: {}, 24: {}, 64: {}", made.len(), far(2), far(8), far(24), far(64));
        std::fs::write(path, made).unwrap();
    }
    // `ROUNDS=N`: tiles by four threads at once, as in the window, N times, against one thread.
    if let Some(rounds) = std::env::var("ROUNDS").ok().and_then(|n| n.parse::<usize>().ok()) {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        let side = 512usize;
        let places: Vec<(usize, usize)> = (0..h).step_by(side).flat_map(|y| (0..w).step_by(side).map(move |x| (x, y))).collect();
        let tile = |(x, y): (usize, usize), res: &Resources| {
            let (tw, th) = (side.min(w - x), side.min(h - y));
            let area = Rect::new(x as f64, y as f64, (x + tw) as f64, (y + th) as f64);
            picture(tw, th, res, |s| s.shifted(-area.x0, -area.y0, |s| frame.draw(s, area)))
        };
        let one = Resources::default();
        let right: Vec<Vec<u8>> = places.iter().map(|p| tile(*p, &one)).collect();
        let wrong = AtomicUsize::new(0);
        for _ in 0..rounds {
            let (fresh, next) = (Resources::default(), AtomicUsize::new(0));
            let res = if std::env::var_os("WARM").is_some() { &one } else { &fresh };
            std::thread::scope(|s| (0..std::env::var("THREADS").ok().and_then(|n| n.parse().ok()).unwrap_or(4)).for_each(|_| {
                s.spawn(|| while let Some(p) = places.get(next.load(Relaxed)).and_then(|_| places.get(next.fetch_add(1, Relaxed))) {
                    let i = places.iter().position(|q| q == p).unwrap_or(0);
                    let made = tile(*p, res);
                    let differ: Vec<usize> = made.iter().zip(&right[i]).enumerate().filter(|(_, (a, b))| a.abs_diff(**b) > 4).map(|(i, _)| i / 4).collect();
                    let off = differ.len();
                    if off > 0 {
                        let wide = side.min(w - p.0);
                        let (x, y) = (differ.iter().map(|i| p.0 + i % wide), differ.iter().map(|i| p.1 + i / wide));
                        println!("tile {p:?}: {off} values differ, x {:?} to {:?}, y {:?} to {:?}, first {:?} for {:?}", x.clone().min(), x.max(), y.clone().min(), y.max(), &made[differ[0] * 4..][..4], &right[i][differ[0] * 4..][..4]);
                        wrong.fetch_add(1, Relaxed);
                    }
                });
            }));
        }
        println!("{} {rounds} rounds with four threads: {} tiles differ from one thread's", if wrong.load(Relaxed) == 0 { "ok  " } else { "FAIL" }, wrong.load(Relaxed));
    }
    if std::env::var_os("TIMES").is_some() {
        let mut times = Vec::new();
        let mut res = Resources::default();
        for _ in 0..2 {
            times.clear();
            picture(w, h, &mut res, |s| frame.draw_timed(s, Rect::new(0.0, 0.0, w as f64, h as f64), Which::ALL, Some(&mut times)));
        }
        times.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("sum {:.1} ms", times.iter().map(|t| t.0).sum::<f64>());
        for (ms, r, what) in times.iter().take(14) {
            println!("{ms:6.2} ms {:.0}x{:.0} {what}", r.width(), r.height());
        }
    }
}
