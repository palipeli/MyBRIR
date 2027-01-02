//! Checks of what came with 0.4: the headphones beside the graph, typing in fields, and the strength and range of Auto EQ. Mouse and keys
//! are real events of AppKit, as far as the window is concerned. `MYBRIR_PART=headphones`, `typing`, `autoeq`, `capture`, `smooth`, `icons`.

use std::{sync::atomic::Ordering::Relaxed, time::{Duration, Instant}};

use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags as Flags, NSEventType as E};
use objc2_core_foundation::CGPoint;
use objc2_foundation::NSString;
use webish::{dom::{document, window}, JsValue};

use mac_core::{follow::Apps, simulated::{Simulated, LEVEL}};

use crate::{check::{id, page, real, shot, usage, wait, wheel}, window::PageView};

type Check<'a> = &'a dyn Fn(bool, String);

/// A key of the keyboard: its number, what it writes, and what is held with it.
pub fn key(view: &PageView, code: u16, writes: &str, held: Flags) {
    let (s, Some(number)) = (NSString::from_str(writes), view.window().map(|w| w.windowNumber())) else { return };
    for (kind, down) in [(E::KeyDown, true), (E::KeyUp, false)] {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, CGPoint { x: 0.0, y: 0.0 }, held, 0.0, number, None, &s, &s, false, code,
        );
        if let Some(e) = e {
            if down { view.keyDown(&e) } else { view.keyUp(&e) }
        }
    }
}

const BACKSPACE: (u16, &str) = (51, "\u{7f}");
const DELETE: (u16, &str) = (117, "\u{f728}");
const LEFT: (u16, &str) = (123, "\u{f702}");
const RIGHT: (u16, &str) = (124, "\u{f703}");
const DOWN: (u16, &str) = (125, "\u{f701}");
const UP: (u16, &str) = (126, "\u{f700}");
const ESCAPE: (u16, &str) = (53, "\u{1b}");

fn press(view: &PageView, (code, writes): (u16, &str), held: Flags) {
    // Arrows and what is beside them have this by themselves.
    let own = if (115..=126).contains(&code) { Flags::Function | Flags::NumericPad } else { Flags::empty() };
    key(view, code, writes, held | own);
}

fn write(view: &PageView, text: &str) {
    text.chars().for_each(|c| key(view, 0, &c.to_string(), Flags::empty()));
}

fn centre(what: &JsValue) -> (f64, f64) {
    let r = what.call("getBoundingClientRect", &[]).unwrap_or_default();
    (r.get("left").number() + r.get("width").number() / 2.0, r.get("top").number() + r.get("height").number() / 2.0)
}

fn first(what: &str) -> JsValue {
    document().call("querySelector", &[what.into()]).unwrap_or_default()
}

fn click(app: &NSApplication, view: &PageView, what: &str) {
    let at = page(view, || centre(&first(what)));
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, at);
    }
    wait(app, 0.35);
}

fn text(view: &PageView, name: &str) -> String {
    page(view, || id(name).get("textContent").text())
}

fn value(view: &PageView, name: &str) -> String {
    page(view, || id(name).get("value").text())
}

/// Typing, deleting, moving and choosing in a text field, as macOS does it in every app.
pub fn typing(app: &NSApplication, view: &PageView, dir: &str, check: Check) {
    let shown = |view: &PageView| page(view, || {
        let all = document().call("querySelectorAll", &["#roomList button:not([hidden])".into()]).unwrap_or_default();
        webish::object::length(&all)
    });
    click(app, view, "[data-drawer=room]");
    if page(view, || id("dataAskNo").call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number()) > 1.0 {
        click(app, view, "#dataAskNo");
    }
    click(app, view, "[data-room-open=space]");
    wait(app, 0.8);
    let all = shown(view);
    click(app, view, "#roomSearch");
    write(view, "studio");
    wait(app, 0.2);
    let few = shown(view);
    check(value(view, "roomSearch") == "studio" && few > 0 && few < all, format!("\"studio\" typed: {few} of {all} rooms"));
    press(view, BACKSPACE, Flags::empty());
    press(view, BACKSPACE, Flags::empty());
    wait(app, 0.1);
    check(value(view, "roomSearch") == "stud", format!("two letters deleted: \"{}\"", value(view, "roomSearch")));
    write(view, "io lab");
    press(view, BACKSPACE, Flags::Option);
    check(value(view, "roomSearch") == "studio ", format!("the word before the caret deleted: \"{}\"", value(view, "roomSearch")));
    press(view, LEFT, Flags::Option);
    write(view, "x");
    check(value(view, "roomSearch") == "xstudio ", format!("a word to the left, then a letter: \"{}\"", value(view, "roomSearch")));
    press(view, DELETE, Flags::empty());
    check(value(view, "roomSearch") == "xtudio ", format!("the letter after the caret deleted: \"{}\"", value(view, "roomSearch")));
    press(view, RIGHT, Flags::Command);
    press(view, BACKSPACE, Flags::empty());
    check(value(view, "roomSearch") == "xtudio", format!("to the end of the line, and one deleted: \"{}\"", value(view, "roomSearch")));
    press(view, LEFT, Flags::Shift);
    press(view, LEFT, Flags::Shift);
    write(view, "o");
    check(value(view, "roomSearch") == "xtudo", format!("two chosen and written over: \"{}\"", value(view, "roomSearch")));
    press(view, BACKSPACE, Flags::Command);
    wait(app, 0.2);
    check(value(view, "roomSearch").is_empty() && shown(view) == all, format!("all before the caret deleted: {} rooms again", shown(view)));
    // What a menu's entry or its shortcut does.
    write(view, "hall");
    // SAFETY: the view has these actions.
    let does = |a: objc2::runtime::Sel| unsafe { let _: () = objc2::msg_send![view, performSelector: a, withObject: std::ptr::null::<objc2::runtime::AnyObject>()]; };
    does(objc2::sel!(selectAll:));
    write(view, "a");
    check(value(view, "roomSearch") == "a", format!("all chosen and written over: \"{}\"", value(view, "roomSearch")));
    // Text that is put together from several keys: as an input method says it.
    use objc2_app_kit::NSTextInputClient;
    use objc2_foundation::{NSNotFound, NSRange};
    let none = NSRange { location: NSNotFound as usize, length: 0 };
    let (kana, word) = (NSString::from_str("に"), NSString::from_str("日本"));
    // SAFETY: strings, as the protocol asks for.
    unsafe {
        view.setMarkedText_selectedRange_replacementRange(&kana, NSRange { location: 1, length: 0 }, none);
        check(view.hasMarkedText() && view.markedRange() == NSRange { location: 1, length: 1 }, format!("one kana is being put together at {:?}", view.markedRange()));
        view.insertText_replacementRange(&word, none);
    }
    check(value(view, "roomSearch") == "a日本" && !view.hasMarkedText(), format!("and becomes a word: \"{}\"", value(view, "roomSearch")));
    // An accent that was chosen for the letter before.
    press(view, BACKSPACE, Flags::empty());
    press(view, BACKSPACE, Flags::empty());
    // SAFETY: as above.
    unsafe { view.insertText_replacementRange(&NSString::from_str("à"), NSRange { location: 0, length: 1 }) };
    check(value(view, "roomSearch") == "à" && view.selectedRange() == NSRange { location: 1, length: 0 }, format!("an accent for the letter before: \"{}\", caret at {:?}", value(view, "roomSearch"), view.selectedRange()));
    // SAFETY: no place to write the range to is given.
    let caret = unsafe { view.firstRectForCharacterRange_actualRange(NSRange { location: 1, length: 0 }, std::ptr::null_mut()) };
    check(caret.size.height > 8.0 && caret.origin.y != 0.0, format!("the caret is at {:.0}, {:.0} on the screen", caret.origin.x, caret.origin.y));
    press(view, BACKSPACE, Flags::empty());
    shot(view, &format!("{dir}/typing.png"));
    click(app, view, "#roomBack");

    // A number field, and one of the preset's: a name that is deleted and written anew.
    let band = page(view, || first("[id^=peq-freq-]").get("id").text());
    let (stage, band) = (band.split('-').nth(2).unwrap_or_default().to_string(), band.as_str());
    click(app, view, &format!("#{band}"));
    let before = value(view, band);
    does(objc2::sel!(selectAll:));
    press(view, BACKSPACE, Flags::empty());
    write(view, "125");
    press(view, BACKSPACE, Flags::empty());
    write(view, "0");
    wait(app, 0.2);
    let now = page(view, || window().get("state").get("preset").get("pipeline").get(&stage).get("parameters").get("f0").number());
    check(value(view, band) == "120" && now == 120.0, format!("a frequency deleted and written anew: {before}, then {} ({now} in the preset)", value(view, band)));
}

/// The list of headphones: searched, scrolled, chosen with mouse and keys, loaded without the rig's ear, undone, and kept.
pub fn headphones(app: &NSApplication, view: &PageView, dir: &str, check: Check) {
    let state = |f: &str| page(view, || window().get("state").get(f));
    let memory = usage().1;
    let begun = Instant::now();
    let at = page(view, || centre(&first("[data-drawer=headphones]")));
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, at);
    }
    view.refresh();
    let took = begun.elapsed().as_secs_f64() * 1e3;
    wait(app, 0.6);
    check(took < 50.0, format!("the tab opens in {took:.0} ms"));
    let rows = || page(view, || {
        let all = document().call("querySelectorAll", &["#hpRows > button:not([hidden])".into()]).unwrap_or_default();
        (0..webish::object::length(&all)).map(|i| { let b = all.get(&i.to_string()); (b.get("textContent").text(), b.get("offsetTop").number()) }).collect::<Vec<_>>()
    });
    let all = text(view, "hpCount");
    check(all == "4,864 models" && (10..60).contains(&rows().len()), format!("{all}, of which {} are elements", rows().len()));
    check(page(view, || document().get("activeElement").get("id").text()) == "hpSearch", "the search has the keyboard".into());
    shot(view, &format!("{dir}/headphones.png"));

    // Far down and back: the rows in sight are always the right ones.
    let (x, y) = page(view, || centre(&id("hpList")));
    real(view, E::MouseMoved, (x, y));
    for _ in 0..40 {
        wheel(view, x, y, -700.0);
        wait(app, 1.0 / 60.0);
    }
    wait(app, 0.2);
    let (top, height) = page(view, || { let l = id("hpList"); (l.get("scrollTop").number(), l.get("clientHeight").number()) });
    let seen = rows();
    let right = seen.iter().all(|(t, at)| { let i = (*at / 30.0) as usize; t.starts_with(headphones::model(i).name) });
    let whole = seen.iter().map(|r| r.1).fold(f64::MAX, f64::min) <= top && seen.iter().map(|r| r.1 + 30.0).fold(0.0, f64::max) >= top + height;
    check(top > 20_000.0 && right && whole, format!("scrolled to {top:.0}: {} rows, the right ones, without a gap", seen.len()));
    shot(view, &format!("{dir}/headphones-scrolled.png"));

    click(app, view, "#hpSearch");
    let begun = Instant::now();
    write(view, "hd 650");
    let typed = begun.elapsed().as_secs_f64() * 1e3;
    wait(app, 0.3);
    let found = rows();
    check(found.iter().any(|r| r.0.starts_with("Sennheiser HD 650")) && typed < 60.0, format!("\"hd 650\" typed in {typed:.0} ms: {:?}", found.iter().take(4).map(|r| &r.0).collect::<Vec<_>>()));
    let target = format!("#hpRows > button:nth-of-type({})", 1 + found.iter().position(|r| r.0.starts_with("Sennheiser HD 650")).unwrap_or(0));
    let begun = Instant::now();
    click(app, view, &target);
    println!("     chosen in {:.0} ms, with 350 of waiting", begun.elapsed().as_secs_f64() * 1e3);
    let label = state("iemLabel").text();
    check(state("iemLoaded").is_truthy() && label == "Sennheiser HD 650 · oratory1990 · GRAS KEMAR 45BC-10", format!("loaded: {label}"));
    // What the analyzer has is the measurement less the rig's ear, point by point.
    let index = (0..headphones::models()).map(headphones::model).find(|m| m.name == "Sennheiser HD 650").map(|m| m.first).unwrap_or(0);
    let (raw, ear, field) = (headphones::raw(index), headphones::field_curve(headphones::measurement(index).field), headphones::field(headphones::measurement(index).field));
    let off = page(view, || {
        let points = window().get("state").get("iemPointsL");
        (0..headphones::POINTS).map(|i| { let p = points.get(&i.to_string()); (p.get("db").number() - (raw[i] - ear[i]) as f64).abs().max((p.get("f").number() - headphones::frequency(i)).abs() * 1e-3) }).fold(0.0, f64::max)
    });
    check(off < 0.0051, format!("without the ear of {}: within {off:.4} dB", field.name));
    let base = page(view, || { let c = window().get("state").get("computed").get("baseL"); (c.get("520").number(), c.get("800").number()) });
    check(base.0.is_finite() && base != (0.0, 0.0), format!("the graph's headphone curve is {:.2} and {:.2} dB there", base.0, base.1));
    check(text(view, "hpName") == "Sennheiser HD 650" && text(view, "hpAbout").contains("KEMAR, KB500x"), text(view, "hpAbout"));
    check(text(view, "iemSlotLabel") == label, format!("the Files tab names it: {}", text(view, "iemSlotLabel")));
    shot(view, &format!("{dir}/headphones-chosen.png"));

    // With the arrows from the search on, and another measurement of the same model.
    click(app, view, "#hpSearch");
    press(view, DOWN, Flags::empty());
    wait(app, 0.2);
    let next = state("iemLabel").text();
    check(next != label && !next.is_empty(), format!("one row down: {next}"));
    press(view, UP, Flags::empty());
    wait(app, 0.2);
    check(state("iemLabel").text() == label, "and up again".into());
    let other = page(view, || { let o = id("hpMeasurement").get("options"); (webish::object::length(&o), o.get("1").get("value").text()) });
    page(view, || { id("hpMeasurement").set("value", other.1.as_str()); let _ = id("hpMeasurement").call("dispatchEvent", &[webish::dom::event("change", true)]); });
    view.run();
    wait(app, 0.3);
    check(other.0 > 2 && state("iemLabel").text() != label && text(view, "hpName") == "Sennheiser HD 650", format!("one of {} measurements: {}", other.0, state("iemLabel").text()));
    click(app, view, "#undoBtn");
    wait(app, 0.5);
    check(state("iemLabel").text() == label && page(view, || id("hpMeasurement").get("value").text()) == index.to_string(), format!("undone: {}", state("iemLabel").text()));

    // Forms, nothing found, and the search cleared by Escape.
    click(app, view, "#hpSearch");
    press(view, ESCAPE, Flags::empty());
    wait(app, 0.1);
    click(app, view, "#hpForms [data-form=\"2\"]");
    let buds = text(view, "hpCount");
    click(app, view, "#hpForms [data-form=\"\"]");
    check(text(view, "hpCount") == all && buds != all && value(view, "hpSearch").is_empty(), format!("earbuds only: {buds}, then {}", text(view, "hpCount")));
    click(app, view, "#hpSearch");
    write(view, "qqq");
    wait(app, 0.1);
    check(page(view, || id("hpNone").get("hidden").is_truthy()) == false && rows().is_empty(), "nothing found is said".into());
    click(app, view, "#hpClear");

    // Auto EQ from here, towards the target.
    let miss = || page(view, || window().get("state").get("computed").get("targetRmseDb").number());
    let before = miss();
    click(app, view, "#hpAutoEq");
    wait(app, 0.5);
    check(miss() < 0.7 * before, format!("Auto EQ: {before:.2} dB from the target, then {:.2}", miss()));
    shot(view, &format!("{dir}/headphones-eq.png"));
    click(app, view, "#hpUnload");
    wait(app, 0.3);
    check(!state("iemLoaded").is_truthy() && text(view, "hpName") == "No headphone chosen", "taken out again".into());
    wait(app, 6.0);
    println!("     memory {:.1} MB, {memory:.1} before the tab was opened", usage().1);
}

/// Auto EQ with another strength and range, by the controls in the Parametric EQ panel.
pub fn auto_eq(app: &NSApplication, view: &PageView, dir: &str, check: Check) {
    // Without the preset's own filters: a headphone from the list, and the flat template.
    page(view, || { let _ = id("effectsReset").call("click", &[]); });
    view.run();
    wait(app, 0.4);
    click(app, view, "[data-drawer=headphones]");
    click(app, view, "#hpSearch");
    write(view, "audeze lcd-2");
    wait(app, 0.2);
    press(view, DOWN, Flags::empty());
    wait(app, 0.3);
    let miss = || page(view, || window().get("state").get("computed").get("targetRmseDb").number());
    let filters = || page(view, || {
        let all = window().get("state").get("preset").get("pipeline");
        let on = |s: &JsValue| (0..15).filter(|b| s.get("parameters").get(&format!("e{b}")).is_truthy()).map(|b| [s.get("parameters").get(&format!("f{b}")).number(), s.get("parameters").get(&format!("g{b}")).number(), s.get("parameters").get(&format!("q{b}")).number()]).collect::<Vec<_>>();
        (0..webish::object::length(&all)).map(|i| all.get(&i.to_string())).filter(|s| s.get("name").text() == "15Band PEQ").flat_map(|s| on(&s)).collect::<Vec<[f64; 3]>>()
    });
    let place = |what: &str| page(view, || { let r = first(what).call("getBoundingClientRect", &[]).unwrap_or_default(); let n = |k: &str| r.get(k).number(); (n("left"), n("top"), n("width"), n("height")) });
    let drag = |from: (f64, f64), to: (f64, f64)| {
        real(view, E::MouseMoved, from);
        real(view, E::LeftMouseDown, from);
        for i in 1..=12 {
            let k = i as f64 / 12.0;
            real(view, E::LeftMouseDragged, (from.0 + k * (to.0 - from.0), from.1 + k * (to.1 - from.1)));
            wait(app, 1.0 / 60.0);
        }
        real(view, E::LeftMouseUp, to);
        wait(app, 0.4);
    };
    let strength = |share: f64| {
        let (x, y, w, h) = place("#autoEqStrength");
        let now = value(view, "autoEqStrength").parse::<f64>().unwrap_or(50.0) / 100.0;
        let at = |k: f64| (x + 12.0 + (w - 24.0) * k, y + h / 2.0);
        drag(at(now), at(share));
    };
    let plain = miss();
    click(app, view, "#autoEqRun");
    wait(app, 0.4);
    let (usual, few) = (miss(), filters());
    check(usual < 0.6 * plain && few.len() <= 8 && few.iter().all(|f| f[2] <= 2.5), format!("balanced: {plain:.2} dB from the target, then {usual:.2} with {} filters; \"{}\"", few.len(), text(view, "autoEqNote")));
    click(app, view, "#autoEqRun");
    wait(app, 0.3);
    check(filters() == few, format!("once more changes nothing: {:.2} dB, {} filters", miss(), filters().len()));
    // Dragged: the filters follow, for they are its own.
    strength(1.0);
    let (exact, many) = (miss(), filters());
    shot(view, &format!("{dir}/exact.png"));
    check(exact < 0.6 * usual && many.len() > few.len() && value(view, "autoEqStrength") == "100", format!("exact: {exact:.2} dB with {} filters, Q up to {:.1}; \"{}\", \"{}\"", many.len(), many.iter().map(|f| f[2]).fold(0.0, f64::max), text(view, "autoEqStrengthText"), text(view, "autoEqNote")));
    strength(0.0);
    let gentle = miss();
    check(gentle > usual && gentle < plain, format!("gentle: {gentle:.2} dB; \"{}\"", text(view, "autoEqNote")));
    strength(0.7);
    // The range by its ends.
    let (x, y, w, h) = place("#autoEqRange");
    let at = |f: f64| (x + w * (f / 20.0).ln() / 1000f64.ln(), y + h / 2.0);
    drag(at(20.0), at(200.0));
    real(view, E::MouseMoved, at(1000.0));
    wait(app, 0.1);
    shot(view, &format!("{dir}/range.png"));
    drag(at(20000.0), at(4000.0));
    let within = filters();
    let text_now = text(view, "autoEqRangeText");
    check(!within.is_empty() && within.iter().all(|f| (150.0..=4500.0).contains(&f[0])) && text_now.starts_with('2') && text_now.contains("kHz"), format!("from {text_now}: {} filters, {:?}", within.len(), within.iter().map(|f| f[0] as i32).collect::<Vec<_>>()));
    let kept = page(view, || window().get("localStorage").call("getItem", &["mybrirAutoEq".into()]).unwrap_or_default().text());
    check(kept.contains("\"strength\":70") && kept.contains("\"low\":2"), format!("kept: {}", &kept[..kept.len().min(70)]));
    // A filter of the user's own in between is left alone.
    let begun = Instant::now();
    press(view, RIGHT, Flags::empty());
    wait(app, 0.3);
    println!("     one step with a key, {:.0} ms with 300 of waiting", begun.elapsed().as_secs_f64() * 1e3);
    click(app, view, "#autoEqReset");
    wait(app, 0.3);
    check(text(view, "autoEqRangeText") == "All" && value(view, "autoEqStrength") == "50" && filters() == few, format!("reset: the first filters again, {:.2} dB", miss()));
    // Once somebody has touched one, moving the slider changes nothing by itself.
    let by_hand = page(view, || first("#effeTuneWorkbenchContainer tr:has(input:checked) [id^=peq-gain-]").get("id").text());
    page(view, || { let _ = id(&by_hand).get("nextElementSibling").call("click", &[]); });
    view.run();
    wait(app, 0.3);
    let before = filters();
    println!("     {by_hand} is {} dB now, {}", value(view, &by_hand), if before == few { "which the preset does not have" } else { "as in the preset" });
    strength(0.9);
    check(filters() == before, "a filter that was changed by hand: the slider alone moves nothing any more".into());
    for _ in 0..3 {
        click(app, view, "#undoBtn");
    }
    shot(view, &format!("{dir}/after.png"));
}

/// The bar of Auto EQ at one moment of a drag.
struct Look {
    pointer: f64,
    knob: f64,
    note: String,
    /// What stands beside the knobs, each with its place.
    parts: Vec<[i64; 4]>,
    left: f64,
    curve: Vec<f64>,
}

/// The bar of Auto EQ in a hand, which neither stops on its way nor keeps to a straight line. The knob stays under it, nothing else in the bar moves
/// or says now this and now that, and the filters follow. `MYBRIR_PART=autoeqbar`.
pub fn auto_eq_bar(app: &NSApplication, view: &PageView, dir: &str, check: Check) {
    page(view, || { let _ = id("effectsReset").call("click", &[]); });
    view.run();
    wait(app, 0.4);
    click(app, view, "[data-drawer=headphones]");
    click(app, view, "#hpSearch");
    write(view, "audeze lcd-2");
    wait(app, 0.2);
    press(view, DOWN, Flags::empty());
    wait(app, 0.3);
    click(app, view, "#autoEqRun");
    wait(app, 1.6);
    let computed = |k: &str| page(view, || window().get("state").get("computed").get(k));
    let left = || computed("targetRmseDb").number();
    let curve = || { let c = computed("finalL"); page(view, || (0..webish::object::length(&c)).step_by(7).map(|i| c.get(&i.to_string()).number()).collect::<Vec<_>>()) };
    let place = |what: &str| page(view, || { let r = first(what).call("getBoundingClientRect", &[]).unwrap_or_default(); let n = |k: &str| r.get(k).number(); [n("left"), n("top"), n("width"), n("height")] });
    const LOW: &str = "#autoEqRange [data-end=low]";
    const HIGH: &str = "#autoEqRange [data-end=high]";
    // The knob of the slider is drawn by its value.
    let knob = |which: &str| {
        let r = place(which);
        if which == "#autoEqStrength" { r[0] + 12.0 + (r[2] - 24.0) * value(view, "autoEqStrength").parse::<f64>().unwrap_or(0.0) / 100.0 } else { r[0] + r[2] / 2.0 }
    };
    let middle = |which: &str| { let r = place(which); r[1] + r[3] / 2.0 };
    let look = |which: &str, pointer: f64| Look {
        pointer,
        knob: knob(which),
        note: text(view, "autoEqNote"),
        parts: ["#autoEqRun", ".aeq-strength > span", "#autoEqStrength", "#autoEqStrengthText", ".aeq-freq > span", "#autoEqRange", "#autoEqRangeText", "#autoEqReset", "#autoEqNote"].iter().map(|w| place(w).map(|x| (x * 10.0).round() as i64)).collect(),
        left: left(),
        curve: curve(),
    };
    // 120 places a second, soft at both ends, up and down by `wander` meanwhile.
    let hand = |which: &str, off: f64, to: f64, seconds: f64, wander: f64| {
        let (from, y) = (knob(which) + off, middle(which));
        real(view, E::MouseMoved, (from, y));
        real(view, E::LeftMouseDown, (from, y));
        crate::window::FRAMES.set(Some(Vec::new()));
        let (begun, mut looks, mut at) = (Instant::now(), vec![look(which, from)], from);
        loop {
            let t = (begun.elapsed().as_secs_f64() / seconds).min(1.0);
            at = from + t * t * (3.0 - 2.0 * t) * (to - from);
            real(view, E::LeftMouseDragged, (at, y + wander * (9.0 * t).sin()));
            wait(app, 1.0 / 120.0);
            looks.push(look(which, at));
            if t >= 1.0 {
                break;
            }
        }
        let frames = crate::window::FRAMES.take().unwrap_or_default();
        real(view, E::LeftMouseUp, (at, y + wander * 9f64.sin()));
        wait(app, 0.4);
        (looks, frames)
    };
    // `follows`: the filters go along. Those of the range wait until the hand lets go (owner, 2027-01-01).
    let judge = |name: &str, follows: bool, (looks, frames): &(Vec<Look>, Vec<(Instant, f64)>)| {
        let changes = |f: &dyn Fn(&Look) -> String| looks.windows(2).filter(|w| f(&w[0]) != f(&w[1])).count();
        let fits = changes(&|l| l.left.to_bits().to_string());
        // A text that comes back, or another kind of text in between.
        let kinds = changes(&|l| l.note.chars().filter(|c| c.is_alphabetic()).collect());
        let offset = looks[0].knob - looks[0].pointer;
        // What is shown is where the hand was up to two frames ago.
        let away = (0..looks.len()).map(|i| (i.saturating_sub(4)..=i).map(|j| (looks[i].knob - looks[j].pointer - offset).abs()).fold(f64::MAX, f64::min)).fold(0.0, f64::max);
        let still = looks.iter().all(|l| l.parts == looks[0].parts);
        let jump = looks.windows(2).map(|w| w[0].curve.iter().zip(&w[1].curve).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)).fold(0.0, f64::max);
        let longest = frames.iter().map(|f| f.1).fold(0.0, f64::max) * 1e3;
        println!("     {name}: {} looks, {fits} fits while it moves, {} texts of which {kinds} change their kind, knob {away:.1} off the hand, others {}, the curve jumps by {jump:.2} dB at most, {} frames, the longest {longest:.1} ms",
            looks.len(), changes(&|l| l.note.clone()), if still { "still" } else { "MOVE" }, frames.len());
        check(kinds <= 1, format!("{name}: the note is of one kind: {kinds} changes, \"{}\", \"{}\"", looks[looks.len() / 3].note, looks[looks.len() / 2].note));
        // The middle of the strength holds on to one step beside it: 1.3 pixels, and half a step.
        check(away < 2.0, format!("{name}: the knob stays under the hand: {away:.1} off"));
        let names = ["Auto EQ", "Strength", "its slider", "its word", "Range", "its track", "its frequencies", "Reset", "the note"];
        let moved = looks.iter().find_map(|l| l.parts.iter().zip(&looks[0].parts).position(|(a, b)| a != b).map(|i| format!(": {} from {:?} to {:?} (tenths)", names[i], looks[0].parts[i], l.parts[i])));
        check(still, format!("{name}: nothing else in the bar moves{}", moved.unwrap_or_default()));
        if std::env::var_os("TELL").is_some() {
            looks.iter().step_by(4).for_each(|l| println!("       hand {:.1}, knob {:.1}, {:.3} dB, \"{}\"", l.pointer, l.knob, l.left, l.note));
        }
        if follows {
            check(fits >= 20, format!("{name}: the filters follow while it moves: {fits} times"));
            check(jump < 6.0, format!("{name}: the curve moves without a jump: {jump:.2} dB at most from one look to the next"));
        } else {
            let now = left();
            check(fits == 0 && changes(&|l| l.note.clone()) == 0, format!("{name}: no filter changes while it is dragged, nor does the note: {fits} times"));
            check(now != looks[0].left, format!("{name}: they follow when it is let go: {:.3} dB, then {now:.3}", looks[0].left));
        }
        check(longest < 33.0, format!("{name}: the longest frame took {longest:.1} ms"));
    };
    let bar = page(view, || { let r = first("#autoEqCard").call("getBoundingClientRect", &[]).unwrap_or_default(); let n = |k: &str| r.get(k).number(); kurbo::Rect::new(n("left"), n("top"), n("right"), n("bottom")) });
    crate::check::film(app, view, bar, 0.01, &format!("{dir}/rest"));
    let all = place("#autoEqRange");
    let at = |f: f64| all[0] + all[2] * (f / 20.0).ln() / 1000f64.ln();
    // ---- Held without being moved: nothing changes.
    let (strength, range) = (value(view, "autoEqStrength"), text(view, "autoEqRangeText"));
    for (which, off) in [("#autoEqStrength", 8.0), ("#autoEqStrength", -8.0), (LOW, 6.0), (HIGH, -6.0)] {
        let p = (knob(which) + off, middle(which));
        for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
            real(view, kind, p);
        }
        wait(app, 0.15);
        let now = (value(view, "autoEqStrength"), text(view, "autoEqRangeText"));
        check(now == (strength.clone(), range.clone()), format!("a press on a knob, {off} beside its middle, changes nothing: {} and {}", now.0, now.1));
        page(view, || { let _ = id("autoEqReset").call("click", &[]); });
        view.run();
        // Not a double click with the next one.
        wait(app, 0.7);
    }
    // ---- Dragged.
    judge("range, low end", false, &hand(LOW, 4.0, at(400.0), 1.2, 30.0));
    crate::check::film(app, view, bar, 0.01, &format!("{dir}/low"));
    judge("range, high end", false, &hand(HIGH, -4.0, at(5000.0), 1.2, 30.0));
    let back = (value(view, "autoEqStrength").parse::<f64>().unwrap_or(0.0), left());
    let s = place("#autoEqStrength");
    let to = |k: f64| s[0] + 12.0 + (s[2] - 24.0) * k;
    judge("strength up", true, &hand("#autoEqStrength", 5.0, to(1.0) + 5.0, 1.2, 25.0));
    judge("strength down", true, &hand("#autoEqStrength", -5.0, to(0.1) - 5.0, 1.5, 25.0));
    shot(view, &format!("{dir}/dragged.png"));
    println!("     before the strength was dragged: {back:?}");
    // Found once and then only mixed: a search of its own for the same strength has to end at the same filters.
    let dragged = (left(), text(view, "autoEqNote"));
    click(app, view, "#autoEqRun");
    wait(app, 0.3);
    check((left() - dragged.0).abs() < 1e-9 && text(view, "autoEqNote") == dragged.1, format!("the button finds the same filters as the drag: {:.4} dB, {:.4}; \"{}\"", dragged.0, left(), dragged.1));
    // ---- One drag is one step back, and the bar holds its filters after that as well.
    wait(app, 1.6);
    let (before, text_before) = (left(), text(view, "autoEqStrengthText"));
    hand("#autoEqStrength", 0.0, to(0.9), 0.8, 10.0);
    wait(app, 1.6);
    let after = left();
    click(app, view, "#undoBtn");
    wait(app, 0.6);
    check((left() - before).abs() < 1e-9 && after != before, format!("one drag is one step: {before:.3} dB, {after:.3} after it, {:.3} when it is undone", left()));
    check(text(view, "autoEqStrengthText") == text_before, format!("and the bar says what is there again: {} for {text_before}", text(view, "autoEqStrengthText")));
    let undone = left();
    hand("#autoEqStrength", 0.0, to(0.7), 0.8, 10.0);
    check(left() != undone, format!("after an undo the filters still follow: {undone:.3} dB, then {:.3}", left()));
    // ---- An undo while it is held: the preset before, and the bar holds its filters all the same.
    wait(app, 1.6);
    let (x, y, held) = (knob("#autoEqStrength"), middle("#autoEqStrength"), left());
    for (kind, at) in [(E::MouseMoved, x), (E::LeftMouseDown, x), (E::LeftMouseDragged, x - 20.0)] {
        real(view, kind, (at, y));
        wait(app, 0.05);
    }
    page(view, || { let _ = id("undoBtn").call("click", &[]); });
    view.run();
    for i in 0..30 {
        real(view, E::LeftMouseDragged, (x - 20.0 - i as f64, y));
        wait(app, 0.01);
    }
    real(view, E::LeftMouseUp, (x - 50.0, y));
    wait(app, 0.6);
    let after = left();
    hand("#autoEqStrength", 0.0, to(0.95), 0.5, 0.0);
    check(after != held && left() != after, format!("an undo in the middle of a drag: {held:.3} dB, {after:.3} when let go, and it still follows: {:.3}", left()));
    // ---- Switched off: a press alone does not switch the corrections on.
    wait(app, 1.6);
    let enabled = || page(view, || { let all = window().get("state").get("preset").get("pipeline"); (0..webish::object::length(&all)).map(|i| all.get(&i.to_string()).get("enabled").is_truthy()).collect::<Vec<_>>() });
    page(view, || { let all = window().get("state").get("preset").get("pipeline"); (0..webish::object::length(&all)).map(|i| all.get(&i.to_string())).filter(|s| s.get("name").text() == "15Band PEQ").for_each(|s| s.set("enabled", false)); });
    let before = enabled();
    let p = (knob("#autoEqStrength"), middle("#autoEqStrength"));
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, p);
    }
    wait(app, 0.3);
    let pressed = enabled();
    hand("#autoEqStrength", 0.0, to(0.6), 0.4, 0.0);
    check(pressed == before && enabled() != before, "a press leaves what is off as it is, a drag switches the corrections on".into());
    // ---- A press and a second one that drags: no double click.
    click(app, view, "#autoEqReset");
    wait(app, 0.7);
    hand(LOW, 0.0, at(200.0), 0.4, 0.0);
    let p = (knob(LOW), middle(LOW));
    for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
        real(view, kind, p);
    }
    wait(app, 0.08);
    hand(LOW, 0.0, at(300.0), 0.4, 0.0);
    check(text(view, "autoEqRangeText").starts_with("3"), format!("a press and at once a drag: {}", text(view, "autoEqRangeText")));
}

/// The Capture page: which apps, where to, only listening in, and the recorder with its pictures. The sound is simulated.
pub fn capture(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: Check) {
    let saved = format!("{dir}/saved");
    let _ = std::fs::remove_dir_all(&saved);
    webish::files::keep_in(saved.clone().into());
    let status = || text(view, "liveRoutingStatusText");
    let until = |most: f64, done: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs_f64(most);
        while !done() && Instant::now() < end {
            wait(app, 0.05);
        }
        done()
    };
    let rows = || page(view, || {
        let all = document().call("querySelectorAll", &["#capApps [data-app]".into()]).unwrap_or_default();
        (0..webish::object::length(&all)).map(|i| {
            let (r, of) = (all.get(&i.to_string()), |r: &JsValue, w: &str| r.call("querySelector", &[w.into()]).unwrap_or_default());
            (of(&r, "span").get("textContent").text(), of(&r, "small").get("textContent").text(), of(&r, "input").get("checked").is_truthy())
        }).collect::<Vec<_>>()
    });
    let opened = || other.opened.lock().unwrap().clone();
    let out = || f32::from_bits(other.out.load(Relaxed) as u32);
    let set = |name: &str, to: &str| {
        page(view, || {
            id(name).set("value", to);
            id(name).call("dispatchEvent", &[webish::dom::event("change", true)])
        }).ok();
        view.run();
        wait(app, 0.2);
    };
    click(app, view, "#uiTabBtn-live");
    check(until(3.0, &|| rows().len() == 5), format!("the apps are listed while nothing is captured: {:?}", rows()));
    check(opened().is_none() && status() == "Not capturing" && text(view, "recHint").contains("Start the capture"), format!("and no device is open: {}, {}", status(), text(view, "recHint")));
    check(text(view, "capAllowed") == "Given", format!("macOS's permission: {}", text(view, "capAllowed")));
    let pictures = page(view, || {
        let all = document().call("querySelectorAll", &["#capApps img".into()]).unwrap_or_default();
        (0..webish::object::length(&all)).filter(|i| all.get(&i.to_string()).call("getBoundingClientRect", &[]).unwrap_or_default().get("width").number() > 19.0).count()
    });
    check(pictures == 5, format!("{pictures} of them with a picture"));
    shot(view, &format!("{dir}/capture-off.png"));
    // ---- All apps.
    other.plays.store(true, Relaxed);
    other.lively.store(true, Relaxed);
    click(app, view, "#liveInputToggleBtn");
    check(until(3.0, &|| status() == "Capturing all apps · to Simulated output"), status());
    check(until(4.0, &|| rows().iter().any(|r| r.0 == "Music" && r.1 == "Playing")), format!("{:?}", rows()));
    wait(app, 5.0);
    for name in ["liveLatencyReadout", "capDelayIn", "capDelayOwn", "capDelayOut", "capWork", "capGaps", "liveDetailCtx", "liveDetailGraph", "liveDetailEngine", "liveDetailHeap", "liveDetailBattery", "liveDetailFps"] {
        println!("     {name}: {}", text(view, name));
    }
    check(text(view, "liveLatencyReadout").starts_with("5") && text(view, "capGaps") == "None" && text(view, "capWork").ends_with('%'), format!("{}, work {}", text(view, "liveLatencyReadout"), text(view, "capWork")));
    shot(view, &format!("{dir}/capture-on.png"));
    // ---- Only some of them: what plays goes on, and can be taken out.
    click(app, view, "[data-which=only]");
    wait(app, 0.5);
    check(rows().iter().filter(|r| r.2).map(|r| &*r.0).eq(["Music"]) && status().starts_with("Capturing Music ·"), format!("{}: {:?}", status(), opened()));
    check(opened().is_some_and(|o| o.0.apps == Apps::Only(vec!["com.apple.Music".into()])), format!("{:?}", opened()));
    click(app, view, "[data-app=\"com.apple.Safari\"]");
    click(app, view, "[data-app=\"com.apple.Music\"]");
    check(until(5.0, &|| status() == "Capturing Safari · nothing plays"), format!("without the one that plays: {}", status()));
    click(app, view, "[data-which=except]");
    check(until(3.0, &|| status() == "Capturing all apps but Safari · to Simulated output"), status());
    check(opened().is_some_and(|o| o.0.apps == Apps::Except(vec!["com.apple.Safari".into()])), format!("{:?}", opened()));
    shot(view, &format!("{dir}/capture-except.png"));
    // ---- Another output, and that one gone.
    set("liveOutputSelect", "simulated-headphones");
    check(until(3.0, &|| status().ends_with("to Simulated headphones")), status());
    other.gone.store(true, Relaxed);
    ::page::system(mac_core::follow::Event::Devices);
    check(until(8.0, &|| status() == "Capture: Simulated headphones is not connected."), format!("pulled out: {}", status()));
    check(until(3.0, &|| page(view, || id("liveOutputSelect").get("textContent").text()).contains("Simulated headphones (not connected)")), "the list says so, too".into());
    shot(view, &format!("{dir}/capture-gone.png"));
    other.gone.store(false, Relaxed);
    ::page::system(mac_core::follow::Event::Devices);
    check(until(8.0, &|| status().ends_with("to Simulated headphones")), format!("and back: {}", status()));
    set("liveOutputSelect", "");
    check(until(3.0, &|| status().ends_with("to Simulated output")), status());
    // ---- Only listening in: nothing of ours is heard, and it is recorded all the same.
    other.lively.store(false, Relaxed);
    wait(app, 0.3);
    check(out() > 0.01, format!("heard through MyBRIR: {}", out()));
    click(app, view, "[data-heard=listen]");
    check(until(3.0, &|| status().ends_with("only listening in") && out() == 0.0), format!("{}, {} on the output", status(), out()));
    check(page(view, || id("liveMuteBtn").get("disabled").is_truthy()), "no volume for what is not played".into());
    crate::logic::catch_saved();
    click(app, view, "#recToggleBtn");
    wait(app, 4.0);
    println!("     {} · {}", text(view, "recTitle"), text(view, "recStatus"));
    check(text(view, "recTitle") == "Recording" && text(view, "recStatus").starts_with("0:0"), text(view, "recStatus"));
    shot(view, &format!("{dir}/recording.png"));
    click(app, view, "#recToggleBtn");
    let mut saved = Vec::new();
    until(4.0, &|| !page(view, || id("recTake").get("hidden").is_truthy()));
    wait(app, 0.4);
    saved.extend(crate::logic::catch_saved());
    let peak = saved.pop().and_then(|(name, bytes)| {
        let mut d = mac_audio::decode::Decoder::open(std::sync::Arc::new(bytes), &name, 0.0).ok()?;
        let mut part = vec![0f32; 2 * 48000];
        let n = d.read(&mut part).ok()?;
        Some((d.seconds(), part[..2 * n].iter().fold(0f32, |m, x| m.max(x.abs()))))
    });
    check(peak.is_some_and(|(t, p)| (3.5..5.5).contains(&t) && (p - LEVEL).abs() < 0.001), format!("recorded as it came: {peak:?}"));
    check(text(view, "recTakeAbout").ends_with("peak -12.0 dB"), format!("{}: {}", text(view, "recTakeName"), text(view, "recTakeAbout")));
    // ---- It can be played, from any place.
    click(app, view, "#recPlayBtn");
    wait(app, 1.0);
    let playing = || page(view, || id("recPlayBtn").call("getAttribute", &["aria-pressed".into()]).unwrap_or_default().text()) == "true";
    check(playing(), "the recording plays".into());
    shot(view, &format!("{dir}/recorded.png"));
    check(until(6.0, &|| !playing()), "and ends".into());
    click(app, view, "#recTakeWave");
    check(until(1.0, &playing) && until(4.0, &|| !playing()), "a click on its picture plays from there".into());
    // ---- In other windows and the light theme.
    click(app, view, "[data-heard=through]");
    click(app, view, "[data-which=all]");
    other.lively.store(true, Relaxed);
    wait(app, 2.5);
    let theme = |to: &str| {
        page(view, || first(&format!("#settingsTheme [data-value=\"{to}\"]")).call("click", &[])).ok();
        view.run();
    };
    theme("light");
    wait(app, 2.5);
    shot(view, &format!("{dir}/capture-light.png"));
    theme("dark");
    for (w, h) in [(1000.0, 760.0), (600.0, 820.0)] {
        if let Some(window) = view.window() {
            window.setContentSize(objc2_foundation::NSSize { width: w, height: h });
        }
        wait(app, 2.5);
        shot(view, &format!("{dir}/capture-{w}.png"));
    }
    if let Some(window) = view.window() {
        window.setContentSize(objc2_foundation::NSSize { width: 1440.0, height: 900.0 });
    }
    click(app, view, "#liveInputToggleBtn");
    check(until(2.0, &|| status() == "Not capturing"), status());
    println!("     {:.1} MB", usage().1);
}

/// Lists that are scrolled as by a trackpad and by a mouse wheel, and the menus that open under the pointer: how even, how soon, how dear.
pub fn smooth(app: &NSApplication, view: &PageView, _: &str, check: Check) {
    use crate::{threads::Threads, window::FRAMES};
    page(view, || id("libFactoryBtn").call("click", &[])).ok();
    view.run();
    crate::system::seen(view, true, true);
    wait(app, 2.5);
    let middle = |v: &mut Vec<f64>, share: f64| {
        v.sort_by(f64::total_cmp);
        v.get(((v.len() as f64 * share) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0)
    };
    // ---- A trackpad: 120 events a second, always the same way.
    // `SECONDS`: longer, for a profile.
    let long = std::env::var("SECONDS").ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(2.0);
    let scroll = |name: &str, over: &str| {
        // The middle of what is seen of it.
        let (x, y) = page(view, || {
            let (r, high) = (first(over).call("getBoundingClientRect", &[]).unwrap_or_default(), window().get("innerHeight").number());
            let (top, end) = (r.get("top").number().max(0.0), r.get("bottom").number().min(high));
            (r.get("left").number() + r.get("width").number() / 2.0, (top + end) / 2.0)
        });
        real(view, E::MouseMoved, (x, y));
        wait(app, 0.5);
        // Whatever it is that can be scrolled there.
        let list = page(view, || {
            let mut at = document().call("elementFromPoint", &[x.into(), y.into()]).unwrap_or_default();
            while at.is_truthy() && at.get("scrollHeight").number() < at.get("clientHeight").number() + 40.0 {
                at = at.get("parentElement");
            }
            at
        });
        let node = webish::dom::node_of(&list);
        let at = || node.and_then(|n| view.state().doc.borrow().get_node(n).map(|n| n.scroll_offset().y)).unwrap_or(0.0);
        FRAMES.set(Some(Vec::new()));
        println!("({name})");
        // Two screens' refreshes of it are under way before it is measured.
        let (mut sent, mut places, mut from, mut threads, mut begun) = (0u32, Vec::new(), at(), Threads::now(), Instant::now());
        while (sent as f64) < long * 120.0 {
            // A second down, a second up again. Sleeps until the next one, as the app does: what the test costs is not to be counted.
            wheel(view, x, y, if sent % 240 < 120 { -6.0 } else { 6.0 });
            sent += 1;
            wait(app, (sent as f64 / 120.0 - begun.elapsed().as_secs_f64()).max(0.0005));
            places.push((begun.elapsed().as_secs_f64(), at()));
            if sent == 1 {
                (from, threads, begun) = (from.min(at()), Threads::now(), Instant::now());
            }
        }
        let cost = Threads::now().since(&threads);
        let frames = FRAMES.take().unwrap_or_default();
        let mut took: Vec<f64> = frames.iter().map(|f| f.1 * 1e3).collect();
        let late = frames.windows(2).filter(|w| (w[1].0 - w[0].0).as_secs_f64() > 0.025).count();
        // How uneven the steps are, against the mean of them.
        let whole = crate::window::WHOLE.replace(0);
        let steps: Vec<f64> = places.windows(2).filter(|w| w[1].0 > 0.2 && w[1].0 < 0.9).map(|w| (w[1].1 - w[0].1).abs()).collect();
        let mean = steps.iter().sum::<f64>() / steps.len().max(1) as f64;
        let uneven = (steps.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / steps.len().max(1) as f64).sqrt() / mean.max(1e-9);
        let far = places.iter().fold(0f64, |m, p| m.max((p.1 - from).abs()));
        let (anew, over) = crate::window::DRAWN.get();
        println!("     {name}: {anew} elements drawn anew in the last frame, {over} taken over");
        println!("     {name}: {:.0} frames a second, {whole} of them whole, {late} gaps; {:.1} ms in the middle, {:.1} for nine of ten, {:.1} at most; steps of {mean:.1} px, uneven by {:.0}%; {cost}",
            frames.len() as f64 / long, middle(&mut took, 0.5), middle(&mut took, 0.9), middle(&mut took, 1.0), 100.0 * uneven);
        check(far > 200.0, format!("{name} went {far:.0} px"));
    };
    scroll("the list of filters", "#effeTuneWorkbenchContainer");
    click(app, view, "[data-drawer=headphones]");
    wait(app, 0.6);
    scroll("the headphones", "#hpList");
    click(app, view, "#settingsBtn");
    wait(app, 0.8);
    page(view, || first("#settingsPages [data-value=data]").call("click", &[])).ok();
    view.run();
    wait(app, 0.5);
    scroll("the settings", ".set-body");
    // A text that is scrolled by itself goes as far as it says.
    page(view, || first("#settingsPages [data-value=about]").call("click", &[])).ok();
    page(view, || id("settingsLicence").call("click", &[])).ok();
    view.run();
    wait(app, 1.0);
    page(view, || id("settingsLicenceText").call("scrollIntoView", &[])).ok();
    wait(app, 0.5);
    let (x, y) = page(view, || centre(&id("settingsLicenceText")));
    let scale = view.state().size.get().scale;
    real(view, E::MouseMoved, (x, y));
    wait(app, 0.3);
    let words = || {
        let inner = kurbo::Rect::new(x - 60.0, y - 100.0, x + 60.0, y + 100.0).scale_from_origin(scale);
        view.state().frame.borrow().list().find_map(|(c, r)| match c {
            anyrender::recording::RenderCommand::GlyphRun(g) if r.overlaps(inner) && g.glyphs.len() > 20 => Some(g.transform.as_coeffs()[5]),
            _ => None,
        })
    };
    let at = || page(view, || id("settingsLicenceText").get("scrollTop").number());
    // Once, so that it is known; then a little further.
    wheel(view, x, y, -30.0);
    wait(app, 0.7);
    let (place, from) = (words(), at());
    wheel(view, x, y, -50.0);
    wait(app, 0.7);
    let (gone, way) = (place.zip(words()).map(|(a, b)| a - b), at() - from);
    check(way > 40.0 && gone.is_some_and(|g| (g - way * scale).abs() < 1.5), format!("the licence: scrolled by {way} px, its text went {gone:?} for {}", way * scale));
    click(app, view, "#settingsClose");
    wait(app, 0.6);
    // ---- A mouse: a few lines at once, then nothing. It is to go there, not to jump; and as far as before.
    let (x, y) = page(view, || centre(&id("hpList")));
    real(view, E::MouseMoved, (x, y));
    wait(app, 0.5);
    let at = || page(view, || id("hpList").get("scrollTop").number());
    let (from, mut places) = (at(), vec![]);
    for _ in 0..3 {
        crate::check::clicks(view, x, y, -5.0);
        let begun = Instant::now();
        while begun.elapsed().as_secs_f64() < 0.06 {
            wait(app, 0.002);
            places.push(at());
        }
    }
    wait(app, 0.4);
    let (way, mut steps) = (at() - from, places.windows(2).map(|w| w[1] - w[0]).filter(|s| *s > 0.0).collect::<Vec<_>>());
    let largest = middle(&mut steps, 1.0);
    check((way - 300.0).abs() < 1.0 && steps.len() > 6 && largest < 60.0, format!("three clicks of a wheel: {way:.0} px in {} steps, the largest {largest:.0}", steps.len()));
    // ---- The menus: from the pointer's arrival to all of it on the screen, and from one to the next.
    let shown = |name: &str| page(view, || !id(name).get("classList").call("contains", &["hidden".into()]).unwrap_or_default().is_truthy());
    let hover = |button: &str, pop: &str, what: &str| {
        let to = page(view, || centre(&id(button)));
        let (threads, begun) = (Threads::now(), Instant::now());
        FRAMES.set(Some(Vec::new()));
        real(view, E::MouseMoved, to);
        while !shown(pop) && begun.elapsed().as_secs_f64() < 2.0 {
            wait(app, 0.001);
        }
        let opens = begun.elapsed().as_secs_f64() * 1e3;
        // Until nothing is drawn any more.
        let mut last = Instant::now();
        let mut n = 0;
        while last.elapsed().as_secs_f64() < 0.15 && begun.elapsed().as_secs_f64() < 3.0 {
            wait(app, 0.005);
            let now = FRAMES.with_borrow(|f| f.as_ref().map_or(0, Vec::len));
            if now > n {
                (n, last) = (now, Instant::now());
            }
        }
        let frames = FRAMES.take().unwrap_or_default();
        let done = frames.last().map_or(0.0, |f| (f.0 - begun).as_secs_f64() * 1e3 + f.1 * 1e3);
        let first = frames.iter().find(|f| (f.0 - begun).as_secs_f64() * 1e3 >= opens - 1.0).map_or(0.0, |f| (f.0 - begun).as_secs_f64() * 1e3 + f.1 * 1e3);
        println!("     {what}: open after {opens:.0} ms, seen after {first:.0}, done after {done:.0}; {} frames, {:.1} ms at most; {}", frames.len(), frames.iter().fold(0f64, |m, f| m.max(f.1 * 1e3)), Threads::now().since(&threads));
        (opens, first)
    };
    // The left end of the graph: none of them reaches so far.
    let away = || real(view, E::MouseMoved, page(view, || {
        let r = id("frCanvas").call("getBoundingClientRect", &[]).unwrap_or_default();
        (r.get("left").number() + 30.0, r.get("bottom").number() - 30.0)
    }));
    away();
    wait(app, 1.0);
    hover("displayPopoverBtn", "displayPopover", "the first menu");
    hover("sumPopoverBtn", "sumPopover", "the next one");
    hover("effetunePopoverBtn", "effetunePopover", "the effects");
    away();
    let begun = Instant::now();
    while shown("effetunePopover") && begun.elapsed().as_secs_f64() < 3.0 {
        wait(app, 0.001);
    }
    println!("     it closes {:.0} ms after the pointer has gone", begun.elapsed().as_secs_f64() * 1e3);
    // Rapid menu-to-menu / tab-to-tab / drawer-to-drawer sweep CPU measurement.
    let (u0, t0) = (usage().0, Instant::now());
    let mut peak_cpu = 0.0f64;
    let seq = [
        ("displayPopoverBtn", true), ("sumPopoverBtn", true), ("effetunePopoverBtn", true),
        ("displayPopoverBtn", true), ("sumPopoverBtn", true), ("effetunePopoverBtn", true),
    ];
    for (btn, is_hover) in seq {
        let (su0, st0) = (usage().0, Instant::now());
        if is_hover {
            real(view, E::MouseMoved, page(view, || centre(&id(btn))));
        } else {
            click(app, view, &format!("#{btn}"));
        }
        wait(app, 0.2);
        let dt = st0.elapsed().as_secs_f64().max(1e-3);
        peak_cpu = peak_cpu.max(100.0 * (usage().0 - su0) / dt);
    }
    away();
    wait(app, 0.35);
    let menu_cpu = 100.0 * (usage().0 - u0) / t0.elapsed().as_secs_f64().max(1e-3);
    println!("     menu sweep: {menu_cpu:.2}% avg CPU, {peak_cpu:.2}% peak CPU");
    let (u0, t0) = (usage().0, Instant::now());
    let mut nav_peak = 0.0f64;
    for sel in ["[data-drawer=room]", "[data-drawer=headphones]", "[data-drawer=files]", "#uiTabBtn-live", "#uiTabBtn-spatial", "#uiTabBtn-analyze"] {
        let (su0, st0) = (usage().0, Instant::now());
        click(app, view, sel);
        let dt = st0.elapsed().as_secs_f64().max(1e-3);
        nav_peak = nav_peak.max(100.0 * (usage().0 - su0) / dt);
    }
    let nav_cpu = 100.0 * (usage().0 - u0) / t0.elapsed().as_secs_f64().max(1e-3);
    println!("     tab/drawer sweep: {nav_cpu:.2}% avg CPU, {nav_peak:.2}% peak CPU");
    wait(app, 0.5);
}

/// A list on its way, as it is on the screen: `MYBRIR_PART=filmed`. It goes at an even pace, and a narrow column of it is looked at again and
/// again. From one look to the next all of it has gone as far as the time says, nothing of it is missing, and it never stands still or jumps.
pub fn filmed(app: &NSApplication, view: &PageView, dir: &str, check: Check) {
    crate::system::seen(view, true, true);
    // In front, or macOS shows it less often.
    if let Some(w) = view.window() {
        w.orderFrontRegardless();
    }
    wait(app, 2.5);
    let list = page(view, || first("#effeTuneWorkbenchContainer").call("closest", &[".drawer-body".into()]).unwrap_or_default());
    let r = page(view, || {
        let r = list.call("getBoundingClientRect", &[]).unwrap_or_default();
        ["left", "top", "right", "bottom"].map(|k| r.get(k).number())
    });
    let high = page(view, || window().get("innerHeight").number());
    let (x, y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3].min(high)) / 2.0);
    real(view, E::MouseMoved, (x, y));
    // From the numbers of the rows to their kinds.
    let strip = kurbo::Rect::new(r[0] + 20.0, r[1] + 8.0, r[0] + 300.0, r[3].min(high) - 8.0);
    let node = webish::dom::node_of(&list);
    let at = || node.and_then(|n| view.state().doc.borrow().get_node(n).map(|n| n.scroll_offset().y)).unwrap_or(0.0);
    let pace = std::env::var("PACE").ok().and_then(|p| p.parse::<f64>().ok()).unwrap_or(12.0);
    let (begun, mut looks, mut sent) = (Instant::now(), Vec::new(), 0u32);
    while begun.elapsed().as_secs_f64() < 2.2 && at() < 2400.0 {
        // With each refresh of the display, as a trackpad's events come.
        while (sent as f64) < begun.elapsed().as_secs_f64() * 60.0 {
            wheel(view, x, y, -pace);
            sent += 1;
        }
        wait(app, 0.002);
        if let Some(i) = crate::check::part_of(view, strip) {
            looks.push((begun.elapsed().as_secs_f64(), at(), i));
        }
    }
    let (n, far) = (looks.len(), at());
    for (k, (t, a, i)) in looks.iter().enumerate() {
        crate::check::save_picture(i, &format!("{dir}/film-{k:03}-{:.1}-{a:.1}.png", t * 1e3));
    }
    check(n > 40 && far > 500.0, format!("{n} looks at a list that went {far:.0} px at {pace} a frame"));
}

/// Every icon on every page can be seen: some of its pixels differ clearly from what is around it. On the accent's buttons outlined ones were
/// not there at all (the owner's picture of 2027-01-01).
pub fn icons(app: &NSApplication, view: &PageView, dir: &str, check: Check) {
    let light = |p: [f64; 3]| {
        let c = p.map(|x| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) });
        0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
    };
    let set = |name: &str, to: &str| {
        page(view, || {
            id(name).set("value", to);
            for kind in ["input", "change"] {
                id(name).call("dispatchEvent", &[webish::dom::event(kind, true)]).ok();
            }
        });
        view.run();
    };
    let press = |what: &str| {
        page(view, || first(what).call("click", &[])).ok();
        view.run();
        wait(app, 0.1);
    };
    // A track, so that the player's buttons are on.
    let song = format!("{dir}/icons.ec3");
    if std::fs::copy(format!("{}/tests/joc/joc.lifecycle.ec3", crate::check::project()), &song).is_err() {
        return check(false, "no track for the player".into());
    }
    press("#uiTabBtn-spatial");
    wait(app, 0.5);
    let to = page(view, || centre(&id("spatialSpeakerStage")));
    view.files_at(Some(CGPoint { x: to.0, y: to.1 }), Some(vec![song.into()]));
    wait(app, 1.0);
    for _ in 0..2 {
        press("#spatialRepeatBtn");
    }
    press("#spatialShuffleBtn");
    press("#libFactoryBtn");
    // Its page, the number of it there, its button, the share of pixels that differ and by how much at most.
    let look = |place: &str| {
        // The pointer on none of them, and hints and movements at rest.
        real(view, E::MouseMoved, (4.0, 300.0));
        wait(app, 1.0);
        let Some((wide, high, all)) = crate::check::pixels(view) else { return println!("     no picture of {place}") };
        let k = view.state().size.get().scale;
        let list = page(view, || {
            let all = document().call("querySelectorAll", &["svg".into()]).unwrap_or_default();
            (0..webish::object::length(&all)).filter_map(|i| {
                let icon = all.get(&i.to_string());
                let r = icon.call("getBoundingClientRect", &[]).unwrap_or_default();
                let r = ["left", "top", "width", "height"].map(|k| r.get(k).number());
                // What is scrolled out of sight or lies under something else is not looked at.
                let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
                let hit = document().call("elementFromPoint", &[x.into(), y.into()]).unwrap_or_default();
                let holder = icon.call("closest", &["button, label, .rail-icon, .stat, div".into()]).unwrap_or_default();
                let seen = hit.is_truthy() && (holder.call("contains", &[hit.clone()]).unwrap_or_default().is_truthy() || hit.call("contains", &[icon.clone()]).unwrap_or_default().is_truthy());
                let button = icon.call("closest", &["button, label".into()]).unwrap_or_default();
                let off = button.get("disabled").is_truthy();
                let name = [button.get("id").text(), button.get("title").text(), icon.get("id").text()].into_iter().find(|t| !t.is_empty() && t != "undefined").unwrap_or_default();
                (r[2] > 6.0 && r[3] > 6.0 && r[2] < 60.0 && seen).then_some((name, r, off))
            }).collect::<Vec<_>>()
        });
        let at = |x: usize, y: usize| {
            let i = 4 * (y.min(high - 1) * wide + x.min(wide - 1));
            [0, 1, 2].map(|c| all[i + c] as f64 / 255.0)
        };
        let mut bad = Vec::new();
        for (name, r, off) in &list {
            let [x0, y0, w, h] = r.map(|v| (v * k).round().max(0.0) as usize);
            // Around it is what it has to stand out from.
            let mut edge: Vec<f64> = (0..w).flat_map(|i| [at(x0 + i, y0.saturating_sub(1)), at(x0 + i, y0 + h)]).map(light).collect();
            edge.sort_by(f64::total_cmp);
            let ground = edge[edge.len() / 2];
            let apart = |p: [f64; 3]| { let l = light(p); (l.max(ground) + 0.05) / (l.min(ground) + 0.05) };
            let clear = if *off { 1.15 } else { 2.0 };
            let ink = (0..w * h).filter(|i| apart(at(x0 + i % w, y0 + i / w)) > clear).count() as f64 / (w * h).max(1) as f64;
            if ink < 0.02 {
                bad.push(format!("{name} ({:.1}% ink)", 100.0 * ink));
            }
        }
        println!("     {}", list.iter().map(|l| &*l.0).collect::<Vec<_>>().join(", "));
        check(bad.is_empty() && !list.is_empty(), format!("{place}: {} icons, hardly to be seen: {bad:?}", list.len()));
    };
    for accent in ["#ff45fc", "#d4a017"] {
        set("settingsAccent", accent);
        for theme in ["dark", "light"] {
            press(&format!("#settingsTheme [data-value=\"{theme}\"]"));
            wait(app, 0.6);
            for (tab, name) in [("spatial", "Spatial"), ("analyze", "Graph"), ("live", "Capture"), ("mushra", "blind test")] {
                press(&format!("#uiTabBtn-{tab}"));
                look(&format!("{name}, {theme}, {accent}"));
                if tab == "spatial" || tab == "analyze" {
                    shot(view, &format!("{dir}/icons-{tab}-{theme}-{}.png", &accent[1..]));
                }
            }
        }
    }
}

/// The meters, which a thread of their own moves: they go where they are told without a jump, nothing of it wakes the main thread, and at the
/// end all of them fall.
pub fn gauges(app: &NSApplication, view: &PageView, other: &mac_core::simulated::Simulated, check: &dyn Fn(bool, String)) {
    use objc2_core_foundation::{kCFRunLoopCommonModes, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static PASSES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C-unwind" fn pass(_: *mut CFRunLoopObserver, _: CFRunLoopActivity, _: *mut std::ffi::c_void) {
        PASSES.fetch_add(1, Relaxed);
    }
    // SAFETY: no context; a constant of the framework.
    if let Some((o, l)) = unsafe { CFRunLoopObserver::new(None, CFRunLoopActivity::AfterWaiting.0, true, 0, Some(pass), std::ptr::null_mut()) }.zip(CFRunLoop::main()) {
        unsafe { l.add_observer(Some(&o), kCFRunLoopCommonModes) };
    }
    let press = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
    };
    let passes = |seconds: f64| {
        let (before, t) = (PASSES.load(Relaxed), Instant::now());
        wait(app, seconds);
        (PASSES.load(Relaxed) - before) as f64 / t.elapsed().as_secs_f64()
    };
    // The check's own loop makes some, too.
    wait(app, 2.0);
    let at_rest = passes(3.0);
    other.plays.store(true, Relaxed);
    other.lively.store(true, Relaxed);
    press("liveInputToggleBtn");
    crate::system::seen(view, true, true);
    wait(app, 2.0);
    let slot = |name: &str| page(view, || webish::canvas::slot_of(&id(name))).expect("a live canvas");
    let (meters, spectrum) = (slot("playerMeters"), slot("spectrumCanvas"));
    // Three seconds of it, as it is on the screen: how high the left bar stands, and where it was told to go by then. Seen for when the ways
    // that are over are cleared as well.
    let area = page(view, || {
        let r = webish::web::Element::from(id("meterBox").call("querySelector", &["[data-meter-track]".into()]).expect("a track")).get_bounding_client_rect();
        kurbo::Rect::new(r.left() + r.width() / 2.0 - 1.0, r.top() + 1.0, r.left() + r.width() / 2.0 + 1.0, r.bottom() - 1.0)
    });
    let (begun, mut seen, mut told) = (Instant::now(), Vec::new(), Vec::<(f64, f64)>::new());
    while begun.elapsed().as_secs_f64() < 3.0 {
        let goes = crate::gauges::shown(meters, |v| v.bars[0]).unwrap_or(-1.0);
        let t = begun.elapsed().as_secs_f64();
        if told.last().is_none_or(|l| l.1 != goes) {
            told.push((t, goes));
        }
        if let Some(h) = crate::check::part_of(view, area).map(|i| filled(&i)) {
            seen.push((0.5 * (t + begun.elapsed().as_secs_f64()), h));
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    // Where it has to be at a time, if the screen is `late` behind. It may be ahead: it is made for the display's next frame, and a telling is
    // noticed up to a picture later. The first picture takes long.
    let gap = 1.0 / 15.0;
    let want = |t: f64| {
        let i = told.partition_point(|x| x.0 <= t);
        (i >= 4).then(|| told[i - 2].1 + (told[i - 1].1 - told[i - 2].1) * ((t - told[i - 1].0) / gap).min(1.0))
    };
    let off = |late: f64| {
        let mut all: Vec<f64> = seen.iter().filter_map(|(t, h)| want(t - late).map(|w| (w - h).abs())).collect();
        all.sort_by(f64::total_cmp);
        all
    };
    let late = (-25..80).map(|ms| ms as f64 / 1000.0).min_by(|a, b| off(*a).iter().sum::<f64>().total_cmp(&off(*b).iter().sum())).unwrap_or(0.0);
    let all = off(late);
    let far = told.windows(2).map(|w| (w[1].1 - w[0].1).abs()).fold(0.0, f64::max);
    if std::env::var_os("TRACE").is_some() {
        told.iter().for_each(|(t, h)| println!("told {t:.4} {h:.4}"));
        seen.iter().for_each(|(t, h)| println!("seen {t:.4} {h:.4}"));
    }
    // Two frames of the display are half of a way.
    let (middle, most) = (all.get(all.len() / 2).copied().unwrap_or(1.0), all.last().copied().unwrap_or(1.0));
    check(
        (40..=48).contains(&told.len()) && seen.len() > 60 && far > 0.05 && middle < 0.02 && most < 0.5 * far,
        format!("the level goes where it is told, without a jump: told {} times in 3 s, by up to {far:.2} of its length; {} looks at the screen, {:.0} ms ahead, off by {middle:.3} in the middle and {most:.3} at most", told.len(), seen.len(), -late * 1e3),
    );
    let with_sound = passes(4.0);
    check(with_sound - at_rest < 5.0, format!("the main thread sleeps meanwhile: {with_sound:.1} passes of its loop a second, {at_rest:.1} with nothing playing"));
    let (bars, words) = crate::gauges::shown(meters, |v| (v.bars.clone(), v.words.clone())).unwrap_or_default();
    let points = crate::gauges::shown(spectrum, |v| v.curve.len()).unwrap_or(0);
    check(bars.len() == 2 && bars.iter().all(|b| *b > 0.1) && words.iter().all(|w| w.starts_with('-') && w.contains('.')) && points == 61, format!("levels {bars:.2?}, {words:?}, a spectrum of {points} points"));
    // Another range of frequencies, and another theme: described anew, the same sound goes on.
    page(view, || id("spectrumDetailSelect").set("value", "12"));
    page(view, || id("spectrumDetailSelect").call("dispatchEvent", &[webish::dom::event("change", true)])).ok();
    view.run();
    wait(app, 0.4);
    let points = crate::gauges::shown(spectrum, |v| v.curve.len()).unwrap_or(0);
    check(points == 121, format!("twice as fine: {points} points"));
    // Other apps are quiet: fewer looks. Then nothing plays any more.
    press("liveInputToggleBtn");
    wait(app, 2.5);
    let (bars, words) = crate::gauges::shown(meters, |v| (v.bars.clone(), v.words.clone())).unwrap_or_default();
    let points = crate::gauges::shown(spectrum, |v| v.curve.len()).unwrap_or(0);
    check(bars == [0.0; 2] && words == ["-\u{221e}"; 2] && points == 0, format!("at the end all of it has fallen: {bars:?}, {words:?}, {points} points"));
    let asked = crate::gauges::LOOKS.load(Relaxed);
    wait(app, 1.0);
    check(crate::gauges::LOOKS.load(Relaxed) == asked, "and nobody looks any more".into());
}

/// How much of an upright strip is in colour, from below.
fn filled(image: &objc2_core_graphics::CGImage) -> f64 {
    use objc2_core_graphics::*;
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    let mut data = vec![0u8; 4 * w * h];
    // SAFETY: the context does not outlive its memory.
    if let Some(cg) = unsafe { CGBitmapContextCreate(data.as_mut_ptr().cast(), w, h, 8, 4 * w, CGColorSpace::new_device_rgb().as_deref(), CGImageAlphaInfo::PremultipliedLast.0) } {
        let all = objc2_core_foundation::CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: objc2_core_foundation::CGSize { width: w as f64, height: h as f64 } };
        CGContext::draw_image(Some(&cg), all, Some(image));
    }
    let lit = data.chunks_exact(4 * w).filter(|row| {
        let p = &row[4 * (w / 2)..][..3];
        p.iter().max().zip(p.iter().min()).is_some_and(|(a, b)| a - b > 50)
    });
    lit.count() as f64 / h.max(1) as f64
}
