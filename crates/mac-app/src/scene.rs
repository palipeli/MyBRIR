//! Draws a scene captured from the web app (`tests/mac-ui-capture.py`): the check that the
//! native drawing gives the same picture.

use kurbo::{Affine, BezPath};
use serde_json::Value;

use crate::draw::{BoxStyle, Gradient, Painter, Rect, Rgba, Shadow, Stroke};

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn rgba(v: &Value) -> Rgba {
    std::array::from_fn(|i| f(&v[i]))
}

pub fn rect(v: &Value) -> Rect {
    Rect { x: f(&v[0]), y: f(&v[1]), w: f(&v[2]), h: f(&v[3]) }
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], |a| a)
}

pub fn style(i: &Value) -> BoxStyle {
    BoxStyle {
        radius: f(&i["radius"]),
        fill: rgba(&i["fill"]),
        gradients: list(&i["gradients"])
            .iter()
            .map(|g| Gradient { angle: f(&g["angle"]), stops: list(&g["stops"]).iter().map(|s| (f(&s["at"]), rgba(&s["color"]))).collect() })
            .collect(),
        border: std::array::from_fn(|k| (f(&i["border"][k]["width"]), rgba(&i["border"][k]["color"]))),
        shadows: list(&i["shadows"])
            .iter()
            .map(|s| Shadow { color: rgba(&s["color"]), x: f(&s["x"]), y: f(&s["y"]), blur: f(&s["blur"]), spread: f(&s["spread"]), inset: s["inset"] == true })
            .collect(),
    }
}

const WHITE: [f64; 3] = [1.0; 3];

fn white(a: f64) -> Rgba {
    [WHITE[0], WHITE[1], WHITE[2], a]
}

/// `input[type=range].lg-range`: the track, then the thumb.
fn range(p: &Painter, r: Rect, at: f64) {
    let track = Rect { x: r.x, y: r.y + (r.h - 6.0) / 2.0, w: r.w, h: 6.0 };
    let line = (1.0, white(0.14));
    p.rect(track, &BoxStyle {
        radius: 3.0,
        fill: white(0.18),
        border: [line; 4],
        shadows: vec![Shadow { color: [0.0, 0.0, 0.0, 0.65], x: 0.0, y: 1.0, blur: 3.0, spread: 0.0, inset: true }],
        ..Default::default()
    });
    let thumb = Rect { x: r.x + 1.0 + at * (r.w - 26.0), y: track.y + 1.0 - 6.0, w: 24.0, h: 16.0 };
    let c = |r: f64, g: f64, b: f64, a: f64| [r / 255.0, g / 255.0, b / 255.0, a];
    p.rect(thumb, &BoxStyle {
        radius: 8.0,
        gradients: vec![Gradient { angle: 180.0, stops: vec![(0.0, white(0.96)), (0.55, c(232.0, 241.0, 255.0, 0.86)), (1.0, c(176.0, 196.0, 222.0, 0.80))] }],
        border: [(1.0, white(0.92)); 4],
        shadows: vec![Shadow { color: [0.0, 0.0, 0.0, 0.5], x: 0.0, y: 2.0, blur: 6.0, spread: 0.0, inset: false }],
        ..Default::default()
    });
}

fn check(p: &Painter, r: Rect, i: &Value) {
    let accent = rgba(&i["accent"]);
    p.rect(r, &BoxStyle { radius: 2.0, fill: if i["on"] == true { accent } else { white(1.0) }, ..Default::default() });
    if i["on"] == true {
        let k = r.w / 16.0;
        let mark = BezPath::from_svg("M3.4 8L6.7 11.2L12.8 4").unwrap();
        // Dark on light accents, as Chrome does.
        let light = 0.2126 * accent[0] + 0.7152 * accent[1] + 0.0722 * accent[2] > 0.45;
        let ink = if light { [0.231, 0.231, 0.231, 1.0] } else { white(1.0) };
        p.path(&(Affine::translate((r.x, r.y)) * Affine::scale(k) * mark), None, Some(&Stroke { color: ink, width: 2.3 * k, round_cap: false, round_join: false }));
    }
}

/// The arrows of a number field, as Chrome draws them with our opacity of 0.55.
fn arrows(p: &Painter, r: Rect) {
    let r = p.snapped(r);
    p.rect(r, &BoxStyle { fill: [0.26, 0.26, 0.26, 0.55], ..Default::default() });
    let both = BezPath::from_svg("M3 7L8 7L5.5 4ZM3 10L8 10L5.5 13Z").unwrap();
    p.path(&(Affine::translate((r.x, r.y)) * both), Some(white(0.486)), None);
}

/// Kinds that could not be drawn are returned.
pub fn paint(p: &Painter, scene: &Value) -> Vec<String> {
    paint_items(p, list(&scene["items"]))
}

pub fn paint_items(p: &Painter, items: &[Value]) -> Vec<String> {
    let mut left_out = Vec::new();
    for i in items {
        let clips: Vec<(Rect, f64)> = list(&i["clip"]).iter().map(|c| (rect(c), f(&c[4]))).collect();
        p.clipped(&clips, i["alpha"].as_f64().unwrap_or(1.0), || match i["kind"].as_str().unwrap_or("") {
            "box" => p.rect(rect(&i["rect"]), &style(i)),
            "text" => p.text(i["text"].as_str().unwrap_or(""), f(&i["x"]), f(&i["baseline"]), f(&i["size"]), f(&i["weight"]) >= 600.0, rgba(&i["color"])),
            "path" => {
                let Ok(d) = BezPath::from_svg(i["d"].as_str().unwrap_or("")) else { return left_out.push("path".into()) };
                let m: [f64; 6] = std::array::from_fn(|k| f(&i["matrix"][k]));
                let stroke = (!i["stroke"].is_null()).then(|| Stroke {
                    color: rgba(&i["stroke"]),
                    width: f(&i["width"]) * (m[0] * m[3] - m[1] * m[2]).abs().sqrt(),
                    round_cap: i["cap"] == "round",
                    round_join: i["join"] == "round",
                });
                p.path(&(Affine::new(m) * d), (!i["fill"].is_null()).then(|| rgba(&i["fill"])), stroke.as_ref());
            }
            // The seek bar shows its thumb only under the pointer.
            "range" if i["cls"].as_str().is_some_and(|c| c.contains("scrub")) => {}
            "range" => range(p, rect(&i["rect"]), f(&i["at"])),
            "arrows" => arrows(p, rect(&i["rect"])),
            "check" => check(p, rect(&i["rect"]), i),
            other => left_out.push(other.into()),
        });
    }
    left_out
}
