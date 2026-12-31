//! The surround page: a strip for each speaker (meter, level, mute, solo, polarity, delay), the room and the head.
//! It is a drawer of the Graph page and of the Spatial page. Its strips are made when it is first seen, and its
//! meters are drawn only while it is, on one canvas that is a layer of its own.

use std::{cell::{Cell, RefCell}, rc::Rc};

use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

use super::{model::{DIRECTIONS, SLOTS, SPEAKERS}, system, Spatial};
use crate::{app::{live_mirror as mirror, live_mirrored as mirrored}, args, js::*};

/// The Room drawer's own fields, which stay the ones that count.
const MIRRORS: [(&str, &str); 6] = [
    ("surroundRoomSelect", "spatialRoomSelect"), ("surroundListenerType", "ashListenerTypeSelect"), ("surroundDataset", "ashDatasetSelect"),
    ("surroundListener", "ashListenerSelect"), ("surroundReflections", "advEarlyReflDelay"), ("surroundDirect", "ashDirectGainSlider"),
];

thread_local! {
    static SEEN: Cell<bool> = const { Cell::new(false) };
    /// The speakers there are strips for.
    static MADE: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static LEVELS: RefCell<([f64; SLOTS], [f64; SLOTS])> = const { RefCell::new(([0.0; SLOTS], [0.0; SLOTS])) };
    static CANVAS: RefCell<Option<(HtmlCanvasElement, CanvasRenderingContext2d, (f64, f64))>> = const { RefCell::new(None) };
}

pub fn seen() -> bool {
    SEEN.get()
}

fn place(slot: usize) -> String {
    let (az, el) = DIRECTIONS[slot];
    let across = match az {
        a if a == 0.0 => "front".to_string(),
        a if a.abs() == 180.0 => "back".into(),
        a => format!("{} {:.0}°", if a < 0.0 { "L" } else { "R" }, a.abs()),
    };
    if el > 0.0 { format!("{across} ↑") } else { across }
}

fn strip(slot: usize) -> String {
    let name = SPEAKERS[slot];
    let button = |what: &str, label: &str, title: &str| format!(r#"<button type="button" data-strip="{what}" data-slot="{slot}" aria-pressed="false" title="{title} {name}">{label}</button>"#);
    let field = |what: &str, min: f64, max: f64, step: f64, title: &str| format!(
        r#"<input type="number" min="{min}" max="{max}" step="{step}" value="0" data-strip="{what}" data-slot="{slot}" title="{title} of {name}" aria-label="{title} of {name}" class="lg-input" />"#);
    format!(
        r#"<div class="sur-ch" data-ch="{slot}"><b>{name}</b><i class="sur-dir">{}</i><div class="sur-meter"></div><div class="sur-ms">{}{}{}</div>{}{}</div>"#,
        place(slot), button("mute", "M", "Mute"), button("solo", "S", "Solo"), button("invert", "Ø", "Turn over the polarity of"),
        field("gain", -40.0, 20.0, 0.5, "Level in dB"), field("delay", 0.0, 20.0, 0.1, "Delay in ms (34 cm each)"),
    )
}

/// The drawers have changed: is it one of them?
pub fn look(player: &Rc<Spatial>) {
    let panel = id("surroundPanel");
    let hidden = |e: &J| e.call("closest", args!["[hidden]"]).truthy();
    let seen = panel.some() && !hidden(&panel) && !doc().bool("hidden");
    if SEEN.replace(seen) == seen {
        return;
    }
    if seen {
        player.fill_rooms();
        player.begin();
        show(player);
        silence();
        // The meters may be asleep.
        win().call("syncMeterTap", &[]);
    }
}

pub fn show(player: &Rc<Spatial>) {
    if !SEEN.get() {
        return;
    }
    let s = player.sounding();
    let mut fed = s.fed_slots();
    // Sides before rears, whatever the decoder's order is.
    fed.sort_unstable();
    let anew = MADE.with_borrow(|m| *m != fed);
    if anew {
        id("surroundStrips").set("innerHTML", fed.iter().map(|&slot| strip(slot)).collect::<String>());
        id("surroundStrips").get("style").call("setProperty", args!["--n", fed.len().to_string()]);
        MADE.set(fed.clone());
    }
    let active = doc().get("activeElement");
    for el in id("surroundStrips").all("[data-strip]") {
        let slot: usize = el.at("dataset.slot").text().parse().unwrap_or(0);
        let c = s.channel(slot);
        let press = |on: bool| {
            el.call("setAttribute", args!["aria-pressed", if on { "true" } else { "false" }]);
        };
        match el.at("dataset.strip").text().as_str() {
            "mute" => press(c.muted),
            "solo" => press(c.solo),
            "invert" => press(c.invert),
            what if el != active => {
                let v = num_text(if what == "gain" { c.gain_db } else { c.delay_ms });
                if el.str("value") != v {
                    el.set("value", v);
                }
            }
            _ => {}
        }
    }
    for el in id("surroundStrips").all("[data-ch]") {
        el.class("sur-off", !s.audible(el.at("dataset.ch").text().parse().unwrap_or(0)));
    }
    id("surroundClearSolo").class("hidden", !s.any_solo());
    let on = system::on();
    let b = id("surroundSystemBtn");
    b.call("setAttribute", args!["aria-pressed", if on { "true" } else { "false" }]);
    b.class("lg-btn-emerald", on);
    text_of("surroundSystemBtn", if on { "Live surround: on" } else { "Live surround: off" });
    text_of("surroundLayout", &format!("{} · {} speakers", s.layout, fed.len()));
    status(&player.status_text());
    text_of("surroundRoomInfo", &id("spatialRoomInfo").str("textContent"));
    text_of("surroundMeta", &id("spatialBrirMeta").str("textContent"));
    id("surroundGenerate").set("disabled", id("spatialGenerateBtn").bool("disabled"));
    for (ours, theirs) in MIRRORS {
        mirror(ours, theirs);
    }
    text_of("surroundDirectVal", &format!("{} dB", signed(parse_float(&value_of("surroundDirect")), 1)));
    id("surroundDatasetRow").class("hidden", value_of("surroundListenerType") == "user_sofa");
    id("surroundListenerRow").class("hidden", value_of("surroundListenerType") == "user_sofa");
    id("surroundYaw").set("value", s.head_yaw);
    text_of("surroundYawVal", &match s.head_yaw {
        y if y == 0.0 => "straight ahead".to_string(),
        y => format!("{:.0}° to the {}", y.abs(), if y < 0.0 { "left" } else { "right" }),
    });
}

/// Of live surround only: files have their player on Spatial's page (owner, 2026-12-31).
pub fn status(message: &str) {
    if SEEN.get() {
        text_of("surroundStatus", if system::on() { message } else { "" });
    }
}

// ---- meters ----

/// The loudest samples since the last call, by slot.
pub fn levels(new: &[f32]) {
    if !SEEN.get() {
        return;
    }
    LEVELS.with_borrow_mut(|(now, held)| {
        for ((now, held), new) in now.iter_mut().zip(held.iter_mut()).zip(new) {
            *now = f64::from(*new).max(*now * 0.75);
            *held = now.max(*held * 0.985);
        }
    });
    draw();
}

pub fn silence() {
    LEVELS.set(([0.0; SLOTS], [0.0; SLOTS]));
    if SEEN.get() {
        draw();
    }
}

/// From -60 dB to full.
fn share(level: f64) -> f64 {
    ((20.0 * level.max(1e-9).log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

fn draw() {
    let canvas = id("surroundMeters");
    let size = (canvas.f64("clientWidth"), canvas.f64("clientHeight"));
    if size.0 < 40.0 || size.1 < 20.0 {
        return;
    }
    CANVAS.with_borrow_mut(|c| {
        if c.is_none() {
            let Ok(el) = canvas.0.clone().dyn_into::<HtmlCanvasElement>() else { return };
            let Some(ctx) = el.get_context("2d").ok().flatten().and_then(|x| x.dyn_into::<CanvasRenderingContext2d>().ok()) else { return };
            *c = Some((el, ctx, (0.0, 0.0)));
        }
        let Some((el, ctx, fitted)) = c.as_mut() else { return };
        let ratio = win().f64_or("devicePixelRatio", 1.0);
        if *fitted != size {
            *fitted = size;
            el.set_width((size.0 * ratio).round() as u32);
            el.set_height((size.1 * ratio).round() as u32);
        }
        let _ = ctx.set_transform(ratio, 0.0, 0.0, ratio, 0.0, 0.0);
        ctx.clear_rect(0.0, 0.0, size.0, size.1);
        MADE.with_borrow(|made| LEVELS.with_borrow(|(now, held)| {
            let step = size.0 / made.len().max(1) as f64;
            let wide = (step * 0.34).clamp(4.0, 14.0);
            // Always as many shapes: the layers that show them are kept then.
            for (i, &slot) in made.iter().enumerate() {
                let (x, tall) = ((i as f64 + 0.5) * step - wide / 2.0, size.1 * share(now[slot]));
                ctx.set_fill_style_str(match share(now[slot]) {
                    s if s > 0.98 => "#fb7185",
                    s if s > 0.9 => "#fcd34d",
                    _ => "#34d399",
                });
                ctx.fill_rect(x, size.1 - tall, wide, tall.max(0.01));
                ctx.set_fill_style_str("rgba(148, 163, 184, 0.9)");
                ctx.fill_rect(x, (size.1 - size.1 * share(held[slot])).min(size.1 - 1.5), wide, 1.5);
            }
        }));
    });
}

pub fn wire(player: &Rc<Spatial>) {
    let strips = id("surroundStrips");
    let a = player.clone();
    strips.on("click", move |e| {
        let b = e.get("target").call("closest", args!["button[data-strip]"]);
        let Ok(slot) = b.at("dataset.slot").text().parse::<usize>() else { return };
        let what = b.at("dataset.strip").text();
        a.edit(|s| s.edit_channel(slot, |c| match what.as_str() {
            "mute" => c.muted = !c.muted,
            "solo" => c.solo = !c.solo,
            _ => c.invert = !c.invert,
        }));
    });
    let a = player.clone();
    strips.on("change", move |e| {
        let el = e.get("target");
        let Ok(slot) = el.at("dataset.slot").text().parse::<usize>() else { return };
        let v = parse_float(&el.str("value"));
        if !v.is_finite() {
            return show(&a);
        }
        let v = v.clamp(parse_float(&el.str("min")), parse_float(&el.str("max")));
        el.set("value", num_text(v));
        let gain = el.at("dataset.strip").text() == "gain";
        a.edit(|s| s.edit_channel(slot, |c| if gain { c.gain_db = v } else { c.delay_ms = v }));
    });
    // Two clicks on a level: as it was.
    let a = player.clone();
    strips.on("dblclick", move |e| {
        let el = e.get("target").call("closest", args![".sur-meter"]).call("closest", args!["[data-ch]"]);
        if let Ok(slot) = el.at("dataset.ch").text().parse::<usize>() {
            a.edit(|s| s.edit_channel(slot, |c| c.gain_db = 0.0));
        }
    });
    for (ours, theirs) in [
        ("surroundMuteAll", "spatialMuteAllBtn"), ("surroundUnmuteAll", "spatialUnmuteAllBtn"), ("surroundClearSolo", "spatialClearSoloBtn"),
        ("surroundGenerate", "spatialGenerateBtn"),
    ] {
        id(ours).on("click", move |_| {
            id(theirs).call("click", &[]);
        });
    }
    id("surroundSystemBtn").on("click", |_| {
        id(if system::on() { "spatialFilesBtn" } else { "spatialSystemBtn" }).call("click", &[]);
    });
    let a = player.clone();
    id("surroundReset").on("click", move |_| a.edit(|s| {
        s.channels.values_mut().for_each(|c| *c = Default::default());
        s.head_yaw = 0.0;
    }));
    for (ours, theirs) in MIRRORS {
        let a = player.clone();
        id(ours).on("change", move |_| {
            mirrored(ours, theirs);
            show(&a);
        });
    }
    id("surroundDirect").on("input", |_| text_of("surroundDirectVal", &format!("{} dB", signed(parse_float(&value_of("surroundDirect")), 1))));
    // The room is made anew for another direction: when the slider is let go.
    let a = player.clone();
    id("surroundYaw").on("change", move |_| {
        let v = parse_float(&value_of("surroundYaw"));
        if v.is_finite() {
            a.edit(|s| s.head_yaw = v);
        }
    });
    let a = player.clone();
    id("surroundAhead").on("click", move |_| a.edit(|s| s.head_yaw = 0.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strip_says_where_its_speaker_is() {
        let of = |name: &str| place(SPEAKERS.iter().position(|s| *s == name).unwrap());
        assert_eq!((of("C").as_str(), of("FL").as_str(), of("SR").as_str(), of("TBL").as_str(), of("BC").as_str()), ("front", "L 45°", "R 90°", "L 135° ↑", "back"));
        assert_eq!((share(1.0), share(0.001), share(0.0)), (1.0, 0.0, 0.0));
        assert!((share(0.1) - 2.0 / 3.0).abs() < 1e-9);
    }
}
