//! What a frame draws, as a list of commands, and where two frames differ: only that is drawn anew.

use std::{ops::Range, sync::Arc};

use blitz_dom::NodeId;

use anyrender::{recording::RenderCommand, AntiAliasing, BoxShadowKind, Filter, Glyph, GlyphPixelSnap, MaskMode, NonUniformRoundedRect, NormalizedCoord, PaintRef, PaintScene, RenderContext, Scene};
use blitz_paint::Again;
use kurbo::{Affine, BezPath, Insets, PathEl, Point, Rect, Shape, Stroke, Vec2};
use peniko::{BlendMode, Color, Fill, FontData, StyleRef};

use crate::screen::Screen;

/// A recorded frame. `bounds` has the area each command can touch, in device pixels.
#[derive(Default)]
pub struct Frame {
    scene: Scene,
    bounds: Vec<Rect>,
    /// The same without the layers around each.
    areas: Vec<Rect>,
    /// Of what can hide something, or lets it through: its form.
    forms: Vec<Option<Form>>,
    /// The kind of each command, also once it has gone into the next frame.
    kinds: Vec<u8>,
    /// What each was in the frame before: its number there, or `NEW`, and how far it has moved since, as a number in `moves`, or `STAYS`.
    from: Vec<(u32, u32)>,
    moves: Vec<Vec2>,
    /// Which frame it is.
    pub number: u64,
    pub lives: Vec<Live>,
    /// What can be scrolled.
    pub scrolls: Vec<Scroll>,
    /// What is scrolled now, and has layers of its own for that.
    pub slides: Vec<Slide>,
    /// What dims all that comes before it, in their order.
    pub veils: Vec<Veil>,
    /// All over which something else lies, as it was drawn.
    holes: Vec<Hole>,
    /// Draws what is hidden, too: for checks.
    pub all: bool,
    /// Instead of the commands, once nothing has moved for some seconds: enough to see which of them are others in the next frame.
    digests: Vec<Digest>,
    /// The few large ones all the same: where such a one becomes another, hardly anything of it may look different.
    large: std::collections::HashMap<usize, RenderCommand>,
}

const NEW: u32 = u32::MAX;
/// It is where it was, wherever what is around it has gone: the end of a layer, or a layer as large as the window.
const STAYS: u32 = u32::MAX;

/// The memory of a frame that is over, for the next one. To get 1 MB and to give it back 60 times a second was a tenth of a scrolled frame.
#[derive(Default)]
pub struct Room(Option<Box<Frame>>);

impl Room {
    /// This frame is over.
    pub fn take(&mut self, mut f: Frame) {
        f.scene.commands.clear();
        f.bounds.clear();
        f.areas.clear();
        f.forms.clear();
        f.kinds.clear();
        f.from.clear();
        self.0 = Some(Box::new(Frame { scene: f.scene, bounds: f.bounds, areas: f.areas, forms: f.forms, kinds: f.kinds, from: f.from, ..Default::default() }));
    }
}

/// Records a frame. What has not changed since the last one comes from there, command by command, without being copied.
pub struct Recorder<'a> {
    new: Frame,
    old: &'a mut Frame,
}

impl Recorder<'_> {
    /// What the commands drawn since the last time cover.
    fn measure(&mut self) {
        let f = &mut self.new;
        for c in &f.scene.commands[f.areas.len()..] {
            f.areas.push(area(c));
            f.forms.push(form_of(c));
            f.kinds.push(kind(c));
            f.from.push((NEW, 0));
        }
    }
}

/// Where a command is drawn.
fn place_of(c: &mut RenderCommand) -> Option<&mut Affine> {
    Some(match c {
        RenderCommand::PushLayer(c) => &mut c.transform,
        RenderCommand::PushClipLayer(c) => &mut c.transform,
        RenderCommand::PushMaskLayer(c) => &mut c.transform,
        RenderCommand::PopLayer => return None,
        RenderCommand::Stroke(c) => &mut c.transform,
        RenderCommand::Fill(c) => &mut c.transform,
        RenderCommand::GlyphRun(c) => &mut c.transform,
        RenderCommand::BoxShadow(c) => &mut c.transform,
    })
}

/// The same, but for what numbers are rounded, if the first one goes so far.
fn alike(a: &RenderCommand, b: &RenderCommand, by: Vec2) -> bool {
    if kind(a) != kind(b) {
        return false;
    }
    let (mut a, mut b) = (a.clone(), b.clone());
    match (place_of(&mut a), place_of(&mut b)) {
        (Some(p), Some(q)) if (Affine::translate(by) * *p).as_coeffs().iter().zip(q.as_coeffs()).all(|(p, q)| (p - q).abs() < 1e-6) => *p = *q,
        _ => {}
    }
    a == b
}

/// A layer as large as the window, for what is drawn within it apart from the rest: it stays when that moves.
fn stays(c: &RenderCommand) -> bool {
    matches!(c, RenderCommand::PopLayer) || matches!(c, RenderCommand::PushLayer(l) if l.transform == Affine::IDENTITY)
}

impl Again for Recorder<'_> {
    fn count(&self) -> usize {
        self.new.scene.commands.len()
    }
    fn again(&mut self, from: Range<usize>, by: Vec2) {
        self.measure();
        let f = &mut self.new;
        let way = f.moves.iter().rposition(|m| *m == by).unwrap_or_else(|| {
            f.moves.push(by);
            f.moves.len() - 1
        }) as u32;
        for i in from {
            // A place of it stays there, for the comparison: its kind and where it was.
            let mut c = std::mem::replace(&mut self.old.scene.commands[i], RenderCommand::PopLayer);
            let stays = stays(&c);
            let by = if stays { Vec2::ZERO } else { by };
            if by != Vec2::ZERO {
                if let Some(at) = place_of(&mut c) {
                    *at = Affine::translate(by) * *at;
                }
            }
            f.scene.commands.push(c);
            f.areas.push(self.old.areas[i] + by);
            f.forms.push(self.old.forms[i].map(|f| Form { all: f.all + by, inner: f.inner + by }));
            f.kinds.push(self.old.kinds[i]);
            f.from.push((i as u32, if stays { STAYS } else { way }));
        }
    }
    fn scrolled(&mut self, node: NodeId, content: Range<usize>, by: Vec2, further: Insets) {
        self.new.scrolls.push(Scroll { node, from: content.start, to: content.end, by, further });
    }
}

impl RenderContext for Recorder<'_> {}

/// All to the scene.
impl PaintScene for Recorder<'_> {
    fn reset(&mut self) {
        self.new = Frame { moves: vec![Vec2::ZERO], ..Default::default() };
    }
    fn push_layer(&mut self, fill: Fill, blend: impl Into<BlendMode>, alpha: f32, transform: Affine, clip: &impl Shape, filter: Option<Arc<Filter>>, backdrop_filter: Option<Arc<Filter>>) {
        self.new.scene.push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter);
    }
    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.new.scene.push_clip_layer(fill, transform, clip);
    }
    fn push_mask_layer(&mut self, fill: Fill, mode: MaskMode, transform: Affine, clip: &impl Shape) {
        self.new.scene.push_mask_layer(fill, mode, transform, clip);
    }
    fn pop_layer(&mut self) {
        self.new.scene.pop_layer();
    }
    fn stroke<'a>(&mut self, style: &Stroke, transform: Affine, brush: impl Into<PaintRef<'a>>, brush_transform: Option<Affine>, shape: &impl Shape, anti_aliasing: AntiAliasing) {
        self.new.scene.stroke(style, transform, brush, brush_transform, shape, anti_aliasing);
    }
    fn fill<'a>(&mut self, style: Fill, transform: Affine, brush: impl Into<PaintRef<'a>>, brush_transform: Option<Affine>, shape: &impl Shape, anti_aliasing: AntiAliasing) {
        self.new.scene.fill(style, transform, brush, brush_transform, shape, anti_aliasing);
    }
    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self, font: &'a FontData, font_size: f32, pixel_snap: GlyphPixelSnap, normalized_coords: &'a [NormalizedCoord], embolden: Vec2, style: impl Into<StyleRef<'a>>, brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32, transform: Affine, glyph_transform: Option<Affine>, glyphs: impl Iterator<Item = Glyph> + Clone, anti_aliasing: AntiAliasing,
    ) {
        self.new.scene.draw_glyphs(font, font_size, pixel_snap, normalized_coords, embolden, style, brush, brush_alpha, transform, glyph_transform, glyphs, anti_aliasing);
    }
    fn draw_box_shadow(&mut self, transform: Affine, box_shape: &NonUniformRoundedRect, offset: Vec2, spread: f64, std_dev: f64, color: Color, kind: BoxShadowKind) {
        self.new.scene.draw_box_shadow(transform, box_shape, offset, spread, std_dev, color, kind);
    }
}

/// A command, for comparing: the kind, and a sum over all it consists of.
#[derive(Clone, Copy, PartialEq)]
struct Digest(u8, [u64; 2]);

/// Sums up bits. Two sums of 64, for with one a change could be missed in some years.
struct Sum([u64; 2]);

impl Sum {
    fn bits(&mut self, x: u64) {
        self.0[0] = (self.0[0].rotate_left(23) ^ x).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0[1] = (self.0[1].rotate_left(31) ^ x).wrapping_mul(0xd6e8_feb8_6659_fd93);
    }
    fn numbers(&mut self, all: impl IntoIterator<Item = f64>) {
        all.into_iter().for_each(|x| self.bits(x.to_bits()));
    }
    fn at(&mut self, t: Affine) {
        self.numbers(t.as_coeffs());
    }
    fn path(&mut self, p: &BezPath) {
        self.bits(p.elements().len() as u64);
        for e in p.elements() {
            match *e {
                PathEl::MoveTo(p) => self.numbers([0.0, p.x, p.y]),
                PathEl::LineTo(p) => self.numbers([1.0, p.x, p.y]),
                PathEl::QuadTo(p, q) => self.numbers([2.0, p.x, p.y, q.x, q.y]),
                PathEl::CurveTo(p, q, r) => self.numbers([3.0, p.x, p.y, q.x, q.y, r.x, r.y]),
                PathEl::ClosePath => self.bits(4),
            }
        }
    }
    fn brush(&mut self, b: &anyrender::Paint) {
        match b {
            anyrender::Paint::Solid(c) => self.numbers(c.components.map(f64::from)),
            // Few, and with too many parts to name them all. What a picture's data is known by is in this, too.
            other => self.words(other),
        }
    }
    /// What has no numbers of its own here, as it is written for finding errors: all its parts are in that.
    fn words(&mut self, x: &impl std::fmt::Debug) {
        let _ = std::fmt::Write::write_fmt(self, format_args!("{x:?}"));
    }
}

impl std::fmt::Write for Sum {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        s.as_bytes().chunks(8).for_each(|c| {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.bits(u64::from_le_bytes(b));
        });
        self.bits(s.len() as u64);
        Ok(())
    }
}

/// Those before it open a layer.
const POP: u8 = 3;

fn kind(c: &RenderCommand) -> u8 {
    match c {
        RenderCommand::PushLayer(_) => 0,
        RenderCommand::PushClipLayer(_) => 1,
        RenderCommand::PushMaskLayer(_) => 2,
        RenderCommand::PopLayer => POP,
        RenderCommand::Stroke(_) => 4,
        RenderCommand::Fill(_) => 5,
        RenderCommand::GlyphRun(_) => 6,
        RenderCommand::BoxShadow(_) => 7,
    }
}

fn digest(c: &RenderCommand) -> Digest {
    let mut s = Sum([1, 2]);
    match c {
        RenderCommand::PushLayer(c) => {
            s.words(&(c.fill, c.blend, c.alpha, &c.filter, &c.backdrop_filter));
            s.at(c.transform);
            s.path(&c.clip);
        }
        RenderCommand::PushClipLayer(c) => {
            s.words(&c.fill);
            s.at(c.transform);
            s.path(&c.clip);
        }
        RenderCommand::PushMaskLayer(c) => s.words(c),
        RenderCommand::PopLayer => {}
        RenderCommand::Stroke(c) => {
            s.words(&(&c.style, c.brush_transform, c.anti_aliasing));
            s.at(c.transform);
            s.brush(&c.brush);
            s.path(&c.shape);
        }
        RenderCommand::Fill(c) => {
            s.bits(c.fill as u64 * 2 + c.anti_aliasing.is_enabled() as u64);
            if c.brush_transform.is_some() {
                s.words(&c.brush_transform);
            }
            s.at(c.transform);
            s.brush(&c.brush);
            s.path(&c.shape);
        }
        RenderCommand::GlyphRun(c) => {
            s.bits(c.font_data.data.id());
            s.bits(c.font_data.index as u64);
            s.numbers([c.font_size as f64, c.embolden.x, c.embolden.y, c.brush_alpha as f64]);
            s.words(&(c.pixel_snap, &c.style, c.glyph_transform, c.anti_aliasing));
            c.normalized_coords.iter().for_each(|x| s.bits(*x as u64));
            s.at(c.transform);
            s.brush(&c.brush);
            c.glyphs.iter().for_each(|g| s.numbers([g.id as f64, g.x as f64, g.y as f64]));
        }
        RenderCommand::BoxShadow(c) => s.words(c),
    }
    Digest(kind(c), s.0)
}

/// A canvas that is shown over the page's picture (`webish::canvas::make_live`). Within `hole` the
/// picture ends before the command `at`; what comes after it lies on top.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Live {
    pub slot: usize,
    at: usize,
    /// All of the canvas, in device pixels, and what is seen of it on whole ones.
    pub all: Rect,
    pub hole: Rect,
}

impl Live {
    pub fn over(&self) -> Hole {
        Hole { area: self.hole, begins: self.at, ends: self.at + 1 }
    }
}

/// Something that can be scrolled: the command that clips its content and the one that ends this, and how far it is scrolled, in device
/// pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Scroll {
    pub node: NodeId,
    from: usize,
    to: usize,
    pub by: Vec2,
    /// Beyond what is seen of it the content is there so far, too.
    further: Insets,
}

/// One that lies over the page's picture in layers of its own, for it is scrolled right now (`slide.rs`). `hole`: where it is seen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Slide {
    pub node: NodeId,
    from: usize,
    to: usize,
    pub by: Vec2,
    pub hole: Rect,
    /// That, and where its content is there although nobody sees it yet.
    pub reach: Rect,
}

impl Slide {
    pub fn over(&self) -> Hole {
        Hole { area: self.hole, begins: self.from, ends: self.to + 1 }
    }

    /// What is in it.
    pub fn content(&self) -> Which {
        Which { from: self.from + 1, until: self.to }
    }

    /// The same one in another frame: what it shows of it has only moved, if anything.
    fn goes_on(&self, next: &Slide) -> bool {
        self.node == next.node && self.hole == next.hole
    }
}

/// One colour over all of the window, under a dialog: a layer of its own (`veil.rs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Veil {
    at: usize,
    colour: Color,
    pub area: Rect,
}

impl Veil {
    pub fn over(&self) -> Hole {
        Hole { area: self.area, begins: self.at, ends: self.at + 1 }
    }

    /// The same one in another frame.
    pub fn same(&self, other: &Veil) -> bool {
        (self.colour, self.area) == (other.colour, other.area)
    }

    /// As a pixel, multiplied by its alpha.
    pub fn pixel(&self) -> u32 {
        let [r, g, b, a] = self.colour.components;
        [b * a, g * a, r * a, a].into_iter().enumerate().fold(0, |p, (i, v)| p | ((v * 255.0).round() as u32) << (8 * i))
    }
}

/// A part of the window over which something of its own lies. The page's picture ends there before the command `begins`; what comes from
/// `ends` on lies on top again.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Hole {
    pub area: Rect,
    begins: usize,
    pub ends: usize,
}

/// Which commands are drawn, in the layers that are open there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Which {
    from: usize,
    until: usize,
}

impl Which {
    pub const ALL: Which = Which { from: 0, until: usize::MAX };
}

/// Where a frame looks different from the last one.
pub struct Changes {
    /// In the page's picture and what lies on top of something there, up to the first veil; then between that and the next one, and so on.
    page: Vec<Vec<Rect>>,
    /// For each of `Frame::slides` its content, if it was there before; else all of it is new. What has only moved with it is not in it.
    pub slides: Vec<Option<Vec<Rect>>>,
}

impl Changes {
    /// For what is drawn from this command of the frame on, up to the next veil.
    pub fn at(&self, command: usize, frame: &Frame) -> &[Rect] {
        &self.page[frame.veils.iter().filter(|v| v.at < command).count()]
    }

    /// All of them.
    pub fn all(&self) -> impl Iterator<Item = &Rect> {
        self.page.iter().flatten()
    }
}

/// Areas become one if that adds little, so that hardly anything is drawn twice.
#[derive(Default)]
struct Dirty(Vec<Rect>);

impl Dirty {
    fn mark(&mut self, r: Rect) {
        if r.area() <= 0.0 {
            return;
        }
        let mut r = r;
        while let Some(i) = self.0.iter().position(|d| d.overlaps(r) && d.union(r).area() <= 1.3 * (d.area() + r.area() - d.intersect(r).area())) {
            r = r.union(self.0.swap_remove(i));
        }
        self.0.push(r);
    }
}

fn area(c: &RenderCommand) -> Rect {
    let of = |t: Affine, r: Rect| t.transform_rect_bbox(r).inflate(1.0, 1.0);
    match c {
        RenderCommand::PushLayer(c) => of(c.transform, c.clip.bounding_box()),
        RenderCommand::PushClipLayer(c) => of(c.transform, c.clip.bounding_box()),
        RenderCommand::PushMaskLayer(c) => of(c.transform, c.clip.bounding_box()),
        RenderCommand::PopLayer => Rect::ZERO,
        RenderCommand::Stroke(c) => {
            let w = c.style.width * c.style.miter_limit.max(1.0) / 2.0;
            of(c.transform, c.shape.bounding_box().inflate(w, w))
        }
        RenderCommand::Fill(c) => of(c.transform, c.shape.bounding_box()),
        RenderCommand::GlyphRun(c) => {
            let s = c.font_size as f64;
            let all = c.glyphs.iter().fold(None, |r: Option<Rect>, g| {
                let (x, y) = (g.x as f64, g.y as f64);
                let one = Rect::new(x - s, y - 1.3 * s, x + 2.0 * s, y + 0.6 * s);
                Some(r.map_or(one, |r| r.union(one)))
            });
            all.map_or(Rect::ZERO, |r| of(c.transform, r))
        }
        RenderCommand::BoxShadow(c) => {
            let reach = 3.0 * c.std_dev + c.spread.abs() + c.offset.hypot();
            of(c.transform, c.box_shape.rect.inflate(reach, reach))
        }
    }
}

/// A box, perhaps with round corners, in device pixels: all of it, and a part that surely has no corner in it.
#[derive(Clone, Copy)]
struct Form {
    all: Rect,
    inner: Rect,
}

fn form(shape: &BezPath, at: Affine) -> Option<Form> {
    let [_, b, c, ..] = at.as_coeffs();
    if b != 0.0 || c != 0.0 || shape.elements().len() > 11 {
        return None;
    }
    let (bounds, area) = (shape.bounding_box(), shape.area().abs());
    // Convex by its form: at most four straight sides and four corners, and nearly all of its box.
    if area < 0.9 * bounds.area() {
        return None;
    }
    // What is missing at the corners, as if it were missing at one: no corner is rounder than that.
    let round = ((bounds.area() - area).max(0.0) / (1.0 - std::f64::consts::FRAC_PI_4)).sqrt();
    let inner = bounds.inset(-0.3 * round);
    Some(Form { all: at.transform_rect_bbox(bounds), inner: at.transform_rect_bbox(inner) })
}

/// Of what can hide something, or lets it through.
fn form_of(c: &RenderCommand) -> Option<Form> {
    match c {
        RenderCommand::PushClipLayer(c) => form(&c.clip, c.transform),
        RenderCommand::PushLayer(c) if c.alpha >= 0.998 && c.blend == Default::default() && c.filter.is_none() && c.backdrop_filter.is_none() => form(&c.clip, c.transform),
        RenderCommand::Fill(c) if opaque(&c.brush) => form(&c.shape, c.transform),
        _ => None,
    }
}

/// Where one shape differs from another with the same kinds of parts, if one becomes the other: what its sides pass over. A
/// place that none of them passes stays inside or outside. `None`: they have nothing in common.
fn swept(a: (&BezPath, Affine), b: (&BezPath, Affine), reach: f64) -> Option<Vec<Rect>> {
    let (p, q) = (a.0.elements(), b.0.elements());
    if p.len() != q.len() || p.len() > 64 {
        return None;
    }
    let mut out = Vec::new();
    let (mut start, mut last) = ([Point::ZERO; 2], [Point::ZERO; 2]);
    for (x, y) in p.iter().zip(q) {
        let (n, [x, y]) = match (*x, *y) {
            (PathEl::MoveTo(x), PathEl::MoveTo(y)) => {
                start = [a.1 * x, b.1 * y];
                last = start;
                continue;
            }
            (PathEl::LineTo(x), PathEl::LineTo(y)) => (1, [[x; 3], [y; 3]]),
            (PathEl::QuadTo(x, x1), PathEl::QuadTo(y, y1)) => (2, [[x1, x, x], [y1, y, y]]),
            (PathEl::CurveTo(x, x1, x2), PathEl::CurveTo(y, y1, y2)) => (3, [[x2, x, x1], [y2, y, y1]]),
            (PathEl::ClosePath, PathEl::ClosePath) => (0, [[Point::ZERO; 3]; 2]),
            _ => return None,
        };
        // Its points, the last one first.
        let (x, y) = if n == 0 { ([start[0]; 3], [start[1]; 3]) } else { (x.map(|p| a.1 * p), y.map(|p| b.1 * p)) };
        let (up, level) = ([last[0], last[1], x[0], y[0]].iter().all(|p| p.x == last[0].x), [last[0], last[1], x[0], y[0]].iter().all(|p| p.y == last[0].y));
        if n < 2 && (up || level) {
            // A side that got longer or shorter passes only what is between its old end and the new one.
            for (p, q) in [(last[0], last[1]), (x[0], y[0])] {
                if p != q {
                    out.push(Rect::from_points(p, q).inflate(reach + 1.5, reach + 1.5));
                }
            }
        } else if last[0] != last[1] || x != y {
            let first = Rect::from_points(last[0], last[1]);
            let r = x.iter().chain(&y).fold(first, |r, p| r.union_pt(*p));
            out.push(r.inflate(reach + 1.5, reach + 1.5));
        }
        last = [x[0], y[0]];
    }
    Some(out)
}

/// Where a command looks different from another of its kind, if less than all of both.
fn between(a: &RenderCommand, b: &RenderCommand) -> Option<Vec<Rect>> {
    use RenderCommand as C;
    match (a, b) {
        (C::Fill(a), C::Fill(b)) if a.brush == b.brush && a.fill == b.fill && a.anti_aliasing == b.anti_aliasing => {
            // A brush with places of its own has to lie as it did.
            let still = matches!(a.brush, anyrender::Paint::Solid(_)) || (a.transform, a.brush_transform) == (b.transform, b.brush_transform);
            still.then(|| swept((&a.shape, a.transform), (&b.shape, b.transform), 0.0)).flatten()
        }
        (C::Stroke(a), C::Stroke(b)) if a.brush == b.brush && a.style == b.style && a.style.dash_pattern.is_empty() && matches!(a.brush, anyrender::Paint::Solid(_)) => {
            let scale = |t: Affine| t.determinant().abs().sqrt();
            let same = (scale(a.transform) - scale(b.transform)).abs() < 1e-9;
            let reach = a.style.width * a.style.miter_limit.max(1.0) / 2.0 * scale(a.transform);
            same.then(|| swept((&a.shape, a.transform), (&b.shape, b.transform), reach)).flatten()
        }
        (C::PushClipLayer(a), C::PushClipLayer(b)) if a.fill == b.fill => swept((&a.clip, a.transform), (&b.clip, b.transform), 0.0),
        (C::PushLayer(a), C::PushLayer(b)) if (a.fill, a.blend, a.alpha) == (b.fill, b.blend, b.alpha) && [&a.filter, &a.backdrop_filter, &b.filter, &b.backdrop_filter].iter().all(|f| f.is_none()) => {
            swept((&a.clip, a.transform), (&b.clip, b.transform), 0.0)
        }
        (C::BoxShadow(a), C::BoxShadow(b)) if (a.offset, a.spread, a.std_dev, a.color, a.kind, a.box_shape.radii) == (b.offset, b.spread, b.std_dev, b.color, b.kind, b.box_shape.radii) => {
            let scale = |t: Affine| t.determinant().abs().sqrt();
            let reach = (3.0 * a.std_dev + a.spread.abs() + a.offset.hypot()) * scale(a.transform).max(scale(b.transform));
            swept((&a.box_shape.to_path(0.1), a.transform), (&b.box_shape.to_path(0.1), b.transform), reach)
        }
        _ => None,
    }
}

/// A frame and the one before it.
struct Pairs<'a> {
    old: &'a Frame,
    new: &'a Frame,
    /// Of the new one, if of the old one there is no more.
    digests: Vec<Digest>,
}

impl Pairs<'_> {
    /// Whether a command of the old frame is still there. Of what has gone into the new one only the place is left.
    fn there(&self, i: usize) -> bool {
        self.old.kinds[i] == POP || !matches!(self.old.scene.commands[i], RenderCommand::PopLayer)
    }

    /// The same, apart from having gone so far.
    fn same(&self, i: usize, j: usize, by: Vec2) -> bool {
        if !self.digests.is_empty() {
            return self.old.digests[i] == self.digests[j];
        }
        if self.old.kinds[i] == POP || self.new.kinds[j] == POP {
            return self.old.kinds[i] == self.new.kinds[j];
        }
        let (from, way) = self.new.from[j];
        if from != NEW {
            return from as usize == i && (way == STAYS || self.new.moves[way as usize] == by);
        }
        if !self.there(i) {
            return false;
        }
        let (a, b) = (&self.old.scene.commands[i], &self.new.scene.commands[j]);
        a == b || by != Vec2::ZERO && !stays(a) && alike(a, b, by)
    }

    /// Where one differs from the other, if that is known and less than both.
    fn between(&self, i: usize, j: usize) -> Option<Vec<Rect>> {
        let b = &self.new.scene.commands[j];
        if !self.digests.is_empty() {
            // Of a small one that is another now all is drawn anew: what it was is not known any more. That is for one frame.
            return between(self.old.large.get(&i)?, b);
        }
        self.there(i).then(|| between(&self.old.scene.commands[i], b)).flatten()
    }

    /// Marks where these commands look different from those, which have gone so far if nothing else has changed. Which command was which is
    /// known of all that were taken over; what lies between two of them is compared.
    fn compare(&self, a: Range<usize>, b: Range<usize>, by: Vec2, dirty: &mut Dirty) {
        let (mut i, mut j) = (a.start, b.start);
        for t in b.clone() {
            let s = self.new.from[t].0;
            if s == NEW || !(i..a.end).contains(&(s as usize)) {
                continue;
            }
            self.gap(i..s as usize, j..t, by, dirty);
            (i, j) = (s as usize, t);
            if !self.same(i, j, by) {
                dirty.mark(self.old.bounds[i] + by);
                dirty.mark(self.new.bounds[j]);
            }
            (i, j) = (i + 1, j + 1);
        }
        self.gap(i..a.end, j..b.end, by, dirty);
    }

    fn gap(&self, a: Range<usize>, b: Range<usize>, by: Vec2, dirty: &mut Dirty) {
        if a.is_empty() && b.is_empty() {
            return;
        }
        let (old, new) = (&self.old.bounds, &self.new.bounds);
        let same = |i: usize, j: usize| self.same(i, j, by);
        // One command in the place of another: all of both, or only what lies between them.
        let pair = |i: usize, j: usize, dirty: &mut Dirty| match if by == Vec2::ZERO { self.between(i, j) } else { None } {
            Some(list) => {
                let seen = old[i].union(new[j]);
                list.iter().for_each(|r| dirty.mark(r.intersect(seen)));
            }
            None => {
                dirty.mark(old[i] + by);
                dirty.mark(new[j]);
            }
        };
        // Alike at the beginning and at the end; what lies between is compared one by one.
        let most = a.len().min(b.len());
        let start = (0..most).take_while(|&k| same(a.start + k, b.start + k)).count();
        let end = (1..=most - start).take_while(|&k| same(a.end - k, b.end - k)).count();
        let (a_end, b_end) = (a.end - end, b.end - end);
        let (mut i, mut j) = (a.start + start, b.start + start);
        let as_many = a_end - i == b_end - j;
        let mut plain: Vec<(&[Rect], &[Rect])> = Vec::new();
        while i < a_end && j < b_end {
            if same(i, j) {
                (i, j) = (i + 1, j + 1);
                continue;
            }
            if as_many {
                pair(i, j, dirty);
                (i, j) = (i + 1, j + 1);
                continue;
            }
            // Something came or went: where both go on alike, if that is near; else where they go on with the same kinds.
            const LOOK: usize = 48;
            let near = |same: &dyn Fn(usize, usize) -> bool| (0..LOOK).find_map(|d| (0..=d).map(|x| (i + x, j + d - x)).find(|&(p, q)| same(p, q)));
            let both = |p: usize, q: usize| p + 1 < a_end && q + 1 < b_end && same(p, q) && same(p + 1, q + 1);
            let like = |p: usize, q: usize| p + 4 < a_end && q + 4 < b_end && self.old.kinds[p..p + 5] == self.new.kinds[q..q + 5];
            let Some((p, q)) = near(&like).or_else(|| near(&both)) else { break };
            plain.push((&old[i..p], &new[j..q]));
            if !same(p, q) {
                pair(p, q, dirty);
            }
            (i, j) = (p + 1, q + 1);
        }
        plain.push((&old[i..a_end], &new[j..b_end]));
        for (gone, come) in plain {
            gone.iter().for_each(|r| dirty.mark(*r + by));
            come.iter().for_each(|r| dirty.mark(*r));
        }
    }
}

impl Frame {
    pub fn record(draw: impl FnOnce(&mut Scene)) -> Frame {
        Frame::record_after(&mut Frame::default(), &mut Room::default(), |r| draw(&mut r.new.scene))
    }

    /// The commands that `draw` takes over from `old` are gone there; it can still be compared with.
    pub fn record_after(old: &mut Frame, room: &mut Room, draw: impl FnOnce(&mut Recorder)) -> Frame {
        let mut r = Recorder { new: room.0.take().map_or_else(Frame::default, |f| *f), old };
        r.new.moves = vec![Vec2::ZERO];
        draw(&mut r);
        r.measure();
        let mut f = r.new;
        // Nothing is seen outside the layers around it. And a layer is only as large as what is in it: one for something that is drawn apart
        // from the rest, or that lets through what is behind it, is as large as the window by itself. When one came or went, all was drawn.
        let mut around: Vec<(usize, Rect, Option<Rect>)> = Vec::new();
        let everywhere = Rect::new(-1e6, -1e6, 1e6, 1e6);
        for (i, (k, area)) in f.kinds.iter().zip(&f.areas).enumerate() {
            let seen = if *k == POP {
                let Some((at, _, inside)) = around.pop() else {
                    f.bounds.push(Rect::ZERO);
                    continue;
                };
                // Of what goes on beyond the edge of a list only the list's own part is seen from outside.
                let own = f.bounds[at];
                f.bounds[at] = inside.map_or(Rect::ZERO, |r| r.intersect(own));
                f.bounds.push(f.bounds[at]);
                f.bounds[at]
            } else {
                let r = area.intersect(around.last().map_or(everywhere, |a| a.1));
                f.bounds.push(r);
                if *k < POP {
                    let further = f.scrolls.iter().find(|s| s.from == i).map_or(Insets::ZERO, |s| s.further);
                    around.push((i, if r.area() > 0.0 { r + further } else { r }, None));
                    continue;
                }
                r
            };
            if let Some(a) = around.last_mut().filter(|_| seen.area() > 0.0) {
                a.2 = Some(a.2.map_or(seen, |r| r.union(seen)));
            }
        }
        thread_local!(static NUMBER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
        NUMBER.set(NUMBER.get() + 1);
        f.number = NUMBER.get();
        f.lives = f.scene.commands.iter().zip(&f.bounds).enumerate().filter_map(|(at, (c, seen))| {
            let RenderCommand::Fill(c) = c else { return None };
            let anyrender::Paint::Solid(colour) = &c.brush else { return None };
            let slot = webish::canvas::marked(colour)?;
            let all = c.transform.transform_rect_bbox(c.shape.bounding_box());
            let hole = all.intersect(*seen);
            let hole = Rect::new(hole.x0.floor(), hole.y0.floor(), hole.x1.ceil(), hole.y1.ceil());
            Some(Live { slot, at, all, hole })
        }).filter(|l| l.hole.width() > 0.0 && l.hole.height() > 0.0).collect();
        f.dig();
        f
    }

    fn dig(&mut self) {
        self.holes = self.lives.iter().map(Live::over).chain(self.slides.iter().map(Slide::over)).chain(self.veils.iter().map(Veil::over)).collect();
        self.holes.sort_by_key(|h| h.begins);
    }

    /// Finds what dims a page of this size.
    pub fn find_veils(&mut self, window: Rect) {
        /// Before that there is nothing yet that could be dimmed: a page's own ground.
        const LEAST: usize = 64;
        let mut veils = Vec::new();
        for (i, c) in self.scene.commands.iter().enumerate().skip(LEAST).filter(|(i, _)| self.bounds[*i].contains_rect(window)) {
            let RenderCommand::Fill(c) = c else { continue };
            let anyrender::Paint::Solid(colour) = &c.brush else { continue };
            let alpha = colour.components[3];
            let all = c.transform.transform_rect_bbox(c.shape.bounding_box());
            if alpha <= 0.0 || alpha >= 1.0 || !crate::veil::covers(all, window) || !holds(&c.shape, c.transform, window.inset(-0.01)) {
                continue;
            }
            // What is around it has to let it through as it is, all over the window.
            let mut open = Vec::new();
            for j in 0..i {
                match self.kinds[j] {
                    POP => drop(open.pop()),
                    o if o < POP => open.push(j),
                    _ => {}
                }
            }
            if open.iter().all(|&j| self.forms[j].is_some_and(|f| f.inner.inflate(0.01, 0.01).contains_rect(window))) {
                veils.push(Veil { at: i, colour: *colour, area: window });
            }
        }
        self.veils = veils;
        self.dig();
    }

    /// These are scrolled, the last one first: they get layers of their own, where that is possible.
    pub fn let_slide(&mut self, wanted: &[NodeId]) {
        for node in wanted {
            let Some(s) = self.scrolls.iter().find(|s| s.node == *node).copied() else { continue };
            // One within another moves with that.
            if self.slides.iter().any(|t| t.from <= s.to && s.from <= t.to) {
                continue;
            }
            if let Some((hole, around)) = self.plain(&s) {
                let reach = hole + s.further;
                // What is drawn of it beyond its edge lies in these layers, too. They would be left out there.
                around.into_iter().for_each(|i| self.bounds[i] = self.bounds[i].union(reach));
                self.slides.push(Slide { node: s.node, from: s.from, to: s.to, by: s.by, hole, reach });
            }
        }
        self.slides.sort_by_key(|s| s.from);
        self.dig();
    }

    /// Where a scrolled area is seen, if that is a plain box on whole pixels, nothing around it changes how its content looks, and nothing
    /// in it has layers of its own. And the layers around it, its own clip the last of them.
    fn plain(&self, s: &Scroll) -> Option<(Rect, Vec<usize>)> {
        /// Device pixels below which it is not worth it.
        const LEAST: f64 = 10_000.0;
        if self.lives.iter().any(|l| s.from < l.at && l.at < s.to) {
            return None;
        }
        let mut open: Vec<usize> = Vec::new();
        for i in 0..=s.from {
            match self.kinds[i] {
                POP => drop(open.pop()),
                k if k < POP => open.push(i),
                _ => {}
            }
        }
        let mut hole = Rect::new(-1e6, -1e6, 1e6, 1e6);
        for &i in &open {
            hole = hole.intersect(self.forms[i]?.all);
        }
        let whole = hole.round();
        let off = |a: f64, b: f64| (a - b).abs() > 1e-3;
        if off(hole.x0, whole.x0) || off(hole.y0, whole.y0) || off(hole.x1, whole.x1) || off(hole.y1, whole.y1) || whole.area() < LEAST {
            return None;
        }
        let inside = whole.inset(-0.01);
        open.iter().all(|&i| match &self.scene.commands[i] {
            RenderCommand::PushClipLayer(c) => self.holds(i, &c.clip, c.transform, inside),
            RenderCommand::PushLayer(c) => self.holds(i, &c.clip, c.transform, inside),
            _ => false,
        }).then_some((whole, open.clone()))
    }

    /// How high the layers of a hole lie: above what comes before it. What lies on top of it is half a step higher.
    pub fn height(&self, h: &Hole) -> f64 {
        1.0 + 0.01 * self.holes.iter().filter(|o| o.begins < h.begins).count() as f64
    }

    pub fn len(&self) -> usize {
        self.bounds.len()
    }

    /// For checks: how many commands there are of each kind, and how many of them draw nothing.
    pub fn count(&self) -> std::collections::BTreeMap<String, usize> {
        let mut all = std::collections::BTreeMap::new();
        for (c, r) in self.list() {
            let kind = ["layer", "clip", "mask", "end", "line", "fill", "text", "shadow"][kind(c) as usize];
            let clear = |b: &anyrender::Paint| matches!(b, anyrender::Paint::Solid(c) if c.components[3] <= 0.0);
            let why = match c {
                RenderCommand::Fill(c) if clear(&c.brush) => ", clear",
                RenderCommand::Fill(c) if c.shape.area().abs() < 1e-3 => ", no area",
                RenderCommand::Stroke(c) if clear(&c.brush) => ", clear",
                RenderCommand::BoxShadow(c) if c.color.components[3] <= 0.0 => ", clear",
                _ if r.area() <= 0.0 && kind != "end" => ", out of sight",
                _ => "",
            };
            *all.entry(format!("{kind}{why}")).or_insert(0) += 1;
        }
        all
    }

    /// For checks: where this is not the same as `other`, which was recorded from nothing. Places may differ by what numbers are rounded.
    pub fn differs(&self, other: &Frame) -> Option<String> {
        let (a, b) = (&self.scene.commands, &other.scene.commands);
        let at = (0..a.len().max(b.len())).find(|&i| !a.get(i).zip(b.get(i)).is_some_and(|(x, y)| alike(x, y, Vec2::ZERO)))?;
        let tell = |c: Option<&RenderCommand>| c.map_or("nothing".into(), |c| {
            let (r, mut c) = (area(c), c.clone());
            format!("{} at {:.1},{:.1} {:.1}x{:.1} by {:?}: {}", ["layer", "clip", "mask", "end", "line", "fill", "text", "shadow"][kind(&c) as usize], r.x0, r.y0, r.width(), r.height(), place_of(&mut c).map(|t| t.as_coeffs()), format!("{c:?}").chars().take(260).collect::<String>())
        });
        Some(format!("command {at} of {}/{}: {} instead of {}", a.len(), b.len(), tell(a.get(at)), tell(b.get(at))))
    }

    /// The commands go, 2 MB. It cannot be drawn any more, only compared with.
    pub fn rest(&mut self) {
        if self.digests.is_empty() {
            /// Device pixels: a card of the page.
            const LARGE: f64 = 100_000.0;
            self.digests = self.scene.commands.iter().map(digest).collect();
            let few = |c: &RenderCommand| match c {
                RenderCommand::PushLayer(c) => c.clip.elements().len() <= 64,
                RenderCommand::PushClipLayer(c) => c.clip.elements().len() <= 64,
                RenderCommand::Stroke(c) => c.shape.elements().len() <= 64,
                RenderCommand::Fill(c) => c.shape.elements().len() <= 64,
                RenderCommand::BoxShadow(_) => true,
                _ => false,
            };
            let commands = std::mem::take(&mut self.scene).commands;
            self.large = commands.into_iter().zip(&self.bounds).enumerate().filter(|(_, (c, r))| r.area() > LARGE && few(c)).map(|(i, (c, _))| (i, c)).collect();
            self.large.shrink_to_fit();
            (self.forms, self.areas, self.from, self.moves) = Default::default();
        }
    }

    /// The commands with the areas they can touch.
    pub fn list(&self) -> impl Iterator<Item = (&RenderCommand, &Rect)> {
        self.scene.commands.iter().zip(&self.bounds)
    }

    /// The first command that is seen in `area`, and the one before which it ends.
    pub fn range(&self, area: Rect, which: Which) -> (usize, usize) {
        let until = which.until.min(self.len());
        let from = match which.from {
            0 if !self.all => self.seen_from(area, until),
            from => from,
        };
        (from, until)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Its commands are gone (`rest`).
    pub fn rests(&self) -> bool {
        !self.digests.is_empty()
    }

    /// Areas that look different after `old`, few and possibly larger than needed.
    pub fn changed_from(&self, old: &Frame) -> Vec<Rect> {
        self.changes(old).page.concat()
    }

    /// The commands from one veil to the next.
    fn levels(&self) -> Vec<Range<usize>> {
        let ends = self.veils.iter().map(|v| v.at).chain([self.kinds.len()]);
        ends.zip([0].into_iter().chain(self.veils.iter().map(|v| v.at + 1))).map(|(to, from)| from..to).collect()
    }

    /// The same, by what has layers of its own.
    pub fn changes(&self, old: &Frame) -> Changes {
        let digests: Vec<Digest> = if old.digests.is_empty() { Vec::new() } else { self.scene.commands.iter().map(digest).collect() };
        let pairs = Pairs { old, new: self, digests };
        let was: Vec<Option<&Slide>> = self.slides.iter().map(|s| old.slides.iter().find(|o| o.goes_on(s))).collect();
        let mut slides: Vec<Option<Vec<Rect>>> = vec![None; self.slides.len()];
        let (levels, old_levels) = (self.levels(), old.levels());
        let page = levels.iter().enumerate().map(|(k, new)| {
            let mut page = Dirty::default();
            // What lay on a veil that has gone is not there any more, whatever it was.
            let before = old_levels.get(k).cloned().unwrap_or(0..0);
            let within = |s: &Slide, r: &Range<usize>| r.start <= s.from && s.to < r.end;
            // Where one begins or ends, all of its place.
            self.slides.iter().zip(&was).filter(|(s, was)| within(s, new) && was.is_none_or(|o| !within(o, &before))).for_each(|(s, _)| page.mark(s.hole));
            old.slides.iter().filter(|o| within(o, &before) && !self.slides.iter().any(|s| o.goes_on(s) && within(s, new))).for_each(|o| page.mark(o.hole));
            let (mut i, mut j) = (before.start, new.start);
            for (own, (s, was)) in slides.iter_mut().zip(self.slides.iter().zip(&was)).filter(|(_, (s, _))| within(s, new)) {
                let Some(o) = was.filter(|o| within(o, &before)) else { continue };
                if o.from + 1 < i || s.from + 1 < j {
                    // In another order than before: all of it is drawn anew.
                    *own = Some(vec![s.hole]);
                    continue;
                }
                let mut dirty = Dirty::default();
                pairs.compare(i..o.from + 1, j..s.from + 1, Vec2::ZERO, &mut page);
                pairs.compare(o.from + 1..o.to, s.from + 1..s.to, o.by - s.by, &mut dirty);
                (i, j) = (o.to, s.to);
                *own = Some(dirty.0);
            }
            pairs.compare(i..before.end, j..new.end, Vec2::ZERO, &mut page);
            page.0
        }).collect();
        Changes { page, slides }
    }

    /// Draws what can be seen within `area`.
    pub fn draw(&self, screen: &mut Screen, area: Rect) {
        self.draw_timed(screen, area, Which::ALL, None);
    }

    /// `area` in parts, each with what the page's own picture shows there.
    pub fn parts(&self, area: Rect) -> Vec<(Rect, Which)> {
        self.parts_from(area, 0)
    }

    /// The same for what comes from this command on, as it is on top of a hole that ends there: up to the next one above.
    pub fn parts_from(&self, area: Rect, from: usize) -> Vec<(Rect, Which)> {
        let mut out = vec![(area, Which { from, until: usize::MAX })];
        for h in self.holes.iter().filter(|h| h.begins >= from) {
            out = out.into_iter().flat_map(|(r, which)| {
                let i = r.intersect(h.area);
                if which.until != usize::MAX || i.width() <= 0.0 || i.height() <= 0.0 {
                    return vec![(r, which)];
                }
                let around = [Rect::new(r.x0, r.y0, r.x1, i.y0), Rect::new(r.x0, i.y1, r.x1, r.y1), Rect::new(r.x0, i.y0, i.x0, i.y1), Rect::new(i.x1, i.y0, r.x1, i.y1)];
                let mut all: Vec<_> = around.into_iter().filter(|r| r.width() > 0.0 && r.height() > 0.0).map(|r| (r, which)).collect();
                all.push((i, Which { from, until: h.begins }));
                all
            }).collect();
        }
        out
    }

    /// All that is seen in `area`, one over the other, as it is drawn at once: what is scrolled, too.
    pub fn all_parts(&self, area: Rect) -> Vec<(Rect, Which)> {
        let mut out = vec![(area, Which::ALL)];
        for s in &self.slides {
            out = out.into_iter().flat_map(|(r, which)| {
                let i = r.intersect(s.hole);
                if i.width() <= 0.0 || i.height() <= 0.0 || which.from > s.from || which.until <= s.to {
                    return vec![(r, which)];
                }
                let around = [Rect::new(r.x0, r.y0, r.x1, i.y0), Rect::new(r.x0, i.y1, r.x1, r.y1), Rect::new(r.x0, i.y0, i.x0, i.y1), Rect::new(i.x1, i.y0, r.x1, i.y1)];
                let mut all: Vec<_> = around.into_iter().filter(|r| r.width() > 0.0 && r.height() > 0.0).map(|r| (r, which)).collect();
                all.extend([(i, Which { until: s.from, ..which }), (i, s.content()), (i, Which { from: s.to + 1, ..which })]);
                all
            }).collect();
        }
        out
    }

    /// The list that this command begins as its clip. Its content is drawn apart, and as far as it reaches: what is around it only cuts.
    pub fn slide_at(&self, command: usize) -> Option<&Slide> {
        self.slides.iter().find(|s| s.from == command)
    }

    /// The command after a list, if it begins here and is none of what is drawn now: the page's own picture has nothing of it.
    pub fn leaves_out(&self, command: usize, which: Which) -> Option<usize> {
        self.slide_at(command).filter(|s| which.from <= s.from && s.to < which.until).map(|s| s.to + 1)
    }

    /// Whether this is what is in a list.
    pub fn is_content(&self, which: Which) -> bool {
        self.slides.iter().any(|s| s.content() == which)
    }

    /// Where something lies on top of a hole, on whole pixels; the areas do not overlap.
    pub fn on_top(&self, h: &Hole) -> Vec<Rect> {
        let mut out: Vec<Rect> = Vec::new();
        // What comes from the next veil on lies on that.
        let until = self.veils.iter().map(|v| v.at).find(|at| *at >= h.ends).unwrap_or(self.len());
        for (i, (c, r)) in self.scene.commands.iter().zip(&self.bounds).enumerate().take(until).skip(h.ends) {
            let nothing = match c {
                RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_) | RenderCommand::PopLayer => true,
                RenderCommand::Fill(c) => matches!(&c.brush, anyrender::Paint::Solid(c) if c.components[3] <= 0.0),
                RenderCommand::Stroke(c) => matches!(&c.brush, anyrender::Paint::Solid(c) if c.components[3] <= 0.0),
                RenderCommand::BoxShadow(c) => c.color.components[3] <= 0.0,
                _ => false,
            };
            let r = r.intersect(h.area);
            // What is scrolled has layers of its own.
            if nothing || r.width() <= 0.0 || r.height() <= 0.0 || self.slides.iter().any(|s| s.from < i && i < s.to) {
                continue;
            }
            let mut r = Rect::new(r.x0.floor(), r.y0.floor(), r.x1.ceil(), r.y1.ceil());
            while let Some(i) = out.iter().position(|o| o.overlaps(r)) {
                r = r.union(out.swap_remove(i));
            }
            out.push(r);
        }
        out
    }

    /// The last command that hides all before it in `area`: a solid fill, in nothing but plain clips
    /// that leave the whole area free.
    fn seen_from(&self, area: Rect, until: usize) -> usize {
        // Per open layer: whether it lets the area through as it is.
        let (mut open, mut barred, mut from) = (Vec::new(), 0usize, 0);
        for (i, (c, r)) in self.scene.commands.iter().zip(&self.bounds).enumerate().take(until) {
            let free = match c {
                RenderCommand::PushClipLayer(c) => self.holds(i, &c.clip, c.transform, area),
                RenderCommand::PushLayer(c) => self.holds(i, &c.clip, c.transform, area),
                RenderCommand::PushMaskLayer(_) => false,
                RenderCommand::PopLayer => {
                    barred -= (open.pop() == Some(false)) as usize;
                    continue;
                }
                RenderCommand::Fill(c) => {
                    let covers = r.contains_rect(area) && barred == 0;
                    if covers && self.holds(i, &c.shape, c.transform, area) {
                        from = i;
                    }
                    continue;
                }
                _ => continue,
            };
            open.push(free);
            barred += !free as usize;
        }
        from
    }

    /// Whether command `i` is a box, perhaps with round corners, that has `area` inside.
    fn holds(&self, i: usize, shape: &BezPath, at: Affine, area: Rect) -> bool {
        self.forms[i].is_some_and(|f| f.inner.contains_rect(area) || f.all.contains_rect(area) && holds(shape, at, area))
    }

    /// The same; notes the milliseconds, area and beginning of each command.
    pub fn draw_timed(&self, screen: &mut Screen, area: Rect, which: Which, mut times: Option<&mut Vec<(f64, Rect, String)>>) {
        let mut skipped = 0usize;
        let (seen_from, until) = self.range(area, which);
        let mut open = 0usize;
        let (mut next, content) = (0, self.is_content(which));
        for (i, (c, r)) in self.scene.commands.iter().zip(&self.bounds).enumerate().take(until) {
            next = self.leaves_out(i, which).unwrap_or(next);
            if i < next || content && i < which.from {
                continue;
            }
            let layer = matches!(c, RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_));
            if skipped > 0 {
                // Inside a layer that is out of sight.
                if layer {
                    skipped += 1;
                } else if matches!(c, RenderCommand::PopLayer) {
                    skipped -= 1;
                }
                continue;
            }
            if matches!(c, RenderCommand::PopLayer) {
                screen.pop_layer();
                open -= 1;
            } else if i < seen_from && !layer {
                // Under something opaque.
            } else if r.overlaps(area) {
                open += layer as usize;
                if let Some(times) = &mut times {
                    let t = std::time::Instant::now();
                    one(c, screen);
                    times.push((t.elapsed().as_secs_f64() * 1e3, *r, format!("{c:?}").chars().take(170).collect::<String>()));
                    continue;
                }
                one(c, screen);
            } else if layer {
                skipped = 1;
            }
        }
        (0..open).for_each(|_| screen.pop_layer());
    }
}

fn one(c: &RenderCommand, s: &mut Screen) {
    match c {
        RenderCommand::PushLayer(c) => s.push_layer(c.fill, c.blend, c.alpha, c.transform, &c.clip, None, None),
        RenderCommand::PushClipLayer(c) => s.push_clip_layer(c.fill, c.transform, &c.clip),
        RenderCommand::PushMaskLayer(c) => s.push_mask_layer(c.fill, c.mode, c.transform, &c.clip),
        RenderCommand::PopLayer => s.pop_layer(),
        RenderCommand::Stroke(c) => s.stroke(&c.style, c.transform, c.brush.as_ref(), c.brush_transform, &c.shape, c.anti_aliasing),
        RenderCommand::Fill(c) => s.fill(c.fill, c.transform, c.brush.as_ref(), c.brush_transform, &c.shape, c.anti_aliasing),
        RenderCommand::GlyphRun(c) => s.draw_glyphs(
            &c.font_data, c.font_size, c.pixel_snap, &c.normalized_coords, c.embolden, &c.style, c.brush.as_ref(), c.brush_alpha, c.transform, c.glyph_transform,
            c.glyphs.iter().copied(), c.anti_aliasing,
        ),
        RenderCommand::BoxShadow(c) => s.draw_box_shadow(c.transform, &c.box_shape, c.offset, c.spread, c.std_dev, c.color, c.kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyrender::AntiAliasing;
    use peniko::{BlendMode, Color, Fill};

    fn boxes(list: &[(f64, f64, u8)]) -> Frame {
        Frame::record(|s| {
            s.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &Rect::new(0.0, 0.0, 100.0, 100.0));
            for &(x, y, c) in list {
                s.fill(Fill::NonZero, Affine::translate((x, y)), Color::from_rgb8(c, 0, 0), None, &Rect::new(0.0, 0.0, 10.0, 10.0), AntiAliasing::Enabled);
            }
            s.pop_layer();
        })
    }

    /// Drawn in parts, with the live canvas empty, it is the same as drawn at once.
    #[test]
    fn a_live_canvas_parts_the_picture() {
        let red = |a: f32| Color::new([1.0, 0.0, 0.0, a]);
        let rect = |x: f64, y: f64, w: f64, h: f64| Rect::new(x, y, x + w, y + h);
        let f = Frame::record(|s| {
            s.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rect(0.0, 0.0, 100.0, 100.0));
            s.fill(Fill::NonZero, Affine::IDENTITY, Color::from_rgb8(9, 60, 90), None, &rect(0.0, 0.0, 100.0, 100.0), AntiAliasing::Enabled);
            s.push_layer(Fill::NonZero, peniko::BlendMode::default(), 1.0, Affine::IDENTITY, &rect(10.0, 10.0, 70.0, 70.0), None, None);
            s.fill(Fill::NonZero, Affine::translate((20.0, 20.0)), Color::new([1002.0, 7.0, 7.0, 0.0]), None, &rect(0.0, 0.0, 50.0, 90.0), AntiAliasing::Enabled);
            s.fill(Fill::NonZero, Affine::IDENTITY, red(0.5), None, &rect(5.0, 30.0, 40.0, 10.5), AntiAliasing::Enabled);
            s.pop_layer();
            s.fill(Fill::NonZero, Affine::IDENTITY, red(0.3), None, &rect(40.0, 50.0, 90.0, 8.0), AntiAliasing::Enabled);
            s.pop_layer();
        });
        assert_eq!(f.lives.len(), 1);
        let l = f.lives[0];
        assert_eq!((l.slot, l.all, l.hole), (2, rect(20.0, 20.0, 50.0, 90.0), rect(20.0, 20.0, 50.0, 61.0)));
        let (res, all) = (crate::screen::Resources::default(), rect(0.0, 0.0, 100.0, 100.0));
        let whole = crate::screen::picture(100, 100, &res, |s| f.draw(s, all));
        let tops = f.on_top(&l.over());
        assert_eq!(tops.len(), 2);
        let parted = crate::screen::picture(100, 100, &res, |s| {
            for (r, which) in f.parts(all) {
                s.within(r, |s| f.draw_timed(s, r, which, None));
            }
            for (r, which) in tops.into_iter().flat_map(|r| f.parts_from(r, l.over().ends)) {
                s.within(r, |s| f.draw_timed(s, r, which, None));
            }
        });
        let far = whole.iter().zip(&parted).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(far <= Some(1), "{far:?}");
    }

    /// A list that is scrolled: what has only moved with it is not dirty, what is another one is, and the page around it stays. All of its
    /// parts together are what is drawn at once.
    #[test]
    fn what_is_scrolled_has_only_moved() {
        let list = NodeId::from_u64(7);
        let all = Rect::new(0.0, 0.0, 300.0, 400.0);
        let row = |s: &mut Scene, y: f64, c: u8| {
            s.fill(Fill::NonZero, Affine::translate((40.0, y)), Color::new([0.1, c as f32 / 20.0, 0.5, 0.6]), None, &Rect::new(0.0, 0.0, 200.0, 24.0), AntiAliasing::Enabled);
            s.fill(Fill::NonZero, Affine::translate((50.0, y + 6.0)), Color::from_rgb8(200, 10 * c, 9), None, &kurbo::Circle::new((6.0, 6.0), 6.0), AntiAliasing::Enabled);
        };
        // `marked`: a row that looks different. `old`: takes its rows from there.
        let record = |old: &mut Frame, was: f64, by: f64, marked: Option<u8>| {
            let taken = !old.is_empty();
            let mut room = Room::default();
            let rows = move |by: f64| (0..30u8).filter(move |i| (*i as f64 * 30.0 - by + 24.0) > 0.0 && (*i as f64 * 30.0 - by) < 300.0);
            Frame::record_after(old, &mut room, |r| {
                r.fill(Fill::NonZero, Affine::IDENTITY, Color::from_rgb8(20, 30, 60), None, &all, AntiAliasing::Enabled);
                let from = r.count();
                r.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &Rect::new(20.0, 50.0, 280.0, 350.0));
                for i in rows(by) {
                    let known = rows(was).position(|k| k == i).filter(|_| taken && marked != Some(i));
                    match known {
                        // Two commands a row, after the ground and the clip.
                        Some(k) => r.again(2 + 2 * k..4 + 2 * k, Vec2::new(0.0, was - by)),
                        None => row(&mut r.new.scene, 50.0 + i as f64 * 30.0 - by, if marked == Some(i) { 19 } else { i % 13 }),
                    }
                }
                let to = r.count();
                r.pop_layer();
                r.scrolled(list, from..to, Vec2::new(0.0, by), Insets::ZERO);
                // Something lies over its corner.
                r.fill(Fill::NonZero, Affine::IDENTITY, Color::new([1.0, 1.0, 1.0, 0.5]), None, &Rect::new(200.0, 300.0, 300.0, 400.0), AntiAliasing::Enabled);
            })
        };
        let mut a = record(&mut Frame::default(), 0.0, 100.0, None);
        a.let_slide(&[list]);
        assert_eq!(a.slides.len(), 1);
        assert_eq!(a.slides[0].hole, Rect::new(20.0, 50.0, 280.0, 350.0));
        let mut b = record(&mut a, 100.0, 112.0, None);
        b.let_slide(&[list]);
        let c = b.changes(&a);
        assert!(c.all().next().is_none(), "{:?}", c.page);
        // A row has come in at the end: only there something is new.
        let own = c.slides[0].as_ref().expect("it goes on");
        assert!(own.iter().all(|r| r.y0 >= 330.0), "{own:?}");
        let mut d = record(&mut b, 112.0, 124.0, Some(8));
        let res = crate::screen::Resources::default();
        let whole = crate::screen::picture(300, 400, &res, |s| d.draw(s, all));
        d.let_slide(&[list]);
        let c = d.changes(&b);
        let own = c.slides[0].as_ref().expect("it goes on");
        let place = Rect::new(40.0, 50.0 + 240.0 - 124.0, 240.0, 50.0 + 264.0 - 124.0);
        assert!(c.all().next().is_none() && own.iter().any(|r| r.contains_rect(place)) && own.iter().all(|r| r.y0 >= 330.0 || r.height() < 40.0), "{own:?}");
        // The page with its hole, the list, and what lies on top, one over the other; and the same in one picture.
        let s0 = d.slides[0];
        let layers: Vec<_> = d.parts(all).into_iter().chain([(s0.hole, s0.content())]).chain(d.on_top(&s0.over()).into_iter().flat_map(|r| d.parts_from(r, s0.over().ends))).collect();
        for parts in [layers, d.all_parts(all)] {
            let parted = crate::screen::picture(300, 400, &res, |s| for (r, which) in parts {
                s.within(r, |s| d.draw_timed(s, r, which, None));
            });
            let far = whole.iter().zip(&parted).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(far <= Some(1), "{far:?}");
        }
        // Come to rest: all of its place is drawn into the page again.
        let e = record(&mut d, 124.0, 124.0, Some(8));
        let c = e.changes(&d);
        assert!(c.slides.is_empty() && c.all().any(|r| r.contains_rect(s0.hole)), "{:?}", c.page);
    }

    /// A list within other clips, drawn further than it is seen: what comes into view later is already as it is going to be, and none of it is
    /// in the page's picture around the list.
    #[test]
    fn what_comes_into_view_is_drawn_already() {
        let list = NodeId::from_u64(7);
        let all = Rect::new(0.0, 0.0, 300.0, 400.0);
        let (view, beyond) = (Rect::new(20.0, 50.0, 280.0, 250.0), 120.0);
        let record = |by: f64, further: f64| {
            let mut f = Frame::record_after(&mut Frame::default(), &mut Room::default(), |r| {
                r.fill(Fill::NonZero, Affine::IDENTITY, Color::from_rgb8(20, 30, 60), None, &all, AntiAliasing::Enabled);
                // The window's own clip, and a card that holds the list.
                r.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &Rect::new(0.0, 0.0, 300.0, 260.0));
                r.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &Rect::new(10.0, 40.0, 290.0, 255.0));
                let from = r.count();
                r.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &view);
                for i in 0..30u8 {
                    let y = 50.0 + i as f64 * 30.0 - by;
                    if y + 24.0 > view.y0 - further && y < view.y1 + further {
                        r.fill(Fill::NonZero, Affine::translate((40.0, y)), Color::new([0.1, i as f32 / 30.0, 0.5, 0.6]), None, &Rect::new(0.0, 0.0, 200.0, 24.0), AntiAliasing::Enabled);
                        // A row's icon is a layer of its own.
                        r.push_layer(Fill::NonZero, BlendMode::default(), 0.5, Affine::translate((50.0, y + 6.0)), &Rect::new(0.0, 0.0, 12.0, 12.0), None, None);
                        r.fill(Fill::NonZero, Affine::translate((50.0, y + 6.0)), Color::from_rgb8(200, 8 * i, 9), None, &kurbo::Circle::new((6.0, 6.0), 6.0), AntiAliasing::Enabled);
                        r.pop_layer();
                    }
                }
                let to = r.count();
                r.pop_layer();
                r.scrolled(list, from..to, Vec2::new(0.0, by), Insets::new(0.0, further, 0.0, further));
                r.pop_layer();
                r.pop_layer();
            });
            f.let_slide(&[list]);
            f
        };
        let res = crate::screen::Resources::default();
        // Only the list's content, on nothing, row by row.
        let content = |f: &Frame, r: Rect| {
            let p = crate::screen::picture(300, 400, &res, |s| s.within(r, |s| f.draw_timed(s, r, f.slides[0].content(), None)));
            p[1200 * r.y0 as usize..1200 * r.y1 as usize].to_vec()
        };
        let now = record(120.0, beyond);
        let reach = now.slides[0].reach;
        assert_eq!((now.slides[0].hole, reach), (view, Rect::new(20.0, 50.0 - beyond, 280.0, 250.0 + beyond)));
        for by in [30.0, 90.0, 120.0, -40.0f64] {
            let then = record(120.0 + by, 0.0);
            let (a, b) = (content(&now, view + Vec2::new(0.0, by)), content(&then, view));
            let far = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(far <= Some(1) && b.iter().any(|v| *v > 0), "{by}: {far:?}");
        }
        // And the page's own picture is the same with and without all of that.
        let page = |f: &Frame| crate::screen::picture(300, 400, &res, |s| for (r, which) in f.parts(all) {
            s.within(r, |s| f.draw_timed(s, r, which, None));
        });
        assert!(page(&now) == page(&record(120.0, 0.0)));
    }

    /// Boxes, clips, borders and shadows that change their size: outside of what is said to have changed, nothing has.
    #[test]
    fn what_did_not_change_is_not_dirty() {
        let frame = |w: f64, h: f64, more: bool| Frame::record(|s| {
            let (id, aa, one) = (Affine::IDENTITY, AntiAliasing::Enabled, Fill::NonZero);
            let round = |x: f64, y: f64, w: f64, h: f64, r: f64| kurbo::RoundedRect::new(x, y, x + w, y + h, r);
            s.fill(one, id, Color::from_rgb8(10, 20, 40), None, &Rect::new(0.0, 0.0, w, h), aa);
            s.push_clip_layer(one, id, &round(20.0, 20.0, w - 40.0, h - 40.0, 16.0));
            s.fill(one, Affine::translate((20.0, 20.0)), Color::from_rgb8(200, 90, 30), None, &round(0.0, 0.0, w - 40.0, h - 40.0, 16.0), aa);
            s.draw_box_shadow(id, &round(60.0, 60.0, w - 160.0, 60.0, 8.0).into(), (0.0, 4.0).into(), 1.0, 5.0, Color::BLACK, anyrender::BoxShadowKind::Outset);
            s.push_layer(one, BlendMode::default(), 0.5, id, &Rect::new(60.0, 60.0, w - 100.0, 120.0), None, None);
            s.fill(one, id, Color::WHITE, None, &Rect::new(50.0, 70.0, w, 100.0), aa);
            s.pop_layer();
            if more {
                s.fill(one, id, Color::from_rgb8(0, 200, 0), None, &Rect::new(70.0, 150.0, 90.0, 160.0), aa);
            }
            s.stroke(&kurbo::Stroke::new(3.0), id, Color::from_rgb8(90, 90, 250), None, &round(40.0, 40.0, w - 80.0, h - 80.0, 10.0), aa);
            let mut ring = round(30.0, 30.0, w - 60.0, h - 60.0, 12.0).to_path(0.1);
            ring.extend(round(32.0, 32.0, w - 64.0, h - 64.0, 10.0).to_path(0.1));
            s.fill(Fill::EvenOdd, id, Color::WHITE, None, &ring, aa);
            s.pop_layer();
        });
        let res = crate::screen::Resources::default();
        for (a, b, least) in [((400.0, 300.0, false), (392.5, 300.0, false), 0.45), ((400.0, 300.0, false), (400.0, 280.0, true), 0.0), ((380.0, 290.0, true), (400.0, 300.0, false), 0.0)] {
            let (mut a, same, b) = (frame(a.0, a.1, a.2), frame(a.0, a.1, a.2), frame(b.0, b.1, b.2));
            let all = Rect::new(0.0, 0.0, 400.0, 300.0);
            let dirty = b.changed_from(&a);
            let picture = |f: &Frame| crate::screen::picture(400, 300, &res, |s| f.draw(s, all));
            let (was, is) = (picture(&a), picture(&b));
            // At rest less is known of it: what has changed is in what is drawn then, perhaps with more around it.
            a.rest();
            assert!(a.len() == same.len() && same.changed_from(&a).is_empty());
            let after_rest = b.changed_from(&a);
            let mut clean = 0;
            for i in 0..400 * 300 {
                let p = Rect::new((i % 400) as f64, (i / 400) as f64, (i % 400 + 1) as f64, (i / 400 + 1) as f64);
                if !after_rest.iter().any(|d| d.overlaps(p)) {
                    assert_eq!(was[4 * i..4 * i + 4], is[4 * i..4 * i + 4], "after a rest, at {p:?}, {after_rest:?}");
                }
                if !dirty.iter().any(|d| d.overlaps(p)) {
                    clean += 1;
                    assert_eq!(was[4 * i..4 * i + 4], is[4 * i..4 * i + 4], "at {p:?}, {dirty:?}");
                }
            }
            assert!(clean as f64 >= least * 120_000.0, "only {clean} pixels stay, {dirty:?}");
        }
    }

    #[test]
    fn only_what_differs_is_dirty() {
        let a = boxes(&[(0.0, 0.0, 1), (30.0, 0.0, 2), (60.0, 0.0, 3)]);
        assert!(a.changed_from(&boxes(&[(0.0, 0.0, 1), (30.0, 0.0, 2), (60.0, 0.0, 3)])).is_empty());
        let around = |r: Rect, x: f64| r.x0 >= x - 2.0 && r.x1 <= x + 12.0;
        let d = boxes(&[(0.0, 0.0, 1), (30.0, 0.0, 9), (60.0, 0.0, 3)]).changed_from(&a);
        assert!(d.len() == 1 && around(d[0], 30.0), "{d:?}");
        // One gone, one new.
        let d = boxes(&[(0.0, 0.0, 1), (60.0, 0.0, 3)]).changed_from(&a);
        assert!(d.len() == 1 && around(d[0], 30.0), "{d:?}");
        let d = boxes(&[(0.0, 0.0, 1), (30.0, 0.0, 2), (60.0, 0.0, 3), (80.0, 80.0, 3)]).changed_from(&a);
        assert!(d.len() == 1 && around(d[0], 80.0), "{d:?}");
        // Out of the clip.
        assert!(boxes(&[(0.0, 0.0, 1), (30.0, 0.0, 2), (60.0, 0.0, 3), (300.0, 80.0, 3)]).changed_from(&a).is_empty());
    }
}

fn opaque(p: &anyrender::Paint) -> bool {
    match p {
        anyrender::Paint::Solid(c) => c.components[3] >= 1.0,
        anyrender::Paint::Gradient(g) => !g.stops.is_empty() && g.stops.iter().all(|s| s.color.components[3] >= 1.0),
        _ => false,
    }
}

/// Whether a plain box, perhaps with round corners, has `area` inside. Other shapes: no.
fn holds(shape: &impl Shape, at: Affine, area: Rect) -> bool {
    let [_, b, c, ..] = at.as_coeffs();
    if b != 0.0 || c != 0.0 || !at.transform_rect_bbox(shape.bounding_box()).contains_rect(area) {
        return false;
    }
    let bounds = shape.bounding_box();
    // Convex by its form: at most four straight sides and four corners, and nearly all of its box.
    if shape.path_elements(0.1).take(12).count() > 11 || shape.area().abs() < 0.9 * bounds.area() {
        return false;
    }
    let back = at.inverse();
    [(area.x0, area.y0), (area.x1, area.y0), (area.x0, area.y1), (area.x1, area.y1)].iter().all(|p| {
        // A corner on the very edge counts as inside.
        let q = back * kurbo::Point::from(*p);
        let q = q + (bounds.center() - q) * 1e-6;
        shape.winding(q) != 0
    })
}
