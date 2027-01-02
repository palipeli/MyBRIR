//! What the item in macOS's menu bar shows and changes: presets and the whole stack of effects (owner, 2027-01-01; everything else needs the
//! window anyway). Nothing here runs by itself: the menu asks when it opens, and what is changed there goes the way it goes when it is changed
//! on the page.

use mac_core::scope::Analyser;

use super::{capture, engine, live, pipeline, settings, sound, undo};
use crate::{args, js::*};

/// Limiter lookahead latency in milliseconds (matches `capture.rs` and `briq`).
const LIMITER_MS: f32 = mac_core::sound::LIMITER_MS as f32;

/// Live DSP and latency telemetry for the menu bar header.
#[derive(Clone, PartialEq, Debug)]
pub struct Telemetry {
    pub active: bool,
    pub listening_only: bool,
    pub cpu_pct: Option<f32>,
    pub latency_ms: Option<f32>,
    /// Full capture status text for the tooltip.
    pub detail: String,
}

/// What is captured, or why nothing is: the line beside the Capture page's title.
pub fn status() -> String {
    id("liveRoutingStatusText").str("textContent").trim().into()
}

/// Compact live telemetry for the menu bar popover header.
pub fn telemetry() -> Telemetry {
    let scope = &sound::scopes()[0];
    let (work, _) = scope.work();
    let rate = scope.rate();
    let facts = live::report().and_then(|r| r.facts);
    let listening_only = capture::listens();
    let active = rate > 0 || facts.is_some();
    let cpu_pct = (rate > 0 && work > 0.0).then_some(100.0 * work);
    let limiter = if engine().bool("limiterEnabled") { LIMITER_MS } else { 0.0 };
    let latency_ms = (!listening_only).then_some(facts).flatten().map(|f| f.delay[0] + limiter + f.delay[1]);
    Telemetry { active, listening_only, cpu_pct, latency_ms, detail: status() }
}

/// One line of the stack.
#[derive(Clone, PartialEq, Debug)]
pub struct Effect {
    pub index: usize,
    pub name: String,
    pub on: bool,
    pub section: bool,
    /// It belongs to the section above it.
    pub inside: bool,
    /// Its section is on, too.
    pub counts: bool,
}

pub struct Preset {
    pub id: String,
    pub name: String,
    pub now: bool,
}

fn click(name: &str) {
    id(name).call("click", &[]);
}

/// The library, the newest first, as the page lists it.
pub fn presets() -> Vec<Preset> {
    let library = win().get("presetLibraryState");
    let (last, now) = (library.str("lastLoadedId"), state().str("presetFileName"));
    let mut list: Vec<(f64, Preset)> = library.get("entries").iter().map(|e| {
        let (id, name) = (e.str("id"), e.str("name"));
        (e.f64("createdAt"), Preset { now: !now.is_empty() && name == now, id, name })
    }).collect();
    list.sort_by(|a, b| b.0.total_cmp(&a.0));
    // Of several with the same name the one that was loaded.
    if list.iter().any(|(_, p)| p.now && p.id == last) {
        list.iter_mut().for_each(|(_, p)| p.now &= p.id == last);
    }
    list.into_iter().map(|(_, p)| p).collect()
}

/// The loaded preset's name; empty: none.
pub fn preset() -> String {
    let name = state().str("presetFileName");
    name.strip_suffix(".effetune_preset").unwrap_or(&name).into()
}

/// The page's own button for the preset that comes with the app.
const OWN_PRESET: &str = "libFactoryBtn";

pub fn own_preset() -> String {
    id(OWN_PRESET).str("textContent").trim().into()
}

/// One of the library, or with no id the app's own.
pub fn load_preset(which: &str) {
    undo::step_now();
    if which.is_empty() {
        click(OWN_PRESET);
    } else {
        win().call("libraryLoad", args![which]);
    }
}

pub fn effects() -> Vec<Effect> {
    let (mut inside, mut section_on, mut count) = (false, true, 0);
    state().at("preset.pipeline").iter().enumerate().map(|(index, s)| {
        let kind = s.str("name");
        if kind == "Section" {
            count += 1;
            (inside, section_on) = (true, s.get("enabled").0 != false);
            let name = s.at("parameters.cm").or(format!("Section {count}").into()).text();
            return Effect { index, name, on: section_on, section: true, inside: false, counts: true };
        }
        let side = match s.str("channel").as_str() { "L" => ", left", "R" => ", right", _ => "" };
        Effect { index, name: pipeline::title_of(&kind) + side, on: s.bool("enabled"), section: false, inside, counts: section_on }
    }).collect()
}

/// The menu is about to be used: what was changed on the page until now is a step of its own.
pub fn opens() {
    undo::step_now();
}

/// Switches one effect, or all: in what is heard, and nothing else yet. Without the moment in which the page gathers the changes of a drag.
pub fn switch(which: Option<usize>, on: bool) {
    pipeline::set_on(which, on);
    engine::apply();
}

/// What the page shows of it, and the step to undo. This takes longer than what is heard.
pub fn switched(which: Option<usize>) {
    pipeline::show_switched(which, true);
    undo::step_now();
}

pub fn show_settings() {
    if id("settingsBtn").call("getAttribute", args!["aria-expanded"]).text() != "true" {
        click("settingsBtn");
    }
}

/// Something is to be heard, and the output's rate.
pub fn playing() -> Option<f64> {
    engine::playing().then(|| engine::ctx().map_or(48000.0, |c| c.f64_or("sampleRate", 48000.0)))
}

/// The look's colour.
pub fn accent() -> [u8; 3] {
    let own = doc().get("documentElement").get("style").call("getPropertyValue", args!["--accent-pink"]).text();
    settings::rgb(&settings::hex(&own).unwrap_or(settings::ACCENT.into()))
}

/// The spectrum of all that plays; `listen` has to be on for it.
pub fn analyser(size: usize) -> Analyser {
    Analyser::new(sound::scopes().to_vec(), size)
}
