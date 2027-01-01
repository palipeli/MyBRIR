//! Strength and frequency range of Auto EQ: what they allow the fit (`Plan`), and their controls in the Parametric EQ panel.
//! In the middle, with all frequencies, Auto EQ does to the last digit what it did before there were any.

use std::cell::{Cell, RefCell};

use ash_core::analyzer::Reach;
use serde::{Deserialize, Serialize};

use super::{corrections, graph};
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

/// What the fit may do for it. Below the middle less of what is missing is made up for, by the same few broad filters. Above it the usual
/// fit comes first, and then more and narrower ones go where something is still missing.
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
    /// How much of what is missing is to be made up for.
    pub share: f64,
    /// Every how many points of the graph one is looked at.
    pub step: usize,
    /// Filters with less gain are left out.
    pub least: f64,
    /// After the usual fit comes the detail.
    pub detail: bool,
}

/// From the middle value to the exact one; exactly the middle value up to the middle.
fn above(strength: f64, middle: f64, exact: f64) -> f64 {
    if strength <= MIDDLE {
        return middle;
    }
    // By ratio: all of them are above zero.
    middle * (exact / middle).powf((strength.min(100.0) - MIDDLE) / MIDDLE)
}

impl Wish {
    pub fn whole(&self) -> bool {
        self.low <= ALL.0 && self.high >= ALL.1
    }

    pub fn within(&self, f: f64) -> bool {
        self.whole() || (self.low..=self.high).contains(&f)
    }

    pub fn plan(&self) -> Plan {
        let of = |middle, exact| above(self.strength, middle, exact);
        let usual = Reach::default();
        let low = usual.low.max(self.low);
        let share = if self.strength >= MIDDLE { 1.0 } else { 0.2 + 0.8 * self.strength.max(0.0) / MIDDLE };
        Plan {
            reach: Reach {
                low,
                high: of(usual.high, 16000.0).min(self.high).max(low * 1.01),
                high_shelf: of(usual.high_shelf, 14000.0).min(self.high).max(low * 1.01),
                q: of(usual.q, 7.0),
                q_treble: of(usual.q_treble, 6.0),
                q_shelf: of(usual.q_shelf, 1.4),
                gain: usual.gain,
            },
            near: of(0.75, 0.25) * share,
            cost: of(0.015, 0.002),
            most: of(8.0, 20.0).round() as usize,
            better: of(0.97, 0.995),
            weights: [1.0, of(0.65, 1.0), of(0.28, 0.6), of(0.04, 0.15)],
            share,
            step: if self.strength > MIDDLE { 4 } else { 8 },
            least: of(0.25, 0.1) * share,
            detail: self.strength > MIDDLE,
        }
    }

    /// The same range with the usual fit.
    pub fn usual(&self) -> Wish {
        Wish { strength: MIDDLE, ..*self }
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

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
    /// The end of the range that is held.
    static HELD: Cell<Option<bool>> = const { Cell::new(None) };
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
    save();
    text_of("autoEqNote", &format!("{count} filter{}, {} dB from the target", if count == 1 { "" } else { "s" }, fix(left, 2)));
}

fn save() {
    if let Ok(text) = KEPT.with_borrow(serde_json::to_string) {
        win().get("localStorage").call("setItem", args![KEY, text]);
    }
}

fn hertz(f: f64) -> String {
    if f < 1000.0 { format!("{f:.0} Hz") } else { format!("{} kHz", num_text((f / 100.0).round() / 10.0)) }
}

/// A frequency one would choose: in steps of 1, 10 or 100 Hz.
fn round_hertz(f: f64) -> f64 {
    let step = if f < 100.0 { 1.0 } else if f < 1000.0 { 10.0 } else { 100.0 };
    (f / step).round() * step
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
    let plan = w.plan();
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
    text_of("autoEqNote", &if plan.share < 1.0 { format!("{:.0}% of the way to the target", 100.0 * plan.share) } else { format!("up to {} filters, Q up to {}", plan.most, num_text((plan.reach.q * 10.0).round() / 10.0)) });
    id("autoEqReset").set("hidden", w == Wish::default());
}

/// Another wish. `last`: the hand has let go, and the fit follows at once if the filters are still its own.
fn change(w: Wish, last: bool) {
    let w = Wish { strength: w.strength.clamp(0.0, 100.0), ..w };
    let same = KEPT.with_borrow_mut(|k| std::mem::replace(&mut k.wish, w) == w);
    if same && !last {
        return;
    }
    show();
    save();
    mark();
    // While it is held, twenty times a second at most: a fit takes some milliseconds, and the graph shows each.
    if corrections::made_by_auto_eq() {
        SOON.set(Some(gloo_timers::callback::Timeout::new(if last { 0 } else { 50 }, || corrections::fit_again())));
    }
}

/// The graph shows the range while somebody is at it.
fn mark() {
    let w = wish();
    let on = HELD.get().is_some() || id("autoEqCard").call("matches", args![":hover, :focus-within"]).truthy();
    if graph_render::set_range((on && !w.whole()).then_some((w.low, w.high))) {
        graph::render();
    }
}

/// After the saved settings were exchanged.
pub fn read_again() {
    let text = win().get("localStorage").call("getItem", args![KEY]).text();
    let mut kept: Kept = serde_json::from_str(&text).unwrap_or_default();
    let w = kept.wish;
    if !(0.0..=100.0).contains(&w.strength) || !(w.low >= ALL.0 && w.high <= ALL.1 && w.high >= w.low * 1.4) {
        kept.wish = Wish::default();
    }
    KEPT.set(kept);
    show();
}

pub fn init() {
    let (slider, range) = (id("autoEqStrength"), id("autoEqRange"));
    if !range.some() {
        return;
    }
    let strength = || parse_float(&value_of("autoEqStrength"));
    slider.on("input", move |_| change(Wish { strength: strength(), ..wish() }, false));
    slider.on("change", move |_| change(Wish { strength: strength(), ..wish() }, true));
    let pointed = |e: &J| {
        let r = id("autoEqRange").call("getBoundingClientRect", &[]);
        at((e.f64("clientX") - r.f64("left")) / r.f64("width").max(1.0))
    };
    range.on("pointerdown", move |e| {
        let (w, f) = (wish(), pointed(&e));
        // The nearer one.
        let high = (f / w.low).ln().abs() > (w.high / f).ln().abs();
        HELD.set(Some(high));
        id("autoEqRange").call("setPointerCapture", args![e.get("pointerId")]);
        id("autoEqRange").find(if high { "[data-end=\"high\"]" } else { "[data-end=\"low\"]" }).call("focus", &[]);
        change(moved(w, high, f), false);
        e.call("preventDefault", &[]);
    });
    range.on("pointermove", move |e| {
        if let Some(high) = HELD.get() {
            change(moved(wish(), high, pointed(&e)), false);
        }
    });
    for end in ["pointerup", "pointercancel"] {
        range.on(end, |_| {
            if HELD.take().is_some() {
                change(wish(), true);
            }
        });
    }
    range.on("dblclick", |_| change(Wish { low: ALL.0, high: ALL.1, ..wish() }, true));
    range.on("keydown", |e| {
        let high = e.get("target").at("dataset.end").text() == "high";
        let w = wish();
        let now = if high { w.high } else { w.low };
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
        change(moved(w, high, to), true);
    });
    let card = id("autoEqCard");
    for event in ["pointerenter", "pointerleave", "focusin", "focusout"] {
        card.on(event, |_| mark());
    }
    id("autoEqRun").on("click", |_| corrections::run());
    id("autoEqReset").on("click", |_| change(Wish::default(), true));
    read_again();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_the_middle_nothing_is_new() {
        let p = Wish::default().plan();
        assert_eq!(p.reach, Reach::default());
        assert_eq!((p.near, p.cost, p.most, p.better, p.weights, p.share, p.step, p.least, p.detail), (0.75, 0.015, 8, 0.97, [1.0, 0.65, 0.28, 0.04], 1.0, 8, 0.25, false));
    }

    #[test]
    fn stronger_allows_more() {
        let plans: Vec<Plan> = (0..=20).map(|i| Wish { strength: 5.0 * i as f64, ..Wish::default() }.plan()).collect();
        for (i, p) in plans.windows(2).enumerate() {
            let (a, b) = (&p[0], &p[1]);
            if i < 10 {
                assert!(a.share < b.share && a.reach == b.reach && a.most == b.most, "{a:?}");
            } else {
                assert!(a.share == 1.0 && a.most <= b.most && a.reach.q < b.reach.q && a.reach.high < b.reach.high && a.near > b.near && a.cost > b.cost && a.weights[1] < b.weights[1], "{a:?}");
            }
        }
        assert_eq!((plans[0].most, plans[20].most), (8, 20));
    }

    #[test]
    fn a_range_holds_the_filters() {
        let w = Wish { low: 200.0, high: 3000.0, ..Wish::default() };
        let r = w.plan().reach;
        assert_eq!((r.low, r.high, r.high_shelf), (200.0, 3000.0, 3000.0));
        assert!(w.within(200.0) && !w.within(199.0) && !w.whole());
        // The ends never cross.
        assert_eq!(moved(w, false, 9000.0).low, 2000.0);
        assert_eq!(moved(w, true, 30.0).high, 300.0);
        assert_eq!(moved(w, true, 99999.0).high, 20000.0);
        for f in [20.0, 63.0, 440.0, 3000.0, 20000.0] {
            assert!((at(place(f)) / f - 1.0).abs() < 1e-9);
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
