//! Strength and frequency range of Auto EQ: what they allow the fit (`Plan`), and their controls in the Parametric EQ panel.
//! In the middle, with all frequencies, Auto EQ does to the last digit what it did before there were any.

use std::cell::{Cell, RefCell};

use ash_core::analyzer::Reach;
use serde::{Deserialize, Serialize};

use super::{corrections, graph, undo};
use crate::{args, graph_render, js::*};

pub const KEY: &str = "mybrirAutoEq";
/// The whole range, in Hz.
pub const ALL: (f64, f64) = (20.0, 20000.0);
const MIDDLE: f64 = 50.0;
/// The ends are at least this far apart, as a ratio.
const APART: f64 = 1.5;

/// What the user wants.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Wish {
    /// 0 to 100.
    pub strength: f64,
    pub low: f64,
    pub high: f64,
}

impl Default for Wish {
    fn default() -> Wish {
        Wish { strength: MIDDLE, low: ALL.0, high: ALL.1 }
    }
}

/// What a fit may do. There are two of them: the usual one, a few broad filters, and the exact one, which goes on from there with more and narrower filters
/// where something is still missing. The strength leads from one to the other (`corrections::Path`); below the middle the usual filters are weaker.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plan {
    pub reach: Reach,
    /// dB within which a point is met, and what a filter costs.
    pub near: f64,
    pub cost: f64,
    /// The most filters, if there are not more already.
    pub most: usize,
    /// Another one has to bring the loss down to this share.
    pub better: f64,
    /// Up to 4, 12 and 16 kHz, and above.
    pub weights: [f64; 4],
    /// Every how many points of the graph one is looked at.
    pub step: usize,
    /// Filters with less gain are left out.
    pub least: f64,
}

impl Wish {
    pub fn whole(&self) -> bool {
        self.low <= ALL.0 && self.high >= ALL.1
    }

    pub fn within(&self, f: f64) -> bool {
        self.whole() || (self.low..=self.high).contains(&f)
    }

    /// Below the middle: how much of the way to the target the usual filters go.
    pub fn share(&self) -> f64 {
        if self.strength >= MIDDLE { 1.0 } else { 0.2 + 0.8 * self.strength.max(0.0) / MIDDLE }
    }

    /// Above it: how far on the way from the usual fit to the exact one.
    pub fn further(&self) -> f64 {
        ((self.strength.min(100.0) - MIDDLE) / MIDDLE).max(0.0)
    }

    /// Within the range.
    fn reach(&self, r: Reach) -> Reach {
        let low = r.low.max(self.low);
        Reach { low, high: r.high.min(self.high).max(low * 1.01), high_shelf: r.high_shelf.min(self.high).max(low * 1.01), ..r }
    }

    pub fn usual(&self) -> Plan {
        Plan { reach: self.reach(Reach::default()), near: 0.75, cost: 0.015, most: 8, better: 0.97, weights: [1.0, 0.65, 0.28, 0.04], step: 8, least: 0.25 }
    }

    pub fn exact(&self) -> Plan {
        let reach = Reach { high: 16000.0, high_shelf: 14000.0, q: 7.0, q_treble: 6.0, q_shelf: 1.4, ..Reach::default() };
        Plan { reach: self.reach(reach), near: 0.25, cost: 0.002, most: 20, better: 0.995, weights: [1.0, 1.0, 0.6, 0.15], step: 4, least: 0.1 }
    }
}

/// Kind, frequency, gain and Q.
pub type Filter = [f64; 4];

/// Kept: the wish; the filters that Auto EQ wrote last, which are its own for as long as they are like that; and those that were in their
/// place before it ran the first time. Each run begins with these, so what comes out depends on the wish alone, not on the way to it.
#[derive(Clone, Default, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    #[serde(flatten)]
    wish: Wish,
    own: Vec<Filter>,
    base: Vec<Filter>,
}

/// What is on its way: until the hand lets go, or the keys rest.
enum Change {
    /// With the step back that it will be.
    Strength(Option<undo::Open>),
    Range,
}

/// An end of the range that is held: the upper one or not, and how far the hand is beside the middle of its knob.
#[derive(Clone, Copy)]
struct Held {
    high: bool,
    off: f64,
}

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
    static HELD: Cell<Option<Held>> = const { Cell::new(None) };
    /// And the wish before it.
    static CHANGE: RefCell<Option<(Change, Wish)>> = const { RefCell::new(None) };
    /// The filters are its own, as it was when that was looked at last: then the strength takes them along, and the note speaks of them.
    static ITS: Cell<bool> = const { Cell::new(false) };
    /// Something is to be shown with the next frame.
    static WAITS: Cell<bool> = const { Cell::new(false) };
    static SOON: Cell<Option<gloo_timers::callback::Timeout>> = const { Cell::new(None) };
}

pub fn wish() -> Wish {
    KEPT.with_borrow(|k| k.wish)
}

/// Its own filters, and those before them.
pub fn own() -> (Vec<Filter>, Vec<Filter>) {
    KEPT.with_borrow(|k| (k.own.clone(), k.base.clone()))
}

/// What it has made of what, and how well it went.
pub fn made(own: Vec<Filter>, base: Vec<Filter>, count: usize, left: f64) {
    KEPT.with_borrow_mut(|k| (k.own, k.base) = (own, base));
    ITS.set(true);
    tell(count, left);
    // A strength on its way is kept when it has arrived.
    if CHANGE.with_borrow(Option::is_none) {
        save();
    }
}

fn tell(count: usize, left: f64) {
    text_of("autoEqNote", &format!("{count} filter{}, {} dB from the target", if count == 1 { "" } else { "s" }, fix(left, 2)));
}

/// For the next start, and for the undo steps: those hold the filters, and the bar belongs to them.
fn save() {
    if let Ok(text) = KEPT.with_borrow(serde_json::to_string) {
        state().set("autoEq", text.as_str());
        win().get("localStorage").call("setItem", args![KEY, text]);
    }
}

fn hertz(f: f64) -> String {
    if f < 1000.0 { format!("{f:.0} Hz") } else { format!("{} kHz", num_text((f / 100.0).round() / 10.0)) }
}

/// To three digits: less than a pixel of the bar, so that a knob glides with the hand.
fn round_hertz(f: f64) -> f64 {
    let digits = if f < 100.0 { 10.0 } else if f < 1000.0 { 1.0 } else if f < 10000.0 { 0.1 } else { 0.01 };
    (f * digits).round() / digits
}

/// Place in the range as a share of its length, and back.
fn place(f: f64) -> f64 {
    (f / ALL.0).ln() / (ALL.1 / ALL.0).ln()
}

fn at(share: f64) -> f64 {
    ALL.0 * (ALL.1 / ALL.0).powf(share.clamp(0.0, 1.0))
}

/// One end elsewhere, as far as the other one lets it.
fn moved(w: Wish, high: bool, f: f64) -> Wish {
    let f = round_hertz(f);
    if high { Wish { high: f.clamp(round_hertz(w.low * APART), ALL.1), ..w } } else { Wish { low: f.clamp(ALL.0, round_hertz(w.high / APART)), ..w } }
}

fn name(strength: f64) -> &'static str {
    match strength {
        s if s < 20.0 => "Gentle",
        s if s < 45.0 => "Soft",
        s if s <= 55.0 => "Balanced",
        s if s <= 80.0 => "Strong",
        _ => "Exact",
    }
}

fn show() {
    let w = wish();
    id("autoEqStrength").set("value", w.strength);
    text_of("autoEqStrengthText", name(w.strength));
    text_of("autoEqRangeText", &if w.whole() { "All".to_string() } else { format!("{} – {}", hertz(w.low), hertz(w.high)) });
    let (a, b) = (place(w.low), place(w.high));
    let percent = |x: f64| format!("{:.3}%", 100.0 * x);
    let range = id("autoEqRange");
    for (end, x, f) in [("low", a, w.low), ("high", b, w.high)] {
        let knob = range.find(&format!("[data-end=\"{end}\"]"));
        knob.get("style").set("left", percent(x));
        for (key, value) in [("aria-valuenow", num_text(f)), ("aria-valuetext", hertz(f))] {
            knob.call("setAttribute", args![key, value]);
        }
    }
    let fill = range.find("i").get("style");
    fill.set("left", percent(a));
    fill.set("width", percent(b - a));
    id("autoEqReset").set("hidden", w == Wish::default());
    // Of its own filters it says what they do (`tell`); before there are any, what it would do.
    if !ITS.get() {
        text_of("autoEqNote", &if w.share() < 1.0 { format!("{:.0}% of the way to the target", 100.0 * w.share()) } else { format!("up to {:.0} filters", 8.0 + 12.0 * w.further()) });
    }
}

/// Are the filters its own? The preset may have changed since.
fn look() {
    ITS.set(corrections::made_by_auto_eq());
    if ITS.get() {
        tell(KEPT.with_borrow(|k| k.own.len()), state().at("computed.targetRmseDb").num());
    }
    show();
}

/// With the next frame, once for all that the hand does before it.
fn show_soon() {
    if !WAITS.replace(true) {
        win().call("requestAnimationFrame", args![function(|_| {
            show_now();
            DONE
        })]);
    }
}

fn show_now() {
    if !WAITS.replace(false) {
        return;
    }
    show();
    if ITS.get() && CHANGE.with_borrow(|c| matches!(c, Some((Change::Strength(_), _)))) {
        corrections::slide();
    }
    mark();
}

/// A change begins, or goes on.
fn begin(strength: bool) {
    if CHANGE.with_borrow(|c| c.as_ref().is_some_and(|c| matches!(c.0, Change::Strength(_)) != strength)) {
        rest();
    }
    if CHANGE.with_borrow(Option::is_none) {
        look();
        let change = if strength { Change::Strength(undo::open()) } else { Change::Range };
        CHANGE.set(Some((change, wish())));
    }
}

/// The hand has let go, the keys rest, or something else comes now. The range's filters follow only here (owner, 2027-01-01): while it is dragged only its ends
/// and the graph's dark parts move. Those of the strength are there already.
pub fn rest() {
    SOON.take();
    if CHANGE.with_borrow(Option::is_none) {
        return;
    }
    show_now();
    let Some((change, before)) = CHANGE.take() else { return };
    match change {
        Change::Strength(step) => {
            corrections::let_go();
            save();
            if let Some(step) = step {
                step.done("Auto EQ strength");
            }
        }
        Change::Range if before != wish() => settle("Auto EQ range"),
        Change::Range => {}
    }
}

/// The wish as it is now is kept, and the filters follow it if they are its own.
fn settle(label: &str) {
    undo::as_step(label, || {
        save();
        if corrections::made_by_auto_eq() {
            corrections::fit_again();
        }
    });
}

/// All of it at once, by a button or a double click.
fn set_all(w: Wish) {
    rest();
    if w != wish() {
        KEPT.with_borrow_mut(|k| k.wish = w);
        look();
        settle("Auto EQ settings");
        mark();
    }
}

/// The strength, by hand or by keys.
fn strengthen(to: f64) {
    // The middle holds on a little: it is the usual Auto EQ.
    let to = if (to - MIDDLE).abs() <= 1.0 { MIDDLE } else { to.clamp(0.0, 100.0) };
    if to != wish().strength {
        begin(true);
        KEPT.with_borrow_mut(|k| k.wish.strength = to);
    }
    show_soon();
}

fn stretch(high: bool, to: f64) {
    let w = moved(wish(), high, to);
    if w != wish() {
        begin(false);
        KEPT.with_borrow_mut(|k| k.wish = w);
        show_soon();
    }
}

/// Keys come one after the other: what follows waits for the last of them.
fn rest_soon() {
    SOON.set(Some(gloo_timers::callback::Timeout::new(400, rest)));
}

/// The graph shows the range while somebody is at it. Where the hand was last the keys would go on, but it is not at it any more.
fn mark() {
    let (w, card) = (wish(), id("autoEqCard"));
    let is = |what: &str| card.call("matches", args![what]).truthy();
    let on = HELD.get().is_some() || is(":hover") || is(":focus-within") && !is("[data-hand]");
    if graph_render::set_range((on && !w.whole()).then_some((w.low, w.high))) {
        graph::render();
    }
}

/// From what was kept for the next start.
pub fn read_again() {
    take(&win().get("localStorage").call("getItem", args![KEY]).text());
    // A step back from here leads to this, without a change of its own.
    save();
}

/// After an undo: the bar goes back with its filters.
pub fn follow() {
    // What a hand still holds belongs to the preset before.
    CHANGE.take();
    corrections::forget();
    let text = state().str("autoEq");
    if !text.is_empty() && KEPT.with_borrow(|k| serde_json::to_string(k).is_ok_and(|now| now != text)) {
        take(&text);
        win().get("localStorage").call("setItem", args![KEY, text]);
    }
    look();
    mark();
}

fn take(text: &str) {
    let mut kept: Kept = serde_json::from_str(text).unwrap_or_default();
    let w = kept.wish;
    if !(0.0..=100.0).contains(&w.strength) || !(w.low >= ALL.0 && w.high <= ALL.1 && w.high >= w.low * 1.4) {
        kept.wish = Wish::default();
    }
    KEPT.set(kept);
    ITS.set(false);
    show();
}

pub fn init() {
    let (slider, range, card) = (id("autoEqStrength"), id("autoEqRange"), id("autoEqCard"));
    if !range.some() {
        return;
    }
    // Who uses the pointer sees what is held; the ring around a knob is for the keys.
    card.on_capture("pointerdown", |_| {
        id("autoEqCard").call("setAttribute", args!["data-hand", ""]);
    });
    card.on_capture("keydown", |_| {
        id("autoEqCard").call("removeAttribute", args!["data-hand"]);
    });
    // The one search for all of it comes with the press, while nothing moves yet.
    slider.on("pointerdown", |e| {
        // Another button holds nothing, and nothing would end it.
        if e.f64("button") != 0.0 || id("autoEqStrength").bool("disabled") {
            return;
        }
        SOON.take();
        begin(true);
        if ITS.get() {
            corrections::prepare();
        }
    });
    slider.on("input", |_| strengthen(parse_float(&value_of("autoEqStrength"))));
    slider.on("change", |_| rest());
    slider.on("keydown", |e| {
        let (now, step) = (wish().strength, if e.bool("shiftKey") { 1.0 } else { 5.0 });
        let to = match e.str("key").as_str() {
            "ArrowRight" | "ArrowUp" => now + step,
            "ArrowLeft" | "ArrowDown" => now - step,
            "Home" => 0.0,
            "End" => 100.0,
            _ => return,
        };
        e.call("preventDefault", &[]);
        // Out of the middle, which holds on to what is near it.
        strengthen(if (to - MIDDLE).abs() == 1.0 && now == MIDDLE { to + (to - MIDDLE) } else { to });
        rest_soon();
    });

    let pointed = |e: &J| {
        let r = id("autoEqRange").call("getBoundingClientRect", &[]);
        (e.f64("clientX") - r.f64("left"), r.f64("width").max(1.0))
    };
    range.on("pointerdown", move |e| {
        if e.f64("button") != 0.0 {
            return;
        }
        let (w, (x, width)) = (wish(), pointed(&e));
        let off = [w.low, w.high].map(|f| x - width * place(f));
        let high = off[1] > 0.0 || off[1].abs() < off[0].abs();
        let off = off[high as usize];
        // Taken by its knob it stays where it is. Beside them, the nearer one comes to the hand.
        let on = off.abs() <= 10.0;
        rest();
        HELD.set(Some(Held { high, off: if on { off } else { 0.0 } }));
        id("autoEqRange").call("setPointerCapture", args![e.get("pointerId")]);
        id("autoEqRange").find(if high { "[data-end=\"high\"]" } else { "[data-end=\"low\"]" }).call("focus", &[]);
        if !on {
            stretch(high, at(x / width));
        }
        mark();
        e.call("preventDefault", &[]);
    });
    range.on("pointermove", move |e| {
        if let Some(held) = HELD.get() {
            let (x, width) = pointed(&e);
            stretch(held.high, at((x - held.off) / width));
        }
    });
    for end in ["pointerup", "pointercancel"] {
        range.on(end, |_| {
            if HELD.take().is_some() {
                rest();
                mark();
            }
        });
    }
    range.on("dblclick", |_| set_all(Wish { low: ALL.0, high: ALL.1, ..wish() }));
    range.on("keydown", |e| {
        let high = e.get("target").at("dataset.end").text() == "high";
        let now = if high { wish().high } else { wish().low };
        // A twelfth of an octave, or a whole one.
        let step = if e.bool("shiftKey") { 2.0 } else { 2f64.powf(1.0 / 12.0) };
        let to = match e.str("key").as_str() {
            "ArrowRight" | "ArrowUp" => now * step,
            "ArrowLeft" | "ArrowDown" => now / step,
            "Home" => ALL.0,
            "End" => ALL.1,
            _ => return,
        };
        e.call("preventDefault", &[]);
        stretch(high, to);
        rest_soon();
    });
    card.on("pointerenter", |_| {
        if CHANGE.with_borrow(Option::is_none) {
            look();
        }
        mark();
    });
    for event in ["pointerleave", "focusin", "focusout"] {
        card.on(event, |_| mark());
    }
    id("autoEqRun").on("click", |_| {
        rest();
        corrections::run();
    });
    id("autoEqReset").on("click", |_| set_all(Wish::default()));
    read_again();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_the_middle_nothing_is_new() {
        let (w, p) = (Wish::default(), Wish::default().usual());
        assert_eq!((p.reach, w.share(), w.further()), (Reach::default(), 1.0, 0.0));
        assert_eq!((p.near, p.cost, p.most, p.better, p.weights, p.step, p.least), (0.75, 0.015, 8, 0.97, [1.0, 0.65, 0.28, 0.04], 8, 0.25));
    }

    #[test]
    fn the_strength_leads_from_weaker_filters_to_the_exact_fit() {
        let at = |strength: f64| { let w = Wish { strength, ..Wish::default() }; (w.share(), w.further()) };
        assert_eq!([0.0, 12.5, 50.0, 75.0, 100.0].map(at), [(0.2, 0.0), (0.4, 0.0), (1.0, 0.0), (1.0, 0.5), (1.0, 1.0)]);
    }

    #[test]
    fn a_range_holds_the_filters() {
        let w = Wish { low: 200.0, high: 3000.0, ..Wish::default() };
        for r in [w.usual().reach, w.exact().reach] {
            assert_eq!((r.low, r.high, r.high_shelf), (200.0, 3000.0, 3000.0));
        }
        assert!(w.within(200.0) && !w.within(199.0) && !w.whole());
        // The ends never cross.
        assert_eq!(moved(w, false, 9000.0).low, 2000.0);
        assert_eq!(moved(w, true, 30.0).high, 300.0);
        assert_eq!(moved(w, true, 99999.0).high, 20000.0);
        for f in [20.0, 63.0, 440.0, 3000.0, 20000.0] {
            assert!((at(place(f)) / f - 1.0).abs() < 1e-9);
        }
        // A knob goes with the hand: between two values there is less than half a pixel, of 330.
        for x in 0..3300 {
            let f = at(x as f64 / 3300.0);
            assert!((330.0 * (place(round_hertz(f)) - place(f))).abs() < 0.25, "{f}");
        }
    }

    #[test]
    fn kept_as_text() {
        let k = Kept { wish: Wish { strength: 70.0, low: 30.0, high: 9000.0 }, own: vec![[0.0, 105.0, -3.2, 1.1]], base: vec![[1.0, 80.0, 2.0, 0.7]] };
        let text = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<Kept>(&text).unwrap(), k);
        assert_eq!(serde_json::from_str::<Kept>("{}").unwrap(), Kept::default());
    }
}
