//! A list that is scrolled. As long as it moves, its content lies in layers of its own over the page's picture, and the window server moves
//! them: a frame draws the strip that comes into view, some pixels high, and not the whole list. Once it has come to rest it is drawn into
//! the page's picture again and the layers go, so that nothing of this is there while nothing moves.
//!
//! The strip is drawn into the picture that is shown already, where it lies beyond the edge of what can be seen. Only then everything
//! moves, in one step with what else is new in the frame.

use std::time::{Duration, Instant};

use blitz_dom::NodeId;
use kurbo::{Rect, Vec2};
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_io_surface::IOSurfaceRef;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::{frame::{Frame, Slide}, live::{cg, cover}, metal::{Painter, Pool}, tiles::{Picture, Tile}};

/// Device pixels that a picture is long, the way it is scrolled. Across it is as wide as the list.
const LONG: f64 = 256.0;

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
    /// What is drawn and right.
    filled: Rect,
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
        for (s, l) in next.scrolls.iter().filter_map(|s| last.scrolls.iter().find(|l| l.node == s.node && l.by != s.by).map(|l| (s, l))) {
            let ways = (s.by.x != l.by.x, s.by.y != l.by.y);
            match self.moved.iter_mut().find(|m| m.node == s.node) {
                Some(m) => {
                    m.goes_on |= now - m.last < SAME;
                    m.last = now;
                    m.ways = (m.ways.0 | ways.0, m.ways.1 | ways.1);
                }
                None => self.moved.push(Moved { node: s.node, last: now, goes_on: false, ways }),
            }
        }
        self.moved.retain(|m| now - m.last < LINGERS);
        self.moved.sort_by_key(|m| std::cmp::Reverse(m.last));
        self.moved.iter().filter(|m| m.goes_on).map(|m| m.node).collect()
    }

    /// Nothing is to have layers of its own in the next frame, for all of the window moves.
    pub fn forget(&mut self) {
        self.moved.clear();
    }

    /// Something has layers of its own.
    pub fn any(&self) -> bool {
        !self.all.is_empty()
    }

    /// Something has them and has come to rest: a frame is due that draws it into the page again.
    pub fn over(&self) -> bool {
        self.all.iter().any(|s| !self.moved.iter().any(|m| m.node == s.now.node && m.last.elapsed() < LINGERS))
    }

    /// `changed`: for each of the frame's slides what looks different in it, apart from having moved. `page`: the same of the page.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, parent: &CALayer, scale: f64, frame: &Frame, changed: &[Option<Vec<Rect>>], page: &[Rect], painter: &mut Painter) {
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
            s.go(*f, ways, c.as_deref(), scale, painter, &self.spare);
            covered += cover(&mut s.top, &f.over(), parent, scale, frame, page, painter, &self.spare);
        }
        CATransaction::commit();
        if self.all.is_empty() {
            self.spare = Pool::default();
        } else {
            // One comes in at one end when another has gone at the other one.
            self.spare.keep(2 * covered + 3);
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
        Slid { now, zero: now.by, ways, holder, inner, tiles: Vec::new(), filled: Rect::ZERO, top: Vec::new(), high: 1.0 }
    }

    /// To where it is scrolled now. `changed`: in the window.
    fn go(&mut self, to: Slide, ways: (bool, bool), changed: Option<&[Rect]>, scale: f64, painter: &mut Painter, spare: &Pool) {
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
        let seen = hole + by;
        for (layer, surface, _) in self.tiles.extract_if(.., |t| common(t.2, seen).is_none()) {
            painter.remove(layer);
            painter.give_back(surface, spare.clone());
        }
        let fresh = without(seen, self.filled);
        let old = common(seen, self.filled);
        let changed: Vec<Rect> = changed.unwrap_or(&[]).iter().filter_map(|r| {
            let r = Rect::new(r.x0.floor(), r.y0.floor(), r.x1.ceil(), r.y1.ceil()) + by;
            common(r, old?)
        }).collect();
        let size = (if self.ways.0 { LONG } else { hole.width() }, if self.ways.1 { LONG } else { hole.height() });
        let along = |from: f64, to: f64, begin: f64, long: f64| (((from - begin) / long).floor() as i64)..(((to - begin) / long).ceil() as i64);
        for y in along(seen.y0, seen.y1, hole.y0, size.1) {
            for x in along(seen.x0, seen.x1, hole.x0, size.0) {
                let area = Rect::from_origin_size((hole.x0 + x as f64 * size.0, hole.y0 + y as f64 * size.1), size);
                let Some(visible) = common(area, seen) else { continue };
                let known = self.tiles.iter().position(|t| t.2 == area);
                if let Some(i) = known.filter(|_| changed.iter().any(|c| common(*c, area).is_some())) {
                    // Something that can be seen is another one: in a picture that nobody sees yet.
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
        painter.place(&self.inner, CGRect { origin: CGPoint { x: -by.x / scale, y: -by.y / scale }, size: CGSize { width: hole.width() / scale, height: hole.height() / scale } });
        self.filled = seen;
    }
}
