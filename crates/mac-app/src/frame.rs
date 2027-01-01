//! What a frame draws, as a list of commands, and where two frames differ: only that is drawn anew.

use anyrender::{recording::RenderCommand, PaintScene, Scene};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape};

use crate::screen::Screen;

/// A recorded frame. `bounds` has the area each command can touch, in device pixels.
#[derive(Default)]
pub struct Frame {
    scene: Scene,
    bounds: Vec<Rect>,
    /// Of what can hide something, or lets it through: its form.
    forms: Vec<Option<Form>>,
    pub lives: Vec<Live>,
    /// Draws what is hidden, too: for checks.
    pub all: bool,
    /// Instead of the commands, once nothing has moved for some seconds: enough to see which of them are others in the next frame.
    digests: Vec<Digest>,
    /// The few large ones all the same: where such a one becomes another, hardly anything of it may look different.
    large: std::collections::HashMap<usize, RenderCommand>,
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

fn kind(c: &RenderCommand) -> u8 {
    match c {
        RenderCommand::PushLayer(_) => 0,
        RenderCommand::PushClipLayer(_) => 1,
        RenderCommand::PushMaskLayer(_) => 2,
        RenderCommand::PopLayer => 3,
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
    /// The commands that lie on it.
    pub fn on_top(&self) -> Which {
        Which::After(self.at)
    }
}

/// Which commands are drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Which {
    All,
    Before(usize),
    /// In the layers that are open there.
    After(usize),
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

impl Frame {
    pub fn record(draw: impl FnOnce(&mut Scene)) -> Frame {
        let mut scene = Scene::new();
        draw(&mut scene);
        // Kept until the next one: 0.3 MB less.
        scene.commands.shrink_to_fit();
        // Nothing is seen outside the layers around it.
        let mut around: Vec<Rect> = Vec::new();
        let everywhere = Rect::new(-1e6, -1e6, 1e6, 1e6);
        let bounds = scene
            .commands
            .iter()
            .map(|c| {
                let within = around.last().copied().unwrap_or(everywhere);
                match c {
                    RenderCommand::PopLayer => around.pop().unwrap_or(Rect::ZERO),
                    RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_) => {
                        let r = area(c).intersect(within);
                        around.push(r);
                        r
                    }
                    c => area(c).intersect(within),
                }
            })
            .collect();
        let forms = scene.commands.iter().map(|c| match c {
            RenderCommand::PushClipLayer(c) => form(&c.clip, c.transform),
            RenderCommand::PushLayer(c) if c.alpha >= 0.998 && c.blend == Default::default() && c.filter.is_none() && c.backdrop_filter.is_none() => form(&c.clip, c.transform),
            RenderCommand::Fill(c) if opaque(&c.brush) => form(&c.shape, c.transform),
            _ => None,
        }).collect();
        let mut frame = Frame { scene, bounds, forms, lives: Vec::new(), all: false, digests: Vec::new(), large: Default::default() };
        frame.lives = frame.scene.commands.iter().zip(&frame.bounds).enumerate().filter_map(|(at, (c, seen))| {
            let RenderCommand::Fill(c) = c else { return None };
            let anyrender::Paint::Solid(colour) = &c.brush else { return None };
            let all = c.transform.transform_rect_bbox(c.shape.bounding_box());
            let hole = all.intersect(*seen);
            let hole = Rect::new(hole.x0.floor(), hole.y0.floor(), hole.x1.ceil(), hole.y1.ceil());
            Some(Live { slot: webish::canvas::marked(colour)?, at, all, hole })
        }).filter(|l| l.hole.width() > 0.0 && l.hole.height() > 0.0).collect();
        frame
    }

    pub fn len(&self) -> usize {
        self.bounds.len()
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
            self.forms = Vec::new();
        }
    }

    /// The commands with the areas they can touch.
    pub fn list(&self) -> impl Iterator<Item = (&RenderCommand, &Rect)> {
        self.scene.commands.iter().zip(&self.bounds)
    }

    /// The first command that is seen in `area`, and the one before which it ends.
    pub fn range(&self, area: Rect, which: Which) -> (usize, usize) {
        let until = if let Which::Before(at) = which { at } else { self.len() };
        let from = match which {
            Which::After(at) => at + 1,
            _ if self.all => 0,
            _ => self.seen_from(area, until),
        };
        (from, until)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Areas that look different after `old`, few and possibly larger than needed.
    pub fn changed_from(&self, old: &Frame) -> Vec<Rect> {
        if !old.digests.is_empty() {
            let new: Vec<Digest> = self.scene.commands.iter().map(digest).collect();
            // Of a small one that is another now all is drawn anew: what it was is not known any more. That is for one frame.
            return self.changed(old, &old.digests, &new, |d| d.0, |i, j| between(old.large.get(&i)?, &self.scene.commands[j]));
        }
        self.changed(old, &old.scene.commands, &self.scene.commands, kind, |i, j| between(&old.scene.commands[i], &self.scene.commands[j]))
    }

    fn changed<C: PartialEq>(&self, old: &Frame, a: &[C], b: &[C], kind: impl Fn(&C) -> u8, between: impl Fn(usize, usize) -> Option<Vec<Rect>>) -> Vec<Rect> {
        let mut dirty: Vec<Rect> = Vec::new();
        let mut mark = |r: Rect| {
            if r.area() <= 0.0 {
                return;
            }
            let mut r = r;
            // Areas become one if that adds little, so that hardly anything is drawn twice.
            while let Some(i) = dirty.iter().position(|d| d.overlaps(r) && d.union(r).area() <= 1.3 * (d.area() + r.area() - d.intersect(r).area())) {
                r = r.union(dirty.swap_remove(i));
            }
            dirty.push(r);
        };
        // One command in the place of another: all of both, or only what lies between them.
        let mut pair = |i: usize, j: usize| match between(i, j) {
            Some(list) => {
                let seen = old.bounds[i].union(self.bounds[j]);
                list.iter().for_each(|r| mark(r.intersect(seen)));
            }
            None => {
                mark(old.bounds[i]);
                mark(self.bounds[j]);
            }
        };
        // Alike at the beginning and at the end; what lies between is compared one by one.
        let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let rest = a.len().min(b.len()) - start;
        let end = a.iter().rev().zip(b.iter().rev()).take(rest).take_while(|(x, y)| x == y).count();
        let (a_end, b_end) = (a.len() - end, b.len() - end);
        let (mut i, mut j) = (start, start);
        let mut plain: Vec<&Rect> = Vec::new();
        while i < a_end && j < b_end {
            if a[i] == b[j] {
                (i, j) = (i + 1, j + 1);
                continue;
            }
            if a_end == b_end {
                pair(i, j);
                (i, j) = (i + 1, j + 1);
                continue;
            }
            // Something came or went: where both go on alike, if that is near; else where they go on with the same kinds.
            const LOOK: usize = 48;
            let near = |same: &dyn Fn(usize, usize) -> bool| (0..LOOK).find_map(|d| (0..=d).map(|x| (i + x, j + d - x)).find(|&(p, q)| same(p, q)));
            let same = |p: usize, q: usize| p + 1 < a_end && q + 1 < b_end && a[p] == b[q] && a[p + 1] == b[q + 1];
            let like = |p: usize, q: usize| p + 4 < a_end && q + 4 < b_end && (0..5).all(|k| kind(&a[p + k]) == kind(&b[q + k]));
            let Some((p, q)) = near(&like).or_else(|| near(&same)) else { break };
            plain.extend(old.bounds[i..p].iter().chain(&self.bounds[j..q]));
            if a[p] != b[q] {
                pair(p, q);
            }
            (i, j) = (p + 1, q + 1);
        }
        plain.extend(old.bounds[i..a_end].iter().chain(&self.bounds[j..b_end]));
        plain.into_iter().for_each(|r| mark(*r));
        dirty
    }

    /// Draws what can be seen within `area`.
    pub fn draw(&self, screen: &mut Screen, area: Rect) {
        self.draw_timed(screen, area, Which::All, None);
    }

    /// `area` in parts, each with what the page's own picture shows there.
    pub fn parts(&self, area: Rect) -> Vec<(Rect, Which)> {
        let mut out = vec![(area, Which::All)];
        for l in &self.lives {
            out = out.into_iter().flat_map(|(r, which)| {
                let i = r.intersect(l.hole);
                if which != Which::All || i.width() <= 0.0 || i.height() <= 0.0 {
                    return vec![(r, which)];
                }
                let around = [Rect::new(r.x0, r.y0, r.x1, i.y0), Rect::new(r.x0, i.y1, r.x1, r.y1), Rect::new(r.x0, i.y0, i.x0, i.y1), Rect::new(i.x1, i.y0, r.x1, i.y1)];
                let mut all: Vec<_> = around.into_iter().filter(|r| r.width() > 0.0 && r.height() > 0.0).map(|r| (r, Which::All)).collect();
                all.push((i, Which::Before(l.at)));
                all
            }).collect();
        }
        out
    }

    /// Where something lies on top of a live canvas, on whole pixels; the areas do not overlap.
    pub fn on_top(&self, l: &Live) -> Vec<Rect> {
        let mut out: Vec<Rect> = Vec::new();
        for (c, r) in self.scene.commands.iter().zip(&self.bounds).skip(l.at + 1) {
            let nothing = match c {
                RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_) | RenderCommand::PopLayer => true,
                RenderCommand::Fill(c) => matches!(&c.brush, anyrender::Paint::Solid(c) if c.components[3] <= 0.0),
                RenderCommand::Stroke(c) => matches!(&c.brush, anyrender::Paint::Solid(c) if c.components[3] <= 0.0),
                RenderCommand::BoxShadow(c) => c.color.components[3] <= 0.0,
                _ => false,
            };
            let r = r.intersect(l.hole);
            if nothing || r.width() <= 0.0 || r.height() <= 0.0 {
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

    /// What lies on top of a live canvas within `area`.
    pub fn draw_on_top(&self, screen: &mut Screen, l: &Live, area: Rect) {
        self.draw_timed(screen, area, Which::After(l.at), None);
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
        for (i, (c, r)) in self.scene.commands.iter().zip(&self.bounds).enumerate().take(until) {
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
    use peniko::{Color, Fill};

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
        let tops = f.on_top(&l);
        assert_eq!(tops.len(), 2);
        let parted = crate::screen::picture(100, 100, &res, |s| {
            for (r, which) in f.parts(all) {
                s.within(r, |s| f.draw_timed(s, r, which, None));
            }
            for r in tops {
                s.within(r, |s| f.draw_on_top(s, &l, r));
            }
        });
        let far = whole.iter().zip(&parted).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(far <= Some(1), "{far:?}");
    }

    /// Boxes, clips, borders and shadows that change their size: outside of what is said to have changed, nothing has.
    #[test]
    fn what_did_not_change_is_not_dirty() {
        use peniko::BlendMode;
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
