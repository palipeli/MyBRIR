//! The settings page: how the app looks, what the sound engine does after the effects, licence and contributing.
//! Two entries of localStorage: `mybrirLook` and `mybrirOutput`.

use std::cell::RefCell;

use mac_core::sound::{Limit, Output};
use serde::{Deserialize, Serialize};

use super::{datasets, engine, files, persist, snapshots};
use crate::{args, graph_render::{self, Colours}, js::*};

const LOOK: &str = "mybrirLook";
const OUTPUT: &str = "mybrirOutput";
pub const ACCENT: &str = "#ff45fc";
/// The page's own colour, light and dark.
const PLAIN: [&str; 2] = ["#f6f5f4", "#121212"];
/// Its parts: the name of the tab, and the element.
const PAGES: [(&str, &str); 5] = [("look", "settingsLook"), ("sound", "settingsSound"), ("data", "settingsData"), ("backup", "settingsBackup"), ("about", "settingsAbout")];
const THEMES: [(&str, &str); 2] = [("light", "Light"), ("dark", "Dark")];

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Look {
    /// "system", "light" or "dark".
    theme: String,
    accent: String,
    /// Opacity of the panels, percent.
    glass: f64,
    /// Light and dark: "own", "file" or "none"; the picture's strength in percent; the colour below it.
    picture: [String; 2],
    strength: [f64; 2],
    colour: [String; 2],
    /// A colourway's name, or "own" for `lines`: left, right, target, net EQ.
    graph: String,
    lines: [String; 4],
}

impl Default for Look {
    fn default() -> Look {
        Look {
            theme: "system".into(),
            accent: ACCENT.into(),
            glass: 82.0,
            picture: ["own".into(), "own".into()],
            strength: [100.0; 2],
            colour: PLAIN.map(Into::into),
            graph: "classic".into(),
            lines: ["#22d3ee", "#fb923c", "#34d399", "#c084fc"].map(Into::into),
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    headroom: f64,
    mono: bool,
    swap: bool,
    invert: [bool; 2],
    delay: [f64; 2],
    threshold: f64,
    ratio: f64,
    attack: f64,
    release: f64,
    make_up: bool,
    power_mode: String,
}

impl Default for Saved {
    fn default() -> Saved {
        let (o, l) = (Output::default(), Limit::default());
        Saved {
            headroom: o.headroom_db, mono: o.mono, swap: o.swap, invert: o.invert, delay: o.delay_ms,
            threshold: l.threshold_db, ratio: l.ratio, attack: l.attack_ms, release: l.release_ms, make_up: l.make_up,
            power_mode: "max".into(),
        }
    }
}

thread_local! {
    static NOW: RefCell<Look> = RefCell::default();
    static SOUND: RefCell<Saved> = RefCell::default();
    /// The user's pictures, light and dark.
    static FILES: RefCell<[Option<J>; 2]> = const { RefCell::new([None, None]) };
    static LAST_THEME: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_BACKDROPS: RefCell<[Option<(String, Option<J>, f64, [f64; 3])>; 2]> = const { RefCell::new([None, None]) };
}

/// `#rrggbb`, in small letters; `None`: it is none.
pub fn hex(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches('#').to_lowercase();
    let full = if s.len() == 3 { s.chars().flat_map(|c| [c, c]).collect() } else { s };
    (full.len() == 6 && full.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{full}"))
}

/// Red, green and blue of a colour that `hex` has seen.
pub fn rgb(s: &str) -> [u8; 3] {
    let n = u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0);
    [(n >> 16) as u8, (n >> 8) as u8, n as u8]
}

/// Between two colours.
fn mix(a: &str, b: &str, share: f64) -> String {
    let (a, b) = (rgb(a), rgb(b));
    let [r, g, b] = std::array::from_fn(|i| (a[i] as f64 + (b[i] as f64 - a[i] as f64) * share).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Left, right, target and net EQ, and the ground from top to bottom: for the light theme and the dark one.
fn colourway(name: &str) -> Option<[([&'static str; 4], [&'static str; 3]); 2]> {
    Some(match name {
        "ocean" => [(["#0369a1", "#7c3aed", "#0f766e", "#be185d"], ["#ffffff", "#f2f9fb", "#e4f1f5"]), (["#38bdf8", "#a78bfa", "#2dd4bf", "#f472b6"], ["#06202b", "#04141d", "#020b11"])],
        "ember" => [(["#b45309", "#b91c1c", "#4d7c0f", "#7e22ce"], ["#ffffff", "#fdf8f3", "#f8ede2"]), (["#fbbf24", "#f87171", "#a3e635", "#d8b4fe"], ["#241208", "#170a05", "#0d0502"])],
        "forest" => [(["#15803d", "#a16207", "#0e7490", "#6d28d9"], ["#ffffff", "#f5faf6", "#e8f3eb"]), (["#86efac", "#fde047", "#67e8f9", "#c4b5fd"], ["#0a1f14", "#06140d", "#030b07"])],
        "mono" => [(["#111827", "#6b7280", "#9ca3af", "#374151"], ["#ffffff", "#fafafa", "#f0f0f0"]), (["#ffffff", "#9ca3af", "#6b7280", "#d1d5db"], ["#161616", "#0d0d0d", "#060606"])],
        // Okabe and Ito's colours, which stay apart with every kind of colour vision.
        "safe" => [(["#0072b2", "#d55e00", "#00795a", "#aa4499"], ["#ffffff", "#f8fafc", "#eef2f6"]), (["#56b4e9", "#e69f00", "#f0e442", "#cc79a7"], ["#0a1224", "#050916", "#03060f"])],
        _ => return None,
    })
}

/// The accent that goes with a colourway: it reaches buttons, switches, sliders and check marks (`app.css`, "Colourway").
fn accent_of(way: &str) -> Option<&'static str> {
    Some(match way {
        "classic" => ACCENT,
        "ocean" => "#38bdf8",
        "ember" => "#fbbf24",
        "forest" => "#34d399",
        "mono" => "#94a3b8",
        "safe" => "#56b4e9",
        _ => return None,
    })
}

/// How far apart two colours are in brightness, as WCAG counts it: 1 to 21.
fn contrast(a: &str, b: &str) -> f64 {
    let light = |c: &str| {
        let [r, g, b] = rgb(c).map(|x| {
            let x = x as f64 / 255.0;
            if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// The nearest shade of a colour, towards `to`, that can be read on `ground` or has it read on itself (4.5).
fn readable(colour: &str, ground: &str, to: &str) -> String {
    (0..=20).map(|i| mix(colour, to, i as f64 / 20.0)).find(|c| contrast(c, ground) >= 4.5).unwrap_or_else(|| to.into())
}

fn dark() -> bool {
    win().call("matchMedia", args!["(prefers-color-scheme: dark)"]).bool("matches")
}

/// All of it to the page and the window.
fn apply(look: &Look, pictures: bool) {
    let root = doc().get("documentElement").get("style");
    let var = |name: &str, value: String| {
        root.call("setProperty", args![name, value]);
    };
    let is_dark = dark();
    var("--accent-pink", look.accent.clone());
    var("--accent-pink-hover", mix(&look.accent, "#000000", 0.14));
    var("--accent-solid", readable(&look.accent, "#ffffff", "#000000"));
    var("--accent-ink", readable(&look.accent, if is_dark { "#1e1e1e" } else { "#ececec" }, if is_dark { "#ffffff" } else { "#000000" }));
    let glass = look.glass / 100.0;
    // As the styles have it, if nothing was chosen.
    let plain = Look::default();
    let var = |name: &str, value: String, own: bool| if own { var(name, value) } else {
        root.call("removeProperty", args![name]);
    };
    var("--surface-bg", if is_dark { format!("rgba(22, 22, 22, {glass})") } else { format!("rgba(242, 240, 239, {glass})") }, look.glass != plain.glass);
    let i = is_dark as usize;
    var("--bg-dark", look.colour[i].clone(), look.colour[i] != plain.colour[i]);
    // The graph, in both themes at once: the switch between them comes from outside.
    let own = |lines: [&str; 4], ground: Option<[&str; 3]>| Colours { lines: lines.map(Into::into), ground: ground.map(|g| g.map(Into::into)) };
    let of = |dark: usize| match look.graph.as_str() {
        "own" => Some(own(std::array::from_fn(|i| look.lines[i].as_str()), None)),
        name => colourway(name).map(|w| own(w[dark].0, Some(w[dark].1))),
    };
    let ways = [of(0), of(1)];
    // The legend has the lines' colours.
    for (i, curve) in ["leftFinal", "rightFinal", "speakerTarget", "netEqCurve"].into_iter().enumerate() {
        let mark = doc().find(&format!("[data-curve=\"{curve}\"] > span")).get("style");
        let colour = ways[is_dark as usize].as_ref().map_or(String::new(), |c| c.lines[i].clone());
        mark.set(if curve == "speakerTarget" { "borderColor" } else { "backgroundColor" }, colour.as_str());
        if curve != "speakerTarget" {
            mark.set("boxShadow", if colour.is_empty() { "" } else { "none" });
        }
    }
    graph_render::set_colours(ways);
    win().call("renderCanvas", &[]);
    if pictures {
        if LAST_THEME.with_borrow(|t| *t != look.theme) {
            LAST_THEME.set(look.theme.clone());
            win().call("setNativeTheme", args![look.theme.as_str()]);
        }
        for (i, (theme, _)) in THEMES.into_iter().enumerate() {
            let file = FILES.with_borrow(|f| f[i].clone());
            let (kind_tag, file_key, kind): (&str, Option<J>, J) = match (look.picture[i].as_str(), file) {
                ("own", _) => ("own", None, "own".into()),
                ("file", Some(f)) => ("file", Some(f.clone()), f),
                _ => ("none", None, "none".into()),
            };
            let [r, g, b] = rgb(&look.colour[i]).map(|x| x as f64 / 255.0);
            let strength = look.strength[i] / 100.0;
            let key = (kind_tag.to_string(), file_key, strength, [r, g, b]);
            let changed = LAST_BACKDROPS.with_borrow_mut(|slots| {
                if slots[i].as_ref() == Some(&key) {
                    false
                } else {
                    slots[i] = Some(key);
                    true
                }
            });
            if changed {
                win().call("setBackdrop", args![theme, kind, strength, r, g, b]);
            }
        }
    }
}

/// The system's theme or the chosen one is another now (`theme.rs`).
pub fn themed() {
    NOW.with_borrow(|l| apply(l, false));
}

fn store(key: &str, value: &impl Serialize) {
    if let Ok(text) = serde_json::to_string(value) {
        win().get("localStorage").call("setItem", args![key, text]);
    }
}

fn read<T: for<'a> Deserialize<'a> + Default>(key: &str) -> T {
    let text = win().get("localStorage").call("getItem", args![key]).text();
    serde_json::from_str(&text).unwrap_or_default()
}

fn edit(change: impl FnOnce(&mut Look)) {
    let look = NOW.with_borrow_mut(|l| {
        change(l);
        l.clone()
    });
    store(LOOK, &look);
    apply(&look, true);
    show_look();
}

fn pressed(kind: &str, value: &str) {
    pressed_at(kind, value, true);
}

fn pressed_at(kind: &str, value: &str, slides: bool) {
    for b in doc().all(&format!("#settingsPanel [data-set=\"{kind}\"]")) {
        let on = b.at("dataset.value").text() == value;
        let want = if on { "true" } else { "false" };
        if b.call("getAttribute", args!["aria-pressed"]).text() != want {
            b.call("setAttribute", args!["aria-pressed", want]);
            b.class("text-white", on);
        }
        if on && b.at("className").text().contains("lg-seg-btn") {
            let holder = b.get("parentElement").str("id");
            super::controls::segmented_thumb_at(&holder, &b, "purple", slides);
        }
    }
}

fn colour_field(name: &str, colour: &str) {
    let field = id(name);
    if doc().get("activeElement").str("id") != name && field.str("value") != colour {
        field.set("value", colour);
    }
    let dot = id(&format!("{name}Dot")).get("style");
    if dot.str("backgroundColor") != colour {
        dot.set("backgroundColor", colour);
    }
}

fn percent(name: &str, value: f64) {
    let field = id(name);
    let num = num_text(value);
    if field.str("value") != num {
        field.set("value", value);
    }
    let text = format!("{value:.0} %");
    let out = id(&format!("{name}Val"));
    if out.str("textContent") != text {
        out.set("textContent", text);
    }
}

fn show_look() {
    show_look_at(true);
}

fn show_look_at(slides: bool) {
    let look = NOW.with_borrow(Clone::clone);
    pressed_at("theme", &look.theme, slides);
    pressed_at("accent", &look.accent, slides);
    pressed_at("graph", &look.graph, slides);
    colour_field("settingsAccent", &look.accent);
    percent("settingsGlass", look.glass);
    id("settingsGraphOwn").class("hidden", look.graph != "own");
    for (name, colour) in ["Left", "Right", "Target", "Net"].iter().zip(&look.lines) {
        colour_field(&format!("settingsGraph{name}"), colour);
    }
    for (mark, colour) in doc().all("#settingsGraph .mine").into_iter().zip(&look.lines) {
        mark.get("style").set("backgroundColor", colour.as_str());
    }
    for (i, (theme, name)) in THEMES.into_iter().enumerate() {
        pressed_at(&format!("picture-{theme}"), &look.picture[i], slides);
        percent(&format!("settings{name}Strength"), look.strength[i]);
        colour_field(&format!("settings{name}Colour"), &look.colour[i]);
        let preview = id(&format!("settings{name}Preview")).get("style");
        preview.set("backgroundColor", look.colour[i].as_str());
        preview.set("color", if i == 0 { "#2e3436" } else { "#ffffff" });
    }
}

// ---- the sound engine ----

/// What follows the effects.
pub fn output() -> Output {
    SOUND.with_borrow(|s| Output {
        headroom_db: s.headroom, mono: s.mono, swap: s.swap, invert: s.invert, delay_ms: s.delay,
        limit: Limit { threshold_db: s.threshold, ratio: s.ratio, attack_ms: s.attack, release_ms: s.release, make_up: s.make_up },
    })
}

/// Desired background callback block size from Power efficiency settings (`0` = keep foreground size).
pub fn bg_block() -> usize {
    SOUND.with_borrow(|s| match s.power_mode.as_str() {
        "balanced" => 512,
        "max" => 1024,
        _ => 0,
    })
}

/// The number fields: their limits are those of the markup.
fn numbers(s: &mut Saved) -> [(&'static str, &mut f64); 7] {
    let [left, right] = &mut s.delay;
    [
        ("settingsCeiling", &mut s.threshold), ("settingsRatio", &mut s.ratio), ("settingsAttack", &mut s.attack), ("settingsRelease", &mut s.release),
        ("settingsHeadroom", &mut s.headroom), ("settingsDelayL", left), ("settingsDelayR", right),
    ]
}

fn checks(s: &mut Saved) -> [(&'static str, &mut bool); 5] {
    let [left, right] = &mut s.invert;
    [("settingsMono", &mut s.mono), ("settingsSwap", &mut s.swap), ("settingsInvertL", left), ("settingsInvertR", right), ("settingsMakeUp", &mut s.make_up)]
}

fn read_sound() {
    let mut s = SOUND.with_borrow(Clone::clone);
    for (name, value) in numbers(&mut s) {
        let el = id(name);
        let v = parse_float(&el.str("value"));
        if v.is_finite() {
            *value = v.clamp(parse_float(&el.str("min")), parse_float(&el.str("max")));
        }
    }
    for (name, value) in checks(&mut s) {
        *value = checked(name);
    }
    let pm = value_of("settingsPowerMode");
    s.power_mode = match pm.as_str() {
        "off" | "balanced" | "max" => pm,
        _ => "max".into(),
    };
    keep_sound(s);
}

fn keep_sound(s: Saved) {
    store(OUTPUT, &s);
    SOUND.set(s);
    engine::schedule();
    show_sound();
}

/// Shows in one field what another has: a select with its choices, a number, a slider.
pub fn mirror(ours: &str, theirs: &str) {
    let (ours, theirs) = (id(ours), id(theirs));
    let (list, wanted) = (ours.get("options"), theirs.get("options"));
    // Another list of listeners can be as long as the last.
    let same = || list.len() == wanted.len() && list.iter().zip(wanted.iter()).all(|(a, b)| a.str("value") == b.str("value") && a.str("textContent") == b.str("textContent").trim());
    if wanted.some() && !same() {
        ours.set("textContent", "");
        for o in wanted.iter() {
            if let Ok(copy) = win().get("Option").construct(args![o.str("textContent").trim(), o.str("value")]) {
                ours.call("appendChild", args![copy]);
            }
        }
    }
    if doc().get("activeElement") != ours || wanted.some() {
        ours.set("value", theirs.get("value"));
    }
}

/// What was chosen here is chosen there, as if by hand.
pub fn mirrored(ours: &str, theirs: &str) {
    let el = id(theirs);
    el.set("value", value_of(ours));
    persist::announce(&el);
}

/// The same choice as in another place of the page.
const MIRRORS: [(&str, &str); 3] = [("settingsIrLatency", "liveIrLatencySelect"), ("settingsBlock", "liveLatencyHintSelect"), ("settingsWindow", "brirTimeWindow")];

fn show_sound() {
    let mut s = SOUND.with_borrow(Clone::clone);
    let power_mode = s.power_mode.clone();
    for (name, value) in numbers(&mut s) {
        if doc().get("activeElement").str("id") != name {
            let text = num_text(*value);
            let el = id(name);
            if el.str("value") != text {
                el.set("value", text);
            }
        }
    }
    for (name, value) in checks(&mut s) {
        let el = id(name);
        if el.bool("checked") != *value {
            el.set("checked", *value);
        }
    }
    let pm = id("settingsPowerMode");
    if pm.truthy() && pm.str("value") != power_mode {
        pm.set("value", power_mode.as_str());
    }
    let lim = id("settingsLimiter");
    let lim_on = engine().bool("limiterEnabled");
    if lim.bool("checked") != lim_on {
        lim.set("checked", lim_on);
    }
    for (ours, theirs) in MIRRORS {
        mirror(ours, theirs);
    }
    let summary = format!("Now: {} · {}", id("liveLatencyReadout").str("textContent").trim(), id("audioCtxRateBadge").str("textContent").trim());
    let eng = id("settingsEngine");
    if eng.str("textContent") != summary {
        eng.set("textContent", summary);
    }
}

fn sync_page(which: &str) {
    match which {
        "look" => show_look_at(false),
        "sound" => show_sound(),
        _ => {}
    }
}

fn page_at(which: &str, slides: bool) {
    for (name, el) in PAGES {
        let hide = name != which;
        let node = id(el);
        if node.bool("hidden") != hide {
            node.set("hidden", hide);
        }
    }
    datasets::shown(which == "data");
    if which == "backup" { snapshots::show() } else { snapshots::hide() }
    pressed_at("page", which, slides);
}

/// Over the page, which stays as it is behind it.
fn open(on: bool) {
    let layer = id("settingsSection");
    if layer.get("classList").call("contains", args!["hidden"]).truthy() != on {
        return;
    }
    layer.class("hidden", !on);
    id("settingsBtn").call("setAttribute", args!["aria-expanded", if on { "true" } else { "false" }]);
    if on {
        win().call("warmBackdrop", &[]);
        shown();
    } else {
        datasets::shown(false);
        snapshots::hide();
        // Release expanded licence text DOM when closing Settings.
        let (button, text) = (id("settingsLicence"), id("settingsLicenceText"));
        if button.call("getAttribute", args!["aria-expanded"]).text() == "true" {
            button.call("setAttribute", args!["aria-expanded", "false"]);
            button.set("textContent", "Read the licence");
            text.class("hidden", true);
            text.set("textContent", "");
        }
        // A number that is still being written counts.
        doc().get("activeElement").call("blur", &[]);
    }
}

/// Sync only the active Settings tab right away (no 60 ms double-layout timer).
fn shown() {
    let active = PAGES.into_iter().find(|(_, el)| !id(el).bool("hidden")).map_or("look", |o| o.0);
    page_at(active, false);
    sync_page(active);
}

fn chosen(kind: &str, value: &str) {
    match kind {
        "page" => {
            page_at(value, true);
            sync_page(value);
        }
        "theme" => edit(|l| l.theme = value.into()),
        "accent" => edit(|l| l.accent = value.into()),
        "graph" => edit(|l| {
            // Your own begin with what was there.
            if let ("own", Some(w)) = (value, colourway(&l.graph)) {
                l.lines = w[dark() as usize].0.map(Into::into);
            }
            l.graph = value.into();
            if let Some(accent) = accent_of(value) {
                l.accent = accent.into();
            }
        }),
        "picture-light" | "picture-dark" => {
            let i = (kind == "picture-dark") as usize;
            if value == "file" && FILES.with_borrow(|f| f[i].is_none()) {
                id(&format!("settings{}File", THEMES[i].1)).call("click", &[]);
                return;
            }
            edit(|l| l.picture[i] = value.into());
        }
        _ => {}
    }
}

fn key_of(i: usize) -> String {
    format!("background:{}", THEMES[i].0)
}

fn use_picture(i: usize, file: J) {
    FILES.with_borrow_mut(|f| f[i] = Some(file.clone()));
    win().call("persistIdbPut", args!["files", key_of(i), file]);
    edit(|l| l.picture[i] = "file".into());
}

/// Within the limits of its fields, whoever wrote it.
fn limited(mut s: Saved) -> Saved {
    for (name, value) in numbers(&mut s) {
        let el = id(name);
        *value = value.clamp(parse_float(&el.str("min")), parse_float(&el.str("max")));
    }
    s
}

/// Before the first picture of the page: nothing is to change its colour after it.
pub fn begin() {
    let look: Look = read(LOOK);
    take(look != Look::default());
}

/// The store has other settings now.
pub fn read_again() {
    FILES.set([None, None]);
    LAST_THEME.set(String::new());
    LAST_BACKDROPS.set([None, None]);
    take(true);
    show_look_at(false);
    show_sound();
    engine::schedule();
}

fn take(pictures: bool) {
    NOW.set(read(LOOK));
    SOUND.set(limited(read(OUTPUT)));
    let look = NOW.with_borrow(Clone::clone);
    apply(&look, pictures);
    show_sound();
    if look.picture.iter().any(|p| p == "file") {
        spawn(async move {
            for i in 0..2 {
                let file = win().ask("persistIdbGet", args!["files", key_of(i)]).await.unwrap_or(NULL);
                FILES.with_borrow_mut(|f| f[i] = file.truthy().then_some(file));
            }
            NOW.with_borrow(|l| apply(l, true));
        });
    }
}

pub fn init() {
    let section = id("settingsSection");
    id("settingsBtn").on("click", |_| open(true));
    id("settingsClose").on("click", |_| open(false));
    doc().on("keydown", |e| if e.str("key") == "Escape" {
        open(false);
    });
    section.on("click", |e| {
        // Beside the panel.
        if e.at("target.id").text() == "settingsSection" {
            return open(false);
        }
        let b = e.get("target").call("closest", args!["[data-set]"]);
        if b.truthy() {
            chosen(&b.at("dataset.set").text(), &b.at("dataset.value").text());
        }
    });
    for (name, set) in [
        ("settingsAccent", (|l, c| l.accent = c) as fn(&mut Look, String)),
        ("settingsGraphLeft", |l, c| l.lines[0] = c),
        ("settingsGraphRight", |l, c| l.lines[1] = c),
        ("settingsGraphTarget", |l, c| l.lines[2] = c),
        ("settingsGraphNet", |l, c| l.lines[3] = c),
        ("settingsLightColour", |l, c| l.colour[0] = c),
        ("settingsDarkColour", |l, c| l.colour[1] = c),
    ] {
        id(name).on("change", move |_| match hex(&value_of(name)) {
            Some(c) => {
                edit(|l| set(l, c));
                show_look();
            }
            None => {
                toast("A colour is written as #rrggbb, for example #38bdf8.", "warn");
                show_look();
            }
        });
    }
    for (name, set) in [
        ("settingsGlass", (|l, v| l.glass = v) as fn(&mut Look, f64)),
        ("settingsLightStrength", |l, v| l.strength[0] = v),
        ("settingsDarkStrength", |l, v| l.strength[1] = v),
    ] {
        id(name).on("input", move |_| {
            let v = parse_float(&value_of(name));
            if v.is_finite() {
                edit(|l| set(l, v));
            }
        });
    }
    for (i, (_, name)) in THEMES.into_iter().enumerate() {
        files::file_input(&format!("settings{name}File"), move |files| use_picture(i, files.idx(0)));
    }
    id("settingsLookReset").on("click", |_| edit(|l| *l = Look::default()));
    // ---- sound
    id("settingsSound").on("change", |e| {
        let name = e.at("target.id").text();
        if name == "settingsLimiter" {
            id("audioLimiterBtn").call("click", &[]);
            return show_sound();
        }
        if let Some((ours, theirs)) = MIRRORS.into_iter().find(|m| m.0 == name) {
            mirrored(ours, theirs);
            return show_sound();
        }
        read_sound();
    });
    id("settingsSoundReset").on("click", |_| keep_sound(Saved::default()));
    // ---- about
    id("settingsLicence").on("click", |_| {
        let (button, text) = (id("settingsLicence"), id("settingsLicenceText"));
        let open = button.call("getAttribute", args!["aria-expanded"]).text() != "true";
        button.call("setAttribute", args!["aria-expanded", if open { "true" } else { "false" }]);
        button.set("textContent", if open { "Hide the licence" } else { "Read the licence" });
        text.class("hidden", !open);
        if open && text.str("textContent").is_empty() {
            spawn(async move {
                let answer = win().ask("fetch", args!["LICENSE"]).await;
                let body = match answer {
                    Ok(r) if r.bool("ok") => r.ask("text", &[]).await.map(|t| t.text()).unwrap_or_default(),
                    _ => "The licence's text is not in this copy of the app. It is at https://www.gnu.org/licenses/agpl-3.0.html".into(),
                };
                text.set("textContent", body);
            });
        }
    });
    id("settingsOthers").on("click", |_| {
        win().call("openLink", args!["own:THIRD-PARTY-LICENSES.txt"]);
    });
    text_of("settingsVersion", &doc().find(".rail-logo").at("dataset.name").text());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_accent_can_be_read() {
        for c in ["#ff45fc", "#a78bfa", "#38bdf8", "#2dd4bf", "#34d399", "#fbbf24", "#fb7185", "#94a3b8", "#56b4e9", "#ffffff", "#000000", "#ffff00"] {
            assert!(contrast(&readable(c, "#ffffff", "#000000"), "#ffffff") >= 4.5, "{c} under white text");
            assert!(contrast(&readable(c, "#ececec", "#000000"), "#ececec") >= 4.5, "{c} as text, light");
            assert!(contrast(&readable(c, "#1e1e1e", "#ffffff"), "#1e1e1e") >= 4.5, "{c} as text, dark");
        }
        assert!((contrast("#000000", "#ffffff") - 21.0).abs() < 1e-9);
    }

    #[test]
    fn colours_are_read_as_people_write_them() {
        assert_eq!(hex(" #38BDF8 ").as_deref(), Some("#38bdf8"));
        assert_eq!(hex("fa0").as_deref(), Some("#ffaa00"));
        assert!(hex("#12345").is_none() && hex("blue").is_none() && hex("").is_none());
        assert_eq!((rgb("#38bdf8"), mix("#000000", "#ffffff", 0.5).as_str()), ([0x38, 0xbd, 0xf8], "#808080"));
        for name in ["ocean", "ember", "forest", "mono", "safe"] {
            let ways = colourway(name).unwrap();
            assert!(ways.iter().flat_map(|w| w.0.iter().chain(&w.1)).all(|c| hex(c).as_deref() == Some(c)), "{name}");
        }
        assert!(colourway("classic").is_none());
    }

    #[test]
    fn what_was_saved_before_a_field_existed_still_counts() {
        let look: Look = serde_json::from_str(r##"{"accent":"#38bdf8"}"##).unwrap();
        assert_eq!(look, Look { accent: "#38bdf8".into(), ..Look::default() });
        let s: Saved = serde_json::from_str(r#"{"mono":true}"#).unwrap();
        assert_eq!(s, Saved { mono: true, ..Saved::default() });
    }
}
