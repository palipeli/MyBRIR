//! The Headphones tab beside the graph: AutoEq's measurements (`crates/headphones`). Who chooses one has it in the headphone slot,
//! without the diffuse-field response of the rig it was measured on, for that is how the slot wants it.
//!
//! Of the list only the rows in sight are elements. All 4,900 would be 15,000 nodes, more than three times the rest of the page.

use std::cell::{Cell, RefCell};

use headphones::{Form, FORMS, POINTS};

use super::{controls, files, persist, undo};
use crate::{args, arr, html, js::*, obj, picture, room_preview};

/// Height of a row, as in `app.css`.
const ROW: f64 = 30.0;
/// Rows beyond the visible ones at each end, so that a scrolled list has them before they are seen.
const MORE: usize = 14;
const FORM_KEY: &str = "mybrirHeadphoneForm";
/// Between the parts of a label. What is in the slot is known by its label, also after an undo or a restart.
const DOT: &str = " · ";

struct Row {
    el: J,
    name: J,
    info: J,
    /// Its place in what was found.
    shows: Option<usize>,
}

struct Tab {
    host: J,
    within: J,
    rows: Vec<Row>,
    found: Vec<u16>,
    form: Option<Form>,
    /// The rows say something else now, also those that stay.
    stale: bool,
    /// Seen at the last layout.
    seen: bool,
    /// The measurement in the slot, and the label that it was known by.
    chosen: Option<usize>,
    label: String,
}

thread_local! {
    static TAB: RefCell<Option<Tab>> = const { RefCell::new(None) };
    /// Where the list is to be after the next layout: on a row that was chosen by a key.
    static SHOW: Cell<Option<usize>> = const { Cell::new(None) };
}

fn label(index: usize) -> String {
    let (m, r) = (headphones::model_of(index), headphones::measurement(index));
    [m.name, r.source, r.rig].join(DOT)
}

fn by_label(label: &str) -> Option<usize> {
    let mut parts = label.rsplitn(3, DOT);
    let (rig, source, name) = (parts.next()?, parts.next()?, parts.next()?);
    let models = (0..headphones::models()).map(headphones::model).filter(|m| m.name == name);
    models.flat_map(|m| m.first..m.first + m.count).find(|&i| {
        let r = headphones::measurement(i);
        r.source == source && r.rig == rig
    })
}

/// Into the analyzer, and kept for the next visit like a file of the user's.
fn load(index: usize) {
    let hundredth = |x: f64| (x * 100.0).round() / 100.0;
    let points: Vec<(f64, f64)> = headphones::compensated(index).iter().enumerate().map(|(i, db)| (hundredth(headphones::frequency(i)), hundredth(*db as f64))).collect();
    let label = label(index);
    undo::as_step(&format!("Headphone {}", headphones::model_of(index).name), || files::set_iem(&points, &label));
    let text: String = points.iter().map(|(f, db)| format!("{f:.2}\t{db:.2}\n")).collect();
    match win().get("File").construct(args![arr![text], label, obj! { "type" => "text/plain" }]) {
        Ok(file) => persist::keep_files("iem", &arr![file], NULL),
        Err(e) => warn("The headphone is not kept for the next start:", &e),
    }
}

/// `by`: rows down or up from the chosen one; none is before the first.
fn step(by: isize) {
    let next = TAB.with_borrow(|t| {
        let t = t.as_ref()?;
        let now = t.chosen.and_then(|c| t.found.iter().position(|&m| { let m = headphones::model(m as usize); (m.first..m.first + m.count).contains(&c) }));
        let to = now.map_or(if by > 0 { 0 } else { -1 }, |n| n as isize + by);
        let to = usize::try_from(to).ok().filter(|&t_| t_ < t.found.len())?;
        Some((to, headphones::model(t.found[to] as usize).first))
    });
    if let Some((row, measurement)) = next {
        SHOW.set(Some(row));
        load(measurement);
    }
}

fn search() {
    let query = value_of("hpSearch");
    id("hpClear").set("hidden", query.is_empty());
    let n = TAB.with_borrow_mut(|t| {
        let t = t.as_mut()?;
        t.found = headphones::search(&query, t.form);
        t.stale = true;
        t.within.get("style").set("height", format!("{}px", t.found.len() as f64 * ROW));
        t.host.set("scrollTop", 0);
        Some(t.found.len())
    }).unwrap_or(0);
    text_of("hpCount", &format!("{} model{}", super::brir::locale(n as f64), if n == 1 { "" } else { "s" }));
    id("hpNone").set("hidden", n > 0);
}

fn new_row(within: &J) -> Row {
    let el = create("button");
    el.call("setAttribute", args!["type", "button"]);
    el.call("setAttribute", args!["role", "option"]);
    el.call("setAttribute", args!["tabindex", "-1"]);
    let (name, info) = (create("span"), create("small"));
    el.call("append", args![&name, &info]);
    within.call("appendChild", args![&el]);
    Row { el, name, info, shows: None }
}

impl Tab {
    fn fill(&mut self, row: usize, at: Option<usize>) {
        let r = &mut self.rows[row];
        if r.shows.is_some() != at.is_some() {
            r.el.set("hidden", at.is_none());
        }
        let moved = r.shows != at;
        r.shows = at;
        let Some(at) = at else { return };
        let number = self.found[at] as usize;
        let m = headphones::model(number);
        if moved {
            r.el.get("style").set("top", format!("{}px", at as f64 * ROW));
        }
        r.name.set_text(m.name);
        let first = headphones::measurement(m.first).source;
        r.info.set_text(&if m.count > 1 { format!("{first} +{}", m.count - 1) } else { first.to_string() });
        r.el.call("setAttribute", args!["data-model", number as u32]);
        let on = self.chosen.is_some_and(|c| (m.first..m.first + m.count).contains(&c));
        r.el.call("setAttribute", args!["aria-selected", if on { "true" } else { "false" }]);
    }
}

/// Nobody looks at the list any more: its rows go, and are made again when it is opened. True if there were any.
pub fn leave() -> bool {
    TAB.with_borrow_mut(|t| {
        let Some(t) = t.as_mut().filter(|t| !t.rows.is_empty() && (!t.seen || id("headphonePanel").get("hidden").truthy())) else { return false };
        t.seen = false;
        t.rows.drain(..).for_each(|r| drop(r.el.call("remove", &[])));
        true
    })
}

/// After each layout: the rows that have come into sight. True if something has changed.
pub fn settle() -> bool {
    let opened = TAB.with_borrow_mut(|t| {
        let t = t.as_mut()?;
        let height = t.host.f64("clientHeight");
        let seen = height >= 1.0;
        let opened = seen && !std::mem::replace(&mut t.seen, seen);
        if !seen {
            return None;
        }
        if let Some(row) = SHOW.take() {
            let (top, at) = (t.host.f64("scrollTop"), row as f64 * ROW);
            if at < top || at + ROW > top + height {
                t.host.set("scrollTop", (at - (height - ROW) / 2.0).max(0.0));
            }
        }
        let wanted = (height / ROW).ceil() as usize + 1 + 2 * MORE;
        while t.rows.len() < wanted {
            t.rows.push(new_row(&t.within));
            t.stale = true;
        }
        let pool = t.rows.len();
        let from = ((t.host.f64("scrollTop") / ROW) as usize).saturating_sub(MORE);
        let to = (from + pool).min(t.found.len());
        let (stale, mut any) = (std::mem::take(&mut t.stale), false);
        for row in 0..pool {
            // The one place among those wanted that this row takes, whatever the list was scrolled by: the others stay as they are.
            let at = from + (row + pool - from % pool) % pool;
            let at = (at < to).then_some(at);
            if stale || t.rows[row].shows != at {
                t.fill(row, at);
                any = true;
            }
        }
        Some((opened, any))
    });
    match opened {
        Some((true, _)) => {
            show_form(false);
            // Who opens it searches.
            id("hpSearch").call("focus", &[]);
            true
        }
        Some((_, any)) => any,
        None => false,
    }
}

/// `slides`: the mark goes to its place with a movement. When the tab opens it is there at once: the picture that slides in is taken with the first frame, and
/// the mark was missing in it until the end.
fn show_form(slides: bool) {
    id("hpForms").find(".lg-seg-thumb").get("style").set("transition", if slides { "" } else { "none" });
    let form = TAB.with_borrow(|t| t.as_ref().and_then(|t| t.form));
    let value = form.map_or(String::new(), |f| (f as u8).to_string());
    for b in id("hpForms").all("[data-form]") {
        let on = b.at("dataset.form").text() == value;
        b.call("setAttribute", args!["aria-pressed", if on { "true" } else { "false" }]);
        if on {
            controls::segmented_thumb("hpForms", &b, "purple");
        }
    }
}

fn set_form(value: &str) {
    let form = value.parse::<usize>().ok().and_then(|i| FORMS.get(i).copied());
    TAB.with_borrow_mut(|t| {
        if let Some(t) = t {
            t.form = form;
        }
    });
    win().get("localStorage").call("setItem", args![FORM_KEY, value]);
    show_form(true);
    search();
}

/// What is taken out and what is left, on the points of the Room's preview.
fn sketch(index: usize) -> String {
    let at = |c: &headphones::Curve, f: f64| {
        let x = ((f / 20.0).ln() / 1.01f64.ln()).clamp(0.0, (POINTS - 1) as f64);
        // The mean of what lies between two points of the picture.
        let (a, b) = ((x - 2.0).max(0.0) as usize, (x + 2.0).min((POINTS - 1) as f64) as usize);
        c[a..=b].iter().sum::<f32>() as f64 / (b - a + 1) as f64
    };
    let of = |c: headphones::Curve| (0..room_preview::POINTS).map(|i| at(&c, room_preview::freq(i))).collect::<Vec<_>>();
    let (raw, ear) = (headphones::raw(index), headphones::field_curve(headphones::measurement(index).field));
    room_preview::curves(&[("pv-raw", of(raw)), ("pv-ear", of(ear)), ("pv-room", of(headphones::compensated(index)))])
}

/// The tab follows the slot, whoever has changed that.
pub fn sync() {
    let s = state();
    let loaded = s.bool("iemLoaded");
    let now = if loaded { s.str("iemLabel") } else { String::new() };
    let Some(Some(chosen)) = TAB.with_borrow_mut(|t| {
        let t = t.as_mut()?;
        if t.label == now {
            return Some(None);
        }
        t.chosen = by_label(&now);
        t.label = now.clone();
        t.stale = true;
        Some(Some(t.chosen))
    }) else { return };
    id("hpUnload").set("hidden", !loaded);
    id("hpAutoEq").set("disabled", !loaded);
    let select = id("hpMeasurement");
    select.set("hidden", chosen.is_none());
    id("headphonePreviewBox").set("hidden", chosen.is_none());
    let about = id("hpAbout");
    let Some(index) = chosen else {
        text_of("hpName", if loaded { &now } else { "No headphone chosen" });
        about.set("textContent", if loaded {
            "Loaded from a file of your own, which is taken to be without a rig's ear already."
        } else {
            "Choose one above. The diffuse-field response of the rig it was measured on is taken out, and it goes into the analyzer."
        });
        about.set("title", "");
        return;
    };
    let (m, r) = (headphones::model_of(index), headphones::measurement(index));
    let field = headphones::field(r.field);
    text_of("hpName", m.name);
    let options: String = (m.first..m.first + m.count).map(|i| {
        let r = headphones::measurement(i);
        html::option(&i.to_string(), &html::escape(&format!("{}{DOT}{}", r.source, r.rig)), &index.to_string())
    }).collect();
    select.set("innerHTML", options);
    select.set("value", index.to_string());
    select.set("disabled", m.count < 2);
    about.set("textContent", format!("Diffuse field taken out: {}", field.name));
    about.set("title", format!("{}. {}.", field.about, field.from));
    if let Some(host) = id("hpPreview").to::<web_sys::Element>() {
        picture::show(&host, sketch(index));
    }
}

pub fn init() {
    let (host, within) = (id("hpList"), id("hpRows"));
    if !host.some() {
        return;
    }
    let saved = win().get("localStorage").call("getItem", args![FORM_KEY]).text();
    let form = saved.parse::<usize>().ok().and_then(|i| FORMS.get(i).copied());
    TAB.set(Some(Tab { host: host.clone(), within: within.clone(), rows: Vec::new(), found: Vec::new(), form, stale: true, seen: false, chosen: None, label: String::new() }));
    search();
    let mut names: Vec<&str> = headphones::sources().collect();
    let last = names.pop().unwrap_or_default();
    text_of("hpSources", &format!("{} and {last}", names.join(", ")));

    let field = id("hpSearch");
    field.on("input", |_| search());
    field.on("keydown", |e| {
        match e.str("key").as_str() {
            "ArrowDown" => step(1),
            "ArrowUp" => step(-1),
            "Escape" if !value_of("hpSearch").is_empty() => clear(),
            _ => return,
        }
        e.call("preventDefault", &[]);
        e.call("stopPropagation", &[]);
    });
    host.on("keydown", |e| {
        match e.str("key").as_str() {
            "ArrowDown" => step(1),
            "ArrowUp" => step(-1),
            _ => return,
        }
        e.call("preventDefault", &[]);
    });
    id("hpClear").on("click", |_| clear());
    id("hpForms").on("click", |e| {
        let b = e.get("target").call("closest", args!["[data-form]"]);
        if b.some() {
            set_form(&b.at("dataset.form").text());
        }
    });
    within.on("click", |e| {
        let row = e.get("target").call("closest", args!["[data-model]"]);
        if let Ok(number) = row.at("dataset.model").text().parse::<usize>() {
            load(headphones::model(number).first);
        }
    });
    id("hpMeasurement").on("change", |_| {
        if let Ok(index) = value_of("hpMeasurement").parse::<usize>() {
            load(index);
        }
    });
    id("hpUnload").on("click", |_| {
        id("unloadIemBtn").call("click", &[]);
    });
    id("hpAutoEq").on("click", |_| {
        id("graphAutoEqBtn").call("click", &[]);
    });
}

fn clear() {
    let field = id("hpSearch");
    field.set("value", "");
    search();
    field.call("focus", &[]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_lead_back() {
        for i in (0..headphones::measurements()).step_by(7) {
            assert_eq!(by_label(&label(i)), Some(i), "{}", label(i));
        }
        assert_eq!(by_label("my own file.txt"), None);
        assert_eq!(by_label(""), None);
    }
}
