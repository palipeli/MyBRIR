//! The Capture page: which apps are captured, where their sound goes, how long that takes and what it costs. `live.rs` switches the
//! capture on and off; above is the recorder (`recorder.rs`, `wave.rs`). What there is to choose from is asked of macOS only while the
//! page is seen (`Event::Look`).

use std::{cell::{Cell, RefCell}, sync::Arc};

use mac_core::follow::{Around, Apps, Capture, Event, Permission, Report, Status};

use super::{engine::READINGS, heap, live, quick, recorder, sound, undo, wave};
use crate::{args, html, js::*, layout::tab_is, obj};

thread_local! {
    static AROUND: RefCell<Option<Arc<Around>>> = const { RefCell::new(None) };
    /// The service was told that somebody looks.
    static LOOKS: Cell<bool> = const { Cell::new(false) };
    /// What the lists show, so that only what is new is made.
    static APPS: RefCell<String> = const { RefCell::new(String::new()) };
    static OUTPUTS: RefCell<String> = const { RefCell::new(String::new()) };
    static TIMER: RefCell<Option<gloo_timers::callback::Interval>> = const { RefCell::new(None) };
}

/// What the user has chosen: kept with the other settings of the capture.
struct Choice {
    which: String,
    /// IDs and names: an app that is not open still has one.
    apps: Vec<(String, String)>,
    listens: bool,
    /// UID and name.
    output: Option<(String, String)>,
}

fn pair(j: &J) -> Option<(String, String)> {
    Some((j.str("id"), j.str("name"))).filter(|p| !p.0.is_empty())
}

fn choice() -> Choice {
    let p = live::prefs();
    Choice {
        which: Some(p.str("captureWhich")).filter(|w| w == "only" || w == "except").unwrap_or("all".into()),
        apps: p.get("captureApps").iter().filter_map(|a| pair(&a)).collect(),
        listens: p.bool("captureListens"),
        output: pair(&p.get("captureOutput")),
    }
}

/// For the service.
pub fn wish() -> Capture {
    let c = choice();
    let ids = || c.apps.iter().map(|a| a.0.clone()).collect();
    let apps = match c.which.as_str() {
        "only" => Apps::Only(ids()),
        "except" => Apps::Except(ids()),
        _ => Apps::All,
    };
    Capture { apps, listen: c.listens, output: c.output }
}

pub fn listens() -> bool {
    live::prefs().bool("captureListens")
}

/// "Music, Safari and 2 more"
fn together(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [a] => a.to_string(),
        [a, b] => format!("{a} and {b}"),
        [a, b, more @ ..] => format!("{a}, {b} and {} more", more.len()),
    }
}

fn in_words(which: &str, names: &[&str]) -> String {
    match (which, names) {
        ("only", []) => "no app yet".into(),
        ("only", n) => together(n),
        ("except", [_, ..]) => format!("all apps but {}", together(names)),
        _ => "all apps".into(),
    }
}

/// What is captured, for the line beside the title.
pub fn named() -> String {
    let c = choice();
    in_words(&c.which, &c.apps.iter().map(|a| &*a.1).collect::<Vec<_>>())
}

/// Another wish: keep it, and capture by it.
fn wishes(patch: &J) {
    live::save_prefs(patch);
    sound::send(Event::Capture(Box::new(wish())));
    wave::begins();
    show_choice_at(true);
}

fn press(host: &str, key: &str, value: &str, slides: bool) {
    for b in id(host).all(&format!("[data-{key}]")) {
        let on = b.get("dataset").str(key) == value;
        b.call("setAttribute", args!["aria-pressed", if on { "true" } else { "false" }]);
        if on {
            super::controls::segmented_thumb_at(host, &b, "purple", slides);
        }
    }
}

fn show_choice_at(slides: bool) {
    let c = choice();
    press("capWhich", "which", &c.which, slides);
    press("capHeard", "heard", if c.listens { "listen" } else { "through" }, slides);
    text_of("capAppsNote", match (c.which.as_str(), c.apps.is_empty()) {
        ("only", true) => "Choose an app: nothing is captured yet.",
        ("only", false) => "All other apps are heard as ever.",
        ("except", true) => "Choose what is to be heard as ever: calls, for example.",
        ("except", false) => "These are heard as ever.",
        _ => "Everything that plays, also apps that start later.",
    });
    // Nothing of ours is heard then.
    for name in ["liveOutVolSlider", "liveMuteBtn"] {
        id(name).set("disabled", c.listens);
    }
    id("liveOutVolSlider").call("closest", args![".cap-slide"]).get("dataset").set("off", if c.listens { "true" } else { "false" });
    show_apps(&c);
    show_outputs(&c);
    show_delay();
}

/// The apps that use sound, and those that were chosen before: each in its place, whether it plays or not.
fn show_apps(c: &Choice) {
    let host = id("capApps");
    host.get("dataset").set("which", c.which.as_str());
    let Some(around) = AROUND.with_borrow(Clone::clone) else { return };
    let mut all: Vec<(&str, &str, &str)> = around.apps.iter().map(|a| (&*a.id, &*a.name, if a.plays { "plays" } else { "open" })).collect();
    all.extend(c.apps.iter().filter(|a| !around.apps.iter().any(|x| x.id == a.0)).map(|a| (&*a.0, &*a.1, "away")));
    all.sort_by_key(|a| a.1.to_lowercase());
    let names: String = all.iter().flat_map(|a| [a.0, "\n"]).collect();
    if APPS.with_borrow(|old| *old != names) {
        host.set("innerHTML", if all.is_empty() {
            r#"<p class="cap-note">No app has used sound yet. They appear here as soon as they do.</p>"#.into()
        } else {
            all.iter().map(|(id, name, _)| format!(r#"<label class="cap-app" data-app="{0}"><img src="icon:{0}" alt=""><span>{1}</span><small></small><input type="checkbox" class="w-3.5 h-3.5 rounded accent-purple-400"></label>"#, html::escape(id), html::escape(name))).collect::<String>()
        });
        APPS.set(names);
    }
    for (row, (id, _, is)) in host.all("[data-app]").iter().zip(&all) {
        let data = row.get("dataset");
        if data.str("is") != *is {
            data.set("is", *is);
            row.find("small").set("textContent", match *is { "plays" => "Playing", "away" => "Not open", _ => "" });
        }
        row.find("input").set("checked", c.apps.iter().any(|a| a.0 == *id));
    }
}

fn show_outputs(c: &Choice) {
    let Some(around) = AROUND.with_borrow(Clone::clone) else { return };
    let standard = around.outputs.iter().find(|o| Some(&o.uid) == around.standard.as_ref());
    let now = c.output.as_ref().map_or("", |o| &o.0);
    let mut options = html::option("", &html::escape(&standard.map_or("The output chosen in macOS".into(), |o| format!("As in macOS: {}", o.name))), now);
    options.extend(around.outputs.iter().map(|o| html::option(&html::escape(&o.uid), &html::escape(&o.name), now)));
    if let Some((uid, name)) = c.output.as_ref().filter(|c| !around.outputs.iter().any(|o| o.uid == c.0)) {
        options += &html::option(&html::escape(uid), &html::escape(&format!("{name} (not connected)")), now);
    }
    if OUTPUTS.with_borrow(|old| *old != options) {
        let select = id("liveOutputSelect");
        select.set("innerHTML", options.as_str());
        select.set("value", now);
        OUTPUTS.set(options);
    }
}

fn show_permission() {
    let Some(around) = AROUND.with_borrow(Clone::clone) else { return };
    text_of("capAllowed", match around.permission {
        Permission::Granted => "Given",
        Permission::Denied => "Refused",
        Permission::Asked => "Waiting for your answer",
        Permission::Unknown => "Asked for at the first start",
    });
    id("capAllowBtn").set("hidden", around.permission == Permission::Granted);
}

/// Milliseconds that the limiter looks ahead (from `mac_core::sound::LIMITER_MS`).
const LIMITER_MS: f64 = mac_core::sound::LIMITER_MS;

/// The way from an app to the ear, as Core Audio tells it, and our own part of it.
fn show_delay() {
    let facts = live::report().and_then(|r| r.facts);
    let parts = facts.filter(|_| !listens()).map(|f| [f64::from(f.delay[0]), if engine().bool("limiterEnabled") { LIMITER_MS } else { 0.0 }, f64::from(f.delay[1])]);
    for (i, (name, bar)) in ["capDelayIn", "capDelayOwn", "capDelayOut"].iter().zip(id("capDelayBar").all("i")).enumerate() {
        text_of(name, &parts.map_or("-".into(), |p| format!("{} ms", fix(p[i], 0))));
        // 120 ms are the whole of it.
        bar.get("style").set("width", parts.map_or("0%".into(), |p| format!("{}%", fix((p[i] / 1.2).min(40.0), 1))));
    }
    text_of("liveLatencyReadout", &match parts {
        Some(p) => format!("{} ms from the app to your ear", fix(p.iter().sum(), 0)),
        None if listens() => "None: you hear the apps themselves".into(),
        None => "Known while something plays".into(),
    });
}

/// The delay may have changed.
pub fn show_latency() {
    show_delay();
}

/// What the service says.
pub fn reported(r: &Report) {
    let old = AROUND.replace(r.around.clone());
    if let Some(now) = r.around.as_ref().filter(|a| old.as_ref() != Some(a)) {
        let c = choice();
        show_apps(&c);
        show_outputs(&c);
        show_permission();
        // A device by another name than the one that was kept.
        if let Some((uid, name)) = &c.output {
            if let Some(o) = now.outputs.iter().find(|o| o.uid == *uid && o.name != *name) {
                live::save_prefs(&obj! { "captureOutput" => obj! { "id" => o.uid.as_str(), "name" => o.name.as_str() } });
            }
        }
    }
    show_delay();
    hint();
    refresh();
}

/// In the place of the waveform, while there is none.
fn hint() {
    let waits = wave::empty();
    let text = match (value_of("recSourceSelect") == "spatial", live::wanted(), live::report().map(|r| r.status)) {
        (true, ..) => "Play something on the Spatial page to see it here",
        (_, false, _) => "Start the capture to see what other apps play",
        (_, _, Some(Status::Denied)) => "macOS has to allow it first: Behaviour, below",
        _ => "Waiting for something to play",
    };
    text_of("recHint", text);
    id("recHint").set("hidden", !waits);
}

// --- Every other second ---

fn kilohertz(rate: f64) -> String {
    let tenths = (rate / 100.0).round() as u32;
    if tenths % 10 == 0 { format!("{} kHz", tenths / 10) } else { format!("{}.{} kHz", tenths / 10, tenths % 10) }
}

/// The figures of the last card.
pub fn refresh() {
    if !tab_is("live") || quick::hidden() {
        return;
    }
    recorder::refresh();
    let (facts, scope) = (live::report().and_then(|r| r.facts), &sound::scopes()[0]);
    let (work, gaps) = scope.work();
    let rate = f64::from(scope.rate());
    let of = |x: Option<String>| x.unwrap_or("-".into());
    let playing = facts.filter(|_| rate > 0.0);
    text_of("capWork", &of(playing.filter(|_| work > 0.0).map(|_| format!("{} %", fix(100.0 * f64::from(work), 1)))));
    id("capWorkBar").find("i").get("style").set("width", format!("{}%", fix(if playing.is_some() { 100.0 * f64::from(work).min(1.0) } else { 0.0 }, 1)));
    text_of("capGaps", &if gaps == 0 { "None".into() } else { gaps.to_string() });
    text_of("liveDetailCtx", &of(playing.map(|f| format!("{} · {} frames", kilohertz(rate), f.block))));
    let chain = state().at("preset.pipeline").len();
    text_of("liveDetailGraph", &match playing {
        _ if !engine().bool("dspActive") => "Off: DSP is bypassed".into(),
        Some(f) => format!("{} in the chain", f.effects),
        None => format!("{chain} in the preset"),
    });
    let room = state().bool("brirLoaded").then(|| state().str("brirFileName"));
    text_of("liveDetailEngine", &match (room, playing.filter(|f| f.room > 0)) {
        (Some(name), Some(f)) => format!("{} s · {name}", fix(f.room as f64 / rate, 2)),
        (Some(name), None) => name,
        _ => "None".into(),
    });
    text_of("liveDetailHeap", &format!("{:.0} MB", heap::footprint()));
    let battery = win().get("liveRoutingState").get("battery");
    text_of("liveDetailBattery", if !battery.truthy() { "-" } else if battery.bool("charging") { "Mains" } else { "Battery" });
    let fps = live::meter_fps();
    text_of("liveDetailFps", &if fps > READINGS { format!("Smooth · {READINGS} readings a second") } else { format!("{fps} a second") });
}

/// The figures change every other second: with each the whole page is laid out and drawn anew, 5 ms of work.
const EVERY: u32 = 2;

/// Once a second while the window is seen: nothing else here needs a clock.
pub fn sync_timer() {
    let want = !quick::hidden();
    TIMER.with_borrow_mut(|t| {
        if want != t.is_some() {
            *t = want.then(|| gloo_timers::callback::Interval::new(1000, || {
                webish::promise::only_shows();
                undo::poll_tick();
                live::look_at_power();
                thread_local!(static TURN: Cell<u32> = const { Cell::new(0) });
                if TURN.replace((TURN.get() + 1) % EVERY) == 0 {
                    refresh();
                }
                super::engine::follow();
            }));
        }
    });
}

/// Whether the page is seen.
pub fn looks() -> bool {
    LOOKS.get()
}

/// The page is seen now, or no longer.
pub fn seen() {
    let looks = tab_is("live") && !quick::hidden();
    if LOOKS.replace(looks) == looks {
        return;
    }
    if looks {
        // It tells what there is to choose from. No device is opened for it, and nothing asked of the user.
        sound::begin();
        show_choice_at(false);
        hint();
        refresh();
        recorder::seen();
    } else {
        wave::rest();
    }
    sound::send(Event::Look(looks));
}

/// After a layout: whether the page shows something else by it.
pub fn laid_out() -> bool {
    thread_local!(static WIDE: Cell<f64> = const { Cell::new(0.0) });
    wave::follow();
    let now = if LOOKS.get() { id("recWave").f64("offsetWidth") } else { 0.0 };
    if WIDE.replace(now) == now || now == 0.0 {
        return false;
    }
    let c = choice();
    press("capWhich", "which", &c.which, false);
    press("capHeard", "heard", if c.listens { "listen" } else { "through" }, false);
    true
}

/// Other saved settings.
pub fn read_again() {
    sound::send(Event::Capture(Box::new(wish())));
    show_choice_at(false);
    refresh();
}

/// macOS's own place for it.
pub fn open_permission() {
    win().call("openLink", args!["mac:permission"]);
}

fn apps_js(apps: &[(String, String)]) -> J {
    apps.iter().map(|(id, name)| obj! { "id" => id.as_str(), "name" => name.as_str() }).collect()
}

pub fn init() {
    id("capWhich").on("click", |e| {
        let which = e.get("target").call("closest", args!["[data-which]"]).get("dataset").str("which");
        let c = choice();
        if which.is_empty() || which == c.which {
            return;
        }
        let patch = obj! { "captureWhich" => which.as_str() };
        // What plays now goes on, and can be taken out.
        if which == "only" && c.apps.is_empty() {
            let playing: Vec<_> = AROUND.with_borrow(|a| a.iter().flat_map(|a| &a.apps).filter(|a| a.plays).map(|a| (a.id.clone(), a.name.clone())).collect());
            patch.set("captureApps", apps_js(&playing));
        }
        wishes(&patch);
    });
    id("capApps").on("change", |e| {
        let (row, on) = (e.get("target").call("closest", args!["[data-app]"]), e.get("target").bool("checked"));
        let (app, name) = (row.get("dataset").str("app"), row.find("span").str("textContent"));
        if app.is_empty() {
            return;
        }
        let mut apps = choice().apps;
        apps.retain(|a| a.0 != app);
        if on {
            apps.push((app, name));
        }
        wishes(&obj! { "captureApps" => apps_js(&apps) });
    });
    id("capHeard").on("click", |e| {
        let heard = e.get("target").call("closest", args!["[data-heard]"]).get("dataset").str("heard");
        if !heard.is_empty() && (heard == "listen") != listens() {
            wishes(&obj! { "captureListens" => heard == "listen" });
        }
    });
    id("liveOutputSelect").on("change", |_| {
        let uid = value_of("liveOutputSelect");
        let name = AROUND.with_borrow(|a| a.iter().flat_map(|a| &a.outputs).find(|o| o.uid == uid).map(|o| o.name.clone()));
        // One that is not connected is the one that was chosen already.
        if uid.is_empty() || name.is_some() {
            let output = name.map_or(NULL, |name| obj! { "id" => uid.as_str(), "name" => name.as_str() });
            wishes(&obj! { "captureOutput" => output });
        }
    });
    id("capAllowBtn").on("click", |_| open_permission());
    id("capMidiBtn").on("click", |_| {
        win().call("openLink", args!["mac:midi"]);
    });
    show_choice_at(false);
    hint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_is_captured() {
        for (which, names, says) in [
            ("all", &["Music"][..], "all apps"), ("only", &[], "no app yet"), ("only", &["Music"], "Music"), ("only", &["Music", "Safari"], "Music and Safari"),
            ("only", &["A", "B", "C", "D"], "A, B and 2 more"), ("except", &[], "all apps"), ("except", &["Zoom"], "all apps but Zoom"),
        ] {
            assert_eq!(in_words(which, names), says);
        }
        assert_eq!((kilohertz(44100.0), kilohertz(48000.0)), ("44.1 kHz".into(), "48 kHz".into()));
    }
}
