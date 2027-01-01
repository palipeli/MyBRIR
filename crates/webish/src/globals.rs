//! The names on `window` that the page logic asks for. What is missing here is missing on purpose:
//! the logic then says that something is not available.

use std::{path::PathBuf, time::Duration};

use crate::{dom, files, object::method, promise, value::{error, Kind}, JsValue};

fn arg(a: &[JsValue], i: usize) -> JsValue {
    a.get(i).cloned().unwrap_or_default()
}

fn plain() -> JsValue {
    JsValue::new(Kind::Plain)
}

thread_local!(static ASSETS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) });

/// Whether the app has this file of its own.
pub fn has(path: &str) -> bool {
    let path = files::unescaped(path);
    ASSETS.with_borrow(|a| a.iter().any(|a| a.join(&path).is_file()))
}

/// `assets`: the folders with what the page loads by relative address.
pub fn install(assets: Vec<PathBuf>) {
    ASSETS.set(assets.clone());
    let w = dom::window();
    files::install(&w);
    let console = plain();
    for k in ["log", "info", "warn", "error", "debug"] {
        console.set(k, method(move |_, a| {
            if k != "debug" {
                eprintln!("{k}: {}", a.iter().map(JsValue::text).collect::<Vec<_>>().join(" "));
            }
            Ok(JsValue::Undefined)
        }));
    }
    w.set("console", console);
    let performance = plain();
    performance.set("now", method(|_, _| Ok(crate::time::since_start().into())));
    w.set("performance", performance);
    let location = plain();
    for (k, v) in [("href", "http://app/index.html"), ("search", ""), ("hash", ""), ("origin", "http://app"), ("pathname", "/index.html")] {
        location.set(k, v);
    }
    w.set("location", location);
    let navigator = plain();
    navigator.set("userAgent", "MyBRIR");
    navigator.set("hardwareConcurrency", std::thread::available_parallelism().map_or(4, |n| n.get()));
    w.set("navigator", navigator);
    let json = plain();
    json.set("parse", method(|_, a| crate::js::JSON::parse(&arg(a, 0).text())));
    json.set("stringify", method(|_, a| Ok(crate::object::to_json(&arg(a, 0)).map(|v| v.to_string()).into())));
    w.set("JSON", json);
    w.set("decodeURIComponent", method(|_, a| Ok(files::unescaped(&arg(a, 0).text()).into())));
    w.set("String", method(|_, a| Ok(arg(a, 0).text().into())));
    w.set("Event", method(|_, a| Ok(dom::event(&arg(a, 0).text(), arg(a, 1).get("bubbles").is_truthy()))));
    w.set("Option", method(|_, a| {
        let o = dom::document().call("createElement", &["option".into()])?;
        o.set("textContent", arg(a, 0));
        if a.len() > 1 {
            o.set("value", arg(a, 1));
        }
        if arg(a, 3).is_truthy() {
            o.set("selected", true);
        }
        Ok(o)
    }));
    w.set("ArrayBuffer", method(|_, a| Ok(JsValue::new(Kind::Buffer(std::rc::Rc::new(vec![0; arg(a, 0).number() as usize].into()))))));
    w.set("ResizeObserver", method(|_, a| {
        let (o, f) = (plain(), arg(a, 0));
        o.set("observe", method(move |t, a| {
            dom::watch_size(t, &f, &arg(a, 0));
            Ok(JsValue::Undefined)
        }));
        for k in ["disconnect", "unobserve"] {
            o.set(k, method(|t, _| {
                dom::unwatch_size(t);
                Ok(JsValue::Undefined)
            }));
        }
        Ok(o)
    }));
    let ms = |a: &[JsValue]| Duration::from_millis(arg(a, 1).number().max(0.0) as u64);
    w.set("setTimeout", method(move |_, a| {
        let f = arg(a, 0);
        Ok(promise::later(ms(a), move || {
            let _ = f.apply(&JsValue::Undefined, &[]);
        }).into())
    }));
    w.set("setInterval", method(move |_, a| {
        let f = arg(a, 0);
        Ok(promise::every(ms(a), move || {
            let _ = f.apply(&JsValue::Undefined, &[]);
        }).into())
    }));
    for k in ["clearTimeout", "clearInterval"] {
        w.set(k, method(|_, a| {
            promise::cancel(arg(a, 0).number() as i32);
            Ok(JsValue::Undefined)
        }));
    }
    // Players hold nothing yet.
    if let Ok(list) = dom::document().call("querySelectorAll", &["audio, video".into()]) {
        for a in crate::object::items(&list) {
            for (k, v) in [("paused", true), ("ended", false), ("loop", false), ("muted", false)] {
                a.set(k, v);
            }
            a.set("currentTime", 0);
            a.set("duration", f64::NAN);
            a.set("volume", 1);
            for k in ["pause", "load"] {
                a.set(k, method(|_, _| Ok(JsValue::Undefined)));
            }
        }
    }
    w.set("matchMedia", method(|_, a| Ok(media(&arg(a, 0).text()))));
    w.set("fetch", method(move |_, a| {
        let url = arg(a, 0).text();
        let web = (url.starts_with("https://") || url.starts_with("http://")) && !url.starts_with("http://app/");
        Ok(web.then(|| crate::net::fetch(&url)).flatten().unwrap_or_else(|| fetched(&assets, &url)))
    }));
}

/// The app's own files, and those that have a `blob:` address.
fn fetched(assets: &[PathBuf], url: &str) -> JsValue {
    let body = if url.starts_with("blob:") {
        dom::window().call(" blobs", &[url.into()]).ok().filter(JsValue::is_truthy)
    } else {
        let path = url.trim_start_matches("http://app/").trim_start_matches("./").split(['?', '#']).next().unwrap_or_default();
        let path = files::unescaped(path);
        let inside = !path.contains("://") && !path.split('/').any(|p| p == "..");
        assets.iter().filter(|_| inside).find_map(|a| std::fs::read(a.join(&path)).ok()).map(|b| files::file("", "", b))
    };
    let r = plain();
    r.set("ok", body.is_some());
    r.set("status", if body.is_some() { 200 } else { 404 });
    r.set("url", url);
    let body = body.unwrap_or_else(|| files::file("", "", Vec::new()));
    for k in ["arrayBuffer", "text"] {
        let b = body.clone();
        r.set(k, method(move |_, _| b.call(k, &[])));
    }
    let b = body.clone();
    r.set("blob", method(move |_, _| Ok(promise::resolved(b.clone()))));
    r.set("json", method(move |_, _| {
        let text = body.host_ref::<files::File>().map(|f| f.bytes().to_vec()).unwrap_or_default();
        Ok(match serde_json::from_slice(&text) {
            Ok(v) => promise::resolved(crate::object::from_json(&v)),
            Err(e) => crate::js::Promise::reject(&error(&e.to_string())).into(),
        })
    }));
    promise::resolved(r)
}

thread_local!(static MEDIA: std::cell::RefCell<Vec<(String, JsValue)>> = const { std::cell::RefCell::new(Vec::new()) });

/// The few questions the page asks about its surroundings.
thread_local!(static STILL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// macOS's "Reduce motion": tells those who asked for it, and the styles by `data-still`.
pub fn set_still(still: bool) {
    if STILL.replace(still) != still {
        let root = dom::document().get("documentElement");
        let _ = if still { root.call("setAttribute", &["data-still".into(), "".into()]) } else { root.call("removeAttribute", &["data-still".into()]) };
        surroundings_changed();
    }
}

pub fn still() -> bool {
    STILL.get()
}

fn answer(query: &str) -> bool {
    dom::with(|d| {
        let v = d.viewport();
        let width = v.window_size.0 as f64 / v.scale_f64();
        let number = |k: &str| query.split_once(k).and_then(|(_, r)| crate::js::parse_float(r.trim_start_matches([':', ' '])).into()).filter(|x: &f64| !x.is_nan());
        if let Some(w) = number("max-width") {
            return width <= w;
        }
        if let Some(w) = number("min-width") {
            return width >= w;
        }
        match query {
            q if q.contains("prefers-color-scheme: dark") => matches!(v.color_scheme, blitz_traits::shell::ColorScheme::Dark),
            q if q.contains("prefers-color-scheme: light") => !matches!(v.color_scheme, blitz_traits::shell::ColorScheme::Dark),
            q if q.contains("hover: hover") => true,
            q if q.contains("prefers-reduced-motion: reduce") => STILL.get(),
            _ => false,
        }
    })
    .unwrap_or(false)
}

fn media(query: &str) -> JsValue {
    if let Some(m) = MEDIA.with_borrow(|l| l.iter().find(|(q, _)| q == query).map(|(_, m)| m.clone())) {
        return m;
    }
    let m = target();
    m.set("media", query);
    m.set("matches", answer(query));
    MEDIA.with_borrow_mut(|l| l.push((query.into(), m.clone())));
    m
}

/// The window has another size or theme: tells those who asked, and `resize`.
pub fn surroundings_changed() {
    let list = MEDIA.with_borrow(Clone::clone);
    for (query, m) in list {
        let now = answer(&query);
        if m.get("matches") != now {
            m.set("matches", now);
            let e = dom::event("change", false);
            e.set("matches", now);
            e.set("media", query.as_str());
            let _ = m.call("dispatchEvent", &[e]);
        }
    }
    dom::send(&dom::window(), &dom::event("resize", false));
}

/// A plain object that events can be sent to.
pub fn target() -> JsValue {
    let o = plain();
    let list = JsValue::array(Vec::new());
    let l = list.clone();
    o.set("addEventListener", method(move |_, a| {
        l.call("push", &[JsValue::array(vec![arg(a, 0), arg(a, 1), arg(a, 2).get("once")])])
    }));
    let l = list.clone();
    o.set("removeEventListener", method(move |_, a| {
        let stay: Vec<JsValue> = crate::object::items(&l).into_iter().filter(|x| !(x.get("0") == arg(a, 0) && x.get("1") == arg(a, 1))).collect();
        l.set("length", 0);
        l.call("push", &stay)
    }));
    o.set("dispatchEvent", method(move |t, a| {
        let e = arg(a, 0);
        let kind = e.get("type");
        e.set("target", t);
        let on = t.get(&format!("on{}", kind.text()));
        if on.is_function() {
            on.apply(t, std::slice::from_ref(&e))?;
        }
        for x in crate::object::items(&list).into_iter().filter(|x| x.get("0") == kind) {
            if x.get("2").is_truthy() {
                t.call("removeEventListener", &[x.get("0"), x.get("1")])?;
            }
            if let Err(e) = x.get("1").apply(t, std::slice::from_ref(&e)) {
                eprintln!("{}: {}", kind.text(), e.text());
            }
        }
        Ok(true.into())
    }));
    o
}

/// Two connected message ports.
pub fn ports() -> (JsValue, JsValue) {
    let (a, b) = (target(), target());
    for (from, to) in [(&a, &b), (&b, &a)] {
        let to = to.clone();
        from.set("postMessage", method(move |_, m| {
            let (to, data) = (to.clone(), arg(m, 0));
            promise::later(Duration::ZERO, move || {
                let e = dom::event("message", false);
                e.set("data", data);
                let _ = to.call("dispatchEvent", &[e]);
            });
            Ok(JsValue::Undefined)
        }));
        for k in ["start", "close"] {
            from.set(k, method(|_, _| Ok(JsValue::Undefined)));
        }
    }
    (a, b)
}
