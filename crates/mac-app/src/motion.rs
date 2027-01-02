//! Movements: when the page shows something else, the pictures of before and after are laid over the window as layers, and Core
//! Animation slides and fades them. The window server does that by itself: nothing of ours runs for a frame of it, nothing is drawn
//! for it, and a quarter of a second later the layers are gone. What is under them is the new page already, so a click never waits.

use kurbo::Rect;
use objc2::rc::Retained;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{ns_string, NSNumber, NSString};
use objc2_quartz_core::*;

/// Seconds.
const FADE: f64 = 0.16;
const SLIDE: f64 = 0.26;

/// Pictures with their places in device pixels.
pub type Pictures = Vec<crate::tiles::Picture>;

pub struct Stage {
    /// The page's layer.
    pub parent: Retained<CALayer>,
    /// Colour and picture behind the page: what is laid over it needs them too, for the page lets them through.
    pub ground: (Retained<CALayer>, Retained<CALayer>),
    /// Device pixels to a point.
    pub scale: f64,
    /// A menu under the pointer: nobody is to wait for it.
    pub quick: bool,
}

fn points(r: Rect, k: f64) -> CGRect {
    CGRect { origin: CGPoint { x: r.x0 / k, y: r.y0 / k }, size: CGSize { width: r.width() / k, height: r.height() / k } }
}

fn animate(layer: &CALayer, path: &NSString, from: f64, to: f64, seconds: f64, curve: [f32; 4]) {
    let a = CABasicAnimation::animationWithKeyPath(Some(path));
    let (from, to) = (NSNumber::new_f64(from), NSNumber::new_f64(to));
    // SAFETY: numbers, as the keys ask for.
    unsafe {
        a.setFromValue(Some(&from));
        a.setToValue(Some(&to));
    }
    a.setDuration(seconds);
    a.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(curve[0], curve[1], curve[2], curve[3])));
    // It stays at its end until the layer goes.
    a.setRemovedOnCompletion(false);
    // SAFETY: a constant of the framework.
    a.setFillMode(unsafe { kCAFillModeForwards });
    layer.addAnimation_forKey(&a, Some(path));
}

impl Stage {
    /// A part of the window with the ground and these pictures; the second layer has the pictures alone.
    fn part(&self, area: Rect, z: f64, pictures: &Pictures) -> (Retained<CALayer>, Retained<CALayer>) {
        let (holder, inner) = (CALayer::new(), CALayer::new());
        let frame = points(area, self.scale);
        holder.setFrame(frame);
        holder.setMasksToBounds(true);
        holder.setZPosition(z);
        holder.setName(Some(ns_string!("motion")));
        let (colour, picture) = &self.ground;
        holder.setBackgroundColor(colour.backgroundColor().as_deref());
        let behind = CALayer::new();
        let all = self.parent.bounds();
        behind.setFrame(CGRect { origin: CGPoint { x: -frame.origin.x, y: -frame.origin.y }, size: all.size });
        // SAFETY: the same contents as of the other layer.
        unsafe { behind.setContents(picture.contents().as_deref()) };
        behind.setContentsGravity(&picture.contentsGravity());
        behind.setOpacity(picture.opacity());
        behind.setMasksToBounds(true);
        holder.addSublayer(&behind);
        inner.setFrame(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: frame.size });
        for p in pictures.iter().filter(|p| p.area.overlaps(area)) {
            let l = CALayer::new();
            l.setFrame(points(p.area - area.origin().to_vec2(), self.scale));
            p.show_in(&l);
            inner.addSublayer(&l);
        }
        holder.addSublayer(&inner);
        (holder, inner)
    }

    /// From one picture of the window to the next. `moves`: what slides to its place, and from how far off, in device pixels.
    pub fn play(&self, before: Pictures, after: &Pictures, window: Rect, moves: &[(Rect, f64, f64)]) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        // Cancel any in-flight motion layers so rapid menu/tab sweeps never pile up overlapping surfaces.
        // SAFETY: sublayers is only read to collect existing motion layers before removing them.
        if let Some(sub) = unsafe { self.parent.sublayers() } {
            let stale: Vec<Retained<CALayer>> = sub.iter().filter(|l| l.name().is_some_and(|n| &*n == ns_string!("motion"))).collect();
            stale.into_iter().for_each(|l| l.removeFromSuperlayer());
        }
        let mut all = Vec::new();
        let mut add = |l: Retained<CALayer>| {
            self.parent.addSublayer(&l);
            all.push(l);
        };
        let (fade, slide) = if self.quick { (0.5 * FADE, 0.55 * SLIDE) } else { (FADE, SLIDE) };
        const OUT: [f32; 4] = [0.25, 0.1, 0.25, 1.0];
        // As a drawer that is pushed: fast at first, and softly to its place.
        const SOFT: [f32; 4] = [0.22, 1.0, 0.36, 1.0];
        let (old, _) = self.part(window, 10.0, &before);
        animate(&old, ns_string!("opacity"), 1.0, 0.0, fade, OUT);
        add(old);
        for &(area, dx, dy) in moves {
            let area = area.intersect(window);
            if area.area() <= 0.0 {
                continue;
            }
            // Under it, as long as it is on its way, what was there before.
            let (under, _) = self.part(area, 11.0, &before);
            animate(&under, ns_string!("opacity"), 1.0, 0.0, slide, [0.6, 0.0, 0.8, 0.4]);
            add(under);
            let (over, inner) = self.part(area, 12.0, after);
            animate(&over, ns_string!("opacity"), 0.0, 1.0, fade, OUT);
            if dx != 0.0 {
                animate(&inner, ns_string!("transform.translation.x"), dx / self.scale, 0.0, slide, SOFT);
            }
            if dy != 0.0 {
                animate(&inner, ns_string!("transform.translation.y"), dy / self.scale, 0.0, slide, SOFT);
            }
            add(over);
        }
        CATransaction::commit();
        let Ok(at) = dispatch2::DispatchTime::try_from(std::time::Duration::from_secs_f64(slide + 0.02)) else { return };
        let all = MainOnly(all);
        let _ = dispatch2::DispatchQueue::main().after(at, move || {
            let all = all;
            all.0.iter().for_each(|l| l.removeFromSuperlayer());
        });
    }
}

/// Movements on their way, for checks.
pub fn running(parent: &CALayer) -> usize {
    // SAFETY: the list is only read.
    unsafe { parent.sublayers() }.map_or(0, |l| l.iter().filter(|l| l.name().is_some_and(|n| &*n == ns_string!("motion"))).count())
}

/// For checks: what slides to its place, as Core Animation has it: where, and how far off its place it begins, in points.
pub fn on_the_way(parent: &CALayer) -> Vec<(Rect, f64, f64)> {
    // SAFETY: the lists are only read.
    let Some(all) = (unsafe { parent.sublayers() }) else { return Vec::new() };
    all.iter().filter(|l| l.name().is_some_and(|n| &*n == ns_string!("motion"))).filter_map(|l| {
        // SAFETY: as above.
        let inner = unsafe { l.sublayers() }?.lastObject()?;
        let from = |path: &NSString| {
            // SAFETY: it is only asked for a number.
            let a = unsafe { inner.animationForKey(path) }?.downcast::<CABasicAnimation>().ok()?;
            a.fromValue()?.downcast::<NSNumber>().ok().map(|n| n.doubleValue())
        };
        let (x, y) = (from(ns_string!("transform.translation.x")), from(ns_string!("transform.translation.y")));
        let f = l.frame();
        (x.is_some() || y.is_some()).then(|| (Rect::new(f.origin.x, f.origin.y, f.origin.x + f.size.width, f.origin.y + f.size.height), x.unwrap_or(0.0), y.unwrap_or(0.0)))
    }).collect()
}

/// Made and used on the main thread only.
struct MainOnly(Vec<Retained<CALayer>>);
// SAFETY: the main queue runs on the main thread, where they were made.
unsafe impl Send for MainOnly {}
