//! The EQ cards in `#effeTuneWorkbenchContainer` and the APO overlay's in `#apoWorkbenchContainer`:
//! the web app's `peq_island.rs`, with text in place of Leptos views. Every edit goes through the
//! functions of `peq_handlers.rs`, which keep the rows up to date by their IDs; a panel is made anew
//! only when its structure changes (`__peqIslandRefresh`), so typing is never disturbed.

use std::{cell::RefCell, collections::BTreeSet};

use serde_json::Value;
use web_sys::Window;

use crate::{args, dom, html::{act, escape, flag, obey, option, Give}, js::*};
use crate::peq::{fmt_freq, is_no_gain, Band, FILTER_TYPES};

#[derive(Clone, Debug)]
struct StageView {
    idx: usize,
    enabled: bool,
    channel: String,
    bands: Vec<Band>,
}

#[derive(Clone, Debug)]
struct Group {
    section_idx: Option<usize>,
    title: String,
    enabled: bool,
    blocks: Vec<StageView>,
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && x.is_finite()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
        None => false,
    }
}

fn num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn band_of(p: &Value, b: usize) -> Band {
    let get = |k: &str| p.get(format!("{k}{b}"));
    let enabled = truthy(get("e"));
    let t = get("t")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("pk")
        .to_lowercase();
    let f_raw = get("f");
    let f = if matches!(f_raw, Some(Value::Number(_))) {
        num(f_raw)
    } else {
        crate::peq::DEFAULT_15_BAND_FREQS[b]
    };
    let g_raw = get("g");
    let g = if matches!(g_raw, Some(Value::Number(_))) { num(g_raw) } else { 0.0 };
    let q_raw = get("q");
    let q = if matches!(q_raw, Some(Value::Number(_))) { num(q_raw) } else { 1.0 };
    Band { enabled, t, f, g, q }
}

/// The preset's stages, by section.
fn parse_groups(preset: Option<&Value>) -> (bool, Vec<Group>) {
    let Some(pipe) = preset.and_then(|p| p.get("pipeline")).and_then(|p| p.as_array()) else {
        return (false, Vec::new());
    };
    let mut groups: Vec<Group> = Vec::new();
    let mut current = Group {
        section_idx: None,
        title: "Default Pipeline Section".to_string(),
        enabled: true,
        blocks: Vec::new(),
    };
    for (idx, stage) in pipe.iter().enumerate() {
        let name = stage.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name == "Section" {
            if current.section_idx.is_some() || !current.blocks.is_empty() {
                groups.push(std::mem::replace(
                    &mut current,
                    Group {
                        section_idx: None,
                        title: "Default Pipeline Section".to_string(),
                        enabled: true,
                        blocks: Vec::new(),
                    },
                ));
            }
            current.section_idx = Some(idx);
            let cm = stage
                .get("parameters")
                .and_then(|p| p.get("cm"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled Section");
            current.title = cm.to_string();
            current.enabled = !matches!(stage.get("enabled"), Some(Value::Bool(false)));
            current.blocks = Vec::new();
        } else if name == "15Band PEQ" || name == "PEQ" {
            let ch_raw = stage.get("channel").and_then(|v| v.as_str()).unwrap_or("");
            let channel = if ch_raw == "L" || ch_raw == "R" { ch_raw.to_string() } else { "BOTH".to_string() };
            let empty = Value::Object(Default::default());
            let p = stage.get("parameters").unwrap_or(&empty);
            let bands: Vec<Band> = (0..15).map(|b| band_of(p, b)).collect();
            current.blocks.push(StageView {
                idx,
                enabled: truthy(stage.get("enabled")),
                channel,
                bands,
            });
        }
    }
    if current.section_idx.is_some() || !current.blocks.is_empty() {
        groups.push(current);
    }
    (true, groups)
}

/// The state's object as plain data.
fn current(what: &str) -> Option<Value> {
    serde_json::from_str(&win().get("__peqBridge").call(what, &[]).0.as_string()?).ok()
}

fn row(idx: usize, b: usize, band: &Band) -> String {
    let off = flag(is_no_gain(&band.t), "disabled");
    let on = flag(band.enabled, "checked");
    let look = if band.enabled { "bg-white/[0.03] hover:bg-white/[0.07] transition" } else { "bg-transparent opacity-50 hover:bg-white/[0.07] transition" };
    let edit = |field: &str, give| act("input", "updatePeqBand", &format!(r#"[{idx},{b},"{field}"]"#), give);
    let step = |by: &str| act("click", "stepPeqGain", &format!("[{idx},{b},{by}]"), Give::Nothing);
    let types: String = FILTER_TYPES.iter().map(|(code, label)| option(code, label, &band.t)).collect();
    format!(
        r##"<tr id="peq-row-{idx}-{b}" class="{look}"><td class="py-1.5 px-3 font-mono tabular-nums text-[11px] text-slate-300/75">#{n:02}</td><td class="py-1.5 px-2"><label class="tick"><input id="peq-en-{idx}-{b}" type="checkbox"{on} {en} class="w-3.5 h-3.5 rounded accent-purple-400 cursor-pointer"></label></td><td class="py-1.5 px-2"><select id="peq-type-{idx}-{b}" {ty} class="lg-input px-2 py-1 text-[11px] font-mono">{types}</select></td><td class="py-1.5 px-2"><div class="flex items-center gap-1.5"><input id="peq-freq-{idx}-{b}" type="number" min="1" max="24000" step="1" value="{f}" {fr} class="lg-input w-20 px-2 py-1 text-xs font-mono tabular-nums"><span class="text-[10px] text-slate-400">Hz</span></div></td><td class="py-1.5 px-2"><div class="flex items-center gap-1.5"><button type="button"{off} {less} class="lg-btn px-2 py-0.5 disabled:opacity-30 text-slate-100 font-mono text-xs">−</button><input id="peq-gain-{idx}-{b}" type="number" min="-36" max="36" step="0.1"{off} value="{g:.2}" {ga} class="lg-input w-18 disabled:opacity-40 px-2 py-1 text-xs font-mono tabular-nums"><button type="button"{off} {more} class="lg-btn px-2 py-0.5 disabled:opacity-30 text-slate-100 font-mono text-xs">+</button></div></td><td class="py-1.5 px-2"><input id="peq-q-{idx}-{b}" type="number" min="0.05" max="40" step="0.05" value="{q:.3}" {qu} class="lg-input w-18 px-2 py-1 text-xs font-mono tabular-nums"></td><td class="py-1.5 px-3 text-right"><button type="button" {reset} class="lg-btn px-2.5 py-0.5 text-[11px] font-mono text-slate-200" title="Reset band to original/0 dB">Reset</button></td></tr>"##,
        n = b + 1, en = edit("e", Give::Checked), ty = edit("t", Give::Text), f = fmt_freq(band.f), fr = edit("f", Give::Positive), less = step("-0.5"), g = band.g, ga = edit("g", Give::Number),
        more = step("0.5"), q = band.q, qu = edit("q", Give::Positive), reset = act("click", "resetPeqBand", &format!("[{idx},{b}]"), Give::Nothing),
    )
}

fn channel_badge(ch: &str) -> (&'static str, &'static str) {
    match ch {
        "L" => ("LEFT ONLY (L)", "lg-pill px-2.5 py-0.5 text-[10px] font-mono font-bold bg-cyan-400/20 text-cyan-200 border-cyan-300/40"),
        "R" => ("RIGHT ONLY (R)", "lg-pill px-2.5 py-0.5 text-[10px] font-mono font-bold bg-orange-400/20 text-orange-200 border-orange-300/40"),
        _ => ("STEREO (L+R)", "lg-pill px-2.5 py-0.5 text-[10px] font-mono font-bold bg-emerald-400/[0.18] text-emerald-200 border-emerald-300/35"),
    }
}

thread_local! {
    static NEAR: RefCell<BTreeSet<usize>> = const { RefCell::new(BTreeSet::new()) };
    /// Some card may still be without its rows. To look for them in each frame cost more than to scroll the list.
    static BARE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// How far from the visible part a card gets its rows: they are 420 elements a card.
const REACH: f64 = 400.0;

/// A card's place for its rows, as high as they are.
fn bare(height: f64) -> String {
    BARE.set(true);
    format!(r#"<div class="overflow-x-auto" data-rows style="min-height:{height}px"></div>"#)
}

/// The table, with the bands as they are now, or a place of its height.
fn table(rows: Option<String>) -> String {
    let Some(rows) = rows else { return bare(621.0) };
    let heads: String = [("px-3", "Band"), ("px-2", "On"), ("px-2", "Filter Type"), ("px-2", "Frequency"), ("px-2", "Gain (dB)"), ("px-2", "Q Factor"), ("px-3 text-right", "Action")]
        .iter().map(|(c, t)| format!(r#"<th class="py-2.5 {c}">{t}</th>"#)).collect();
    format!(r#"<div class="overflow-x-auto"><table class="eq-rows w-full text-left border-collapse text-xs"><thead><tr class="bg-black/20 text-slate-300/80 border-b border-white/10 text-[11px] font-mono">{heads}</tr></thead><tbody class="divide-y divide-white/[0.06]">{rows}</tbody></table></div>"#)
}

fn rows(idx: usize, bands: &[Band]) -> String {
    bands.iter().enumerate().map(|(b, band)| row(idx, b, band)).collect()
}

fn block(s: &StageView) -> String {
    let idx = s.idx;
    let (badge, look) = channel_badge(&s.channel);
    let channels: String = [("BOTH", "Stereo (L+R)"), ("L", "Left Only (L)"), ("R", "Right Only (R)")].iter().map(|(v, t)| option(v, t, &s.channel)).collect();
    let near = NEAR.with_borrow(|n| n.contains(&idx));
    format!(
        r##"<div class="lg-subcard overflow-hidden" data-stage="{idx}"><div class="flex flex-wrap items-center justify-between gap-2 px-4 py-3 bg-white/[0.04] border-b border-white/10"><div class="flex flex-wrap items-center gap-2.5"><input type="checkbox"{on} {toggle} class="w-4 h-4 rounded accent-purple-400 cursor-pointer"><span class="text-xs font-semibold text-white">15Band PEQ #{n}</span><span class="{look}">{badge}</span><span id="peq-active-count-{idx}" class="lg-pill px-2.5 py-0.5 text-[11px] font-mono text-purple-200">{active} / 15 Filters Active</span></div><div class="flex items-center gap-2 text-xs"><label class="text-[11px] text-slate-300/75">Channel:</label><select {channel} class="lg-input px-2.5 py-1 text-xs font-mono">{channels}</select><button type="button" {remove} class="lg-btn lg-btn-rose px-3 py-1 text-[11px]">Remove</button></div></div>{table}</div>"##,
        on = flag(s.enabled, "checked"), n = idx + 1, active = s.bands.iter().filter(|b| b.enabled).count(),
        toggle = act("input", "togglePipelineStage", &format!("[{idx}]"), Give::Checked),
        channel = act("input", "changePeqChannel", &format!("[{idx}]"), Give::Text),
        remove = act("click", "removePipelineStage", &format!("[{idx}]"), Give::Nothing),
        table = table(near.then(|| rows(idx, &s.bands))),
    )
}

fn group(g: &Group) -> String {
    let head = g.section_idx.map_or(String::new(), |i| format!(
        r#"<div class="lg-trough flex flex-wrap items-center justify-between gap-2 rounded-2xl px-4 py-2.5"><div class="flex items-center gap-2.5"><input type="checkbox"{on} {toggle} class="w-4 h-4 rounded accent-purple-400 cursor-pointer" title="Enable/Bypass entire Section"><span class="lg-pill text-[10px] font-mono uppercase tracking-wider px-2.5 py-0.5 bg-purple-400/20 text-purple-200 border-purple-300/40">Section</span><input type="text" value="{title}" {rename} class="lg-input px-3 py-1 text-xs font-semibold text-white"></div><div class="flex items-center gap-2.5 text-xs"><span class="font-mono text-[11px] text-slate-300/80">{n} PEQ Effect{s}</span><button type="button" {remove} class="lg-btn lg-btn-rose px-3 py-1 text-[11px]">Delete Section</button></div></div>"#,
        on = flag(g.enabled, "checked"), title = escape(&g.title), n = g.blocks.len(), s = if g.blocks.len() == 1 { "" } else { "s" },
        toggle = act("input", "toggleSectionEnabled", &format!("[{i}]"), Give::Checked),
        rename = act("change", "renameSection", &format!("[{i}]"), Give::Text),
        remove = act("click", "removePipelineStage", &format!("[{i}]"), Give::Nothing),
    ));
    format!(r#"<div class="space-y-3">{head}{}</div>"#, g.blocks.iter().map(block).collect::<String>())
}

fn cards(preset: Option<&Value>) -> String {
    let (has, groups) = parse_groups(preset);
    NEAR.with_borrow_mut(|n| n.retain(|i| groups.iter().any(|g| g.blocks.iter().any(|b| b.idx == *i))));
    if !has {
        r#"<div class="lg-subcard p-8 text-center space-y-2 border-dashed border-white/15"><p class="text-sm font-semibold text-white">No preset loaded</p><p class="text-xs text-slate-300/80">Upload a <code class="text-purple-200">.effetune_preset</code> above, or add a 15-band PEQ to start.</p></div>"#.into()
    } else if groups.is_empty() {
        r#"<div class="lg-subcard p-6 text-center text-xs text-slate-300/80 border-dashed border-white/15">Loaded preset has no <code class="text-purple-200">15Band PEQ</code> blocks. Click <strong class="text-purple-200"> + Add 15-Band PEQ</strong> to insert one.</div>"#.into()
    } else {
        groups.iter().map(group).collect()
    }
}

/// Top and bottom, and whether it is laid out.
fn edges(e: &J) -> (f64, f64, bool) {
    let r = e.call("getBoundingClientRect", &[]);
    (r.f64("top"), r.f64("bottom"), r.f64("height") > 0.0)
}

/// The window is at rest: cards that were scrolled far away give their rows up again, for a card's are 1.2 MB with all that layout makes of
/// them. Further away than where they would come back at once. True if any did.
pub fn leave_far() -> bool {
    if NEAR.with_borrow(BTreeSet::is_empty) {
        return false;
    }
    let panel = id("effeTuneWorkbenchContainer");
    let (top, bottom, seen) = edges(&panel.call("closest", args![".drawer-body"]));
    let typing = doc().get("activeElement");
    let mut any = false;
    for rows in panel.all(".eq-rows").into_iter().filter(|_| seen) {
        let place = rows.get("parentElement");
        let (a, b, _) = edges(&place);
        if (b >= top - 100.0 && a <= bottom + 100.0) || place.call("contains", args![&typing]).truthy() {
            continue;
        }
        let Some(idx) = place.call("closest", args!["[data-stage]"]).at("dataset.stage").text().parse::<usize>().ok() else { continue };
        NEAR.with_borrow_mut(|n| n.remove(&idx));
        place.call("insertAdjacentHTML", args!["afterend", bare(b - a)]);
        place.call("remove", &[]);
        any = true;
    }
    any
}

/// After a layout: cards that have come near the visible part get their rows. True if any did.
pub fn fill_near() -> bool {
    if !BARE.get() {
        return false;
    }
    let panel = id("effeTuneWorkbenchContainer");
    let places = panel.all("[data-rows]");
    if places.is_empty() {
        BARE.set(false);
        return false;
    }
    let (top, bottom, seen) = edges(&panel.call("closest", args![".drawer-body"]));
    let mut any = false;
    for place in places.into_iter().filter(|_| seen) {
        let (a, b, _) = edges(&place);
        if b < top - REACH || a > bottom + REACH {
            continue;
        }
        let Some(idx) = place.call("closest", args!["[data-stage]"]).at("dataset.stage").text().parse::<usize>().ok() else { continue };
        let preset = current("getPresetJson");
        let empty = Value::Object(Default::default());
        let p = preset.as_ref().and_then(|p| p.get("pipeline")?.get(idx)?.get("parameters")).unwrap_or(&empty);
        let bands: Vec<Band> = (0..15).map(|b| band_of(p, b)).collect();
        NEAR.with_borrow_mut(|n| n.insert(idx));
        place.call("insertAdjacentHTML", args!["afterend", table(Some(rows(idx, &bands)))]);
        place.call("remove", &[]);
        any = true;
    }
    any
}

#[derive(Clone, Debug)]
struct ApoFilter {
    enabled: bool,
    ftype: String,
    f0: f64,
    gain: f64,
    q: f64,
    channel: String,
}

#[derive(Clone, Debug)]
struct ApoView {
    enabled: bool,
    preamp: f64,
    filters: Vec<ApoFilter>,
}

fn parse_apo(v: Option<&Value>) -> ApoView {
    let Some(v) = v else {
        return ApoView { enabled: false, preamp: 0.0, filters: Vec::new() };
    };
    let preamp_raw = num(v.get("preampDb"));
    let preamp = if preamp_raw == 0.0 || preamp_raw.is_nan() { 0.0 } else { preamp_raw };
    let filters = v
        .get("filters")
        .and_then(|f| f.as_array())
        .map(|arr| {
            arr.iter()
                .map(|f| ApoFilter {
                    enabled: truthy(f.get("enabled")),
                    ftype: f.get("type").and_then(|x| x.as_str()).unwrap_or("pk").to_string(),
                    f0: num(f.get("f0")),
                    gain: num(f.get("gainDb")),
                    q: num(f.get("q")),
                    channel: f
                        .get("channel")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("BOTH")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    ApoView { enabled: truthy(v.get("enabled")), preamp, filters }
}

fn num_str(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

const APO_TYPES: [(&str, &str); 6] = [
    ("pk", "PK"),
    ("ls", "LS"),
    ("hs", "HS"),
    ("lp", "LP"),
    ("hp", "HP"),
    ("no", "NO"),
];

fn apo_row(i: usize, f: &ApoFilter) -> String {
    let edit = |event: &str, field: &str, give| act(event, "updateApoFilter", &format!(r#"[{i},"{field}"]"#), give);
    let look = if f.enabled { "bg-white/[0.02] hover:bg-white/[0.06] transition" } else { "opacity-50 hover:bg-white/[0.06] transition" };
    let channels: String = [("BOTH", "L+R"), ("L", "L"), ("R", "R")].iter().map(|(v, t)| option(v, t, &f.channel)).collect();
    let types: String = APO_TYPES.iter().map(|(v, t)| option(v, t, &f.ftype)).collect();
    format!(
        r#"<tr id="apo-row-{i}" class="{look}"><td class="py-1.5 px-3 font-mono text-slate-300/75">{n}</td><td class="py-1.5 px-2"><label class="tick"><input type="checkbox"{on} {en} class="w-3.5 h-3.5 rounded accent-amber-400 cursor-pointer"></label></td><td class="py-1.5 px-2"><select {ch} class="lg-input px-2 py-1 font-mono text-[11px]">{channels}</select></td><td class="py-1.5 px-2"><select {ty} class="lg-input px-2 py-1 font-mono text-[11px]">{types}</select></td><td class="py-1.5 px-2"><input type="number" min="1" max="24000" step="1" value="{f0}" {fr} class="lg-input w-20 px-2 py-1 font-mono tabular-nums"></td><td class="py-1.5 px-2"><input type="number" min="-36" max="36" step="0.1" value="{gain}" {ga} class="lg-input w-18 px-2 py-1 font-mono tabular-nums"></td><td class="py-1.5 px-2"><input type="number" min="0.05" max="40" step="0.05" value="{q}" {qu} class="lg-input w-18 px-2 py-1 font-mono tabular-nums"></td><td class="py-1.5 px-3 text-right"><button type="button" {remove} class="lg-btn lg-btn-rose px-2.5 py-0.5">×</button></td></tr>"#,
        n = i + 1, on = flag(f.enabled, "checked"), en = edit("input", "enabled", Give::Checked), ch = edit("input", "channel", Give::Text), ty = edit("input", "type", Give::Text),
        f0 = num_str(f.f0), fr = edit("change", "f0", Give::Positive), gain = num_str(f.gain), ga = edit("change", "gainDb", Give::Number), q = num_str(f.q), qu = edit("change", "q", Give::Positive),
        remove = act("click", "removeApoFilter", &format!("[{i}]"), Give::Nothing),
    )
}

fn apo(a: &ApoView) -> String {
    let list = if a.filters.is_empty() {
        r#"<div class="lg-subcard p-6 text-center text-xs text-slate-300/80 border-dashed border-white/15">No APO filters. Upload a <code class="text-amber-200">.txt</code> above or click <strong class="text-amber-200">+ Add APO Filter</strong>.</div>"#.into()
    } else {
        let heads: String = [("px-3", "#"), ("px-2", "On"), ("px-2", "Channel"), ("px-2", "Type"), ("px-2", "Freq (Hz)"), ("px-2", "Gain (dB)"), ("px-2", "Q"), ("px-3 text-right", "Remove")]
            .iter().map(|(c, t)| format!(r#"<th class="py-2.5 {c}">{t}</th>"#)).collect();
        let rows: String = a.filters.iter().enumerate().map(|(i, f)| apo_row(i, f)).collect();
        format!(r#"<div class="lg-subcard overflow-x-auto"><table class="apo-rows w-full text-left border-collapse text-xs"><thead><tr class="bg-white/[0.04] text-slate-300/80 border-b border-white/10 font-mono text-[11px]">{heads}</tr></thead><tbody class="divide-y divide-white/[0.06]">{rows}</tbody></table></div>"#)
    };
    format!(
        r#"<div class="lg-trough flex flex-wrap items-center justify-between gap-3 rounded-2xl p-3.5"><div class="flex flex-wrap items-center gap-3.5"><label class="inline-flex items-center gap-2 text-xs font-semibold text-white cursor-pointer"><input type="checkbox"{on} {toggle} class="w-4 h-4 rounded accent-amber-400 cursor-pointer"><span>Enable Equalizer APO Overlay</span></label><div class="flex items-center gap-1.5 text-xs font-mono"><span class="text-slate-300/80">Preamp:</span><input type="number" step="0.1" min="-36" max="24" value="{preamp:.1}" {pre} class="lg-input w-20 px-2.5 py-1 text-amber-200 tabular-nums"><span class="text-slate-300/80">dB</span></div></div><button type="button" {add} class="lg-btn lg-btn-amber px-3.5 py-1.5 text-xs font-semibold">+ Add APO Filter</button></div>{list}"#,
        on = flag(a.enabled, "checked"), preamp = a.preamp, toggle = act("input", "toggleApoEnabled", "[]", Give::Checked), pre = act("change", "updateApoPreamp", "[]", Give::Number),
        add = act("click", "addApoFilterRow", "[]", Give::Nothing),
    )
}

pub fn init(_: &Window) {
    let (eq, overlay) = (id("effeTuneWorkbenchContainer"), id("apoWorkbenchContainer"));
    [&eq, &overlay].into_iter().for_each(obey);
    let refresh = move || {
        eq.set("innerHTML", cards(current("getPresetJson").as_ref()));
        overlay.set("innerHTML", apo(&parse_apo(current("getApoJson").as_ref())));
    };
    refresh();
    win().set("__peqIslandRefresh", function(move |_| {
        refresh();
        DONE
    }));
    dom::reflect_set(&win().0, "__peqRenderQueued", &false.into());
}
