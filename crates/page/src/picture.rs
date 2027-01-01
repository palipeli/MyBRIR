//! The Room drawer's two small pictures, the speakers around the listener and the filters' curves. The web app makes them as
//! SVG with colours, lines and fonts from its style sheet. No rule reaches into an SVG here: all of it was black, with the
//! system's font. So the same SVG is drawn on a canvas, with the styles below, and anew when size or colours change.

use std::cell::RefCell;

use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, Path2d};

use crate::{args, js::*};

/// Colours of the theme. The canvas has them from our style sheet, in properties that it does not use itself (`app.css`).
const LINE: &str = "border-top-color";
const RAY: &str = "border-right-color";
const STRONG: &str = "border-bottom-color";
const ACCENT: &str = "border-left-color";
const QUIET: &str = "color";

/// How a class looks: a line in this colour, or an area; its width; its dashes; its strength. Colours are `#...` or one of the above.
#[derive(Debug, PartialEq)]
struct Look {
    line: Option<&'static str>,
    area: Option<&'static str>,
    width: f64,
    dash: &'static [f64],
    alpha: f64,
}

/// As in the web app's style sheet.
fn look(class: &str) -> Look {
    let line = |line, width| Look { line: Some(line), area: None, width, dash: &[], alpha: 1.0 };
    match class {
        "map-line" => line(LINE, 1.0),
        "map-ray" => line(RAY, 1.0),
        "map-head" => line(STRONG, 1.0),
        "map-speaker" => Look { line: None, area: Some(ACCENT), width: 0.0, dash: &[], alpha: 1.0 },
        "pv-grid" => line(RAY, 0.6),
        "pv-room" => line(ACCENT, 1.6),
        "pv-ear" => line("#0ea5e9", 1.6),
        "pv-raw" => Look { alpha: 0.7, ..line(QUIET, 1.2) },
        "pv-lf" => line("#10b981", 1.6),
        "pv-lf pv-unused" => Look { dash: &[2.0, 3.0], alpha: 0.6, ..line("#10b981", 1.6) },
        "pv-xover" => Look { dash: &[4.0, 3.0], ..line("#f59e0b", 1.6) },
        _ => line(QUIET, 1.0),
    }
}

/// Size of letters, and whether they begin at their place or have it in the middle.
fn letters(class: &str) -> (f64, &'static str) {
    match class {
        "pv-db" => (9.0, "left"),
        "pv-text" => (9.0, "center"),
        _ => (15.0, "center"),
    }
}

/// An element of our own SVG: name, what is in its quotes, text.
fn elements(svg: &str) -> Vec<(&str, Vec<(&str, &str)>, &str)> {
    svg.split('<').skip(1).filter(|e| !e.starts_with('/')).filter_map(|e| {
        let (head, text) = e.split_once('>')?;
        let (name, mut rest) = head.trim_end_matches('/').split_once(' ')?;
        let mut all = Vec::new();
        while let Some((key, after)) = rest.split_once("=\"") {
            let (value, next) = after.split_once('"')?;
            all.push((key.trim(), value));
            rest = next;
        }
        Some((name, all, text))
    }).collect()
}

struct Shown {
    host: J,
    svg: String,
    /// Size, pixels to a point, colours it was drawn for.
    drawn: String,
}

thread_local!(static SHOWN: RefCell<Vec<Shown>> = const { RefCell::new(Vec::new()) });

/// Shows `svg` in `host` from now on.
pub fn show(host: &web_sys::Element, svg: String) {
    let host = J(host.clone().into());
    SHOWN.with_borrow_mut(|all| match all.iter_mut().find(|s| s.host == host) {
        Some(s) => (s.svg, s.drawn) = (svg, String::new()),
        None => {
            let canvas = doc().call("createElement", args!["canvas"]);
            host.call("appendChild", args![canvas]);
            all.push(Shown { host, svg, drawn: String::new() });
        }
    });
    follow();
}

/// After each layout: what is seen is drawn, if it is not yet drawn like that. True if something was.
pub fn follow() -> bool {
    SHOWN.with_borrow_mut(|all| {
        let mut any = false;
        for s in all.iter_mut() {
            let canvas = s.host.get("firstElementChild");
            let (w, h) = (canvas.f64("clientWidth"), canvas.f64("clientHeight"));
            if w < 8.0 || h < 8.0 {
                continue;
            }
            let Some(style) = web_sys::window().and_then(|w| w.get_computed_style(canvas.0.unchecked_ref()).ok().flatten()) else { continue };
            let named = |name: &str| style.get_property_value(name).unwrap_or_default().trim().to_string();
            let ratio = win().f64_or("devicePixelRatio", 1.0);
            let colours = [LINE, RAY, STRONG, QUIET, ACCENT].map(&named).join(";");
            let key = format!("{w} {h} {ratio} {colours}");
            if s.drawn == key {
                continue;
            }
            any |= draw(&canvas, &s.svg, (w, h), ratio, &named, &named("font-family")).is_some();
            s.drawn = key;
        }
        any
    })
}

fn draw(canvas: &J, svg: &str, (w, h): (f64, f64), ratio: f64, named: &dyn Fn(&str) -> String, family: &str) -> Option<()> {
    let el = canvas.0.clone().dyn_into::<HtmlCanvasElement>().ok()?;
    let ctx = el.get_context("2d").ok()??.dyn_into::<CanvasRenderingContext2d>().ok()?;
    el.set_width((w * ratio).round() as u32);
    el.set_height((h * ratio).round() as u32);
    let colour = |c: &str| if !c.starts_with('#') { named(c) } else { c.to_string() };
    let mut to = (1.0, 0.0, 0.0);
    for (name, all, text) in elements(svg) {
        let get = |k: &str| all.iter().find(|a| a.0 == k).map_or("", |a| a.1);
        let num = |k: &str| get(k).parse().unwrap_or(0.0);
        if name == "svg" {
            // All of it, in the middle, as an SVG lies in its box.
            let mut size = get("viewBox").split(' ').skip(2).filter_map(|x| x.parse::<f64>().ok());
            let (vw, vh) = (size.next()?, size.next()?);
            let k = (w / vw).min(h / vh);
            to = (k * ratio, (w - k * vw) / 2.0 * ratio, (h - k * vh) / 2.0 * ratio);
        }
        let _ = ctx.set_transform(to.0, 0.0, 0.0, to.0, to.1, to.2);
        let class = get("class");
        let path = match name {
            "path" => Path2d::new_with_path_string(get("d")).ok()?,
            "circle" => {
                let p = Path2d::new().ok()?;
                let _ = p.arc(num("cx"), num("cy"), num("r"), 0.0, std::f64::consts::TAU);
                p
            }
            "rect" => {
                if let Some(turn) = get("transform").strip_prefix("rotate(") {
                    let n: Vec<f64> = turn.trim_end_matches(')').split(' ').filter_map(|x| x.parse().ok()).collect();
                    let [deg, x, y] = n[..] else { return None };
                    let _ = ctx.translate(x, y);
                    let _ = ctx.rotate(deg.to_radians());
                    let _ = ctx.translate(-x, -y);
                }
                let p = Path2d::new().ok()?;
                p.rect(num("x"), num("y"), num("width"), num("height"));
                p
            }
            "text" => {
                let (size, align) = letters(class);
                ctx.set_font(&format!("{size}px {family}"));
                ctx.set_text_align(align);
                ctx.set_fill_style_str(&colour(QUIET));
                let _ = ctx.fill_text(text, num("x"), num("y"));
                continue;
            }
            _ => continue,
        };
        let l = look(class);
        ctx.set_global_alpha(l.alpha);
        if let Some(c) = l.area {
            ctx.set_fill_style_str(&colour(c));
            ctx.fill_with_path_2d(&path);
        }
        if let Some(c) = l.line {
            ctx.set_stroke_style_str(&colour(c));
            ctx.set_line_width(l.width);
            ctx.set_line_join("round");
            let dash = js_sys::Array::new();
            l.dash.iter().for_each(|d| {
                dash.push(&(*d).into());
            });
            let _ = ctx.set_line_dash(&dash);
            ctx.stroke_with_path(&path);
        }
        ctx.set_global_alpha(1.0);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_pictures_are_understood() {
        let map = crate::room_drawer::speaker_map(&[(30.0, -1.0, "L"), (30.0, 1.0, "R")]);
        let preview = crate::room_preview::draw(Some(&[0.0; 160]), Some(&[1.0; 160]), Some(&[2.0; 160]), 100.0);
        let count = |svg: &str, name: &str| elements(svg).iter().filter(|e| e.0 == name).count();
        assert_eq!((count(&map, "path"), count(&map, "circle"), count(&map, "rect"), count(&map, "text")), (12, 1, 2, 2));
        assert_eq!((count(&preview, "path"), count(&preview, "text")), (11, 6));
        for svg in [&map, &preview] {
            for (name, all, _) in elements(svg) {
                // Each class has a look of its own.
                let class = all.iter().find(|a| a.0 == "class").map_or("", |a| a.1);
                assert!(matches!(name, "svg" | "text") || look(class) != look("?"), "{name} {class}");
            }
        }
        assert_eq!(elements(&map).last().unwrap().2, "R");
    }
}
