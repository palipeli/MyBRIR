//! The page on the screen: tiles of memory shared with the GPU, which fills them. A changed tile is made anew in a
//! spare one, which then takes its place, so nobody ever sees a half-drawn one.

use kurbo::Rect;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_io_surface::*;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::{frame::Frame, metal::Painter, screen::{Resources, Screen}};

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
    tiles: Vec<Tile>,
    /// Handed back by tiles; the window server may still show them for a moment.
    spare: Vec<CFRetained<IOSurfaceRef>>,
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
    fn lay_out(&mut self, parent: &CALayer, size: (u32, u32), scale: f64) {
        for t in self.tiles.drain(..) {
            t.layer.removeFromSuperlayer();
        }
        self.spare.clear();
        self.size = size;
        for y in (0..size.1).step_by(SIDE as usize) {
            for x in (0..size.0).step_by(SIDE as usize) {
                let area = Rect::new(x as f64, y as f64, (x + SIDE).min(size.0) as f64, (y + SIDE).min(size.1) as f64);
                let layer = CALayer::new();
                let k = 1.0 / scale;
                layer.setFrame(CGRect { origin: CGPoint { x: area.x0 * k, y: area.y0 * k }, size: CGSize { width: area.width() * k, height: area.height() * k } });
                layer.setContentsScale(scale);
                parent.addSublayer(&layer);
                self.tiles.push(Tile { layer, surface: None, area });
            }
        }
    }

    fn spare(&mut self, w: u32, h: u32) -> Option<CFRetained<IOSurfaceRef>> {
        let fits = |s: &CFRetained<IOSurfaceRef>| (s.width(), s.height()) == (w as usize, h as usize) && !s.is_in_use();
        match self.spare.iter().position(fits) {
            Some(i) => Some(self.spare.swap_remove(i)),
            None => surface(w, h),
        }
    }

    /// Has `painter` fill what has changed. `size` in device pixels; outside `dirty` it is as before. True: some
    /// tiles have nothing to show until then.
    pub fn show(&mut self, parent: &CALayer, size: (u32, u32), scale: f64, frame: &Frame, dirty: &[Rect], painter: &mut Painter) -> bool {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if self.size != size {
            self.lay_out(parent, size, scale);
        }
        let (mut used, mut empty) = (0, false);
        for i in 0..self.tiles.len() {
            let area = self.tiles[i].area;
            if self.tiles[i].surface.is_some() && !dirty.iter().any(|d| d.inflate(1.0, 1.0).overlaps(area)) {
                continue;
            }
            let Some(s) = self.spare(area.width() as u32, area.height() as u32) else { continue };
            // The whole tile: the GPU has no use for what was there before.
            painter.add(&s, area, frame.parts(area), &self.tiles[i].layer, None);
            used += 1;
            let old = self.tiles[i].surface.replace(s);
            empty |= old.is_none();
            self.spare.extend(old);
        }
        CATransaction::commit();
        // As many as the next frames of the same movement need: some are still being filled or shown.
        self.spare.truncate((2 * used).max(4));
        empty
    }

    /// Nothing moves any more: the memory for it goes.
    pub fn rest(&mut self) {
        self.spare.truncate(2);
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
