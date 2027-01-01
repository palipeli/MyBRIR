//! `<canvas>`: its 2D context records what is drawn in the window's own format, and the window
//! draws it with the rest of the page.

use std::{cell::RefCell, rc::Rc};

use anyrender::{recording::Scene, Glyph, GlyphPixelSnap, PaintScene, RenderContext};
use blitz_dom::{FontContext, Widget};
use kurbo::{Affine, Arc as Curve, BezPath, Cap, Join, Point, Rect, RoundedRect, RoundedRectRadii, Shape, Stroke, Vec2};
use parley::{FontFamily, FontWeight, LayoutContext, PositionedLayoutItem, StyleProperty};
use peniko::{color::parse_color, Color, Extend, Fill, FontData, Gradient};

use crate::{classes, dom, gauge::{Known, Letter, Letters}, value::{Host, Kind}, web::HtmlCanvasElement, JsValue};

type R<T = ()> = Result<T, JsValue>;

#[derive(Clone)]
enum Paint {
    Solid(Color),
    Gradient(Gradient),
}

#[derive(Clone)]
struct Style {
    at: Affine,
    fill: Paint,
    stroke: Paint,
    width: f64,
    dash: Vec<f64>,
    dash_offset: f64,
    cap: Cap,
    join: Join,
    alpha: f64,
    size: f32,
    weight: f32,
    italic: bool,
    family: Rc<str>,
    spacing: f32,
    align: &'static str,
    base: &'static str,
    shadow: (Color, f64),
    /// Clips opened since the last `save`.
    clips: usize,
}

impl Default for Style {
    fn default() -> Style {
        Style {
            at: Affine::IDENTITY, fill: Paint::Solid(Color::BLACK), stroke: Paint::Solid(Color::BLACK), width: 1.0, dash: Vec::new(), dash_offset: 0.0,
            cap: Cap::Butt, join: Join::Miter, alpha: 1.0, size: 10.0, weight: 400.0, italic: false, family: "sans-serif".into(), spacing: 0.0, align: "start", base: "alphabetic", shadow: (Color::TRANSPARENT, 0.0), clips: 0,
        }
    }
}

#[derive(Default)]
struct Board {
    scene: Scene,
    now: Style,
    kept: Vec<Style>,
    /// In the canvas's own pixels.
    path: BezPath,
    size: (f64, f64),
    /// Its number, if the window shows it by itself (`make_live`).
    live: Option<usize>,
    /// Then, whether it is shown as one picture: see `as_picture`.
    picture: bool,
    /// What the window's own thread moves on it.
    gauge: Option<Known>,
    /// It turns by itself: from which share of a turn, and the seconds of one.
    turns: Option<(f64, f64)>,
    /// Another one with each change, and never one that any canvas had before.
    version: std::cell::Cell<u64>,
}

thread_local! {
    static LIVE: RefCell<Vec<Rc<RefCell<Board>>>> = const { RefCell::new(Vec::new()) };
    static LIVE_TOUCHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Board {
    /// The window has something to show anew: the page, or only this.
    fn touch(&self) {
        thread_local!(static LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
        LAST.set(LAST.get() + 1);
        self.version.set(LAST.get());
        if self.live.is_some() { LIVE_TOUCHED.set(true) } else { dom::drawn() }
    }
}

/// The place of a live canvas in the page's picture: a fill without colour, which nobody draws.
fn mark(slot: usize) -> Color {
    Color::new([1000.0 + slot as f32, 7.0, 7.0, 0.0])
}

/// The live canvas that a fill of this colour stands for.
pub fn marked(c: &Color) -> Option<usize> {
    let [slot, a, b, alpha] = c.components;
    (slot >= 1000.0 && a == 7.0 && b == 7.0 && alpha == 0.0).then(|| slot as usize - 1000)
}

/// From now on the page's picture has only a mark where this canvas is, and a drawing on it does not
/// make a new one: the window shows it over the page. For what moves all the time. Returns its number.
pub fn make_live(canvas: &JsValue) -> usize {
    let b = board(canvas);
    let slot = LIVE.with_borrow_mut(|l| {
        l.push(b.clone());
        l.len() - 1
    });
    b.borrow_mut().live = Some(slot);
    dom::touch();
    slot
}

/// A live canvas with too many shapes, or too different ones each time, to be a layer for each: it is drawn at once.
pub fn as_picture(slot: usize) {
    LIVE.with_borrow(|l| l[slot].borrow_mut().picture = true);
}

/// What the window's own thread moves on it: `gauge::describe`. False: no window shows it, or nothing was there and nothing is.
pub(crate) fn set_gauge(canvas: &JsValue, gauge: Option<Known>) -> bool {
    let b = board(canvas);
    let mut b = b.borrow_mut();
    if b.live.is_none() || b.gauge.is_none() && gauge.is_none() {
        return false;
    }
    b.gauge = gauge;
    LIVE_TOUCHED.set(true);
    true
}

pub(crate) fn gauge_of(canvas: &JsValue) -> Option<Known> {
    board(canvas).borrow().gauge.clone()
}

/// The number of a live canvas.
pub fn slot_of(canvas: &JsValue) -> Option<usize> {
    board(canvas).borrow().live
}

/// Of a live canvas, by its number.
pub fn gauge(slot: usize) -> Option<Known> {
    LIVE.with_borrow(|l| l.get(slot).and_then(|b| b.borrow().gauge.clone()))
}

/// A live canvas turns by itself, or no longer: the window server does it. `from`: a share of a turn; `seconds`: of a whole one.
pub fn turns(canvas: &JsValue, how: Option<(f64, f64)>) {
    board(canvas).borrow_mut().turns = how;
    LIVE_TOUCHED.set(true);
}

pub fn turning(slot: usize) -> Option<(f64, f64)> {
    LIVE.with_borrow(|l| l.get(slot).and_then(|b| b.borrow().turns))
}

/// Of a live canvas: pixels across and down.
pub fn size_of(slot: usize) -> (f64, f64) {
    LIVE.with_borrow(|l| l.get(slot).map_or((0.0, 0.0), |b| b.borrow().size))
}

/// The letters that a text in a font can have, `scale` pixels for one of the font's. `even`: all figures have the room of a 0.
pub fn letters(css: &str, text: &str, scale: f64, even: bool) -> Letters {
    let mut s = Style::default();
    if let Some((italic, weight, size, family)) = font(css) {
        (s.italic, s.weight, s.size, s.family) = (italic, weight, size, family.into());
    }
    let (mut fonts, k): (Vec<(FontData, Vec<_>)>, _) = (Vec::new(), scale as f32);
    let figure = line("0", &s).width as f32 * k;
    let mut all = Vec::new();
    for c in text.chars() {
        let l = line(c.encode_utf8(&mut [0; 4]), &s);
        let Some((font, _, coords, glyphs)) = l.runs.first() else { continue };
        let at = fonts.iter().position(|f| f.0 == *font && f.1 == *coords).unwrap_or_else(|| {
            fonts.push((font.clone(), coords.clone()));
            fonts.len() - 1
        });
        let Some(g) = glyphs.first() else { continue };
        let (own, room) = (l.width as f32 * k, if even && c.is_ascii_digit() { figure } else { l.width as f32 * k });
        all.push(Letter { of: c, font: at, glyph: g.id, wide: room, from: (room - own) / 2.0 + g.x * k });
    }
    let (l, em) = (line("0", &s), s.size as f64);
    Letters { size: s.size * k, fonts, all, middle: (em * l.ascent / (l.ascent + l.descent) - em / 2.0) * scale }
}

/// A colour as CSS has it, as red, green, blue and alpha from 0 to 1.
pub fn rgba(css: &str) -> [f32; 4] {
    colour(css).map_or([0.0; 4], |c| c.components)
}

/// A live canvas was drawn on since the last call.
pub fn take_live_touched() -> bool {
    LIVE_TOUCHED.take()
}

/// What a live canvas shows, in its own pixels, their number, and whether as one picture.
pub fn live(slot: usize) -> Option<(Scene, (f64, f64), bool)> {
    LIVE.with_borrow(|l| l.get(slot).map(|b| b.borrow()).map(|b| (b.scene.clone(), b.size, b.picture)))
}

/// The canvas as the page has it: shows what its board holds.
struct Shown(Rc<RefCell<Board>>);

impl Widget for Shown {
    /// A canvas is an element like any other: a click on it also goes to the button around it.
    fn takes_input(&self) -> bool {
        false
    }
    fn paint(&mut self, _: &mut dyn RenderContext, _: &style::properties::ComputedValues, width: u32, height: u32, _: f64) -> Scene {
        self.paint_still(width, height)
    }
    /// On the page a live one is only its mark, whatever is drawn on it.
    fn version(&self) -> Option<u64> {
        let b = self.0.borrow();
        Some(b.live.map_or(b.version.get(), |slot| u64::MAX - slot as u64))
    }
    fn paint_still(&self, width: u32, height: u32) -> Scene {
        let b = self.0.borrow();
        let mut out = Scene::new();
        if let Some(slot) = b.live {
            out.fill(Fill::NonZero, Affine::IDENTITY, mark(slot), None, &Rect::new(0.0, 0.0, width as f64, height as f64), Default::default());
            return out;
        }
        if b.size.0 > 0.0 && b.size.1 > 0.0 && !b.scene.commands.is_empty() {
            let fit = Affine::scale_non_uniform(width as f64 / b.size.0, height as f64 / b.size.1);
            out.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &Rect::new(0.0, 0.0, width as f64, height as f64));
            let mut open = 0i32;
            for c in &b.scene.commands {
                use anyrender::recording::RenderCommand as C;
                open += match c {
                    C::PushLayer(_) | C::PushClipLayer(_) | C::PushMaskLayer(_) => 1,
                    C::PopLayer => -1,
                    _ => 0,
                };
            }
            out.append_scene(b.scene.clone(), fit);
            (0..open).for_each(|_| out.pop_layer());
            out.pop_layer();
        }
        out
    }
}

struct Texts {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    /// Also those of macOS that only few letters need: `blitz_dom::letters`.
    all: bool,
}
thread_local!(static TEXTS: RefCell<Option<Texts>> = const { RefCell::new(None) });


type Run = (peniko::FontData, f32, Vec<anyrender::NormalizedCoord>, Vec<Glyph>);

struct Line {
    runs: Vec<Run>,
    width: f64,
    ascent: f64,
    descent: f64,
}

/// The last texts, shaped: the meters write the same few numbers again and again.
fn line(text: &str, s: &Style) -> Rc<Line> {
    type Key = (String, String, [u32; 3], bool);
    thread_local!(static MADE: RefCell<std::collections::HashMap<Key, Rc<Line>>> = RefCell::default());
    let key = (text.to_string(), s.family.to_string(), [s.size.to_bits(), s.weight.to_bits(), s.spacing.to_bits()], s.italic);
    if let Some(l) = MADE.with_borrow(|m| m.get(&key).cloned()) {
        return l;
    }
    let made = Rc::new(shape(text, s));
    MADE.with_borrow_mut(|m| {
        if m.len() >= 128 {
            m.clear();
        }
        m.insert(key, made.clone());
    });
    made
}

fn shape(text: &str, s: &Style) -> Line {
    TEXTS.with_borrow_mut(|t| {
        let t = t.get_or_insert_with(|| Texts { fonts: blitz_dom::letters::context(false), layouts: LayoutContext::new(), all: false });
        if !t.all && !blitz_dom::letters::known(text) {
            (t.fonts, t.all) = (blitz_dom::letters::context(true), true);
        }
        let mut b = t.layouts.ranged_builder(&mut t.fonts, text, 1.0, false);
        b.push_default(StyleProperty::FontFamily(FontFamily::Source((&*s.family).into())));
        b.push_default(StyleProperty::FontSize(s.size));
        b.push_default(StyleProperty::FontWeight(FontWeight::new(s.weight)));
        if s.italic {
            b.push_default(StyleProperty::FontStyle(parley::FontStyle::Italic));
        }
        // The system font has another shape for small letters, which a browser chooses by the size.
        let optical = format!("\"opsz\" {}", s.size);
        b.push_default(StyleProperty::FontVariations(parley::FontVariations::Source(optical.into())));
        if s.spacing != 0.0 {
            b.push_default(StyleProperty::LetterSpacing(s.spacing));
        }
        let mut l = b.build(text);
        l.break_all_lines(None);
        let mut out = Line { runs: Vec::new(), width: l.full_width() as f64, ascent: 0.0, descent: 0.0 };
        for part in l.lines() {
            for item in part.items() {
                if let PositionedLayoutItem::GlyphRun(g) = item {
                    let run = g.run();
                    (out.ascent, out.descent) = (run.font_metrics().ascent as f64, run.font_metrics().descent as f64);
                    let base = g.baseline();
                    let glyphs = g.positioned_glyphs().map(|q| Glyph { id: q.id, x: q.x, y: q.y - base }).collect();
                    out.runs.push((run.font().clone(), run.font_size(), run.normalized_coords().iter().map(|c| c.to_bits()).collect(), glyphs));
                }
            }
        }
        out
    })
}

/// `italic 600 11px "MesloLGS NF", monospace`: slant, weight, size, families.
fn font(css: &str) -> Option<(bool, f32, f32, &str)> {
    let (mut weight, mut italic) = (400.0, false);
    let mut rest = css.trim();
    loop {
        let (word, after) = rest.split_once(char::is_whitespace)?;
        rest = after.trim_start();
        if let Some(px) = word.split_once("px").and_then(|(n, _)| n.parse().ok()) {
            return Some((italic, weight, px, rest));
        }
        italic |= word == "italic";
        weight = if word == "bold" { 700.0 } else { word.parse().unwrap_or(weight) };
    }
}

fn colour(css: &str) -> Option<Color> {
    parse_color(css.trim()).ok().map(|c| c.to_alpha_color())
}

impl Board {
    fn paint(&self, p: &Paint) -> anyrender::Paint {
        let a = self.now.alpha as f32;
        match p {
            Paint::Solid(c) => c.multiply_alpha(a).into(),
            Paint::Gradient(g) => anyrender::Paint::Gradient(g.clone().multiply_alpha(a)),
        }
    }
    /// A gradient lies in the space of the drawing, while paths are kept in pixels.
    fn seen(&self, p: &Paint) -> bool {
        self.now.alpha > 0.0 && !matches!(p, Paint::Solid(c) if c.components[3] == 0.0)
    }
    fn fill(&mut self, shape: &BezPath, rule: Fill) {
        let p = self.now.fill.clone();
        if self.seen(&p) {
            let paint = self.paint(&p);
            let own = self.now.at.inverse() * shape.clone();
            self.scene.fill(rule, self.now.at, &paint, None, &own, Default::default());
        }
    }
    fn stroke(&mut self, shape: &BezPath) {
        let p = self.now.stroke.clone();
        if self.seen(&p) {
            let paint = self.paint(&p);
            let mut s = Stroke::new(self.now.width).with_caps(self.now.cap).with_join(self.now.join).with_miter_limit(10.0);
            if !self.now.dash.is_empty() {
                s = s.with_dashes(self.now.dash_offset, self.now.dash.iter().copied());
            }
            let own = self.now.at.inverse() * shape.clone();
            self.scene.stroke(&s, self.now.at, &paint, None, &own, Default::default());
        }
    }
    fn clear(&mut self) {
        self.scene.commands.clear();
    }
    #[cfg(test)]
    fn len(&self) -> usize {
        self.scene.commands.len()
    }
    fn close(&mut self, clips: usize) {
        (0..clips).for_each(|_| self.scene.pop_layer());
    }
}

struct Context(Rc<RefCell<Board>>, JsValue);

impl Host for Context {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        (key == "canvas").then(|| self.1.clone())
    }
    fn set(&self, this: &JsValue, key: &str, v: &JsValue) -> bool {
        let ctx: CanvasRenderingContext2d = this.clone().into();
        match key {
            "letterSpacing" => self.0.borrow_mut().now.spacing = crate::js::parse_float(&v.text()) as f32,
            "globalAlpha" => ctx.set_global_alpha(v.number()),
            "textAlign" => ctx.set_text_align(&v.text()),
            "textBaseline" => ctx.set_text_baseline(&v.text()),
            "font" => ctx.set_font(&v.text()),
            "fillStyle" => ctx.set_fill_style(v),
            "strokeStyle" => ctx.set_stroke_style(v),
            "lineWidth" => ctx.set_line_width(v.number()),
            "lineCap" => ctx.set_line_cap(&v.text()),
            "lineJoin" => ctx.set_line_join(&v.text()),
            _ => return false,
        }
        true
    }
    fn classes(&self) -> &[&'static str] {
        &["CanvasRenderingContext2D"]
    }
}

struct Path(RefCell<BezPath>);
impl Host for Path {
    fn get(&self, _: &JsValue, _: &str) -> Option<JsValue> {
        None
    }
    fn classes(&self) -> &[&'static str] {
        &["Path2D"]
    }
}

struct Stops(RefCell<Gradient>);
impl Host for Stops {
    fn get(&self, _: &JsValue, _: &str) -> Option<JsValue> {
        None
    }
    fn classes(&self) -> &[&'static str] {
        &["CanvasGradient"]
    }
}

classes! {
    CanvasRenderingContext2d: JsValue, |v| dom::is_a(v, "CanvasRenderingContext2D");
    Path2d: JsValue, |v| dom::is_a(v, "Path2D");
    CanvasGradient: JsValue, |v| dom::is_a(v, "CanvasGradient");
}

const BOARD: &str = " board";

fn board(canvas: &JsValue) -> Rc<RefCell<Board>> {
    if let Some(c) = canvas.get(BOARD).host_ref::<Context>() {
        return c.0.clone();
    }
    let size = |k: &str, d: f64| dom::attr(dom::node_of(canvas).unwrap_or_default(), k).and_then(|v| v.parse().ok()).unwrap_or(d);
    let b = Rc::new(RefCell::new(Board { size: (size("width", 300.0), size("height", 150.0)), ..Default::default() }));
    canvas.set(BOARD, JsValue::host(Context(b.clone(), canvas.clone())));
    if let Some(n) = dom::node_of(canvas) {
        let shown = Shown(b.clone());
        dom::with(|d| d.mutate().set_custom_widget(n, Box::new(shown)));
        dom::touch();
    }
    b
}

thread_local!(static OUT: RefCell<Vec<JsValue>> = const { RefCell::new(Vec::new()) });

/// An element leaves the page: the library drops the pictures of the canvases in it.
pub(crate) fn taken_out(element: &JsValue) {
    let within = element.call("querySelectorAll", &["canvas".into()]).map(|l| crate::object::items(&l)).unwrap_or_default();
    let all = within.into_iter().chain([element.clone()]).filter(|c| c.get(BOARD).host_ref::<Context>().is_some());
    OUT.with_borrow_mut(|out| {
        for c in all {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    });
}

/// As in a browser, a canvas that is in the page again shows what was drawn on it.
pub(crate) fn back_in_place() {
    let out = OUT.take();
    if out.is_empty() {
        return;
    }
    let (back, still): (Vec<_>, Vec<_>) = out.into_iter().partition(|c| c.get("isConnected").is_truthy());
    OUT.set(still);
    for c in back {
        let (Some(n), b) = (dom::node_of(&c), board(&c)) else { continue };
        dom::with(|d| d.mutate().set_custom_widget(n, Box::new(Shown(b))));
        dom::touch();
    }
}

impl HtmlCanvasElement {
    pub fn width(&self) -> u32 {
        board(self.as_ref()).borrow().size.0 as u32
    }
    pub fn height(&self) -> u32 {
        board(self.as_ref()).borrow().size.1 as u32
    }
    /// As in the browser, a new size empties it.
    pub fn set_width(&self, w: u32) {
        let b = board(self.as_ref());
        let (h, live, picture, gauge) = (b.borrow().size.1, b.borrow().live, b.borrow().picture, (b.borrow().gauge.clone(), b.borrow().turns));
        *b.borrow_mut() = Board { size: (w as f64, h), live, picture, gauge: gauge.0, turns: gauge.1, ..Default::default() };
        b.borrow().touch();
    }
    pub fn set_height(&self, h: u32) {
        let b = board(self.as_ref());
        let (w, live, picture, gauge) = (b.borrow().size.0, b.borrow().live, b.borrow().picture, (b.borrow().gauge.clone(), b.borrow().turns));
        *b.borrow_mut() = Board { size: (w, h as f64), live, picture, gauge: gauge.0, turns: gauge.1, ..Default::default() };
        b.borrow().touch();
    }
    pub fn get_context(&self, _: &str) -> R<Option<JsValue>> {
        board(self.as_ref());
        Ok(Some(self.as_ref().get(BOARD)))
    }
    pub fn get_context_with_context_options(&self, kind: &str, _: &JsValue) -> R<Option<JsValue>> {
        self.get_context(kind)
    }
}

fn curve(p: &mut BezPath, at: Affine, c: Curve, joined: bool) {
    let c: BezPath = at * c.to_path(0.05);
    for (i, e) in c.elements().iter().enumerate() {
        match e {
            kurbo::PathEl::MoveTo(q) if i == 0 && joined && !p.elements().is_empty() => p.line_to(*q),
            e => p.push(*e),
        }
    }
}

fn arc(x: f64, y: f64, r: f64, a: f64, b: f64) -> Curve {
    let turn = std::f64::consts::TAU;
    let sweep = if b - a >= turn { turn } else { (b - a).rem_euclid(turn) };
    Curve::new((x, y), (r, r), a, sweep, 0.0)
}

impl Path2d {
    pub fn new() -> R<Path2d> {
        Ok(JsValue::host(Path(RefCell::default())).into())
    }
    /// Of an SVG path's text.
    pub fn new_with_path_string(d: &str) -> R<Path2d> {
        let p = BezPath::from_svg(d).map_err(|e| crate::value::error(&e.to_string()))?;
        Ok(JsValue::host(Path(RefCell::new(p))).into())
    }
    pub fn quadratic_curve_to(&self, cx: f64, cy: f64, x: f64, y: f64) {
        self.with(|p| {
            if p.elements().is_empty() {
                p.move_to((cx, cy));
            }
            p.quad_to((cx, cy), (x, y));
        });
    }
    pub fn add_path(&self, other: &Path2d) {
        let mut o = BezPath::new();
        other.with(|p| o = p.clone());
        self.with(|p| p.extend(o));
    }
    fn with(&self, f: impl FnOnce(&mut BezPath)) {
        if let Some(p) = self.as_ref().host_ref::<Path>() {
            f(&mut p.0.borrow_mut());
        }
    }
    pub fn move_to(&self, x: f64, y: f64) {
        self.with(|p| p.move_to((x, y)));
    }
    pub fn line_to(&self, x: f64, y: f64) {
        self.with(|p| if p.elements().is_empty() { p.move_to((x, y)) } else { p.line_to((x, y)) });
    }
    pub fn close_path(&self) {
        self.with(|p| if !p.elements().is_empty() { p.close_path() });
    }
    pub fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.with(|p| p.extend(Rect::new(x, y, x + w, y + h).to_path(0.1)));
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, a: f64, b: f64) -> R {
        self.with(|p| curve(p, Affine::IDENTITY, arc(x, y, r, a, b), true));
        Ok(())
    }
}

impl CanvasGradient {
    pub fn add_color_stop(&self, at: f32, css: &str) -> R {
        if let (Some(g), Some(c)) = (self.as_ref().host_ref::<Stops>(), colour(css)) {
            let mut g = g.0.borrow_mut();
            g.stops.push((at, c).into());
        }
        Ok(())
    }
}

macro_rules! drawing {
    ($self:ident, $b:ident, $e:expr) => {
        if let Some(c) = $self.as_ref().host_ref::<Context>() {
            #[allow(unused_mut)]
            let mut $b = c.0.borrow_mut();
            $b.touch();
            $e
        }
    };
}

impl CanvasRenderingContext2d {
    pub fn canvas(&self) -> Option<HtmlCanvasElement> {
        Some(self.as_ref().get("canvas").into())
    }
    pub fn save(&self) {
        drawing!(self, b, {
            let now = b.now.clone();
            b.kept.push(now);
            b.now.clips = 0;
        });
    }
    pub fn restore(&self) {
        drawing!(self, b, if let Some(s) = b.kept.pop() {
            let clips = b.now.clips;
            b.close(clips);
            b.now = s;
        });
    }
    pub fn set_transform(&self, a: f64, b1: f64, c: f64, d: f64, e: f64, f: f64) -> R {
        drawing!(self, b, b.now.at = Affine::new([a, b1, c, d, e, f]));
        Ok(())
    }
    pub fn scale(&self, x: f64, y: f64) -> R {
        drawing!(self, b, b.now.at *= Affine::scale_non_uniform(x, y));
        Ok(())
    }
    pub fn translate(&self, x: f64, y: f64) -> R {
        drawing!(self, b, b.now.at *= Affine::translate((x, y)));
        Ok(())
    }
    pub fn rotate(&self, a: f64) -> R {
        drawing!(self, b, b.now.at *= Affine::rotate(a));
        Ok(())
    }
    /// Only the whole canvas can be emptied.
    pub fn clear_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        drawing!(self, b, {
            let r = b.now.at.transform_rect_bbox(Rect::new(x, y, x + w, y + h));
            debug_assert!(r.inflate(1.0, 1.0).contains_rect(Rect::from_origin_size(Point::ZERO, b.size)), "a part of a canvas cannot be emptied: {r:?}");
            b.clear();
        });
    }
    pub fn begin_path(&self) {
        drawing!(self, b, b.path = BezPath::new());
    }
    pub fn close_path(&self) {
        drawing!(self, b, if !b.path.elements().is_empty() {
            b.path.close_path()
        });
    }
    pub fn move_to(&self, x: f64, y: f64) {
        drawing!(self, b, {
            let p = b.now.at * Point::new(x, y);
            b.path.move_to(p);
        });
    }
    pub fn line_to(&self, x: f64, y: f64) {
        drawing!(self, b, {
            let p = b.now.at * Point::new(x, y);
            if b.path.elements().is_empty() { b.path.move_to(p) } else { b.path.line_to(p) }
        });
    }
    pub fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        drawing!(self, b, {
            let r = b.now.at * Rect::new(x, y, x + w, y + h).to_path(0.1);
            b.path.extend(r);
        });
    }
    pub fn round_rect_with_f64(&self, x: f64, y: f64, w: f64, h: f64, r: f64) -> R {
        drawing!(self, b, {
            let r = b.now.at * RoundedRect::from_rect(Rect::new(x, y, x + w, y + h), RoundedRectRadii::from_single_radius(r)).to_path(0.05);
            b.path.extend(r);
        });
        Ok(())
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, from: f64, to: f64) -> R {
        drawing!(self, b, {
            let at = b.now.at;
            curve(&mut b.path, at, arc(x, y, r, from, to), true);
        });
        Ok(())
    }
    pub fn fill(&self) {
        drawing!(self, b, {
            let p = b.path.clone();
            b.fill(&p, Fill::NonZero);
        });
    }
    pub fn stroke(&self) {
        drawing!(self, b, {
            let p = b.path.clone();
            b.stroke(&p);
        });
    }
    pub fn fill_with_path_2d(&self, path: &Path2d) {
        path.with(|p| drawing!(self, b, {
            let p = b.now.at * p.clone();
            b.fill(&p, Fill::NonZero);
        }));
    }
    pub fn stroke_with_path(&self, path: &Path2d) {
        path.with(|p| drawing!(self, b, {
            let p = b.now.at * p.clone();
            b.stroke(&p);
        }));
    }
    pub fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        drawing!(self, b, {
            // What an opaque background covers is dropped: else every drawing would be kept for ever.
            let opaque = b.now.alpha == 1.0 && match &b.now.fill {
                Paint::Solid(c) => c.components[3] == 1.0,
                Paint::Gradient(g) => g.stops.iter().all(|s| s.color.components[3] == 1.0),
            };
            let covers = b.now.at.transform_rect_bbox(Rect::new(x, y, x + w, y + h)).inflate(1.0, 1.0).contains_rect(Rect::from_origin_size(Point::ZERO, b.size));
            let clipped = b.now.clips > 0 || b.kept.iter().any(|s| s.clips > 0);
            if opaque && covers && !clipped {
                b.clear();
            }
            let r = b.now.at * Rect::new(x, y, x + w, y + h).to_path(0.1);
            b.fill(&r, Fill::NonZero);
        });
    }
    pub fn stroke_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        drawing!(self, b, {
            let r = b.now.at * Rect::new(x, y, x + w, y + h).to_path(0.1);
            b.stroke(&r);
        });
    }
    pub fn clip(&self) {
        drawing!(self, b, {
            let p = b.path.clone();
            b.scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &p);
            b.now.clips += 1;
        });
    }
    pub fn create_linear_gradient(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> CanvasGradient {
        JsValue::host(Stops(RefCell::new(Gradient::new_linear((x0, y0), (x1, y1)).with_extend(Extend::Pad)))).into()
    }
    pub fn create_radial_gradient(&self, x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> R<CanvasGradient> {
        Ok(JsValue::host(Stops(RefCell::new(Gradient::new_two_point_radial((x0, y0), r0 as f32, (x1, y1), r1 as f32)))).into())
    }
    fn paint_of(v: &JsValue) -> Option<Paint> {
        match v.host_ref::<Stops>() {
            Some(s) => Some(Paint::Gradient(s.0.borrow().clone())),
            None => colour(&v.text()).map(Paint::Solid),
        }
    }
    pub fn set_fill_style(&self, v: &JsValue) {
        if let Some(p) = Self::paint_of(v) {
            drawing!(self, b, b.now.fill = p);
        }
    }
    pub fn set_stroke_style(&self, v: &JsValue) {
        if let Some(p) = Self::paint_of(v) {
            drawing!(self, b, b.now.stroke = p);
        }
    }
    pub fn set_fill_style_str(&self, css: &str) {
        if let Some(c) = colour(css) {
            drawing!(self, b, b.now.fill = Paint::Solid(c));
        }
    }
    pub fn set_stroke_style_str(&self, css: &str) {
        if let Some(c) = colour(css) {
            drawing!(self, b, b.now.stroke = Paint::Solid(c));
        }
    }
    pub fn set_fill_style_canvas_gradient(&self, g: &CanvasGradient) {
        self.set_fill_style(g.as_ref());
    }
    pub fn set_stroke_style_canvas_gradient(&self, g: &CanvasGradient) {
        self.set_stroke_style(g.as_ref());
    }
    pub fn set_line_width(&self, w: f64) {
        drawing!(self, b, b.now.width = w);
    }
    pub fn set_global_alpha(&self, a: f64) {
        drawing!(self, b, b.now.alpha = a.clamp(0.0, 1.0));
    }
    pub fn set_line_dash(&self, d: &JsValue) -> R {
        let d: Vec<f64> = crate::object::items(d).iter().map(JsValue::number).collect();
        drawing!(self, b, b.now.dash = if d.len() % 2 == 1 { d.repeat(2) } else { d });
        Ok(())
    }
    pub fn set_line_dash_offset(&self, o: f64) {
        drawing!(self, b, b.now.dash_offset = o);
    }
    pub fn set_line_cap(&self, c: &str) {
        let c = match c {
            "round" => Cap::Round,
            "square" => Cap::Square,
            _ => Cap::Butt,
        };
        drawing!(self, b, b.now.cap = c);
    }
    pub fn set_line_join(&self, j: &str) {
        let j = match j {
            "round" => Join::Round,
            "bevel" => Join::Bevel,
            _ => Join::Miter,
        };
        drawing!(self, b, b.now.join = j);
    }
    pub fn set_font(&self, css: &str) {
        if let Some((italic, weight, size, family)) = font(css) {
            drawing!(self, b, {
                (b.now.italic, b.now.weight, b.now.size) = (italic, weight, size);
                if *b.now.family != *family {
                    b.now.family = family.into();
                }
            });
        }
    }
    pub fn set_text_align(&self, a: &str) {
        let a = ["center", "right", "end", "left"].into_iter().find(|x| *x == a).unwrap_or("start");
        drawing!(self, b, b.now.align = a);
    }
    pub fn set_text_baseline(&self, a: &str) {
        let a = ["middle", "top", "bottom", "hanging"].into_iter().find(|x| *x == a).unwrap_or("alphabetic");
        drawing!(self, b, b.now.base = a);
    }
    pub fn set_shadow_color(&self, css: &str) {
        drawing!(self, b, b.now.shadow.0 = colour(css).unwrap_or(Color::TRANSPARENT));
    }
    pub fn set_shadow_blur(&self, r: f64) {
        drawing!(self, b, b.now.shadow.1 = r);
    }
    /// The width of a text in the current font.
    pub fn measure(&self, text: &str) -> f64 {
        let mut w = 0.0;
        drawing!(self, b, w = line(text, &b.now).width);
        w
    }
    pub fn measure_text(&self, text: &str) -> R<TextMetrics> {
        let o = JsValue::new(Kind::Plain);
        o.set("width", self.measure(text));
        Ok(o.into())
    }
    pub fn fill_text(&self, text: &str, x: f64, y: f64) -> R {
        drawing!(self, b, {
            let p = b.now.fill.clone();
            if b.seen(&p) {
                let l = line(text, &b.now);
                let dx = match b.now.align {
                    "center" => l.width / 2.0,
                    "right" | "end" => l.width,
                    _ => 0.0,
                };
                // As Chrome places them: by the font's ascent and descent around the em box.
                let em = b.now.size as f64;
                let up = em * l.ascent / (l.ascent + l.descent);
                let dy = match b.now.base {
                    "middle" => up - em / 2.0,
                    "top" => up,
                    "hanging" => l.ascent * 0.8,
                    "bottom" => up - em,
                    _ => 0.0,
                };
                let at = b.now.at * Affine::translate((x - dx, y + dy));
                let paint = b.paint(&p);
                for (font, size, coords, glyphs) in &l.runs {
                    b.scene.draw_glyphs(font, *size, GlyphPixelSnap::default(), coords, Vec2::ZERO, Fill::NonZero, &paint, 1.0, at, None, glyphs.iter().copied(), Default::default());
                }
            }
        });
        Ok(())
    }
}

classes! {
    TextMetrics: JsValue, JsValue::is_object;
}
impl TextMetrics {
    pub fn width(&self) -> f64 {
        self.as_ref().get("width").number()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// Drawing again and again must not add up.
    #[test]
    fn a_background_drops_what_it_covers() {
        let b = Rc::new(RefCell::new(Board { size: (200.0, 100.0), ..Default::default() }));
        let ctx: CanvasRenderingContext2d = JsValue::host(Context(b.clone(), JsValue::Null)).into();
        let draw = |css: &str| {
            ctx.save();
            ctx.scale(2.0, 2.0).unwrap();
            ctx.set_fill_style_str(css);
            ctx.fill_rect(0.0, 0.0, 100.0, 50.0);
            ctx.save();
            ctx.begin_path();
            ctx.rect(1.0, 1.0, 5.0, 5.0);
            ctx.clip();
            ctx.fill_rect(0.0, 0.0, 100.0, 50.0);
            ctx.restore();
            ctx.restore();
        };
        draw("#102030");
        let once = b.borrow().len();
        draw("#102030");
        assert_eq!((once, b.borrow().len()), (4, 4));
        draw("rgba(1, 2, 3, 0.5)");
        assert_eq!(b.borrow().len(), 8);
        ctx.clear_rect(0.0, 0.0, 200.0, 100.0);
        assert_eq!(b.borrow().len(), 0);
    }

    /// A text set letter by letter is where the same text is as a line.
    #[test]
    fn letters_stand_as_in_a_line() {
        for css in ["10px \"MesloLGS NF\", ui-monospace, monospace", "11px -apple-system, sans-serif", "600 27px -apple-system, sans-serif"] {
            let (mut s, f) = (Style::default(), font(css).unwrap());
            (s.italic, s.weight, s.size, s.family) = (f.0, f.1, f.2, f.3.into());
            let l = letters(css, "0123456789.-\u{221e}", 1.6, false);
            for text in ["-27.5", "-24.1", "0.0", "-\u{221e}"] {
                let whole = line(text, &s);
                let places: Vec<f64> = whole.runs.iter().flat_map(|r| r.3.iter().map(|g| g.x as f64 * 1.6)).collect();
                let mut x = 0.0;
                let own: Vec<f64> = text.chars().filter_map(|c| l.get(c)).map(|l| {
                    x += l.wide as f64;
                    x - (l.wide - l.from) as f64
                }).collect();
                println!("{css} {text}: {places:.2?} {own:.2?}, {:.2} {:.2}", whole.width * 1.6, l.width(text));
                assert!(places.len() == own.len() && places.iter().zip(&own).all(|(a, b)| (a - b).abs() < 0.3), "{css} {text}: {places:?} {own:?}");
            }
        }
    }
}
