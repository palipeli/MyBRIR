//! What dims the page under a dialog: one colour over all of the window. It is a layer of its own, and the dialog has pictures of its own on
//! it. So nothing under it is drawn when it comes or goes; before, all of the window was, twice, and for a moment both pictures were there:
//! 41 MB.

use kurbo::Rect;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_io_surface::IOSurfaceRef;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::{frame::{Changes, Frame, Veil}, live::{cg, cover, pixels}, metal::{Painter, Pool}, tiles::{Picture, Tile}};

#[derive(Default)]
pub struct Veils {
    all: Vec<Shown>,
    spare: Pool,
}

struct Shown {
    veil: Veil,
    layer: Retained<CALayer>,
    /// A few pixels of its colour, stretched over the window.
    colour: CFRetained<IOSurfaceRef>,
    high: f64,
    /// The dialog.
    top: Vec<Tile>,
}

/// Pixels a side of a picture of one colour.
const FEW: u32 = 16;

impl Shown {
    fn picture(&self) -> Picture {
        Picture { surface: self.colour.clone(), kept: [4, 4, 1, 1], area: self.veil.area }
    }
}

impl Veils {
    pub fn show(&mut self, parent: &CALayer, scale: f64, frame: &Frame, changes: &Changes, painter: &mut Painter) {
        if self.all.is_empty() && frame.veils.is_empty() {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let same = self.all.iter().zip(&frame.veils).take_while(|(s, v)| s.veil.same(v)).count();
        for s in self.all.drain(same..) {
            s.top.into_iter().for_each(|t| painter.remove(t.layer));
            painter.remove(s.layer);
        }
        let mut used = 0;
        for (i, v) in frame.veils.iter().enumerate() {
            if i == self.all.len() {
                let Some(colour) = crate::tiles::surface(FEW, FEW) else { break };
                let one = v.pixel();
                pixels(&colour, |p, _| p.fill(one));
                let layer = CALayer::new();
                // It gets its size with the picture of what lies on it.
                layer.setFrame(CGRect::ZERO);
                parent.addSublayer(&layer);
                let s = Shown { veil: *v, layer, colour, high: 0.0, top: Vec::new() };
                s.picture().show_in(&s.layer);
                painter.place(&s.layer, cg(v.area, scale));
                self.all.push(s);
            }
            let s = &mut self.all[i];
            (s.veil, s.high) = (*v, frame.height(&v.over()));
            s.layer.setZPosition(s.high);
            used += cover(&mut s.top, &v.over(), parent, scale, frame, changes.at(v.over().ends, frame), painter, &self.spare);
        }
        CATransaction::commit();
        if used > 0 {
            self.spare.frame(used);
        }
    }

    /// What is shown, each with how high it lies.
    pub fn pictures(&self) -> impl Iterator<Item = (f64, Picture)> + '_ {
        self.all.iter().flat_map(|s| std::iter::once((s.high, s.picture())).chain(s.top.iter().flat_map(Tile::pictures).map(|p| (s.high + 0.005, p))))
    }

    pub fn tops_mut(&mut self) -> impl Iterator<Item = &mut Tile> {
        self.all.iter_mut().flat_map(|s| &mut s.top)
    }

    /// Nothing moves any more: the memory for it goes.
    pub fn rest(&mut self) {
        self.spare.keep(0);
    }

    /// Nobody sees the window.
    pub fn clear(&mut self, off: bool) {
        if off {
            self.surfaces().for_each(|s| crate::tiles::empty(s));
        }
        for s in self.all.drain(..) {
            s.layer.removeFromSuperlayer();
            s.top.iter().for_each(|t| t.layer.removeFromSuperlayer());
        }
        self.spare = Pool::default();
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &CFRetained<IOSurfaceRef>> {
        self.all.iter().flat_map(|s| s.top.iter().flat_map(Tile::surfaces).chain([&s.colour]))
    }

    pub fn spare(&self) -> usize {
        self.spare.bytes()
    }
}

/// Where a veil lies has to be all of the window.
pub fn covers(area: Rect, window: Rect) -> bool {
    area.inflate(0.01, 0.01).contains_rect(window)
}
