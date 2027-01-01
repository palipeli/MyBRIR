//! The page on the screen: tiles of memory shared with the GPU, which fills them. A changed tile is made anew in a
//! spare one, which then takes its place, so nobody ever sees a half-drawn one. When it is spare again: `metal::Pool`.

use std::{collections::HashMap, time::Instant};

use kurbo::Rect;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_io_surface::*;
use objc2_quartz_core::{kCAFilterNearest, CALayer, CATransaction};

use crate::{compact::{compact, shrink, Kind, Part, K}, frame::Frame, metal::{Painter, Pool}, screen::{Resources, Screen}};

/// Device pixels a side.
pub const SIDE: u32 = 512;

pub struct Tile {
    pub layer: Retained<CALayer>,
    pub surface: Option<CFRetained<IOSurfaceRef>>,
    /// Instead of it, once the tile has been at rest for a while: `compact`.
    parts: Vec<Laid>,
    pub area: Rect,
    drawn: Instant,
    /// It was looked at, and needs all its memory.
    dense: bool,
}

/// A layer within a tile's, and what it shows or stretches.
pub struct Laid {
    layer: Retained<CALayer>,
    part: Part,
    surface: CFRetained<IOSurfaceRef>,
}

impl Tile {
    pub fn new(layer: Retained<CALayer>, area: Rect) -> Tile {
        Tile { layer, surface: None, parts: Vec::new(), area, drawn: Instant::now(), dense: false }
    }

    /// Another picture will be drawn into `to`: gives back the one that was there as a whole.
    pub fn renew(&mut self, to: CFRetained<IOSurfaceRef>, painter: &mut Painter) -> Option<CFRetained<IOSurfaceRef>> {
        (self.drawn, self.dense) = (Instant::now(), false);
        self.parts.drain(..).for_each(|p| painter.remove(p.layer));
        self.surface.replace(to)
    }

    pub fn bytes(&self) -> usize {
        self.surface.iter().chain(self.parts.iter().filter(|p| p.part.kind != Kind::One).map(|p| &p.surface)).map(|s| s.alloc_size()).sum()
    }

    /// What it shows, and where in the window.
    pub fn pictures(&self) -> impl Iterator<Item = (&CFRetained<IOSurfaceRef>, Rect)> {
        let parts = self.parts.iter().map(|p| {
            let [x0, y0, x1, y1] = p.part.at.map(|v| v as f64);
            (&p.surface, Rect::new(x0, y0, x1, y1) + self.area.origin().to_vec2())
        });
        self.surface.iter().map(|s| (s, self.area)).chain(parts)
    }

    /// Whether it was not drawn for some seconds and is still whole.
    pub fn due(&self) -> bool {
        self.surface.is_some() && !self.dense && self.drawn.elapsed().as_millis() >= 3000
    }

    /// The same pixels in less memory: `compact`. `k`: points for a pixel.
    pub fn compact(&mut self, colours: &mut HashMap<u32, CFRetained<IOSurfaceRef>>, k: f64) {
        let Some(list) = self.surface.as_ref().and_then(|s| compact(s, colours)) else {
            self.dense = true;
            return;
        };
        self.parts = list.into_iter().map(|(part, surface)| {
            let [x0, y0, x1, y1] = part.at.map(|v| v as f64 * k);
            let layer = CALayer::new();
            layer.setFrame(CGRect { origin: CGPoint { x: x0, y: y0 }, size: CGSize { width: x1 - x0, height: y1 - y0 } });
            // SAFETY: constants of the framework; a layer takes a surface as its contents.
            unsafe {
                layer.setMagnificationFilter(kCAFilterNearest);
                layer.setMinificationFilter(kCAFilterNearest);
                layer.setContents(Some(&*(CFRetained::as_ptr(&surface).as_ptr() as *const AnyObject)));
            }
            self.layer.addSublayer(&layer);
            Laid { layer, part, surface }
        }).collect();
        // SAFETY: nothing instead.
        unsafe { self.layer.setContents(None) };
        self.surface = None;
    }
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
    colours: HashMap<u32, CFRetained<IOSurfaceRef>>,
}

/// Gives the memory of a surface back, whoever still has it.
pub fn empty(s: &IOSurfaceRef) {
    const EMPTY: u32 = 2;
    // SAFETY: the old state is not asked for.
    unsafe { s.set_purgeable(EMPTY, std::ptr::null_mut()) };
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
            self.tiles.push(Tile::new(layer, area));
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
            if (self.tiles[i].surface.is_some() || !self.tiles[i].parts.is_empty()) && !dirty.iter().any(|d| d.inflate(1.0, 1.0).overlaps(area)) {
                continue;
            }
            let Some(s) = self.spare.take(area.width() as u32, area.height() as u32) else { continue };
            // The whole tile: the GPU has no use for what was there before.
            let t = &mut self.tiles[i];
            empty |= t.surface.is_none() && t.parts.is_empty();
            let old = t.renew(s.clone(), painter);
            painter.add(&s, area, frame.parts(area), &t.layer, None, old.map(|o| (o, self.spare.clone())));
            used += 1;
        }
        CATransaction::commit();
        // As many as the next frames of the same movement need: some are still being filled or shown.
        self.spare.keep((3 * used).max(4));
        empty
    }

    pub fn pictures(&self) -> impl Iterator<Item = (&CFRetained<IOSurfaceRef>, Rect)> {
        self.tiles.iter().flat_map(Tile::pictures)
    }

    pub fn bytes(&self) -> usize {
        self.tiles.iter().map(Tile::bytes).sum::<usize>() + self.spare.bytes() + self.colours.values().map(|s| s.alloc_size()).sum::<usize>()
    }

    /// The picture at a quarter of its size, 1.3 MB, as a layer. `tops`: what lies over it.
    pub fn small(&self, tops: &[(CFRetained<IOSurfaceRef>, Rect)]) -> Option<Retained<CALayer>> {
        let (w, h) = ((self.size.0 as usize).div_ceil(K), (self.size.1 as usize).div_ceil(K));
        let to = surface(w as u32, h as u32)?;
        let mut sums = vec![[0u16; 4]; w * h];
        for (from, area) in self.tiles.iter().flat_map(Tile::pictures).chain(tops.iter().map(|(s, a)| (s, *a))) {
            shrink(from, [area.x0, area.y0, area.x1, area.y1].map(|v| v as usize), &mut sums, w);
        }
        // SAFETY: written between lock and unlock, within its size.
        unsafe {
            to.lock(IOSurfaceLockOptions(0), std::ptr::null_mut());
            for (y, line) in sums.chunks_exact(w).enumerate() {
                let row = std::slice::from_raw_parts_mut((to.base_address().as_ptr() as *mut u8).add(y * to.bytes_per_row()).cast::<[u8; 4]>(), w);
                row.iter_mut().zip(line).for_each(|(to, p)| *to = p.map(|x| (x / (K * K) as u16) as u8));
            }
            to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
        }
        let layer = CALayer::new();
        // SAFETY: a layer takes a surface as its contents.
        unsafe { layer.setContents(Some(&*(CFRetained::as_ptr(&to).as_ptr() as *const AnyObject))) };
        Some(layer)
    }

    /// Nobody sees the window: all pictures go. `off`: it is not on the screen at all. Then the window server keeps what it showed
    /// last of it, whatever its layers say, and the memory stays ours: so the pictures are emptied.
    pub fn clear(&mut self, off: bool) {
        if off {
            self.tiles.iter().flat_map(Tile::pictures).for_each(|(s, _)| empty(s));
        }
        self.tiles.drain(..).for_each(|t| t.layer.removeFromSuperlayer());
        self.spare = Pool::default();
        self.colours.clear();
        self.size = (0, 0);
    }

    /// Tiles that were not drawn for some seconds give back what they have more than once: the same pixels in half the memory.
    /// A few at a time, for the sake of what moves meanwhile. True: there are more.
    pub fn compact(&mut self, lives: &mut crate::live::Lives) -> bool {
        if crate::compact::HELD.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        if self.loose || !crate::metal::idle() {
            return !self.loose && self.tiles.iter().any(Tile::due);
        }
        let k = 1.0 / self.scale;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.tiles.iter_mut().chain(lives.tops_mut()).filter(|t| t.due()).take(2).for_each(|t| t.compact(&mut self.colours, k));
        CATransaction::commit();
        if self.colours.len() > 64 {
            // They stay as long as a layer shows them.
            self.colours.clear();
        }
        self.tiles.iter().chain(lives.tops_mut().map(|t| &*t)).any(Tile::due)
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
