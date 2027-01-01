//! Checks of what came with 0.4: the headphones beside the graph, typing in fields, and the strength and range of Auto EQ. Mouse and keys
//! are real events of AppKit, as far as the window is concerned. `MYBRIR_PART=headphones`, `typing`, `autoeq`, `capture`.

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
