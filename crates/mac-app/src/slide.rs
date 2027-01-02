//! A list that is scrolled. As long as it moves, its content lies in layers of its own over the page's picture, and the window server moves
//! them: a frame draws the strip that comes into view, some pixels high, and not the whole list. Once it has come to rest it is drawn into
//! the page's picture again and the layers go, so that nothing of this is there while nothing moves.
//!
//! The strip is drawn into the picture that is shown already, where it lies beyond the edge of what can be seen. Only then everything
//! moves, in one step with what else is new in the frame.
//!
//! It is a good deal longer than what comes into view with one frame. Until the next one is due, a frame is nothing but the layer's new
//! place (`follow`): the page is not laid out, recorded and compared for it, which was nine tenths of what scrolling cost. Nor does the layer
//! wait for what is being drawn beyond the edge: it stood still for a frame or two each time, and then jumped.

use std::time::{Duration, Instant};

use blitz_dom::NodeId;
use kurbo::{Rect, Vec2};
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_io_surface::IOSurfaceRef;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::{frame::{Changes, Frame, Slide}, live::{cg, cover}, metal::{Painter, Pool}, tiles::{Picture, Tile}};

/// Device pixels that a picture is long, the way it is scrolled. Across it is as wide as the list.
const LONG: f64 = 256.0;

/// Device pixels that are drawn beyond the edge that a list moves to. The page has what is there ready (`REACH` and `MORE` in `page`).
const AHEAD: f64 = 640.0;

/// So many of them are left when the next ones are drawn: that takes some frames.
const SOON: f64 = 128.0;

/// What has gone out of view stays for so long, for one who goes back.
const BEHIND: f64 = 256.0;

/// After the last movement. Long enough for a mouse wheel's next click, and for a finger that is put down again.
const LINGERS: Duration = Duration::from_millis(400);

/// A frame that comes so soon after another one goes on with the same movement.
const SAME: Duration = Duration::from_millis(150);

#[derive(Default)]
pub struct Slides {
    all: Vec<Slid>,
    /// Lately scrolled, and when the last time.
    moved: Vec<Moved>,
    spare: Pool,
}

struct Moved {
    node: NodeId,
    last: Instant,
    /// Not a single jump, as when a list shows its chosen entry: for that it would be drawn three times instead of once.
    goes_on: bool,
    /// Across and along.
    ways: (bool, bool),
    /// By how much the last time.
    step: Vec2,
}

struct Slid {
    now: Slide,
    /// How far it was scrolled when this began: all places here count from there. At that moment they are those of the window.
    zero: Vec2,
    ways: (bool, bool),
    /// Lets nothing out of the list's place.
    holder: Retained<CALayer>,
    /// Is moved.
    inner: Retained<CALayer>,
    tiles: Vec<(Retained<CALayer>, CFRetained<IOSurfaceRef>, Rect)>,
    /// What is drawn and right, perhaps not finished yet by the GPU; and what surely is.
    filled: Rect,
    ready: Rect,
    /// How far it was scrolled when its layer was told last, and whether that waits for something that is being drawn.
    told: Vec2,
    waits: bool,
    /// Beyond it there is nothing: to the left, above, to the right, below.
    ends: (bool, bool, bool, bool),
    /// What the page has on top of it, and how high the list itself lies.
    top: Vec<Tile>,
    high: f64,
}

/// What is in `a` and not in `b`, in up to four parts.
fn without(a: Rect, b: Rect) -> Vec<Rect> {
    let i = a.intersect(b);
    if i.width() <= 0.0 || i.height() <= 0.0 {
        return vec![a];
    }
    let all = [Rect::new(a.x0, a.y0, a.x1, i.y0), Rect::new(a.x0, i.y1, a.x1, a.y1), Rect::new(a.x0, i.y0, i.x0, i.y1), Rect::new(i.x1, i.y0, a.x1, i.y1)];
    all.into_iter().filter(|r| r.width() > 0.0 && r.height() > 0.0).collect()
}

fn common(a: Rect, b: Rect) -> Option<Rect> {
    let i = a.intersect(b);
    (i.width() > 0.0 && i.height() > 0.0).then_some(i)
}

impl Slides {
    /// Looks at what has been scrolled between two frames. Returns what has to have layers of its own, the last one that moved first.
    pub fn look(&mut self, last: &Frame, next: &Frame) -> Vec<NodeId> {
        let now = Instant::now();
        for (s, was) in next.scrolls.iter().filter_map(|s| last.scrolls.iter().find(|l| l.node == s.node).map(|l| (s, l.by))) {
            // It may have gone on since the last frame.
            let was = self.all.iter().find(|a| a.now.node == s.node).map_or(was, |a| a.now.by);
            if was != s.by {
                self.went(s.node, s.by - was, now);
            }
        }
        self.moved.retain(|m| now - m.last < LINGERS);
        self.moved.sort_by_key(|m| std::cmp::Reverse(m.last));
        self.moved.iter().filter(|m| m.goes_on).map(|m| m.node).collect()
    }

    fn went(&mut self, node: NodeId, step: Vec2, now: Instant) {
        let ways = (step.x != 0.0, step.y != 0.0);
        match self.moved.iter_mut().find(|m| m.node == node) {
            Some(m) => {
                m.goes_on |= now - m.last < SAME;
                (m.last, m.step) = (now, step);
                m.ways = (m.ways.0 | ways.0, m.ways.1 | ways.1);
            }
            None => self.moved.push(Moved { node, last: now, goes_on: false, ways, step }),
        }
    }

    /// What is on its way, and how far beyond its edges the next frame is to have its content, in device pixels. Not for one that is moved
    /// in both directions: a map, not a list.
    pub fn further(&self) -> Vec<(NodeId, Vec2)> {
        // `MYBRIR_WHOLE=1`: every frame is a whole one, to compare with.
        if std::env::var_os("MYBRIR_WHOLE").is_some() {
            return Vec::new();
        }
        let on_its_way = self.moved.iter().filter(|m| m.goes_on && m.last.elapsed() < LINGERS && m.ways.0 != m.ways.1);
        on_its_way.map(|m| (m.node, Vec2::new(AHEAD * m.step.x.signum() * m.ways.0 as u8 as f64, AHEAD * m.step.y.signum() * m.ways.1 as u8 as f64))).collect()
    }

    /// A frame in which only these lists have moved: their layers go there, if all that comes into view is drawn already. `by`: how far each
    /// is scrolled now. True: that was all. Else a whole frame is needed, for what comes into view now, or before long.
    pub fn follow(&mut self, moved: &[NodeId], by: impl Fn(NodeId) -> Option<Vec2>, scale: f64, painter: &mut Painter) -> bool {
        let (mut steps, mut soon) = (Vec::new(), false);
        for node in moved {
            let Some((i, s)) = self.all.iter().enumerate().find(|(_, s)| s.now.node == *node) else { return false };
            let Some(to) = by(*node) else { return false };
            let (step, seen) = (to - s.now.by, s.now.hole + (to - s.zero));
            let left = [(step.x < 0.0, seen.x0 - s.filled.x0), (step.y < 0.0, seen.y0 - s.filled.y0), (step.x > 0.0, s.filled.x1 - seen.x1), (step.y > 0.0, s.filled.y1 - seen.y1)];
            let ends = [s.ends.0, s.ends.1, s.ends.2, s.ends.3];
            if !s.filled.contains_rect(seen) {
                return false;
            }
            soon |= left.iter().zip(ends).any(|((goes, left), end)| *goes && *left < SOON && !end);
            steps.push((i, to, step));
        }
        let now = Instant::now();
        for (i, to, step) in steps.into_iter().filter(|s| s.2 != Vec2::ZERO) {
            let s = &mut self.all[i];
            s.now.by = to;
            s.place(scale, painter);
            let node = s.now.node;
            self.went(node, step, now);
        }
        !soon
    }

    /// Nothing is to have layers of its own in the next frame, for all of the window moves.
    pub fn forget(&mut self) {
        self.moved.clear();
    }

    /// Nothing moves any more: release spare strip surfaces.
    pub fn rest(&mut self) {
        self.spare.keep(0);
    }

    /// Something has layers of its own.
    pub fn any(&self) -> bool {
        !self.all.is_empty()
    }

    /// Something has them and has come to rest: a frame is due that draws it into the page again.
    pub fn over(&self) -> bool {
        self.all.iter().any(|s| !self.moved.iter().any(|m| m.node == s.now.node && m.last.elapsed() < LINGERS))
    }

    pub fn show(&mut self, parent: &CALayer, scale: f64, frame: &Frame, changes: &Changes, only_scrolled: bool, painter: &mut Painter) {
        let changed = &changes.slides;
        if self.all.is_empty() && frame.slides.is_empty() {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let goes_on = |s: &Slid| frame.slides.iter().zip(changed).any(|(f, c)| f.node == s.now.node && c.is_some());
        for s in self.all.extract_if(.., |s| !goes_on(s)) {
            // With the page's picture that has all of it again.
            s.top.into_iter().for_each(|t| painter.remove(t.layer));
            painter.remove(s.holder);
        }
        let mut covered = 0;
        for (f, c) in frame.slides.iter().zip(changed) {
            let ways = self.moved.iter().find(|m| m.node == f.node).map_or((false, true), |m| m.ways);
            let i = self.all.iter().position(|s| s.now.node == f.node).unwrap_or_else(|| {
                self.all.push(Slid::new(parent, *f, ways, scale));
                self.all.len() - 1
            });
            let s = &mut self.all[i];
            s.high = frame.height(&f.over());
            s.holder.setZPosition(s.high);
            s.go(*f, ways, c.as_deref(), only_scrolled, scale, painter, &self.spare);
            covered += cover(&mut s.top, &f.over(), parent, scale, frame, changes.at(f.over().ends, frame), painter, &self.spare);
        }
        CATransaction::commit();
        if self.all.is_empty() {
            self.spare = Pool::default();
        } else {
            // One comes in at one end when another has gone at the other one.
            self.spare.keep(2 * covered + 4);
        }
    }

    /// What is shown, and where in the window, each with how high it lies.
    pub fn pictures(&self) -> Vec<(f64, Picture)> {
        let mut all = Vec::new();
        for s in &self.all {
            let (by, high) = (s.now.by - s.zero, s.high);
            for (_, surface, area) in &s.tiles {
                if let Some(r) = common(*area, s.now.hole + by) {
                    let kept = [r.x0 - area.x0, r.y0 - area.y0, r.width(), r.height()].map(|v| v as usize);
                    all.push((high, Picture { surface: surface.clone(), kept, area: r - by }));
                }
            }
            all.extend(s.top.iter().flat_map(Tile::pictures).map(|p| (high + 0.005, p)));
        }
        all
    }

    /// Nobody sees the window.
    pub fn clear(&mut self, off: bool) {
        if off {
            self.surfaces().for_each(|s| crate::tiles::empty(s));
        }
        for s in self.all.drain(..) {
            s.holder.removeFromSuperlayer();
            s.top.iter().for_each(|t| t.layer.removeFromSuperlayer());
        }
        *self = Slides::default();
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &CFRetained<IOSurfaceRef>> {
        self.all.iter().flat_map(|s| s.tiles.iter().map(|t| &t.1).chain(s.top.iter().flat_map(Tile::surfaces)))
    }

    pub fn spare(&self) -> usize {
        self.spare.bytes()
    }
}

impl Slid {
    fn new(parent: &CALayer, now: Slide, ways: (bool, bool), scale: f64) -> Slid {
        let (holder, inner) = (CALayer::new(), CALayer::new());
        holder.setMasksToBounds(true);
        holder.setFrame(cg(now.hole, scale));
        holder.addSublayer(&inner);
        parent.addSublayer(&holder);
        Slid { now, zero: now.by, ways, holder, inner, tiles: Vec::new(), filled: Rect::ZERO, ready: Rect::ZERO, told: Vec2::new(f64::NAN, f64::NAN), waits: false, ends: (false, false, false, false), top: Vec::new(), high: 1.0 }
    }

    /// To where it is scrolled now. `changed`: in the window. `only_scrolled`: nothing of the page has changed otherwise.
    #[allow(clippy::too_many_arguments)]
    fn go(&mut self, to: Slide, ways: (bool, bool), changed: Option<&[Rect]>, only_scrolled: bool, scale: f64, painter: &mut Painter, spare: &Pool) {
        self.now = to;
        if (self.ways.0 | ways.0, self.ways.1 | ways.1) != self.ways {
            // It is scrolled in the other direction, too: in pictures of another form.
            self.ways = (true, true);
            self.tiles.drain(..).for_each(|(layer, surface, _)| {
                painter.remove(layer);
                painter.give_back(surface, spare.clone());
            });
            self.filled = Rect::ZERO;
        }
        let (by, hole) = (to.by - self.zero, to.hole);
        let (seen, reach) = (hole + by, to.reach + by);
        // Where it ends the content is not there as far as it was wished for.
        let less = |has: f64| has < AHEAD;
        self.ends = (less(hole.x0 - to.reach.x0), less(hole.y0 - to.reach.y0), less(to.reach.x1 - hole.x1), less(to.reach.y1 - hole.y1));
        let behind = if self.ways.0 && self.ways.1 { Vec2::ZERO } else { Vec2::new(BEHIND * self.ways.0 as u8 as f64, BEHIND * self.ways.1 as u8 as f64) };
        let near = seen.inflate(behind.x, behind.y).union(reach);
        for (layer, surface, _) in self.tiles.extract_if(.., |t| common(t.2, near).is_none()) {
            painter.remove(layer);
            painter.give_back(surface, spare.clone());
        }
        // After a jump nothing of what is drawn is next to it any more.
        let filled = common(self.filled, near).filter(|f| common(*f, reach).is_some()).unwrap_or(Rect::ZERO);
        let fresh = without(reach, filled);
        let changed: Vec<Rect> = changed.unwrap_or(&[]).iter().filter_map(|r| {
            // What has only gone beyond the reach of a frame looks as it did.
            let r = Rect::new(r.x0.floor(), r.y0.floor(), r.x1.ceil(), r.y1.ceil()) + by;
            common(common(r, filled)?, reach)
        }).collect();
        let size = (if self.ways.0 { LONG } else { hole.width() }, if self.ways.1 { LONG } else { hole.height() });
        let along = |from: f64, to: f64, begin: f64, long: f64| (((from - begin) / long).floor() as i64)..(((to - begin) / long).ceil() as i64);
        for y in along(reach.y0, reach.y1, hole.y0, size.1) {
            for x in along(reach.x0, reach.x1, hole.x0, size.0) {
                let area = Rect::from_origin_size((hole.x0 + x as f64 * size.0, hole.y0 + y as f64 * size.1), size);
                let Some(visible) = common(area, reach) else { continue };
                let known = self.tiles.iter().position(|t| t.2 == area);
                if let Some(i) = known.filter(|_| changed.iter().any(|c| common(*c, area).is_some())) {
                    // Something in it is another one: in a picture that nobody sees yet.
                    let Some(new) = spare.take(size.0 as u32, size.1 as u32) else { continue };
                    let was = std::mem::replace(&mut self.tiles[i].1, new.clone());
                    painter.add(&new, area - by, vec![(visible - by, to.content())], &self.tiles[i].0, None, Some((was, spare.clone())));
                    continue;
                }
                let i = match known {
                    Some(i) => i,
                    None => {
                        let Some(surface) = spare.take(size.0 as u32, size.1 as u32) else { continue };
                        let layer = CALayer::new();
                        layer.setFrame(cg(area - hole.origin().to_vec2(), scale));
                        layer.setContentsScale(scale);
                        self.inner.addSublayer(&layer);
                        self.tiles.push((layer, surface, area));
                        self.tiles.len() - 1
                    }
                };
                let parts: Vec<_> = fresh.iter().filter_map(|r| common(*r, area)).map(|r| (r - by, to.content())).collect();
                if !parts.is_empty() {
                    let (layer, surface, _) = &self.tiles[i];
                    painter.add_onto(surface, area - by, parts, known.is_none().then_some(layer));
                }
            }
        }
        // Of what is replaced or goes now the old picture stays until the new one is there.
        let filled = if only_scrolled && changed.is_empty() && filled != Rect::ZERO { filled.union(reach) } else { reach };
        self.place(scale, painter);
        // What lies behind is not in this frame: if anything of the page has changed, it may not be right any more.
        self.filled = filled;
        self.ready = common(self.ready, filled).unwrap_or(Rect::ZERO);
    }

    /// To where it is scrolled now, in step with all else that is shown.
    fn place(&mut self, scale: f64, painter: &mut Painter) {
        if crate::metal::idle() {
            (self.ready, self.waits) = (self.filled, false);
        }
        if self.told == self.now.by {
            return;
        }
        self.told = self.now.by;
        let (by, hole) = (self.now.by - self.zero, self.now.hole);
        let to = CGRect { origin: CGPoint { x: -by.x / scale, y: -by.y / scale }, size: CGSize { width: hole.width() / scale, height: hole.height() / scale } };
        // What comes into view is there. Only if an earlier place still waits this one has to come after it.
        if !self.waits && self.ready.contains_rect(hole + by) {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.inner.setFrame(to);
            CATransaction::commit();
        } else {
            self.waits = true;
            painter.place(&self.inner, to);
        }
    }
}
