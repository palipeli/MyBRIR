//! The preset's stages as a list (all but the PEQ's own workbench), and edits of
//! their parameters.

use std::{cell::Cell, fmt::Write};

use app_core::parsers;
use js_sys::Set;
use serde_json::json;
use wasm_bindgen::JsCast;

use super::{brir, calc, files, toast, undo};
use crate::{args, js::*, obj};

/// Give the stage a full set of band parameters, in place.
pub fn normalize_peq(stage: &J) {
    let mut v = stage.value();
    parsers::normalize_peq_stage(&mut v);
    let full = from_value(&v);
    let p = stage.get("parameters");
    if p.truthy() {
        p.assign(&full.get("parameters"));
    } else {
        stage.set("parameters", full.get("parameters"));
    }
    if !stage.bool("_origParams") {
        stage.set("_origParams", full.get("_origParams"));
    }
}

pub fn new_peq() -> J {
    let stage = from_value(&json!({ "name": "15Band PEQ", "enabled": true, "parameters": { "mg": 0 } }));
    normalize_peq(&stage);
    stage
}

pub fn is_peq(stage: &J) -> bool {
    matches!(stage.str("name").as_str(), "15Band PEQ" | "PEQ")
}

pub fn stage_at(i: usize) -> Option<J> {
    state().at("preset.pipeline").idx(i).opt()
}

/// The preset's pipeline; makes a preset if there is none.
pub fn ensure() -> J {
    let s = state();
    if !s.bool("preset") {
        s.set("preset", from_value(&json!({ "name": "Custom preset", "pipeline": [] })));
        s.set("presetFileName", "Custom preset");
    }
    let preset = s.get("preset");
    if !js_sys::Array::is_array(&preset.get("pipeline").0) {
        preset.set("pipeline", js_sys::Array::new());
    }
    preset.get("pipeline")
}

/// Run `f` without the page jumping when the workbench changes its height.
pub fn keep_scroll(f: impl FnOnce()) {
    crate::peq_handlers::keep_scroll(f);
}

pub fn render_workbench() {
    win().call("renderPeqWorkbench", &[]);
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn number(p: &J, key: &str, default: f64) -> f64 {
    let v = p.get(key).number();
    if v == 0.0 || v.is_nan() { default } else { v }
}

/// How a parameter is shown and changed.
enum Kind {
    /// Least, most, step, and what is shown for 1 of the stored value.
    Number(f64, f64, f64, f64),
    Check,
    /// Stored value and name.
    Pick(&'static [(&'static str, &'static str)]),
}
use Kind::{Check, Number, Pick};

struct Param {
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    kind: Kind,
    /// Of what is not in the preset. A check: 0 or 1; a choice: which.
    default: f64,
}

const fn p(key: &'static str, label: &'static str, unit: &'static str, kind: Kind, default: f64) -> Param {
    Param { key, label, unit, kind, default }
}

struct Effect {
    /// As presets have it.
    name: &'static str,
    title: &'static str,
    what: &'static str,
    /// It can be for one side only.
    sided: bool,
    /// The first is shown in the row, the rest when it is opened.
    params: &'static [Param],
}

/// All that the engine plays, but for the section, which only groups. The rules are those of `mac_core::chain`.
const EFFECTS: &[Effect] = &[
    Effect { name: "15Band PEQ", title: "Parametric EQ", what: "Fifteen filters; edited below the graph", sided: true, params: &[] },
    Effect { name: "IR Reverb", title: "IR Reverb", what: "The room: your BRIR", sided: false, params: &[
        p("dw", "Wet", "dB", Number(-96.0, 12.0, 0.5, 1.0), -15.0),
        p("de", "Dry signal on", "", Check, 1.0),
        p("dl", "Dry", "dB", Number(-96.0, 12.0, 0.5, 1.0), 0.0),
        p("pd", "Pre-delay", "ms", Number(0.0, 500.0, 0.1, 1.0), 0.0),
        p("co", "Cut the start", "ms", Number(-20.0, 50.0, 0.1, 1.0), 0.0),
        p("dt", "Decay", "%", Number(10.0, 400.0, 1.0, 1.0), 100.0),
        p("tr", "Length", "%", Number(1.0, 100.0, 1.0, 1.0), 100.0),
        p("dc", "Remove DC", "", Check, 0.0),
        p("cm", "Channels", "", Pick(&[("auto", "Automatic"), ("mono", "Mono"), ("independent", "Left and right apart"), ("trueStereo", "True stereo")]), 0.0),
    ] },
    Effect { name: "Volume", title: "Volume", what: "Louder or quieter", sided: true, params: &[p("vl", "Level", "dB", Number(-60.0, 24.0, 0.1, 1.0), 0.0)] },
    Effect { name: "Tilt EQ", title: "Tilt EQ", what: "Tips the whole response around one frequency", sided: true, params: &[
        p("sl", "Slope", "dB/oct", Number(-12.0, 12.0, 0.1, 1.0), 0.0),
        p("f0", "Pivot", "Hz", Number(20.0, 20000.0, 10.0, 1.0), 1000.0),
    ] },
    Effect { name: "Crossfeed Filter", title: "Crossfeed", what: "A little of each side to the other ear", sided: false, params: &[
        p("lv", "Level", "dB", Number(-24.0, 0.0, 0.2, 1.0), -7.8),
        p("lf", "Cutoff", "Hz", Number(100.0, 4000.0, 10.0, 1.0), 634.0),
        p("dl", "Delay", "ms", Number(0.0, 1.0, 0.01, 1.0), 0.3),
    ] },
    Effect { name: "Stereo Blend", title: "Stereo width", what: "0 % is mono, 200 % is twice as wide", sided: false, params: &[p("stereo", "Width", "%", Number(0.0, 200.0, 1.0, 100.0), 1.0)] },
    Effect { name: "Stereo Balance", title: "Balance", what: "Between left and right", sided: false, params: &[p("bl", "To the right", "%", Number(-100.0, 100.0, 1.0, 100.0), 0.0)] },
    Effect { name: "MS Matrix", title: "Mid/side", what: "Turns left and right into mid and side, or back", sided: false, params: &[
        p("md", "Way", "", Pick(&[("0", "To mid/side"), ("1", "Back to left/right")]), 0.0),
        p("mg", "Mid", "dB", Number(-18.0, 18.0, 0.1, 1.0), 0.0),
        p("sg", "Side", "dB", Number(-18.0, 18.0, 0.1, 1.0), 0.0),
        p("sw", "Swap sides", "", Check, 0.0),
    ] },
    Effect { name: "Time Alignment", title: "Delay", what: "A side that comes later", sided: true, params: &[p("dl", "Delay", "ms", Number(0.0, 500.0, 0.01, 1.0), 0.0)] },
    Effect { name: "Polarity Inversion", title: "Polarity", what: "Turns the wave over", sided: true, params: &[] },
    Effect { name: "Mute", title: "Mute", what: "Silence, for one side or both", sided: true, params: &[] },
];

/// As the list names it.
pub(super) fn title_of(name: &str) -> String {
    effect(name).map_or(name, |e| e.title).into()
}

fn effect(name: &str) -> Option<&'static Effect> {
    EFFECTS.iter().find(|e| e.name == name || (name == "PEQ" && e.name == "15Band PEQ"))
}

/// As many decimals as the step has.
fn shown(v: f64, step: f64) -> String {
    fix(v, if step >= 1.0 { 0 } else if step >= 0.1 { 1 } else { 2 })
}

fn param(i: usize, p: &Param, values: &J) -> String {
    let v = values.dynamic(p.key);
    let (key, label) = (p.key, p.label);
    let field = match p.kind {
        Number(min, max, step, scale) => {
            let v = v.0.as_f64().unwrap_or(p.default) * scale;
            format!(r#"<input type="number" min="{min}" max="{max}" step="{step}" value="{}" data-act="param" data-i="{i}" data-key="{key}" data-scale="{scale}" class="lg-input fx-num" title="{label}" /><i>{}</i>"#, shown(v, step), p.unit)
        }
        Check => {
            let on = if v.0.is_undefined() || v.0.is_null() { p.default != 0.0 } else { v.truthy() };
            format!(r#"<input type="checkbox" {} data-act="flag" data-i="{i}" data-key="{key}" class="w-3.5 h-3.5 rounded accent-purple-400 cursor-pointer" /><i></i>"#, CHECKED[on as usize])
        }
        Pick(list) => {
            let now = list.iter().position(|(value, _)| *value == v.text()).unwrap_or(p.default as usize);
            let options: String = list.iter().enumerate().map(|(n, (value, name))| format!(r#"<option value="{value}" {}>{name}</option>"#, if n == now { "selected" } else { "" })).collect();
            format!(r#"<select data-act="pick" data-i="{i}" data-key="{key}" class="lg-input fx-pick" title="{label}">{options}</select><i></i>"#)
        }
    };
    format!(r#"<label class="fx-param"><span>{label}</span>{field}</label>"#)
}

const CHECKED: [&str; 2] = ["", "checked"];

fn unit(text: &str) -> String {
    format!(r#"<span class="text-slate-400">{text}</span>"#)
}

fn stage_check(i: usize, on: bool) -> String {
    format!(r#"<input type="checkbox" {} data-act="stage" data-i="{i}" class="w-3.5 h-3.5 rounded accent-purple-400 cursor-pointer" title="On or off" />"#, CHECKED[on as usize])
}

/// Move and remove, for an effect and for a section.
fn tools(i: usize) -> String {
    let b = |act: &str, sign: &str, title: &str| format!(r#"<button type="button" data-act="{act}" data-i="{i}" title="{title}">{sign}</button>"#);
    b("up", "↑", "Move up") + &b("down", "↓", "Move down") + &b("remove", "×", "Remove")
}

fn grip(i: usize) -> String {
    format!(r#"<span class="fx-grip" data-grip="{i}" title="Drag to move">≡</span>"#)
}

fn stage_row(i: usize, stage: &J) -> String {
    let name = stage.str("name");
    let (known, values) = (effect(&name), stage.get("parameters"));
    let peq = is_peq(stage);
    let open = opened("treeExpandedPeqs").has(&(i as u32).into());
    let title = known.map_or(name.as_str(), |e| e.title);
    let mut main = String::new();
    let mut more = String::new();
    if peq {
        normalize_peq(stage);
        let values = stage.get("parameters");
        let active: Vec<usize> = (0..15).filter(|b| values.dynamic(&format!("e{b}")).truthy()).collect();
        main = format!(r#"<span class="fx-note">{} of 15 filters</span>"#, active.len());
        if open {
            more = if active.is_empty() { r#"<p class="fx-note">No filter is on. They are below the graph.</p>"#.into() } else { active.iter().map(|&b| band_row(i, b, &values)).collect() };
        }
    } else if let Some(e) = known {
        if let Some(first) = e.params.first() {
            main = param(i, first, &values);
        }
        if open {
            more = e.params.iter().skip(1).map(|p| param(i, p, &values)).collect();
        }
    } else {
        // A meter or a stage of another application: it is kept, and not played.
        main = r#"<span class="fx-note">not played here</span>"#.into();
    }
    let sided = known.is_some_and(|e| e.sided);
    if open && sided {
        let now = stage.str("channel");
        let sides: String = [("", "Both sides"), ("L", "Left"), ("R", "Right")].iter()
            .map(|(v, t)| format!(r#"<option value="{v}" {}>{t}</option>"#, if *v == now || (v.is_empty() && !matches!(now.as_str(), "L" | "R")) { "selected" } else { "" })).collect();
        more = format!(r#"<label class="fx-param"><span>For</span><select data-act="side" data-i="{i}" class="lg-input fx-pick">{sides}</select><i></i></label>"#) + &more;
    }
    let side = match stage.str("channel").as_str() { "L" if sided => r#"<b class="fx-side text-cyan-200">L</b>"#, "R" if sided => r#"<b class="fx-side text-orange-200">R</b>"#, _ => "" };
    let more_to_show = sided || known.is_some_and(|e| e.params.len() > 1);
    let arrow = if more_to_show { format!(r#"<button type="button" class="fx-open" data-act="open" data-i="{i}" title="All settings">{}</button>"#, if open { "▾" } else { "▸" }) } else { r#"<span class="fx-open"></span>"#.into() };
    let body = if more.is_empty() { String::new() } else { format!(r#"<div class="fx-body">{more}</div>"#) };
    format!(
        r#"<div class="fx" data-row="{i}"><div class="fx-head">{}{arrow}{}<span class="fx-name" title="{}">{}</span>{side}<span class="fx-main">{main}</span><span class="fx-tools">{}</span></div>{body}</div>"#,
        grip(i), stage_check(i, stage.bool("enabled")), known.map_or("", |e| e.what), escape(title), tools(i),
    )
}

fn opened(key: &str) -> Set {
    state().get(key).0.unchecked_into()
}

fn toggle_open(key: &str, i: usize) {
    let (set, i) = (opened(key), (i as u32).into());
    if !set.delete(&i) {
        set.add(&i);
    }
    render();
}

thread_local! {
    /// The list is not seen, and something in it has changed.
    static STALE: Cell<bool> = const { Cell::new(true) };
    /// What is dragged and before which stage it would go, as numbers in the pipeline.
    static DRAG: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// The menu is open now: its list is made only then.
pub fn seen() {
    if STALE.get() {
        render();
    }
}

/// The menu is closed: its list goes, and is made again when it opens. True if there was one.
pub fn leave() -> bool {
    let list = id("utilityPipelineList");
    if !list.get("firstChild").some() || !id("effetunePopover").get("classList").call("contains", args!["hidden"]).truthy() {
        return false;
    }
    STALE.set(true);
    list.set("textContent", "");
    true
}

pub fn render() {
    let pipeline = state().at("preset.pipeline");
    let any = pipeline.len() > 0;
    id("bypassAllDspBtn").class("hidden", !any);
    id("enableAllDspBtn").class("hidden", !any);
    if id("effetunePopover").get("classList").call("contains", args!["hidden"]).truthy() {
        return STALE.set(true);
    }
    STALE.set(false);
    let mut html = String::new();
    let (mut closed, mut count) = (false, 0);
    // Each section with its effects as a branch below it.
    let mut branch = false;
    for (i, stage) in pipeline.iter().enumerate() {
        if stage.str("name") != "Section" {
            if !closed {
                html += &stage_row(i, &stage);
            }
            continue;
        }
        count += 1;
        if std::mem::take(&mut branch) {
            html += "</div>";
        }
        closed = opened("treeCollapsedSections").has(&(i as u32).into());
        let title = stage.at("parameters.cm").or(format!("Section {count}").into()).text();
        let _ = write!(
            html,
            r#"<div class="fx fx-section" data-row="{i}"><div class="fx-head">{}<button type="button" class="fx-open" data-act="open-section" data-i="{i}" title="Show or hide its effects">{}</button>{}<span class="fx-name">{}</span><span class="fx-main"></span><span class="fx-tools">{}</span></div></div>"#,
            grip(i), if closed { "▸" } else { "▾" }, stage_check(i, stage.get("enabled").0 != false), escape(&title), tools(i),
        );
        if !closed {
            branch = true;
            html += r#"<div class="fx-tree">"#;
        }
    }
    if branch {
        html += "</div>";
    }
    if html.is_empty() {
        html = r#"<p class="fx-note fx-empty">No effects yet. Add one below, or load a preset.</p>"#.into();
    }
    id("utilityPipelineList").set("innerHTML", html);
}

// ---- order ----

/// The stages that move with stage `i`: a section takes its effects along.
fn block(names: &[String], i: usize) -> std::ops::Range<usize> {
    let end = if names[i] == "Section" { (i + 1..names.len()).find(|&k| names[k] == "Section").unwrap_or(names.len()) } else { i + 1 };
    i..end
}

/// The old numbers in their new order, with the block of `i` before stage `to`. `None`: that is where it is.
fn moved(names: &[String], i: usize, to: usize) -> Option<Vec<usize>> {
    let b = block(names, i);
    if to >= b.start && to <= b.end {
        return None;
    }
    let rest = (0..names.len()).filter(|k| !b.contains(k));
    let at = if to > b.end { to - b.len() } else { to };
    let mut order: Vec<usize> = rest.collect();
    order.splice(at..at, b);
    Some(order)
}

/// Where one step up or down goes: a section passes the whole one next to it, for which `None` is the end.
fn step(names: &[String], i: usize, down: bool) -> Option<usize> {
    let b = block(names, i);
    let section = names[i] == "Section";
    if down {
        (b.end < names.len()).then(|| if section { block(names, b.end).end } else { b.end + 1 })
    } else {
        let before = b.start.checked_sub(1)?;
        Some(if section { (0..=before).rev().find(|&k| names[k] == "Section").unwrap_or(0) } else { before })
    }
}

/// Another order or other stages: `order` has the old number of each, `None` for a new one.
fn arrange(stages: Vec<(Option<usize>, J)>) {
    // What is open stays open.
    for key in ["treeExpandedPeqs", "treeCollapsedSections"] {
        let set = opened(key);
        let now: Vec<u32> = stages.iter().enumerate().filter(|(_, (old, _))| old.is_some_and(|o| set.has(&(o as u32).into()))).map(|(n, _)| n as u32).collect();
        for old in 0..=stages.len() + 1 {
            set.delete(&(old as u32).into());
        }
        now.into_iter().for_each(|n| {
            set.add(&n.into());
        });
    }
    let room = stages.iter().any(|(_, s)| s.str("name") == "IR Reverb");
    let list: J = stages.into_iter().map(|(_, s)| s).collect();
    ensure();
    state().get("preset").set("pipeline", list);
    if room && state().bool("brirLoaded") {
        brir::analyze();
    }
    files::sync_slots();
    render();
    keep_scroll(render_workbench);
    calc::recalculate(false);
}

fn stages() -> Vec<(Option<usize>, J)> {
    state().at("preset.pipeline").iter().enumerate().map(|(i, s)| (Some(i), s)).collect()
}

fn names() -> Vec<String> {
    state().at("preset.pipeline").iter().map(|s| s.str("name")).collect()
}

fn move_to(i: usize, to: usize) {
    if let Some(order) = moved(&names(), i, to) {
        let all = stages();
        arrange(order.into_iter().map(|k| all[k].clone()).collect());
    }
}

fn remove(i: usize) {
    let mut all = stages();
    if i >= all.len() {
        return;
    }
    let (_, gone) = all.remove(i);
    let name = gone.str("name");
    arrange(all);
    let what = if name == "Section" { "the section; its effects stay".to_string() } else { effect(&name).map_or(name, |e| e.title.into()) };
    toast(&format!("Removed {what}. Undo brings it back."), "success");
}

// ---- dragging ----

/// Before which stage a height in the window lies, among the rows that are shown.
fn target(y: f64) -> usize {
    let rows: Vec<J> = id("utilityPipelineList").all("[data-row]").into_iter().collect();
    for row in &rows {
        let r = row.call("getBoundingClientRect", &[]);
        if y < r.f64("top") + r.f64("height") / 2.0 {
            return row.at("dataset.row").text().parse().unwrap_or(0);
        }
    }
    names().len()
}

fn mark(to: Option<usize>) {
    let all = names().len();
    for row in id("utilityPipelineList").all("[data-row]") {
        let n = row.at("dataset.row").text().parse::<usize>().ok();
        row.class("fx-before", to.is_some() && n == to);
    }
    id("utilityPipelineList").class("fx-after", to == Some(all));
}

fn drag_begins(e: &J) {
    let grip = e.get("target").call("closest", args!["[data-grip]"]);
    let Ok(i) = grip.at("dataset.grip").text().parse::<usize>() else { return };
    e.call("preventDefault", &[]);
    webish::dom::select_nothing();
    DRAG.set(Some((i, i)));
    id("utilityPipelineList").find(&format!("[data-row=\"{i}\"]")).class("fx-held", true);
}

fn drag_moves(e: &J) {
    let Some((i, was)) = DRAG.get() else { return };
    webish::dom::select_nothing();
    let to = target(e.f64("clientY"));
    if to != was {
        DRAG.set(Some((i, to)));
        mark(moved(&names(), i, to).map(|_| to));
    }
}

fn drag_ends() {
    let Some((i, to)) = DRAG.take() else { return };
    mark(None);
    id("utilityPipelineList").find(".fx-held").class("fx-held", false);
    move_to(i, to);
}

fn band_row(i: usize, b: usize, p: &J) -> String {
    let get = |k: &str| p.dynamic(&format!("{k}{b}"));
    let kind = get("t").or("pk".into()).text().to_lowercase();
    let or = |k: &str, d: f64| Some(get(k).number()).filter(|v| *v != 0.0 && !v.is_nan()).unwrap_or(d);
    let (f, g, q) = (or("f", 1000.0), or("g", 0.0), or("q", 1.0));
    let options: String = ["pk", "ls", "hs", "lp", "hp", "bp", "no", "ap"].iter()
        .map(|t| format!(r#"<option value="{t}" {}>{}</option>"#, if *t == kind { "selected" } else { "" }, t.to_uppercase()))
        .collect();
    let input = |key: &str, value: String, min: f64, max: f64, step: f64, look: &str, title: &str, off: bool| format!(
        r#"<input type="number" min="{min}" max="{max}" step="{step}" value="{value}" {} data-act="band" data-i="{i}" data-b="{b}" data-key="{key}" class="lg-input {look} px-1.5 py-0.5 text-right" title="{title}" />"#,
        if off { "disabled" } else { "" }
    );
    format!(
        r#"<div class="flex flex-wrap items-center justify-between gap-1.5 px-2 py-1 rounded-xl bg-black/25 border border-white/10 text-[10px] font-mono"><div class="flex items-center gap-1.5"><input type="checkbox" checked data-act="band" data-i="{i}" data-b="{b}" data-key="e" class="w-3 h-3 rounded accent-purple-400 cursor-pointer" /><span class="text-slate-400">#{:02}</span><select data-act="band" data-i="{i}" data-b="{b}" data-key="t" class="lg-input px-1 py-0.5 text-[10px] uppercase">{options}</select></div><div class="flex items-center gap-1">{}{}{}{}{}{}</div></div>"#,
        b + 1,
        input("f", fix(f, (f.fract() != 0.0) as u8), 1.0, 24000.0, 1.0, "w-14 text-slate-100", "Frequency (Hz)", false),
        unit("Hz"),
        input("g", fix(g, 1), -36.0, 36.0, 0.1, "w-12 text-purple-200 disabled:opacity-40", "Gain (dB)", parsers::is_non_gain_type(&kind)),
        unit("dB"), unit("Q"),
        input("q", fix(q, 2), 0.05, 40.0, 0.05, "w-12 text-sky-200", "Q Factor", false),
    )
}

fn parameters(stage: &J) -> J {
    if !stage.bool("parameters") {
        stage.set("parameters", J::object());
    }
    stage.get("parameters")
}

pub(super) fn set_value(i: usize, key: &str, value: J) {
    let Some(stage) = stage_at(i) else { return };
    let p = parameters(&stage);
    let _ = js_sys::Reflect::set(&p.0, &key.into(), &value.0);
    // Cut, decay and trim change the prepared BRIR.
    if stage.str("name") == "IR Reverb" && matches!(key, "dc" | "co" | "dt" | "tr") && state().bool("brirLoaded") {
        brir::analyze();
    }
    calc::recalculate(false);
}

fn toggle(i: usize, on: bool) {
    set_on(Some(i), on);
    show_switched(Some(i), false);
}

/// Switches a stage, or all of them, in the preset alone. Off, the sections stay as they are: each stage is off by itself.
pub(super) fn set_on(which: Option<usize>, on: bool) {
    let all = state().at("preset.pipeline");
    for (_, stage) in all.iter().enumerate().filter(|(i, s)| which.map_or(on || s.str("name") != "Section", |w| w == *i)) {
        stage.set("enabled", on);
    }
}

/// The page after that. `heard`: the sound has it already.
pub(super) fn show_switched(which: Option<usize>, heard: bool) {
    let stage = which.and_then(stage_at);
    let name = stage.as_ref().map(|s| s.str("name")).unwrap_or_default();
    if (name == "IR Reverb" || which.is_none()) && state().bool("brirLoaded") {
        brir::analyze();
    }
    render();
    if which.is_none() || name == "Section" || stage.is_some_and(|s| is_peq(&s)) {
        keep_scroll(render_workbench);
    }
    calc::recalculate(heard);
}

fn add(kind: &str) {
    let Some(e) = effect(kind) else { return };
    if kind == "15Band PEQ" {
        return add_peq();
    }
    let values = J::object();
    for p in e.params {
        let v: J = match p.kind {
            Number(..) => p.default.into(),
            Check => (p.default != 0.0).into(),
            Pick(list) => list[p.default as usize].0.into(),
        };
        let _ = js_sys::Reflect::set(&values.0, &p.key.into(), &v.0);
    }
    let stage = obj! { "name" => kind, "enabled" => true, "parameters" => values.clone() };
    if kind == "IR Reverb" {
        stage.set("_origIrParams", from_value(&values.value()));
    }
    insert(stage);
}

/// Where a new effect is heard: at the end, but not in a section that is off.
fn place(stages: &[(bool, bool)]) -> usize {
    let mut end = stages.len();
    // (a section, it is on)
    while let Some(k) = stages[..end].iter().rposition(|s| s.0) {
        if stages[k].1 {
            return end;
        }
        end = k;
    }
    end
}

fn insert(stage: J) {
    ensure();
    let mut all = stages();
    let at = place(&all.iter().map(|(_, s)| (s.str("name") == "Section", s.get("enabled").0 != false)).collect::<Vec<_>>());
    all.insert(at, (None, stage));
    arrange(all);
    // Into view, if it is not.
    let list = id("utilityPipelineList");
    let (row, frame) = (list.find(&format!("[data-row=\"{at}\"]")).call("getBoundingClientRect", &[]), list.call("getBoundingClientRect", &[]));
    let below = row.f64("bottom") - frame.f64("bottom");
    if below > 0.0 {
        list.set("scrollTop", list.f64("scrollTop") + below + 6.0);
    }
}

fn add_section() {
    let pipeline = ensure();
    let n = pipeline.iter().filter(|s| s.str("name") == "Section").count() + 1;
    pipeline.push(from_value(&json!({ "name": "Section", "enabled": true, "parameters": { "cm": format!("Section {n}") } })));
    files::sync_slots();
    keep_scroll(render_workbench);
    calc::recalculate(false);
}

fn add_peq() {
    insert(new_peq());
    toast("Added new 15-Band PEQ effect block.", "success");
}

fn enable_all(on: bool) {
    if state().at("preset.pipeline").truthy() {
        set_on(None, on);
        show_switched(None, false);
    }
}

// ---- the template ----

const TEMPLATE: &str = "Flat template";
const RESET: &str = "effects reset";

/// What a first start opens with, and "Reset" goes back to: every stage there, none of them heard. The room is all wet, as
/// headphones need it; without a loaded BRIR its stage does nothing.
fn template() -> J {
    let peq = |channel: Option<&str>| {
        let stage = new_peq();
        if let Some(c) = channel {
            stage.set("channel", c);
        }
        stage
    };
    let volume = from_value(&json!({ "name": "Volume", "enabled": true, "parameters": { "vl": 0 } }));
    let room = json!({ "dw": 0, "de": false, "dl": 0, "pd": 0, "co": 0, "dt": 100, "tr": 100, "dc": false, "cm": "auto" });
    let reverb = from_value(&json!({ "name": "IR Reverb", "enabled": true, "parameters": room, "_origIrParams": room }));
    let section = |name: &str| from_value(&json!({ "name": "Section", "enabled": true, "parameters": { "cm": name } }));
    let balance = from_value(&json!({ "name": "Stereo Balance", "enabled": true, "parameters": { "bl": 0 } }));
    let stages: J = [
        volume, reverb,
        section("Main corrections"), peq(None), peq(None),
        section("Channel corrections"), peq(Some("R")), peq(Some("L")), balance,
    ].into_iter().collect();
    obj! { "name" => TEMPLATE, "pipeline" => stages }
}

/// The loaded BRIR, the headphones and the target stay.
pub fn use_template() {
    let s = state();
    s.set("preset", template());
    s.set("presetFileName", TEMPLATE);
    for key in ["treeExpandedPeqs", "treeCollapsedSections"] {
        s.set(key, Set::new(&wasm_bindgen::JsValue::UNDEFINED));
    }
    if s.bool("brirLoaded") {
        brir::analyze();
    }
    files::refresh_all();
}

fn reset() {
    undo::as_step(RESET, use_template);
    toast::offer("The effects are back to the flat template.", "success", "Undo", || undo::take_back(RESET));
}

fn act(e: &J, clicked: bool) {
    let el = e.get("target").call("closest", args!["[data-act]"]);
    let data = el.get("dataset");
    let index = |key: &str| data.str(key).parse::<usize>().ok();
    let Some(i) = index("i") else { return };
    let number = || parse_float(&el.str("value"));
    match (data.str("act").as_str(), clicked) {
        ("open-section", true) => toggle_open("treeCollapsedSections", i),
        ("open", true) => toggle_open("treeExpandedPeqs", i),
        ("up", true) => if let Some(to) = step(&names(), i, false) { move_to(i, to) },
        ("down", true) => if let Some(to) = step(&names(), i, true) { move_to(i, to) },
        ("remove", true) => remove(i),
        ("stage", false) => toggle(i, el.bool("checked")),
        ("side", false) => {
            let Some(stage) = stage_at(i) else { return };
            stage.set("channel", if el.str("value").is_empty() { NULL } else { el.get("value") });
            render();
            keep_scroll(render_workbench);
            calc::recalculate(false);
        }
        ("flag", false) => set_value(i, &data.str("key"), el.get("checked")),
        ("pick", false) => set_value(i, &data.str("key"), el.get("value")),
        ("param", false) => {
            let v = number();
            if v.is_finite() {
                let v = v.max(parse_float(&el.str("min"))).min(parse_float(&el.str("max")));
                el.set("value", num_text(v));
                set_value(i, &data.str("key"), (v / parse_float(&data.str("scale"))).into());
            }
        }
        ("band", false) => {
            let Some(b) = index("b") else { return };
            let key = data.str("key");
            let value: J = match key.as_str() {
                "e" => el.get("checked"),
                "t" => el.get("value"),
                _ => number().into(),
            };
            win().call("updatePeqBand", args![i as u32, b as u32, key.as_str(), value]);
            if key == "e" {
                render();
            }
        }
        _ => {}
    }
}

pub fn init() {
    let list = id("utilityPipelineList");
    list.on("click", |e| act(&e, true));
    list.on("change", |e| act(&e, false));
    list.on("pointerdown", |e| drag_begins(&e));
    doc().on("pointermove", |e| drag_moves(&e));
    for end in ["pointerup", "pointercancel"] {
        doc().on(end, |_| drag_ends());
    }
    let buttons: String = EFFECTS.iter().map(|e| format!(r#"<button type="button" data-add-stage="{}" class="lg-btn" title="{}">{}</button>"#, e.name, e.what, e.title)).collect();
    id("effectAddList").set("innerHTML", buttons + r#"<button type="button" id="effectAddSection" class="lg-btn" title="Groups the effects after it, to switch them together">Section</button>"#);
    id("effectAddSection").on("click", |_| {
        add_section();
        render();
    });
    id("effectsReset").on("click", |_| reset());
    id("addSectionBtn").on("click", |_| add_section());
    id("addPeqBlockBtn").on("click", |_| add_peq());
    id("bypassAllDspBtn").on("click", |_| enable_all(false));
    id("enableAllDspBtn").on("click", |_| enable_all(true));
    for button in doc().all("[data-add-stage]") {
        button.clone().on("click", move |_| add(&button.at("dataset.addStage").text()));
    }
    expose("renderUtilityPipelineList", |_| {
        render();
        DONE
    });
    expose("normalizePeqStageParameters", |[stage, ..]| {
        normalize_peq(&stage);
        DONE
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_move_and_sections_take_theirs_along() {
        let names: Vec<String> = ["Volume", "Section", "PEQ", "Tilt EQ", "Section", "Mute"].map(String::from).into();
        // One effect: past its neighbour, also into a section.
        assert_eq!(moved(&names, 0, step(&names, 0, true).unwrap()).unwrap(), [1, 0, 2, 3, 4, 5]);
        assert_eq!(moved(&names, 5, step(&names, 5, false).unwrap()).unwrap(), [0, 1, 2, 3, 5, 4]);
        assert!(step(&names, 0, false).is_none() && step(&names, 5, true).is_none());
        // A section: past the whole one next to it.
        assert_eq!(moved(&names, 1, step(&names, 1, true).unwrap()).unwrap(), [0, 4, 5, 1, 2, 3]);
        assert_eq!(moved(&names, 4, step(&names, 4, false).unwrap()).unwrap(), [0, 4, 5, 1, 2, 3]);
        assert_eq!(moved(&names, 1, step(&names, 1, false).unwrap()).unwrap(), [1, 2, 3, 0, 4, 5]);
        // Dropped where it is, or within itself: nothing.
        assert!(moved(&names, 2, 2).is_none() && moved(&names, 2, 3).is_none() && moved(&names, 1, 3).is_none());
        assert_eq!(moved(&names, 2, 6).unwrap(), [0, 1, 3, 4, 5, 2]);
        assert_eq!(moved(&names, 5, 0).unwrap(), [5, 0, 1, 2, 3, 4]);
    }

    #[test]
    fn a_new_effect_is_not_put_where_nothing_sounds() {
        let (on, off, fx) = ((true, true), (true, false), (false, true));
        assert_eq!(place(&[]), 0);
        assert_eq!(place(&[fx, on, fx]), 3);
        assert_eq!(place(&[fx, on, fx, off, fx, fx]), 3);
        assert_eq!(place(&[fx, off, fx, off, fx]), 1);
        assert_eq!(place(&[fx, off, fx, on, fx]), 5);
    }

    #[test]
    fn every_effect_is_known_once() {
        for (i, e) in EFFECTS.iter().enumerate() {
            assert!(EFFECTS[..i].iter().all(|o| o.name != e.name && o.title != e.title), "{}", e.name);
            for p in e.params {
                match p.kind {
                    Number(min, max, step, scale) => assert!(min < max && step > 0.0 && (min..=max).contains(&(p.default * scale)), "{} {}", e.name, p.key),
                    Pick(list) => assert!((p.default as usize) < list.len()),
                    Check => assert!(p.default == 0.0 || p.default == 1.0),
                }
            }
        }
    }
}
