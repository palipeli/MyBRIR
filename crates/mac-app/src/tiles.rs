//! The page on the screen: tiles of memory shared with the GPU, which fills them. A changed tile is made anew in a
//! spare one, which then takes its place, so nobody ever sees a half-drawn one. When it is spare again: `metal::Pool`.

use kurbo::Rect;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_io_surface::*;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::{frame::Frame, metal::{Painter, Pool}, screen::{Resources, Screen}};

/// Device pixels a side.
const SIDE: u32 = 512;

struct Tile {
    layer: Retained<CALayer>,
    surface: Option<CFRetained<IOSurfaceRef>>,
    area: Rect,
}

#[derive(Default)]
pub struct Tiles {
    size: (u32, u32),
    scale: f64,
    /// See `lay_out`; and the next frame ends that.
    loose: bool,
    settled: bool,
    tiles: Vec<Tile>,
    spare: Pool,
}

pub fn surface(w: u32, h: u32) -> Option<CFRetained<IOSurfaceRef>> {
    let n = |x: i64| -> CFRetained<CFType> { CFNumber::new_i64(x).into() };
    // SAFETY: constants of the framework.
    let keys: [&CFString; 4] = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
    let values = [n(w as i64), n(h as i64), n(4), n(u32::from_be_bytes(*b"BGRA") as i64)];
    let values: Vec<&CFType> = values.iter().map(|v| &**v).collect();
    let d = CFDictionary::from_slices(&keys, &values);
    // SAFETY: the values have the types the keys ask for.
    unsafe { IOSurfaceRef::new(d.as_opaque()) }
}

impl Tiles {
    /// The tiles for this size: those that are there stay with their pictures. `loose`: the ones at the right and at the
    /// bottom are whole, too, beyond the window's edge, so that the next size needs no others.
    fn lay_out(&mut self, parent: &CALayer, size: (u32, u32), scale: f64, loose: bool) {
        if self.scale != scale {
            self.tiles.drain(..).for_each(|t| t.layer.removeFromSuperlayer());
        }
        (self.size, self.scale, self.loose) = (size, scale, loose);
        let end = |from: u32, most: u32| if loose { from + SIDE } else { (from + SIDE).min(most) };
        let wanted: Vec<Rect> = (0..size.1).step_by(SIDE as usize).flat_map(|y| (0..size.0).step_by(SIDE as usize).map(move |x| (x, y)))
            .map(|(x, y)| Rect::new(x as f64, y as f64, end(x, size.0) as f64, end(y, size.1) as f64)).collect();
        for t in self.tiles.extract_if(.., |t| !wanted.contains(&t.area)) {
            t.layer.removeFromSuperlayer();
        }
        let k = 1.0 / scale;
        for area in wanted {
            if self.tiles.iter().any(|t| t.area == area) {
                continue;
            }
            let layer = CALayer::new();
            layer.setFrame(CGRect { origin: CGPoint { x: area.x0 * k, y: area.y0 * k }, size: CGSize { width: area.width() * k, height: area.height() * k } });
            layer.setContentsScale(scale);
            parent.addSublayer(&layer);
            self.tiles.push(Tile { layer, surface: None, area });
        }
    }

    /// The window has kept its size: tiles as small as it needs them. True: a frame is needed for that.
    pub fn settle(&mut self) -> bool {
        let was = self.loose;
        self.settled |= was;
        was
    }

    /// Has `painter` fill what has changed. `size` in device pixels; outside `dirty` it is as before. True: some
    /// tiles have nothing to show until then.
    pub fn show(&mut self, parent: &CALayer, size: (u32, u32), scale: f64, frame: &Frame, dirty: &[Rect], painter: &mut Painter) -> bool {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let (mut used, mut empty) = (0, false);
        if self.size != size || self.scale != scale {
            // The first size is no change of one. What changes with the window's edge is shown together with it.
            empty = !self.tiles.is_empty();
            self.settled = false;
            self.lay_out(parent, size, scale, empty);
        } else if std::mem::take(&mut self.settled) {
            self.lay_out(parent, size, scale, false);
        }
        for i in 0..self.tiles.len() {
            let area = self.tiles[i].area;
            if self.tiles[i].surface.is_some() && !dirty.iter().any(|d| d.inflate(1.0, 1.0).overlaps(area)) {
                continue;
            }
            let Some(s) = self.spare.take(area.width() as u32, area.height() as u32) else { continue };
            // The whole tile: the GPU has no use for what was there before.
            let old = self.tiles[i].surface.replace(s.clone());
            empty |= old.is_none();
            painter.add(&s, area, frame.parts(area), &self.tiles[i].layer, None, old.map(|o| (o, self.spare.clone())));
            used += 1;
        }
        CATransaction::commit();
        // As many as the next frames of the same movement need: some are still being filled or shown.
        self.spare.keep((3 * used).max(4));
        empty
    }

    pub fn bytes(&self) -> usize {
        self.tiles.iter().filter_map(|t| t.surface.as_ref()).map(|s| s.alloc_size()).sum::<usize>() + self.spare.bytes()
    }

    /// Nobody sees the window: all pictures go.
    pub fn clear(&mut self) {
        self.tiles.drain(..).for_each(|t| t.layer.removeFromSuperlayer());
        self.spare = Pool::default();
        self.size = (0, 0);
    }

    /// Nothing moves any more: the memory for it goes.
    pub fn rest(&mut self) {
        self.spare.keep(0);
    }
}

/// Fills a surface by Core Graphics. `area`: its place in the space that `paint` draws in.
pub fn draw(to: &IOSurfaceRef, area: Rect, paint: impl Fn(&mut Screen), res: &Resources) {
    // SAFETY: the memory is only used between lock and unlock, within its size.
    unsafe {
        to.lock(IOSurfaceLockOptions(0), std::ptr::null_mut());
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGBitmapInfo::ByteOrder32Little.0;
        if let Some(cg) = CGBitmapContextCreate(to.base_address().as_ptr(), to.width(), to.height(), 8, to.bytes_per_row(), space.as_deref(), info) {
            let c = Some(&*cg);
            CGContext::translate_ctm(c, 0.0, to.height() as f64);
            CGContext::scale_ctm(c, 1.0, -1.0);
            CGContext::translate_ctm(c, -area.x0, -area.y0);
            CGContext::clear_rect(c, CGRect { origin: CGPoint { x: area.x0, y: area.y0 }, size: CGSize { width: area.width(), height: area.height() } });
            paint(&mut Screen::new(&cg, res));
        }
        to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
    }
}
