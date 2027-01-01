//! The page on the screen: tiles of memory shared with the GPU, which fills them. A changed tile is made anew in a
//! spare one, which then takes its place, so nobody ever sees a half-drawn one. When it is spare again: `metal::Pool`.

use std::{cell::RefCell, time::Instant};

use kurbo::Rect;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_io_surface::*;
use objc2_quartz_core::{kCAFilterNearest, CALayer, CATransaction};

use crate::{compact::{self, shrink, Cuts, Part, K}, frame::Frame, metal::{Painter, Pool}, screen::{Resources, Screen}};

/// Device pixels a side.
pub const SIDE: u32 = 512;

pub struct Tile {
    pub layer: Retained<CALayer>,
    pub surface: Option<CFRetained<IOSurfaceRef>>,
    /// Instead of it, once the tile has been at rest for a while: `Tiles::compact`.
    parts: Vec<Laid>,
    /// How it is going to be cut, and the whole picture for that.
    cuts: Option<(Vec<Part>, CFRetained<IOSurfaceRef>)>,
    pub area: Rect,
    drawn: Instant,
    /// What a layer counted as when it was looked at last: `compact::LAYER`.
    price: Option<u32>,
}

/// A layer within a tile's, and what it shows or stretches: a part of a sheet, which some tiles share.
pub struct Laid {
    layer: Retained<CALayer>,
    part: Part,
    sheet: CFRetained<IOSurfaceRef>,
    at: [usize; 2],
}

/// A part of a surface (left, top, width, height), and the area of the window that it is stretched over.
pub struct Picture {
    pub surface: CFRetained<IOSurfaceRef>,
    pub kept: [usize; 4],
    pub area: Rect,
}

impl Picture {
    /// Has a layer show it, pixel by pixel.
    pub fn show_in(&self, layer: &CALayer) {
        show_in(layer, &self.surface, self.kept, (self.area.width() as usize, self.area.height() as usize));
    }
}

/// `size`: what the kept part is stretched over, in pixels.
fn show_in(layer: &CALayer, surface: &CFRetained<IOSurfaceRef>, [x, y, w, h]: [usize; 4], size: (usize, usize)) {
    // Of a single line that is stretched only the middle, or its neighbours in the sheet would be seen at the edges.
    let along = |from: usize, kept: usize, all: usize, of: usize| {
        let (from, kept) = if kept == 1 && all > 1 { (from as f64 + 0.25, 0.5) } else { (from as f64, kept as f64) };
        (from / of as f64, kept / of as f64)
    };
    let ((x, w), (y, h)) = (along(x, w, size.0, surface.width()), along(y, h, size.1, surface.height()));
    // SAFETY: constants of the framework; a layer takes a surface as its contents.
    unsafe {
        layer.setMagnificationFilter(kCAFilterNearest);
        layer.setMinificationFilter(kCAFilterNearest);
        layer.setContentsRect(CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } });
        layer.setContents(Some(&*(CFRetained::as_ptr(surface).as_ptr() as *const AnyObject)));
    }
}

impl Tile {
    pub fn new(layer: Retained<CALayer>, area: Rect) -> Tile {
        Tile { layer, surface: None, parts: Vec::new(), cuts: None, area, drawn: Instant::now(), price: None }
    }

    /// Another picture will be drawn into `to`: gives back the one that was there as a whole.
    pub fn renew(&mut self, to: CFRetained<IOSurfaceRef>, painter: &mut Painter) -> Option<CFRetained<IOSurfaceRef>> {
        (self.drawn, self.price, self.cuts) = (Instant::now(), None, None);
        self.parts.drain(..).for_each(|p| painter.remove(p.layer));
        self.surface.replace(to)
    }

    /// The surfaces it holds on to.
    pub fn surfaces(&self) -> impl Iterator<Item = &CFRetained<IOSurfaceRef>> {
        self.surface.iter().chain(self.parts.iter().map(|p| &p.sheet))
    }

    /// What it shows, and where in the window.
    pub fn pictures(&self) -> impl Iterator<Item = Picture> + '_ {
        let whole = self.surface.iter().map(|s| Picture { surface: s.clone(), kept: [0, 0, s.width(), s.height()], area: self.area });
        whole.chain(self.parts.iter().map(|p| {
            let ([x0, y0, x1, y1], (w, h)) = (p.part.at.map(|v| v as f64), p.part.kept());
            Picture { surface: p.sheet.clone(), kept: [p.at[0], p.at[1], w, h], area: Rect::new(x0, y0, x1, y1) + self.area.origin().to_vec2() }
        }))
    }

    /// Whether it was not drawn for some seconds and not yet cut for this price of a layer.
    fn due(&self, price: u32) -> bool {
        (self.surface.is_some() || !self.parts.is_empty()) && self.price != Some(price) && self.drawn.elapsed().as_millis() >= 3000
    }

    /// Its whole picture: put together again, if it was cut.
    pub fn whole(&self) -> Option<CFRetained<IOSurfaceRef>> {
        if let Some(s) = &self.surface {
            return Some(s.clone());
        }
        let to = surface(self.area.width() as u32, self.area.height() as u32)?;
        // SAFETY: both are only used between lock and unlock, and within their sizes.
        unsafe {
            to.lock(IOSurfaceLockOptions(0), std::ptr::null_mut());
            for p in &self.parts {
                let ([x0, y0, x1, y1], (w, h)) = (p.part.at, p.part.kept());
                p.sheet.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
                for y in y0..y1 {
                    let from = (p.sheet.base_address().as_ptr() as *const u8).add((p.at[1] + (y - y0).min(h - 1)) * p.sheet.bytes_per_row()).cast::<u32>().add(p.at[0]);
                    let line = std::slice::from_raw_parts_mut((to.base_address().as_ptr() as *mut u8).add(y * to.bytes_per_row()).cast::<u32>().add(x0), x1 - x0);
                    if w == line.len() { line.copy_from_slice(std::slice::from_raw_parts(from, w)) } else { line.fill(*from) }
                }
                p.sheet.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            }
            to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
        }
        Some(to)
    }

    /// Looks at how it is best cut for this price. Where that would save too little it is whole, and stays so.
    fn look(&mut self, cuts: &mut Cuts, price: u32) {
        let Some(whole) = self.whole() else { return };
        self.price = Some(price);
        self.cuts = cuts.of(&whole, price).map(|c| (c, whole.clone()));
        if self.cuts.is_none() && self.surface.is_none() {
            self.parts.drain(..).for_each(|p| p.layer.removeFromSuperlayer());
            show_in(&self.layer, &whole, [0, 0, whole.width(), whole.height()], (whole.width(), whole.height()));
            self.surface = Some(whole);
        }
    }

    /// Where its pictures are now, each with its size: of the whole one the parts it is cut into.
    fn kept(&self) -> Vec<(CFRetained<IOSurfaceRef>, [usize; 2], (usize, usize))> {
        match &self.cuts {
            Some((cuts, whole)) => cuts.iter().map(|p| (whole.clone(), [p.at[0], p.at[1]], p.kept())).collect(),
            None => self.parts.iter().map(|p| (p.sheet.clone(), p.at, p.part.kept())).collect(),
        }
    }

    /// The same pixels from this sheet. `k`: points for a pixel.
    fn lay(&mut self, sheet: &CFRetained<IOSurfaceRef>, places: &[[usize; 2]], k: f64) {
        if let Some((cuts, _)) = self.cuts.take() {
            self.parts.drain(..).for_each(|p| p.layer.removeFromSuperlayer());
            self.parts = cuts.into_iter().zip(places).map(|(part, at)| {
                let layer = CALayer::new();
                let [x0, y0, x1, y1] = part.at.map(|v| v as f64 * k);
                layer.setFrame(CGRect { origin: CGPoint { x: x0, y: y0 }, size: CGSize { width: x1 - x0, height: y1 - y0 } });
                self.layer.addSublayer(&layer);
                Laid { layer, part, sheet: sheet.clone(), at: *at }
            }).collect();
            // SAFETY: nothing instead.
            unsafe { self.layer.setContents(None) };
            self.surface = None;
        }
        for (p, at) in self.parts.iter_mut().zip(places) {
            (p.sheet, p.at) = (sheet.clone(), *at);
            let ([x0, y0, x1, y1], (w, h)) = (p.part.at, p.part.kept());
            show_in(&p.layer, sheet, [at[0], at[1], w, h], (x1 - x0, y1 - y0));
        }
    }
}

/// Bytes of these surfaces, each counted once.
pub fn bytes<'a>(all: impl Iterator<Item = &'a CFRetained<IOSurfaceRef>>) -> usize {
    let mut all: Vec<_> = all.map(|s| (CFRetained::as_ptr(s), s.alloc_size())).collect();
    all.sort();
    all.dedup();
    all.iter().map(|s| s.1).sum()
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

/// Gives the memory of a surface back, whoever still has it.
pub fn empty(s: &IOSurfaceRef) {
    const EMPTY: u32 = 2;
    // SAFETY: the old state is not asked for.
    unsafe { s.set_purgeable(EMPTY, std::ptr::null_mut()) };
}

pub fn surface(w: u32, h: u32) -> Option<CFRetained<IOSurfaceRef>> {
    let s = made(w, h)?;
    MADE.with_borrow_mut(|m| {
        m.push(s.id());
        if m.len() > 512 {
            // Most of them are long gone.
            m.retain(|id| IOSurfaceRef::lookup(*id).is_some());
        }
    });
    Some(s)
}

fn made(w: u32, h: u32) -> Option<CFRetained<IOSurfaceRef>> {
    let n = |x: i64| -> CFRetained<CFType> { CFNumber::new_i64(x).into() };
    // SAFETY: constants of the framework.
    let keys: [&CFString; 4] = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
    let values = [n(w as i64), n(h as i64), n(4), n(u32::from_be_bytes(*b"BGRA") as i64)];
    let values: Vec<&CFType> = values.iter().map(|v| &**v).collect();
    let d = CFDictionary::from_slices(&keys, &values);
    // SAFETY: the values have the types the keys ask for.
    unsafe { IOSurfaceRef::new(d.as_opaque()) }
}

thread_local! {
    /// The numbers of the pictures that were made. They hold on to nothing.
    static MADE: RefCell<Vec<IOSurfaceID>> = const { RefCell::new(Vec::new()) };
}

/// Nobody sees the window and its own pictures have gone: what the window server still has of it is emptied. It gives an old picture up when
/// it makes its next one of the window, and makes none while that is covered or closed: 6 to 20 MB stayed, and were ours to pay for.
/// `at_once`: it is not on the screen at all. Else a little later, when a small picture has taken their place.
pub fn empty_old(at_once: bool) {
    let old = MADE.take();
    let go = move || {
        let old: Vec<_> = old.into_iter().filter_map(IOSurfaceRef::lookup).collect();
        if std::env::var_os("MYBRIR_TIMES").is_some() {
            println!("old pictures of the window: {}, {:.1} MB", old.len(), old.iter().map(|s| s.alloc_size()).sum::<usize>() as f64 / 1048576.0);
        }
        old.iter().for_each(|s| empty(s));
    };
    match dispatch2::DispatchTime::try_from(std::time::Duration::from_millis(500)) {
        Ok(at) if !at_once => drop(dispatch2::DispatchQueue::main().after(at, go)),
        _ => go(),
    }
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
        let little = painter.leaves_out_gpu(dirty);
        for i in 0..self.tiles.len() {
            let area = self.tiles[i].area;
            if (self.tiles[i].surface.is_some() || !self.tiles[i].parts.is_empty()) && !dirty.iter().any(|d| d.inflate(1.0, 1.0).overlaps(area)) {
                continue;
            }
            let Some(s) = self.spare.take(area.width() as u32, area.height() as u32) else { continue };
            // The whole tile: the GPU has no use for what was there before.
            let t = &mut self.tiles[i];
            empty |= t.surface.is_none() && t.parts.is_empty();
            let base = if little && !(t.surface.is_none() && t.parts.is_empty()) { t.whole() } else { None };
            let old = t.renew(s.clone(), painter);
            painter.add(&s, area, frame.parts(area), &t.layer, None, old.map(|o| (o, self.spare.clone())));
            if let Some(base) = base {
                painter.patch(base, dirty);
            }
            used += 1;
        }
        CATransaction::commit();
        self.spare.frame(used);
        empty
    }

    pub fn pictures(&self) -> impl Iterator<Item = Picture> + '_ {
        self.tiles.iter().flat_map(Tile::pictures)
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &CFRetained<IOSurfaceRef>> {
        self.tiles.iter().flat_map(Tile::surfaces)
    }

    /// Of what is only held for the next frames.
    pub fn spare(&self) -> usize {
        self.spare.bytes()
    }

    /// The picture at a quarter of its size, 1.3 MB, as a layer. `tops`: what lies over it.
    pub fn small(&self, tops: &[Picture]) -> Option<Retained<CALayer>> {
        let (w, h) = ((self.size.0 as usize).div_ceil(K), (self.size.1 as usize).div_ceil(K));
        // Not with the others: it is what stays.
        let to = made(w as u32, h as u32)?;
        let mut sums = vec![[0u16; 4]; w * h];
        let own: Vec<Picture> = self.pictures().collect();
        for p in own.iter().chain(tops) {
            shrink(&p.surface, p.kept, [p.area.x0, p.area.y0, p.area.x1, p.area.y1].map(|v| v as usize), &mut sums, w);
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
            self.surfaces().for_each(|s| empty(s));
        }
        self.tiles.drain(..).for_each(|t| t.layer.removeFromSuperlayer());
        self.spare = Pool::default();
        self.size = (0, 0);
    }

    /// Tiles that were not drawn for some seconds give back what they have more than once: the same pixels in less than half the memory.
    /// In small steps, for the sake of what moves meanwhile. True: there are more.
    pub fn compact(&mut self, lives: &mut crate::live::Lives, veils: &mut crate::veil::Veils) -> bool {
        if compact::HELD.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        if self.loose || !crate::metal::idle() {
            return !self.loose;
        }
        /// Tiles that are cut in one step, and those that share a sheet.
        const CUT: usize = 3;
        const SHARE: usize = 8;
        let (k, moving, holes) = (1.0 / self.scale, lives.moving(), lives.holes());
        let price = |t: &Tile| match moving {
            true if holes.iter().any(|h| h.inflate(8.0, 8.0).overlaps(t.area)) => compact::LAYER_BELOW,
            true => compact::LAYER_MOVING,
            false => compact::LAYER,
        };
        let mut all: Vec<&mut Tile> = self.tiles.iter_mut().chain(lives.tops_mut()).chain(veils.tops_mut()).collect();
        if all.iter().any(|t| t.due(price(t))) {
            let mut cuts = Cuts::default();
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            for t in all.iter_mut().filter(|t| t.due(price(t))).take(CUT) {
                let price = price(t);
                t.look(&mut cuts, price);
            }
            CATransaction::commit();
            return true;
        }
        let used = |t: &Tile| t.parts.iter().map(|p| { let (w, h) = p.part.kept(); 4 * w * h }).sum::<usize>();
        // Tiles that were drawn again have left gaps: a sheet of which less than two thirds is used is made anew.
        let mut sheets: Vec<(*const IOSurfaceRef, usize, usize)> = Vec::new();
        for t in &all {
            let Some(s) = t.parts.first().map(|p| &p.sheet) else { continue };
            let at = CFRetained::as_ptr(s).as_ptr() as *const _;
            match sheets.iter_mut().find(|s| s.0 == at) {
                Some(s) => s.2 += used(t),
                None => sheets.push((at, s.alloc_size(), used(t))),
            }
        }
        let sparse = |t: &Tile| t.parts.first().is_some_and(|p| sheets.iter().any(|s| std::ptr::eq(s.0, CFRetained::as_ptr(&p.sheet).as_ptr()) && s.1 > s.2 * 3 / 2 + 65536));
        let mut batch: Vec<&mut Tile> = all.drain(..).filter(|t| t.cuts.is_some() || sparse(t)).collect();
        let more = batch.len() > SHARE;
        batch.truncate(SHARE);
        let list: Vec<_> = batch.iter().map(|t| t.kept()).collect();
        let Some((sheet, places)) = (!list.is_empty()).then(|| compact::sheet(&list.concat())).flatten() else { return false };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let mut from = 0;
        for (t, l) in batch.iter_mut().zip(&list) {
            t.lay(&sheet, &places[from..from + l.len()], k);
            from += l.len();
        }
        CATransaction::commit();
        more
    }

    /// For checks: how many layers the picture consists of, or only those of the tiles that touch one of these places.
    pub fn layers(&self, at: &[Rect]) -> usize {
        self.tiles.iter().filter(|t| at.is_empty() || at.iter().any(|h| h.overlaps(t.area))).map(|t| t.parts.len().max(1)).sum()
    }

    /// Nothing moves any more: the memory for it goes.
    pub fn rest(&mut self) {
        self.spare.keep(0);
    }
}

/// Like `base`, or as it is, but for these parts, which are drawn anew by Core Graphics.
pub fn patch<W: Copy>(to: &IOSurfaceRef, base: Option<&IOSurfaceRef>, area: Rect, parts: &[(Rect, W)], paint: impl Fn(&mut Screen, Rect, W), res: &Resources) {
    // SAFETY: both have the same size, and their memory is only used between lock and unlock.
    if let Some(base) = base { unsafe {
        base.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        to.lock(IOSurfaceLockOptions(0), std::ptr::null_mut());
        for y in 0..to.height().min(base.height()) {
            let (from, into) = ((base.base_address().as_ptr() as *const u8).add(y * base.bytes_per_row()), (to.base_address().as_ptr() as *mut u8).add(y * to.bytes_per_row()));
            std::ptr::copy_nonoverlapping(from, into, 4 * to.width().min(base.width()));
        }
        to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
        base.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
    } }
    on(to, area, |cg| {
        for (r, which) in parts.iter().map(|(r, which)| (r.intersect(area), which)).filter(|(r, _)| r.width() > 0.0 && r.height() > 0.0) {
            CGContext::clear_rect(Some(cg), CGRect { origin: CGPoint { x: r.x0, y: r.y0 }, size: CGSize { width: r.width(), height: r.height() } });
            Screen::new(cg, res).within(r, |s| paint(s, r, *which));
        }
    });
}

/// Fills a surface by Core Graphics. `area`: its place in the space that `paint` draws in.
pub fn draw(to: &IOSurfaceRef, area: Rect, paint: impl Fn(&mut Screen), res: &Resources) {
    on(to, area, |cg| {
        CGContext::clear_rect(Some(cg), CGRect { origin: CGPoint { x: area.x0, y: area.y0 }, size: CGSize { width: area.width(), height: area.height() } });
        paint(&mut Screen::new(cg, res));
    });
}

/// Core Graphics with the memory of a surface. `area`: as above.
fn on(to: &IOSurfaceRef, area: Rect, f: impl FnOnce(&CGContext)) {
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
            f(&cg);
        }
        to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::CGMutablePath;
    use objc2_foundation::ns_string;
    use objc2_metal::*;
    use objc2_quartz_core::*;

    /// What the window server has to do for a frame in which one shape moves, by the number of layers under it: Core Animation's own
    /// renderer, here in this process, where its instructions can be counted. `cargo test ... -- --ignored --nocapture server`.
    #[test]
    #[ignore = "only measures"]
    fn server() {
        extern "C" {
            fn thread_selfcounts(kind: i32, to: *mut u64, size: usize) -> i32;
            fn CACurrentMediaTime() -> f64;
        }
        let count = || {
            let mut c = [0u64; 2];
            // SAFETY: instructions and cycles of this thread.
            unsafe { thread_selfcounts(1, c.as_mut_ptr(), 16) };
            c[0]
        };
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let (w, h) = (2880usize, 1800usize);
        // SAFETY: a plain texture.
        let d = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::BGRA8Unorm, w, h, false) };
        d.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let texture = device.newTextureWithDescriptor(&d).unwrap();
        let shared = surface(2048, 1024).unwrap();
        let frame = |x: f64, y: f64, w: f64, h: f64| CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } };
        // Cut are all tiles, or only the lowest row of them, which the shape does not touch.
        for (sheets, n, rows) in [(false, 1usize, 4), (false, 12, 4), (true, 12, 4), (true, 26, 4), (true, 12, 1), (true, 50, 1), (true, 100, 1), (false, 100, 1)] {
            // SAFETY: a texture of this device, no options.
            let renderer: Retained<CARenderer> = unsafe { objc2::msg_send![objc2::class!(CARenderer), rendererWithMTLTexture: &*texture, options: std::ptr::null::<AnyObject>()] };
            let root = CALayer::new();
            root.setFrame(frame(0.0, 0.0, w as f64, h as f64));
            let mut kept = Vec::new();
            for t in 0..24 {
                let tile = CALayer::new();
                tile.setFrame(frame((t % 6) as f64 * 480.0, (t / 6) as f64 * 450.0, 480.0, 450.0));
                let n = if t / 6 >= 4 - rows { n } else { 1 };
                for i in 0..n {
                    let l = CALayer::new();
                    let high = 450.0 / n as f64;
                    l.setFrame(frame(0.0, i as f64 * high, 480.0, high));
                    if sheets {
                        show_in(&l, &shared, [(37 * i) % 1500, (53 * i) % 500, 480, high as usize], (480, high as usize));
                    } else {
                        let own = surface(480, high as u32).unwrap();
                        show_in(&l, &own, [0, 0, 480, high as usize], (480, high as usize));
                        kept.push(own);
                    }
                    tile.addSublayer(&l);
                }
                root.addSublayer(&tile);
            }
            let shape = CAShapeLayer::new();
            shape.setFrame(frame(100.0, 300.0, 2000.0, 700.0));
            let path = |k: f64| {
                let p = CGMutablePath::new();
                // SAFETY: no transform is given.
                unsafe {
                    CGMutablePath::move_to_point(Some(&p), std::ptr::null(), 0.0, 0.0);
                    (0..60).for_each(|i| CGMutablePath::add_line_to_point(Some(&p), std::ptr::null(), i as f64 * 33.0, 350.0 + k * ((i * 37 % 100) as f64)));
                }
                p
            };
            shape.setPath(Some(&path(1.0)));
            let a = CABasicAnimation::animationWithKeyPath(Some(ns_string!("path")));
            // SAFETY: paths, as the key asks for.
            unsafe { a.setFromValue(Some(&*(&raw const *path(0.0)).cast::<AnyObject>())) };
            a.setDuration(10.0);
            shape.addAnimation_forKey(&a, None);
            root.addSublayer(&shape);
            renderer.setLayer(Some(&root));
            renderer.setBounds(frame(0.0, 0.0, w as f64, h as f64));
            CATransaction::flush();
            // SAFETY: a clock.
            let begun = unsafe { CACurrentMediaTime() };
            let mut used = 0;
            const FRAMES: usize = 200;
            for i in 0..FRAMES + 20 {
                let c = count();
                // SAFETY: no time stamp is given.
                unsafe { renderer.beginFrameAtTime_timeStamp(begun + i as f64 / 60.0, std::ptr::null_mut()) };
                renderer.render();
                renderer.endFrame();
                if i >= 20 {
                    used += count() - c;
                }
            }
            println!("{} layers, {} of them away from it, {}: {} instructions a frame", 6 * (rows * n + 4 - rows), 6 * n, if sheets { "parts of a sheet" } else { "a surface each" }, used / FRAMES as u64);
        }
    }
}
