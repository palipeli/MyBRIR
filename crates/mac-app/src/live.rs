//! What moves all the time (spectrum, level meters, the blinking dot), in layers of its own over the
//! page's picture: a new spectrum draws nothing of the graph below it. The spectrum goes to the window
//! server as shapes, without a picture in our memory. What the page has on top of such a canvas gets
//! small pictures over it, so that all looks as if drawn in one.

use std::time::Instant;

use anyrender::{recording::{RenderCommand, Scene}, Paint, PaintScene};
use kurbo::{Affine, BezPath, PathEl, Rect};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{ns_string, NSArray, NSNumber};
use objc2_io_surface::IOSurfaceRef;
use objc2_quartz_core::*;
use peniko::{color::Srgb, Color, GradientKind};

use crate::{frame::{Frame, Live, Which}, screen::Resources, metal::{Painter, Pool}, tiles::{Picture, Tile, SIDE}};

/// A command as a layer.
enum Piece {
    /// Filled or stroked in one colour.
    Plain(Shape),
    /// A gradient, seen through a shape.
    Graded(Retained<CAGradientLayer>, Shape),
}

/// A layer with a path, and what moves it: one animation for all its ways, for making one took longer than the path.
struct Shape {
    layer: Retained<CAShapeLayer>,
    way: Option<Retained<CABasicAnimation>>,
    /// It is on a way, or was.
    moved: bool,
}

struct Shown {
    live: Live,
    /// Lets nothing out of the hole.
    holder: Retained<CALayer>,
    pieces: Vec<Piece>,
    /// What the pieces show, and where.
    placed: (Vec<RenderCommand>, Affine),
    /// Two pictures in turn, for what is no shape: text. And what it shows.
    picture: Option<Retained<CALayer>>,
    drawn: Vec<RenderCommand>,
    shown: Option<CFRetained<IOSurfaceRef>>,
    spare: Pool,
    /// Instead of the one, for a canvas that is a picture altogether (`webish::canvas::as_picture`): only where something is drawn.
    cells: Vec<Tile>,
    /// What the page has on top of it.
    top: Vec<Tile>,
}

/// Device pixels a side.
const CELL: f64 = 128.0;


#[derive(Default)]
pub struct Lives {
    all: Vec<Shown>,
    /// Device pixels to a point.
    scale: f64,
    /// For what lies on top, while something moves there.
    spare: Pool,
    /// The last two drawings on the canvases by themselves.
    shown: [Option<Instant>; 2],
}

/// In pieces of a tile's size at most: each is drawn only if it changed, and takes less memory at rest (`Tile::compact`).
fn cut(r: Rect) -> impl Iterator<Item = Rect> {
    let places = |from: f64, to: f64| (0..).map(move |i| from + (i * SIDE) as f64).take_while(move |&a| a < to).map(move |a| (a, (a + SIDE as f64).min(to)));
    places(r.y0, r.y1).flat_map(move |(y0, y1)| places(r.x0, r.x1).map(move |(x0, x1)| Rect::new(x0, y0, x1, y1)))
}

fn cg(r: Rect, scale: f64) -> CGRect {
    CGRect { origin: CGPoint { x: r.x0 / scale, y: r.y0 / scale }, size: CGSize { width: r.width() / scale, height: r.height() / scale } }
}

fn colour(c: Color) -> CFRetained<CGColor> {
    let [r, g, b, a] = c.components;
    CGColor::new_srgb(r as f64, g as f64, b as f64, a as f64)
}

fn path(p: &BezPath, at: Affine) -> CFRetained<CGMutablePath> {
    let out = CGMutablePath::new();
    let (o, t) = (Some(&*out), std::ptr::null());
    for e in p.elements() {
        // SAFETY: no transform is given.
        unsafe {
            match at * *e {
                PathEl::MoveTo(p) => CGMutablePath::move_to_point(o, t, p.x, p.y),
                PathEl::LineTo(p) => CGMutablePath::add_line_to_point(o, t, p.x, p.y),
                PathEl::QuadTo(a, p) => CGMutablePath::add_quad_curve_to_point(o, t, a.x, a.y, p.x, p.y),
                PathEl::CurveTo(a, b, p) => CGMutablePath::add_curve_to_point(o, t, a.x, a.y, b.x, b.y, p.x, p.y),
                PathEl::ClosePath => CGMutablePath::close_subpath(o),
            }
        }
    }
    out
}

impl Shape {
    /// Another path, which the layer takes on in `glide` seconds: points between the two, drawn by the window server.
    fn go(&mut self, to: &CGPath, glide: f64) {
        let from = self.layer.path().filter(|_| glide > 0.0);
        self.layer.setPath(Some(to));
        if let Some(from) = from {
            let way = self.way.get_or_insert_with(|| CABasicAnimation::animationWithKeyPath(Some(ns_string!("path"))));
            // SAFETY: a layer's path is animated from a path; Core Foundation's objects are objects of Objective-C, too.
            unsafe { way.setFromValue(Some(&*(&raw const *from).cast::<AnyObject>())) };
            if way.duration() != glide {
                way.setDuration(glide);
            }
            // The layer takes a copy.
            self.layer.addAnimation_forKey(way, Some(ns_string!("path")));
            // SAFETY: as above. The path is not held any longer than the layer needs it.
            unsafe { way.setFromValue(None) };
            self.moved = true;
        } else if std::mem::take(&mut self.moved) {
            self.layer.removeAnimationForKey(ns_string!("path"));
        }
    }
}

/// Whether layers can show it: fills and undashed lines in one colour, and fills with an upright or
/// level gradient.
fn is_shape(c: &RenderCommand) -> bool {
    match c {
        RenderCommand::Fill(c) => match &c.brush {
            Paint::Solid(_) => true,
            Paint::Gradient(g) => matches!(g.kind, GradientKind::Linear(_)) && c.brush_transform.is_none(),
            _ => false,
        },
        RenderCommand::Stroke(c) => matches!(c.brush, Paint::Solid(_)) && c.style.dash_pattern.is_empty(),
        _ => false,
    }
}

impl Shown {
    fn new(parent: &CALayer, live: Live) -> Shown {
        let holder = CALayer::new();
        holder.setMasksToBounds(true);
        holder.setZPosition(1.0);
        parent.addSublayer(&holder);
        Shown { live, holder, pieces: Vec::new(), placed: Default::default(), picture: None, drawn: Vec::new(), shown: None, spare: Pool::default(), cells: Vec::new(), top: Vec::new() }
    }

    fn remove(self) {
        self.holder.removeFromSuperlayer();
        self.top.iter().for_each(|t| t.layer.removeFromSuperlayer());
    }

    fn clear(&mut self) {
        self.placed.0.clear();
        for p in self.pieces.drain(..) {
            match p {
                Piece::Plain(l) => l.layer.removeFromSuperlayer(),
                Piece::Graded(l, _) => l.removeFromSuperlayer(),
            }
        }
    }

    /// `at`: from the canvas's pixels to points of the holder.
    fn shapes(&mut self, list: &[RenderCommand], at: Affine, scale: f64) {
        let fits = |p: &Piece, c: &RenderCommand| matches!(p, Piece::Graded(..)) == matches!(c, RenderCommand::Fill(c) if matches!(c.brush, Paint::Gradient(_)));
        if self.pieces.len() != list.len() || !self.pieces.iter().zip(list).all(|(p, c)| fits(p, c)) {
            self.clear();
            for c in list {
                let layer = CAShapeLayer::new();
                layer.setContentsScale(scale);
                self.pieces.push(if matches!(c, RenderCommand::Fill(c) if matches!(c.brush, Paint::Gradient(_))) {
                    let g = CAGradientLayer::new();
                    // SAFETY: the mask belongs to no other layer.
                    unsafe { g.setMask(Some(&layer)) };
                    self.holder.addSublayer(&g);
                    Piece::Graded(g, Shape { layer, way: None, moved: false })
                } else {
                    self.holder.addSublayer(&layer);
                    Piece::Plain(Shape { layer, way: None, moved: false })
                });
            }
        }
        // From where they are, if it is the same canvas in the same place.
        let glide = if self.placed.1 == at { webish::canvas::glide() } else { 0.0 };
        let all = self.holder.bounds();
        for (i, (p, c)) in self.pieces.iter_mut().zip(list).enumerate() {
            let was = self.placed.0.get(i).filter(|_| self.placed.1 == at);
            if was == Some(c) {
                continue;
            }
            let glide = if was.is_some() { glide } else { 0.0 };
            match (p, c) {
                (Piece::Plain(l), RenderCommand::Fill(c)) => {
                    let Paint::Solid(brush) = &c.brush else { continue };
                    l.go(&path(&c.shape, at * c.transform), glide);
                    // Only the shape is another one, as nearly always.
                    if !matches!(was, Some(RenderCommand::Fill(w)) if w.brush == c.brush) {
                        l.layer.setFillColor(Some(&colour(*brush)));
                        l.layer.setStrokeColor(None);
                    }
                }
                (Piece::Plain(l), RenderCommand::Stroke(c)) => {
                    let Paint::Solid(brush) = &c.brush else { continue };
                    let t = at * c.transform;
                    l.go(&path(&c.shape, t), glide);
                    if matches!(was, Some(RenderCommand::Stroke(w)) if w.brush == c.brush && w.transform == c.transform && w.style.width == c.style.width && w.style.start_cap == c.style.start_cap) {
                        continue;
                    }
                    let l = &l.layer;
                    l.setFillColor(None);
                    l.setStrokeColor(Some(&colour(*brush)));
                    l.setLineWidth(c.style.width * t.determinant().abs().sqrt());
                    // SAFETY: constants of the framework.
                    l.setLineCap(unsafe { if c.style.start_cap == kurbo::Cap::Round { kCALineCapRound } else { kCALineCapButt } });
                }
                (Piece::Graded(l, mask), RenderCommand::Fill(c)) => {
                    let Paint::Gradient(g) = &c.brush else { continue };
                    let GradientKind::Linear(line) = g.kind else { continue };
                    let t = at * c.transform;
                    mask.go(&path(&c.shape, t), glide);
                    if l.frame() == all && matches!(was, Some(RenderCommand::Fill(w)) if w.brush == c.brush && w.transform == c.transform) {
                        continue;
                    }
                    l.setFrame(all);
                    mask.layer.setFrame(all);
                    // As shares of the layer.
                    let place = |p: kurbo::Point| {
                        let p = t * p;
                        CGPoint { x: p.x / all.size.width.max(1e-9), y: p.y / all.size.height.max(1e-9) }
                    };
                    l.setStartPoint(place(line.start));
                    l.setEndPoint(place(line.end));
                    let colours: Vec<CFRetained<CGColor>> = g.stops.iter().map(|s| colour(s.color.to_alpha_color::<Srgb>())).collect();
                    // SAFETY: Core Foundation's objects are objects of Objective-C, too.
                    let colours: Vec<&AnyObject> = colours.iter().map(|c| unsafe { &*(CFRetained::as_ptr(c).as_ptr() as *const AnyObject) }).collect();
                    let places: Vec<_> = g.stops.iter().map(|s| NSNumber::new_f32(s.offset)).collect();
                    // SAFETY: colours and numbers, as the layer asks for.
                    unsafe { l.setColors(Some(&NSArray::from_slice(&colours))) };
                    l.setLocations(Some(&NSArray::from_retained_slice(&places)));
                }
                _ => {}
            }
        }
        self.placed = (list.to_vec(), at);
    }

    /// Shows the canvas as it is now.
    fn show(&mut self, scale: f64, res: &Resources, painter: &mut Painter) {
        let Some((scene, (w, h), picture)) = webish::canvas::live(self.live.slot) else { return };
        let (all, hole) = (self.live.all, self.live.hole);
        // To device pixels of the hole.
        let fit = Affine::translate((all.x0 - hole.x0, all.y0 - hole.y0)) * Affine::scale_non_uniform(all.width() / w.max(1.0), all.height() / h.max(1.0));
        // Shapes at the beginning are layers, the rest is a picture on top of them.
        let shapes = if picture { 0 } else { scene.commands.iter().take_while(|c| is_shape(c)).count() };
        self.shapes(&scene.commands[..shapes], Affine::scale(1.0 / scale) * fit, scale);
        if shapes == scene.commands.len() {
            if let Some(p) = self.picture.take() {
                p.removeFromSuperlayer();
                self.shown = None;
                self.spare = Pool::default();
                self.drawn.clear();
            }
            if !self.cells.is_empty() {
                self.cells.drain(..).for_each(|t| painter.remove(t.layer));
                painter.flush(&Frame::default(), res, None);
                self.spare = Pool::default();
                self.drawn.clear();
            }
            return;
        }
        let mut placed = Scene::new();
        placed.append_scene(Scene { commands: scene.commands[shapes..].to_vec(), ..scene }, fit);
        if (self.picture.is_some() || !self.cells.is_empty()) && self.drawn == placed.commands {
            return;
        }
        self.drawn = placed.commands.clone();
        if picture {
            return self.show_cells(Frame::record(|s| *s = placed), scale, res, painter);
        }
        let layer = self.picture.get_or_insert_with(|| {
            let l = CALayer::new();
            l.setZPosition(1.0);
            self.holder.addSublayer(&l);
            l
        });
        let (frame, all) = (Frame::record(|s| *s = placed), Rect::new(0.0, 0.0, hole.width(), hole.height()));
        // Only as large as what is drawn, in steps: numbers of another width need no other picture.
        let drawn = frame.list().map(|(_, r)| *r).filter(|r| r.area() > 0.0).reduce(|a, b| a.union(b)).unwrap_or_default();
        const STEP: f64 = 16.0;
        let area = Rect::new((drawn.x0 / STEP).floor() * STEP, (drawn.y0 / STEP).floor() * STEP, (drawn.x1 / STEP).ceil() * STEP, (drawn.y1 / STEP).ceil() * STEP).intersect(all);
        if area.area() <= 0.0 {
            // Nothing is seen of it.
            if let Some(p) = self.picture.take() {
                p.removeFromSuperlayer();
            }
            self.shown = None;
            return;
        }
        let size = (area.width() as u32, area.height() as u32);
        let Some(to) = self.spare.take(size.0, size.1) else { return };
        let old = self.shown.replace(to.clone()).map(|o| (o, self.spare.clone()));
        painter.add(&to, area, vec![(area, Which::All)], layer, Some(cg(area, scale)), old);
        painter.flush(&frame, res, None);
        self.spare.keep(2);
    }
}

impl Shown {
    /// A few things that wander about in a large area: the objects on Spatial's stage take 3 MB of its 9 so, and as much for the next frame.
    fn show_cells(&mut self, frame: Frame, scale: f64, res: &Resources, painter: &mut Painter) {
        let (wide, high) = ((self.live.hole.width() / CELL).ceil() as usize, (self.live.hole.height() / CELL).ceil() as usize);
        let mut wanted = vec![false; wide * high];
        for (_, r) in frame.list().filter(|(_, r)| r.area() > 0.0) {
            let along = |from: f64, to: f64, most: usize| (from / CELL).floor().max(0.0) as usize..((to / CELL).ceil().max(0.0) as usize).min(most);
            for y in along(r.y0, r.y1, high) {
                along(r.x0, r.x1, wide).for_each(|x| wanted[y * wide + x] = true);
            }
        }
        let place = |t: &Tile| (t.area.y0 / CELL) as usize * wide + (t.area.x0 / CELL) as usize;
        for gone in self.cells.extract_if(.., |t| t.area.x1 > wide as f64 * CELL || !wanted.get(place(t)).is_some_and(|w| *w)) {
            painter.remove(gone.layer);
        }
        let mut used = 0;
        for i in (0..wanted.len()).filter(|&i| wanted[i]) {
            let Some(to) = self.spare.take(CELL as u32, CELL as u32) else { continue };
            let area = Rect::from_origin_size(((i % wide) as f64 * CELL, (i / wide) as f64 * CELL), (CELL, CELL));
            let known = self.cells.iter().position(|t| t.area == area).unwrap_or_else(|| {
                let layer = CALayer::new();
                layer.setZPosition(1.0);
                self.holder.addSublayer(&layer);
                self.cells.push(Tile::new(layer, area));
                self.cells.len() - 1
            });
            let t = &mut self.cells[known];
            let old = t.renew(to.clone(), painter).map(|o| (o, self.spare.clone()));
            painter.add(&to, area, vec![(area, Which::All)], &t.layer, Some(cg(area, scale)), old);
            used += 1;
        }
        // Some hundred discs. For them the GPU would stay awake, with 18 MB and threads of its own.
        painter.flush_by_hand(&frame, res);
        self.spare.frame(used);
    }
}

impl Lives {
    /// After a new picture of the page: the canvases move with it.
    pub fn canvases(&mut self, parent: &CALayer, scale: f64, frame: &Frame, res: &Resources, painter: &mut Painter) {
        if frame.lives.is_empty() && self.all.is_empty() {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let same_scale = self.scale == scale;
        self.scale = scale;
        for gone in self.all.extract_if(.., |s| !same_scale || !frame.lives.iter().any(|l| l.slot == s.live.slot)) {
            gone.remove();
        }
        let mut places = Vec::new();
        for l in &frame.lives {
            let i = self.all.iter().position(|s| s.live.slot == l.slot);
            let new = i.is_none();
            let i = i.unwrap_or_else(|| {
                self.all.push(Shown::new(parent, *l));
                self.all.len() - 1
            });
            let s = &mut self.all[i];
            let was = std::mem::replace(&mut s.live, *l);
            // Only elsewhere, as when it is scrolled: it goes there together with the page around it.
            let same = was.hole.size() == l.hole.size() && was.all.size() == l.all.size() && ((was.all.origin() - was.hole.origin()) - (l.all.origin() - l.hole.origin())).hypot() < 1e-3;
            if new || !same {
                s.holder.setFrame(cg(l.hole, scale));
                s.show(scale, res, painter);
            } else if was.hole != l.hole {
                places.push((s.holder.clone(), cg(l.hole, scale)));
            }
        }
        places.iter().for_each(|(l, to)| painter.place(l, *to));
        CATransaction::commit();
    }

    /// Has `painter` fill what the page has on top of the canvases, where that has changed.
    pub fn on_top(&mut self, parent: &CALayer, scale: f64, frame: &Frame, dirty: &[Rect], painter: &mut Painter) {
        let mut used = 0;
        for (s, l) in self.all.iter_mut().filter_map(|s| frame.lives.iter().find(|l| l.slot == s.live.slot).map(|l| (s, l))) {
            let wanted: Vec<Rect> = frame.on_top(l).into_iter().flat_map(cut).collect();
            for gone in s.top.extract_if(.., |t| !wanted.contains(&t.area)) {
                // With what comes in its place, not before.
                painter.remove(gone.layer);
            }
            for area in wanted {
                let known = s.top.iter().position(|t| t.area == area);
                if known.is_some() && !dirty.iter().any(|d| d.overlaps(area)) {
                    continue;
                }
                let Some(to) = self.spare.take(area.width() as u32, area.height() as u32) else { continue };
                let i = known.unwrap_or_else(|| {
                    let layer = CALayer::new();
                    layer.setZPosition(2.0);
                    parent.addSublayer(&layer);
                    s.top.push(Tile::new(layer, area));
                    s.top.len() - 1
                });
                let t = &mut s.top[i];
                let base = known.filter(|_| painter.leaves_out_gpu(dirty)).and_then(|_| t.whole());
                let old = t.renew(to.clone(), painter);
                painter.add(&to, area, vec![(area, l.on_top())], &t.layer, Some(cg(area, scale)), old.map(|o| (o, self.spare.clone())));
                if let Some(base) = base {
                    painter.patch(base, dirty);
                }
                used += 1;
            }
        }
        if used > 0 {
            self.spare.frame(used);
        }
    }

    /// The pictures of what lies on top, for `Tiles::compact`.
    pub fn tops_mut(&mut self) -> impl Iterator<Item = &mut Tile> {
        self.all.iter_mut().flat_map(|s| &mut s.top)
    }

    /// Nothing moves any more: the memory for it goes.
    pub fn rest(&mut self) {
        self.spare.keep(0);
    }

    /// The pictures of what lies on top, with their places.
    pub fn tops(&self) -> Vec<Picture> {
        self.all.iter().flat_map(|s| s.top.iter().flat_map(Tile::pictures)).collect()
    }

    /// Where something moves.
    pub fn holes(&self) -> Vec<Rect> {
        self.all.iter().map(|s| s.live.hole).collect()
    }

    /// Nobody sees the window: all goes, and comes with the next frame.
    pub fn clear(&mut self, off: bool) {
        if off {
            self.surfaces().for_each(|s| crate::tiles::empty(s));
        }
        self.all.drain(..).for_each(Shown::remove);
        self.spare = Pool::default();
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &CFRetained<IOSurfaceRef>> {
        self.all.iter().flat_map(|s| s.top.iter().chain(&s.cells).flat_map(Tile::surfaces).chain(&s.shown))
    }

    /// What takes the memory, for checks.
    pub fn details(&self) -> String {
        let mb = |b: usize| b as f64 / 1048576.0;
        let each = self.all.iter().map(|s| format!("canvas {} {:.0}x{:.0}: {} cells, picture {}, spare {:.1}, on top {:?} {:.1}", s.live.slot, s.live.hole.width(), s.live.hole.height(), s.cells.len(), s.shown.as_ref().map_or("-".into(), |p| format!("{}x{}", p.width(), p.height())), mb(s.spare.bytes()), s.top.iter().map(|t| (t.area.width(), t.area.height())).collect::<Vec<_>>(), mb(crate::tiles::bytes(s.top.iter().flat_map(Tile::surfaces)))));
        format!("{}; spare for on top {:.1}", each.collect::<Vec<_>>().join("; "), mb(self.spare.bytes()))
    }

    /// Of what is only held for the next pictures.
    pub fn spare(&self) -> usize {
        self.all.iter().map(|s| s.spare.bytes()).sum::<usize>() + self.spare.bytes()
    }

    /// Whether the window server has something to move many times a second.
    pub fn moving(&self) -> bool {
        matches!(self.shown, [Some(a), Some(b)] if b.elapsed().as_millis() < 1000 && (b - a).as_millis() < 250)
    }

    /// The canvases were drawn on, and nothing else has changed.
    pub fn show(&mut self, res: &Resources, painter: &mut Painter) {
        self.shown = [self.shown[1], Some(Instant::now())];
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let scale = self.scale;
        self.all.iter_mut().for_each(|s| s.show(scale, res, painter));
        CATransaction::commit();
    }
}
