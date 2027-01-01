//! What the item in macOS's menu bar shows and changes. Nothing here runs by itself: the menu asks when it
//! opens, and what is changed there goes the way it goes when it is changed on the page.

use mac_core::scope::Analyser;

use super::{engine, pipeline, settings, sound, undo};
use crate::{args, js::*, obj};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Volume,
    Headroom,
    Balance,
    Wet,
    Dry,
}
use Control::*;

pub struct Row {
    pub control: Control,
    pub label: &'static str,
    pub value: f64,
    /// Least, most, and what an arrow key changes.
    pub range: [f64; 3],
    /// The value as it is read.
    pub text: String,
    /// The effect is on, and so are its section and its part.
    pub on: bool,
}

pub struct Marks {
    pub status: String,
    pub live: bool,
    pub dsp: bool,
    pub limiter: bool,
    pub muted: bool,
}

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

/// The volume is that of what plays: the tracks' and Spatial's, or else live input's.
fn players() -> bool {
    engine::file_playing() || engine::spatial_playing()
}

/// The first effect of this name.
fn stage(name: &str) -> Option<(usize, J)> {
    state().at("preset.pipeline").iter().enumerate().find(|(_, s)| s.str("name") == name)
}

fn stored(control: Control) -> Option<(usize, J, &'static str, f64)> {
    let (name, key, default) = match control {
        Balance => ("Stereo Balance", "bl", 0.0),
        Wet => ("IR Reverb", "dw", -15.0),
        Dry => ("IR Reverb", "dl", 0.0),
        _ => return None,
    };
    stage(name).map(|(i, s)| (i, s, key, default))
}

fn row(control: Control) -> Option<Row> {
    let muted = marks().muted;
    let (label, value, range, on) = match control {
        Volume => ("Volume", if players() { engine().f64_or("outputGainDb", 0.0) } else { win().at("liveRoutingState").f64_or("outputGainDb", 0.0) }, [-60.0, 12.0, 1.0], true),
        Headroom => ("Headroom", settings::output().headroom_db, [0.0, 24.0, 0.5], true),
        _ => {
            let (_, s, key, default) = stored(control)?;
            let v = s.get("parameters").dynamic(key).0.as_f64().filter(|v| v.is_finite()).unwrap_or(default);
            let on = super::calc::stage_enabled(&s, &state().get("preset"));
            match control {
                Balance => ("Balance", 100.0 * v, [-100.0, 100.0, 5.0], on),
                Wet => ("Reverb wet", v, [-60.0, 12.0, 1.0], on),
                _ => ("Reverb dry", v, [-60.0, 12.0, 1.0], on),
            }
        }
    };
    let dry_off = control == Dry && stored(Dry).is_some_and(|(_, s, ..)| s.at("parameters.de").0 == false);
    let text = match control {
        Volume if muted => "Muted".into(),
        Balance if value.round() == 0.0 => "Center".into(),
        Balance => format!("{} {:.0} %", if value < 0.0 { "L" } else { "R" }, value.abs()),
        Headroom => format!("{} dB", fix(value, 1)),
        Dry if dry_off => "Off".into(),
        _ => format!("{} dB", signed(value, 1)),
    };
    Some(Row { control, label, value, range, text, on })
}

/// Those that there is something for: the room's and the balance only if the preset has the effect.
pub fn rows() -> Vec<Row> {
    [Volume, Headroom, Balance, Wet, Dry].into_iter().filter_map(row).collect()
}

/// As if the page's own control was moved.
fn by_hand(name: &str, value: f64, event: &str) {
    let el = id(name);
    el.set("value", num_text(value));
    if let Ok(e) = win().get("Event").construct(args![event, obj! { "bubbles" => true }]) {
        el.call("dispatchEvent", args![e]);
    }
}

/// A new value, and how it is read then.
pub fn set(control: Control, value: f64) -> String {
    let tenth = (value * 10.0).round() / 10.0;
    match control {
        Volume => by_hand(if players() { "audioOutputVolSlider" } else { "liveOutVolSlider" }, (value * 2.0).round() / 2.0, "input"),
        Headroom => by_hand("settingsHeadroom", (value * 2.0).round() / 2.0, "change"),
        _ => {
            let Some((i, s, key, _)) = stored(control) else { return String::new() };
            if control == Dry && s.at("parameters.de").0 == false {
                pipeline::set_value(i, "de", true.into());
            }
            pipeline::set_value(i, key, (if control == Balance { value.round() / 100.0 } else { tenth }).into());
            // The list, if it is open.
            pipeline::render();
        }
    }
    row(control).map_or(String::new(), |r| r.text)
}

thread_local!(static HELD: std::cell::Cell<Option<undo::Paused>> = const { std::cell::Cell::new(None) });

/// From here to `ends` all changes are one step to undo.
pub fn begins() {
    undo::step_now();
    HELD.set(Some(undo::Paused::new()));
}

pub fn ends() {
    HELD.set(None);
    undo::step_now();
}

pub fn marks() -> Marks {
    let (l, e) = (win().get("liveRoutingState"), engine());
    Marks {
        status: id("liveRoutingStatusText").str("textContent").trim().into(),
        live: l.bool("wantActive"),
        dsp: e.bool("dspActive"),
        limiter: e.bool("limiterEnabled"),
        muted: if players() { e.bool("muted") } else { l.bool("muted") },
    }
}

fn click(name: &str) {
    id(name).call("click", &[]);
}

pub fn toggle_live() {
    click("liveInputToggleBtn");
}
pub fn toggle_dsp() {
    click("audioDspToggleBtn");
}
pub fn toggle_limiter() {
    click("audioLimiterBtn");
}
pub fn toggle_mute() {
    click(if players() { "audioMuteBtn" } else { "liveMuteBtn" });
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

pub fn set_effect(i: usize, on: bool) {
    undo::step_now();
    pipeline::toggle(i, on);
    undo::step_now();
}

pub fn all_effects(on: bool) {
    undo::step_now();
    click(if on { "enableAllDspBtn" } else { "bypassAllDspBtn" });
    undo::step_now();
}

/// The loaded room's name.
pub fn room() -> Option<String> {
    let s = state();
    s.bool("brirLoaded").then(|| s.str("brirFileName"))
}

pub fn unload_room() {
    undo::step_now();
    click("unloadBrirBtn");
    undo::step_now();
}

/// The file field of the page: the window asks which file.
pub fn ask_for_room() {
    click("brirFileInput");
}

/// The Room drawer of the Graph page.
pub fn show_rooms() {
    click("uiTabBtn-analyze");
    let button = doc().find("[data-drawer=\"room\"]");
    if button.call("getAttribute", args!["aria-expanded"]).text() != "true" {
        button.call("click", &[]);
    }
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
