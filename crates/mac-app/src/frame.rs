//! What a frame draws, as a list of commands, and where two frames differ: only that is drawn anew.

use anyrender::{recording::RenderCommand, PaintScene, Scene};
use kurbo::{Affine, Rect, Shape};

use crate::screen::Screen;

/// A recorded frame. `bounds` has the area each command can touch, in device pixels.
#[derive(Default)]
pub struct Frame {
    scene: Scene,
    bounds: Vec<Rect>,
    pub lives: Vec<Live>,
    /// Draws what is hidden, too: for checks.
    pub all: bool,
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

impl Frame {
    pub fn record(draw: impl FnOnce(&mut Scene)) -> Frame {
        let mut scene = Scene::new();
        draw(&mut scene);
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
        let mut frame = Frame { scene, bounds, lives: Vec::new(), all: false };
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
        self.scene.commands.len()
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
        let (a, b) = (&old.scene.commands, &self.scene.commands);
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
        // Alike at the beginning and at the end; what lies between is compared one by one.
        let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let rest = a.len().min(b.len()) - start;
        let end = a.iter().rev().zip(b.iter().rev()).take(rest).take_while(|(x, y)| x == y).count();
        let (a_end, b_end) = (a.len() - end, b.len() - end);
        let (mut i, mut j) = (start, start);
        let together = a_end == b_end;
        while i < a_end || j < b_end {
            if i < a_end && j < b_end && a[i] == b[j] {
                (i, j) = (i + 1, j + 1);
                continue;
            }
            let (p, q) = if together {
                (i + 1, j + 1)
            } else {
                // Something came or went: where both go on alike, if that is near.
                const LOOK: usize = 48;
                let same = |p: usize, q: usize| p + 1 < a_end && q + 1 < b_end && a[p] == b[q] && a[p + 1] == b[q + 1];
                (1..LOOK).find_map(|d| (0..=d).map(|x| (i + x, j + d - x)).find(|&(p, q)| same(p, q))).unwrap_or((a_end, b_end))
            };
            old.bounds[i..p.min(a_end)].iter().for_each(|r| mark(*r));
            self.bounds[j..q.min(b_end)].iter().for_each(|r| mark(*r));
            (i, j) = (p, q);
        }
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
                RenderCommand::PushClipLayer(c) => holds(&c.clip, c.transform, area),
                RenderCommand::PushLayer(c) => c.alpha >= 0.998 && c.blend == Default::default() && c.filter.is_none() && c.backdrop_filter.is_none() && holds(&c.clip, c.transform, area),
                RenderCommand::PushMaskLayer(_) => false,
                RenderCommand::PopLayer => {
                    barred -= (open.pop() == Some(false)) as usize;
                    continue;
                }
                RenderCommand::Fill(c) => {
                    let covers = r.contains_rect(area) && barred == 0;
                    if covers && opaque(&c.brush) && holds(&c.shape, c.transform, area) {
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
