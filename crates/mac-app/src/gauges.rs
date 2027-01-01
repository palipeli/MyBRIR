//! Layers for what moves while something plays (`webish::gauge`): level meters, the spectrum, the recorder's bars. A thread of its own looks at
//! the sound fifteen times a second and says where all of it goes next; the window server moves it there with every frame of the display.
//! The main thread sleeps meanwhile: a pass of its run loop alone took 150,000 instructions, a turn of this thread without news takes 2,000.
//!
//! Core Animation is told as little as possible, for that is most of what is left: one shape for the curve, its line and what is
//! under it; for a bar only its bounds; and of each way only the end (`go`).

use std::{sync::{atomic::{AtomicUsize, Ordering::Relaxed}, Mutex, OnceLock}, thread::Thread, time::{Duration, Instant}};

use kurbo::Rect;
use objc2::{rc::{autoreleasepool, Retained}, runtime::AnyObject};
use objc2_core_foundation::{CFRetained, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_core_text::CTFont;
use objc2_foundation::{ns_string, NSArray, NSNumber, NSString, NSValue};
use objc2_io_surface::IOSurfaceRef;
use objc2_quartz_core::*;
use webish::gauge::{self, held, Bar, Colour, Known, Look, Pieces, Row, Values, Words};

use crate::{live::{cg, covered, pixels}, screen::Resources, tiles::surface};

/// What a canvas shows, in layers.
struct Board {
    slot: usize,
    known: Known,
    /// The canvas's place: all others are in it.
    layer: Retained<CALayer>,
    /// Device pixels for one of the canvas's, across and down; and for a point.
    k: (f64, f64),
    scale: f64,
    bars: Vec<(Retained<CALayer>, Moving, f64)>,
    discs: Vec<(Retained<CALayer>, Moving, f64)>,
    /// With the path that was shown last.
    curve: Option<(Retained<CAShapeLayer>, Moving, Vec<f32>, Option<CFRetained<CGMutablePath>>)>,
    words: Option<Writing>,
    strip: Option<Strip>,
}

// SAFETY: layers may be used from any thread, and by one at a time: all of it is behind `BOARDS`.
unsafe impl Send for Board {}

static BOARDS: Mutex<Vec<Board>> = Mutex::new(Vec::new());
static THREAD: OnceLock<Thread> = OnceLock::new();
/// At the sound, since the start: for checks.
pub static LOOKS: AtomicUsize = AtomicUsize::new(0);

/// How many ways it has gone since it stood where its model says.
type Moving = usize;

/// An animation that is replaced or taken away is freed by the main thread: macOS wakes it for that each time, which took as much as all the
/// rest (226,000 instructions in all, for 114,000 without). So they stay, each under a key of its own, until there are this many.
const KEPT: usize = 16;

/// One animation for each kind of way. A layer takes a copy.
struct Ways {
    bounds: Retained<CABasicAnimation>,
    path: Retained<CABasicAnimation>,
    size: Retained<CABasicAnimation>,
}

impl Ways {
    fn new() -> Ways {
        let way = |key: &NSString| {
            let a = CABasicAnimation::animationWithKeyPath(Some(key));
            a.setRemovedOnCompletion(false);
            // SAFETY: a constant of the framework.
            a.setFillMode(unsafe { kCAFillModeBoth });
            a
        };
        Ways { bounds: way(ns_string!("bounds")), path: way(ns_string!("path")), size: way(ns_string!("transform.scale")) }
    }
}

/// From wherever it is to `to`, in `seconds`. The ways before this one lie under it and hold what was reached: so none needs its beginning.
/// `model`: has the layer itself stand where the last way leads; then those go.
fn go(layer: &CALayer, way: &CABasicAnimation, to: &AnyObject, seconds: f64, moving: &mut Moving, model: impl FnOnce()) {
    if *moving >= KEPT {
        model();
        layer.removeAllAnimations();
        *moving = 0;
    }
    if way.duration() != seconds {
        way.setDuration(seconds);
    }
    let keys = [
        ns_string!("0"), ns_string!("1"), ns_string!("2"), ns_string!("3"), ns_string!("4"), ns_string!("5"), ns_string!("6"), ns_string!("7"),
        ns_string!("8"), ns_string!("9"), ns_string!("10"), ns_string!("11"), ns_string!("12"), ns_string!("13"), ns_string!("14"), ns_string!("15"),
    ] as [&NSString; KEPT];
    // SAFETY: of the kind that the way's key asks for.
    unsafe { way.setToValue(Some(to)) };
    // The layer takes a copy.
    layer.addAnimation_forKey(way, Some(keys[*moving]));
    // SAFETY: as above. It is not held any longer than the layer needs it.
    unsafe { way.setToValue(None) };
    *moving += 1;
}

/// It stands where its model says.
fn stand(layer: &CALayer, moving: &mut Moving) {
    if std::mem::take(moving) > 0 {
        layer.removeAllAnimations();
    }
}

fn colour([r, g, b, a]: Colour) -> CFRetained<CGColor> {
    CGColor::new_srgb(r as f64, g as f64, b as f64, a as f64)
}

/// A transaction that begins with the first thing that changes.
#[derive(Default)]
struct Change(bool);

impl Change {
    fn begin(&mut self) {
        if !std::mem::replace(&mut self.0, true) {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
        }
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        if self.0 {
            CATransaction::commit();
        }
    }
}

/// A colour that is a gradient from above to below, `high` points high: so one shape has both its line and what is under it.
fn graded(stops: &[(f32, Colour)], high: f64) -> Option<CFRetained<CGColor>> {
    struct Stops(Vec<f64>, Vec<f64>, f64);
    unsafe extern "C-unwind" fn draw(info: *mut std::ffi::c_void, c: *mut CGContext) {
        // SAFETY: what was given with the pattern, which still has it.
        let (Stops(parts, at, high), c) = unsafe { (&*info.cast::<Stops>(), &*c) };
        // SAFETY: a constant of the framework; as many colours as places.
        let Some(g) = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).and_then(|s| unsafe { CGGradient::with_color_components(Some(&s), parts.as_ptr(), at.as_ptr(), at.len()) }) else { return };
        // A pattern's picture is upright by itself; the window's layers count downwards.
        CGContext::draw_linear_gradient(Some(c), Some(&g), CGPoint { x: 0.0, y: *high }, CGPoint { x: 0.0, y: 0.0 }, CGGradientDrawingOptions::DrawsAfterEndLocation);
    }
    unsafe extern "C-unwind" fn gone(info: *mut std::ffi::c_void) {
        // SAFETY: made below, and released once.
        drop(unsafe { Box::from_raw(info.cast::<Stops>()) });
    }
    /// Points across: all are the same.
    const WIDE: f64 = 8.0;
    let info = Box::new(Stops(stops.iter().flat_map(|s| s.1.map(f64::from)).collect(), stops.iter().map(|s| s.0 as f64).collect(), high));
    let calls = CGPatternCallbacks { version: 0, drawPattern: Some(draw), releaseInfo: Some(gone) };
    let cell = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: WIDE, height: high } };
    let same = CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 };
    // SAFETY: the callbacks are copied, and the pattern frees what it is given.
    unsafe {
        let p = CGPattern::new(Box::into_raw(info).cast(), cell, same, WIDE, high, CGPatternTiling::ConstantSpacing, true, &calls)?;
        CGColor::with_pattern(CGColorSpace::new_pattern(None).as_deref(), Some(&p), &1.0)
    }
}

/// The curve's line, closed beyond the edges of its place, where nobody sees that. `size`: of the place, in points.
fn path(heights: &[f32], size: CGSize, wide: f64) -> CFRetained<CGMutablePath> {
    let p = CGMutablePath::new();
    let (o, t) = (Some(&*p), std::ptr::null());
    let (step, out) = (size.width / (heights.len().max(2) - 1) as f64, 2.0 * wide + 1.0);
    let y = |h: f32| (1.0 - h.clamp(0.0, 1.0) as f64) * size.height;
    let (first, last) = (heights.first().map_or(size.height, |h| y(*h)), heights.last().map_or(size.height, |h| y(*h)));
    // SAFETY: no transform is given.
    unsafe {
        CGMutablePath::move_to_point(o, t, 0.0, first);
        for (i, pair) in heights.windows(2).enumerate() {
            let (x, y0) = (i as f64 * step, y(pair[0]));
            CGMutablePath::add_quad_curve_to_point(o, t, x, y0, x + step * 0.5, (y0 + y(pair[1])) * 0.5);
        }
        for (x, y) in [(size.width, last), (size.width + out, last), (size.width + out, size.height + out), (-out, size.height + out), (-out, first)] {
            CGMutablePath::add_line_to_point(o, t, x, y);
        }
        CGMutablePath::close_subpath(o);
    }
    p
}

/// All texts of a gauge in one picture, written by hand: a few letters are some hundred pixels. There are two that take turns. To hand one over
/// takes Core Animation as much as two bars, so it is one for all of them; a bitmap instead of a surface takes it five times as much.
struct Writing {
    layer: Retained<CALayer>,
    pictures: [CFRetained<IOSurfaceRef>; 2],
    /// Of each text.
    fonts: Vec<Vec<Option<CFRetained<CTFont>>>>,
    /// By text, letter and quarter of a pixel: as `screen::letter` gives them.
    known: Vec<((usize, char, u8), Option<Ink>)>,
    /// Device pixels: the picture's upper left corner on the canvas.
    at: (f64, f64),
    says: Vec<String>,
}

type Ink = (usize, usize, i32, i32, Vec<u8>);

/// Letters are placed on quarters of a pixel, as everywhere (`metal.rs`).
const PARTS: f64 = 4.0;

impl Writing {
    fn new(words: &[Words], k: (f64, f64), scale: f64, res: &Resources) -> Option<Writing> {
        // Room for the longest texts, and for letters that reach out of their place.
        let room = words.iter().map(|w| {
            let (long, size) = (w.letters.width(&w.longest) * k.0, w.letters.size as f64 * k.1);
            let (x, y) = (w.at.x * k.0 - long * w.before, w.at.y * k.1);
            Rect::new((x - 2.0).floor(), (y - 1.1 * size).floor(), (x + long + 2.0).ceil(), (y + 0.4 * size).ceil())
        }).reduce(|a, b| a.union(b))?;
        let picture = || surface(room.width() as u32, room.height() as u32);
        let layer = CALayer::new();
        layer.setFrame(cg(room, scale));
        // SAFETY: constants of the framework.
        unsafe {
            layer.setMagnificationFilter(kCAFilterNearest);
            layer.setMinificationFilter(kCAFilterNearest);
        }
        let fonts = words.iter().map(|w| w.letters.fonts.iter().map(|(f, coords)| res.font_of(f, w.letters.size * k.1 as f32, coords)).collect()).collect();
        Some(Writing { layer, pictures: [picture()?, picture()?], fonts, known: Vec::new(), at: (room.x0, room.y0), says: Vec::new() })
    }

    fn show(&mut self, words: &[Words], texts: &[String], k: (f64, f64)) {
        self.says = texts.to_vec();
        self.pictures.swap(0, 1);
        let to = self.pictures[0].clone();
        pixels(&to, |p, row| {
            p.fill(0);
            for (n, (w, text)) in words.iter().zip(texts).enumerate() {
                let mut x = w.at.x * k.0 - self.at.0 - w.letters.width(text) * k.0 * w.before;
                // The line is on a whole pixel, the letters are not.
                let line = (w.at.y * k.1 - self.at.1).round() as i32;
                for l in text.chars().filter_map(|c| w.letters.get(c)) {
                    let at = ((x + l.from as f64 * k.0) * PARTS + 1e-6).floor() as i64;
                    x += l.wide as f64 * k.0;
                    let key = (n, l.of, at.rem_euclid(PARTS as i64) as u8);
                    let i = self.known.iter().position(|n| n.0 == key).unwrap_or_else(|| {
                        let ink = self.fonts[n][l.font].as_ref().and_then(|f| crate::screen::letter(f, l.glyph as u16, key.2 as f64 / PARTS, 0.0));
                        self.known.push((key, ink));
                        self.known.len() - 1
                    });
                    let Some((wide, high, left, top, ink)) = &self.known[i].1 else { continue };
                    let (left, top) = (at.div_euclid(PARTS as i64) as i32 + left, line + top);
                    for (y, from) in ink.chunks_exact(*wide).enumerate().take(*high) {
                        for (x, ink) in from.iter().enumerate() {
                            let (x, y) = (left + x as i32, top + y as i32);
                            if *ink > 0 && x >= 0 && y >= 0 && (x as usize) < row && (y as usize) < p.len() / row {
                                lay(&mut p[y as usize * row + x as usize], w.colour, *ink as f32 / 255.0);
                            }
                        }
                    }
                }
            }
        });
        // SAFETY: a layer takes a surface as its contents.
        unsafe { self.layer.setContents(Some(&*(CFRetained::as_ptr(&to).as_ptr() as *const AnyObject))) };
    }
}

/// A colour over what is there, for this share of the pixel. Blue, green, red, alpha, all multiplied by it, as the window server takes them.
fn lay(to: &mut u32, [r, g, b, a]: Colour, share: f32) {
    let share = a * share;
    let (old, new) = (to.to_le_bytes(), [b, g, r, 1.0]);
    *to = u32::from_le_bytes(std::array::from_fn(|i| (new[i] * share * 255.0 + old[i] as f32 * (1.0 - share)).round() as u8));
}

/// Bars that go by (`gauge::Row`), in pictures side by side. The window server moves the layer they are all in, which takes it 0.57
/// million instructions a frame for 330 bars, 0.47 of them for moving anything at all. With the same bars as shapes it was 23 to 30 (M1,
/// Core Animation's own renderer). We write each bar once into the picture's memory, beyond the edge where nobody sees it yet: a few thousand
/// pixels. Core Graphics took 1 ms for the picture it is in, fifteen times a second.
struct Strip {
    layer: Retained<CALayer>,
    /// By number.
    parts: Vec<(i64, Retained<CALayer>, CFRetained<IOSurfaceRef>)>,
    /// Device pixels of a part, and bars.
    size: (u32, u32),
    each: i64,
    /// The last bar that was drawn, and in which look.
    drawn: (i64, u32),
    /// The part at the layer's left edge: numbers stay small however long it goes on.
    first: i64,
    /// Where it was told to go, and from when to when it does.
    motion: (f64, f64, Option<Instant>),
    until: Option<Instant>,
}

/// Device pixels of a part, more or less: a whole number of bars.
const PART: f64 = 256.0;

/// Seconds that a row goes on by itself. It has to be told again before, or it stands still.
const GOES_ON: f64 = 30.0;

/// Writes a bar's pieces over each other at `left`, `wide` pixels wide. `scale`: pixels for one of the bar's.
fn draw_bar(s: &IOSurfaceRef, left: usize, wide: usize, bar: &Pieces, scale: f32) {
    pixels(s, |p, row| {
        let high = p.len() / row;
        for (from, to, c) in bar {
            let (top, end) = ((from * scale).round().max(0.0) as usize, ((to * scale).round().max(0.0) as usize).min(high));
            let long = end.saturating_sub(top);
            for y in 0..long {
                let ends = y < wide.div_ceil(2) || y + wide.div_ceil(2) >= long;
                for (x, to) in p[(top + y) * row..][..row].iter_mut().skip(left).take(wide).enumerate() {
                    lay(to, *c, if ends { covered(x, y, wide as f32, long as f32) } else { 1.0 });
                }
            }
        }
    });
}

impl Strip {
    fn new(parent: &CALayer, size: (u32, u32), each: i64, look: u32) -> Strip {
        let layer = CALayer::new();
        layer.setAnchorPoint(CGPoint { x: 0.0, y: 0.0 });
        parent.addSublayer(&layer);
        Strip { layer, parts: Vec::new(), size, each, drawn: (i64::MIN, look), first: 0, motion: (0.0, 0.0, None), until: None }
    }

    /// Draws the bars that are new, and lets it go by.
    fn show(&mut self, row: &Row, k: (f64, f64), scale: f64, change: &mut Change) {
        let (now, size, each) = (Instant::now(), self.size, self.each);
        // What has gone by can be used again at the other end; its layer as well.
        let first = (row.place(now) / (each as f64 * row.pitch)).floor() as i64;
        let first = first.max(row.bars[0].0.div_euclid(each));
        let last = row.bars[row.bars.len() - 1].0.div_euclid(each).max(first);
        if self.drawn.1 != row.look {
            self.drawn = (i64::MIN, row.look);
        }
        let anew = self.drawn.0 == i64::MIN;
        let place = |n: i64| cg(Rect::from_origin_size(((n - first) as f64 * size.0 as f64, 0.0), (size.0 as f64, size.1 as f64)), scale);
        let moved = std::mem::replace(&mut self.first, first) != first;
        let mut free: Vec<_> = self.parts.extract_if(.., |p| anew || p.0 < first || p.0 > last).collect();
        if moved || !free.is_empty() {
            change.begin();
        }
        if moved {
            self.parts.iter().for_each(|(n, l, _)| l.setFrame(place(*n)));
        }
        for n in first..=last {
            if self.parts.iter().any(|p| p.0 == n) {
                continue;
            }
            change.begin();
            let (_, layer, picture) = match free.pop() {
                Some(p) => {
                    pixels(&p.2, |p, _| p.fill(0));
                    p
                }
                None => {
                    let Some(picture) = surface(size.0, size.1) else { continue };
                    let layer = CALayer::new();
                    // SAFETY: constants of the framework; a layer takes a surface as its contents. Whole pixels at every frame: the bars
                    // stay sharp on their way.
                    unsafe {
                        layer.setMagnificationFilter(kCAFilterNearest);
                        layer.setMinificationFilter(kCAFilterNearest);
                        layer.setContents(Some(&*(CFRetained::as_ptr(&picture).as_ptr() as *const AnyObject)));
                    }
                    self.layer.addSublayer(&layer);
                    (n, layer, picture)
                }
            };
            layer.setFrame(place(n));
            self.parts.push((n, layer, picture));
        }
        free.into_iter().for_each(|p| p.1.removeFromSuperlayer());
        // All that were drawn lie before them.
        let from = row.bars.partition_point(|b| b.0 <= self.drawn.0);
        for (n, bar) in row.bars.range(from..) {
            let (part, at) = (n.div_euclid(each), n.rem_euclid(each) as f64 * row.pitch * k.0);
            if let Some((.., picture)) = self.parts.iter().find(|p| p.0 == part) {
                draw_bar(picture, at.round() as usize, (row.wide * k.0).round().max(1.0) as usize, bar, k.1 as f32);
            }
            self.drawn.0 = *n;
        }
        let motion = (row.at, row.speed, row.since);
        if !moved && self.motion == motion && self.until.is_none_or(|u| u > now) {
            return;
        }
        change.begin();
        let x = |t: Instant| ((first * each) as f64 * row.pitch - row.place(t)) * k.0 / scale;
        let key = ns_string!("row");
        if row.speed == 0.0 {
            self.layer.removeAnimationForKey(key);
            self.layer.setPosition(CGPoint { x: x(now), y: 0.0 });
            self.until = None;
        } else {
            let end = now + Duration::from_secs_f64(GOES_ON);
            let way = CABasicAnimation::animationWithKeyPath(Some(ns_string!("position.x")));
            // SAFETY: numbers, as the key asks for.
            unsafe {
                way.setFromValue(Some(&NSNumber::new_f64(x(now))));
                way.setToValue(Some(&NSNumber::new_f64(x(end))));
            }
            way.setDuration(GOES_ON);
            way.setBeginTime(self.layer.convertTime_fromLayer(CACurrentMediaTime(), None));
            self.layer.setPosition(CGPoint { x: x(end), y: 0.0 });
            self.layer.addAnimation_forKey(&way, Some(key));
            self.until = Some(end);
        }
        self.motion = motion;
    }
}

impl Board {
    /// Empty layers for all that its gauge describes.
    fn new(slot: usize, known: Known, k: (f64, f64), scale: f64, res: &Resources) -> Board {
        let layer = CALayer::new();
        let points = |r: Rect| cg(Rect::new(r.x0 * k.0, r.y0 * k.1, r.x1 * k.0, r.y1 * k.1), scale);
        let gauge = held(&known.0);
        let bars = gauge.bars.iter().map(|b| {
            let (l, place) = (CALayer::new(), points(b.area));
            l.setMasksToBounds(true);
            l.setCornerRadius(place.size.width.min(place.size.height) / 2.0);
            // Its beginning stays where it is.
            l.setAnchorPoint(CGPoint { x: 0.0, y: if stands(b) { 1.0 } else { 0.0 } });
            l.setPosition(CGPoint { x: place.origin.x, y: place.origin.y + if stands(b) { place.size.height } else { 0.0 } });
            match b.colours[..] {
                [(_, c)] => l.setBackgroundColor(Some(&colour(c))),
                _ => {
                    let g = CAGradientLayer::new();
                    g.setFrame(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: place.size });
                    let (from, to) = if stands(b) { ((0.5, 1.0), (0.5, 0.0)) } else { ((0.0, 0.5), (1.0, 0.5)) };
                    g.setStartPoint(CGPoint { x: from.0, y: from.1 });
                    g.setEndPoint(CGPoint { x: to.0, y: to.1 });
                    let all: Vec<_> = b.colours.iter().map(|s| colour(s.1)).collect();
                    // SAFETY: Core Foundation's objects are objects of Objective-C, too. Colours, as the layer asks for.
                    unsafe {
                        let all: Vec<&AnyObject> = all.iter().map(|c| &*(CFRetained::as_ptr(c).as_ptr() as *const AnyObject)).collect();
                        g.setColors(Some(&NSArray::from_slice(&all)));
                    }
                    g.setLocations(Some(&NSArray::from_retained_slice(&b.colours.iter().map(|s| NSNumber::new_f32(s.0)).collect::<Vec<_>>())));
                    l.addSublayer(&g);
                }
            }
            l.setBounds(filled(b, 0.0, k, scale));
            layer.addSublayer(&l);
            (l, 0, 0.0)
        }).collect();
        let discs = gauge.discs.iter().map(|d| {
            let (l, r) = (CALayer::new(), d.radius);
            l.setFrame(points(Rect::new(d.at.x - r, d.at.y - r, d.at.x + r, d.at.y + r)));
            l.setCornerRadius(l.bounds().size.width / 2.0);
            l.setBackgroundColor(Some(&colour(d.colour)));
            layer.addSublayer(&l);
            (l, 0, 1.0)
        }).collect();
        let curve = gauge.curve.as_ref().map(|c| {
            let (cut, place) = (CALayer::new(), points(c.area));
            cut.setMasksToBounds(true);
            // The line may lie on the lower edge.
            cut.setFrame(CGRect { size: CGSize { height: place.size.height + 1.0, ..place.size }, ..place });
            let s = CAShapeLayer::new();
            s.setFrame(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: place.size });
            s.setContentsScale(scale);
            s.setFillColor(graded(&c.colours, place.size.height).as_deref());
            s.setStrokeColor(Some(&colour(c.line)));
            s.setLineWidth(c.wide * k.1 / scale);
            s.setHidden(true);
            cut.addSublayer(&s);
            layer.addSublayer(&cut);
            (s, 0, Vec::new(), None)
        });
        let words = Writing::new(&gauge.words, k, scale, res);
        words.iter().for_each(|w| layer.addSublayer(&w.layer));
        drop(gauge);
        Board { slot, known, layer, k, scale, bars, discs, curve, words, strip: None }
    }

    /// Whether this is what the canvas shows now, and as large.
    fn is(&self, known: &Known, k: (f64, f64), scale: f64) -> bool {
        self.known.1 == known.1 && self.k == k && self.scale == scale
    }

    /// Has the layers show `values`, within `seconds`.
    fn show(&mut self, seconds: f64, ways: Option<&Ways>, change: &mut Change) {
        let (k, scale, known) = (self.k, self.scale, self.known.0.clone());
        let gauge = held(&known);
        let (values, jumps) = (&gauge.values, gauge.jumps);
        let ways = ways.filter(|_| seconds > 0.0);
        for ((l, moving, was), (b, share)) in self.bars.iter_mut().zip(gauge.bars.iter().zip(&values.bars)) {
            let last = std::mem::replace(was, *share);
            if last == *share {
                continue;
            }
            change.begin();
            let to = filled(b, *share, k, scale);
            match ways.filter(|_| !jumps) {
                // SAFETY: plain numbers.
                Some(w) => go(l, &w.bounds, unsafe { &NSValue::valueWithRect(to) }, seconds, moving, || l.setBounds(filled(b, last, k, scale))),
                None => {
                    stand(l, moving);
                    l.setBounds(to);
                }
            }
        }
        for ((l, moving, was), share) in self.discs.iter_mut().zip(&values.discs) {
            let last = std::mem::replace(was, *share);
            if last == *share {
                continue;
            }
            change.begin();
            let of = |share: f64| CGAffineTransform { a: share, b: 0.0, c: 0.0, d: share, tx: 0.0, ty: 0.0 };
            match ways {
                Some(w) => go(l, &w.size, &NSNumber::new_f64(*share), seconds, moving, || l.setAffineTransform(of(last))),
                None => {
                    stand(l, moving);
                    l.setAffineTransform(of(*share));
                }
            }
        }
        if let (Some((s, moving, was, last)), Some(c)) = (&mut self.curve, &gauge.curve) {
            if *was != values.curve {
                change.begin();
                let seen = !values.curve.is_empty();
                if was.is_empty() == seen {
                    s.setHidden(!seen);
                }
                if seen {
                    let to = path(&values.curve, s.bounds().size, c.wide * k.1 / scale);
                    // From nothing, or from one with other points, there is no way.
                    match ways.filter(|_| was.len() == values.curve.len()) {
                        // SAFETY: Core Foundation's objects are objects of Objective-C, too.
                        Some(w) => go(s, &w.path, unsafe { &*(&raw const *to).cast::<AnyObject>() }, seconds, moving, || s.setPath(last.as_deref().map(|p| &**p))),
                        None => {
                            stand(s, moving);
                            s.setPath(Some(&to));
                        }
                    }
                    *last = Some(to);
                }
                was.clone_from(&values.curve);
            }
        }
        if let Some(w) = self.words.as_mut().filter(|w| w.says != values.words) {
            change.begin();
            w.show(&gauge.words, &values.words, k);
        }
        let row = &values.row;
        if row.bars.is_empty() || row.pitch <= 0.0 {
            if let Some(s) = self.strip.take() {
                change.begin();
                s.layer.removeFromSuperlayer();
            }
            return;
        }
        let each = (PART / (row.pitch * k.0)).round().max(1.0) as i64;
        let size = ((each as f64 * row.pitch * k.0).round().max(1.0) as u32, (self.layer.bounds().size.height * scale).round().max(1.0) as u32);
        if self.strip.as_ref().is_none_or(|s| s.size != size || s.each != each) {
            change.begin();
            if let Some(s) = self.strip.replace(Strip::new(&self.layer, size, each, row.look)) {
                s.layer.removeFromSuperlayer();
            }
        }
        if let Some(s) = &mut self.strip {
            s.show(row, k, scale, change);
        }
    }

    fn surfaces(&self) -> impl Iterator<Item = &CFRetained<IOSurfaceRef>> {
        self.words.iter().flat_map(|w| &w.pictures).chain(self.strip.iter().flat_map(|s| s.parts.iter().map(|p| &p.2)))
    }
}

fn stands(b: &Bar) -> bool {
    b.area.height() > b.area.width()
}

/// The bounds of a bar's layer that show this share of it: of a standing one the lower part.
fn filled(b: &Bar, share: f64, k: (f64, f64), scale: f64) -> CGRect {
    let (w, h, share) = (b.area.width() * k.0, b.area.height() * k.1, share.clamp(0.0, 1.0));
    cg(if stands(b) { Rect::new(0.0, h * (1.0 - share), w, h) } else { Rect::new(0.0, 0.0, w * share, h) }, scale)
}

/// A live canvas with a gauge is in the page's picture: in `holder`, `all` device pixels of it, which are `size` of the canvas's.
pub fn seat(slot: usize, known: Known, holder: &CALayer, all: Rect, size: (f64, f64), scale: f64, res: &Resources) {
    static BEGUN: OnceLock<()> = OnceLock::new();
    BEGUN.get_or_init(|| {
        let made = std::thread::Builder::new().name("meters".into()).stack_size(128 * 1024).spawn(run);
        let _ = THREAD.set(made.expect("a thread").thread().clone());
        gauge::on_ring(wake);
    });
    let k = (all.width() / size.0.max(1.0), all.height() / size.1.max(1.0));
    let mut boards = held(&BOARDS);
    let at = match boards.iter().position(|b| b.slot == slot) {
        Some(i) if boards[i].is(&known, k, scale) => i,
        old => {
            if let Some(i) = old {
                boards.swap_remove(i).layer.removeFromSuperlayer();
            }
            boards.push(Board::new(slot, known, k, scale, res));
            boards.len() - 1
        }
    };
    let b = &mut boards[at];
    let (new, place) = (b.layer.superlayer().is_none(), cg(all, scale));
    if new || b.layer.frame() != place {
        b.layer.setFrame(place);
    }
    if new {
        holder.addSublayer(&b.layer);
        b.show(0.0, None, &mut Change(false));
        wake();
    }
}

/// It is not in the picture any more, or has no gauge.
pub fn leave(slot: usize) {
    let mut boards = held(&BOARDS);
    if let Some(i) = boards.iter().position(|b| b.slot == slot) {
        boards.swap_remove(i).layer.removeFromSuperlayer();
    }
}

pub fn with_surfaces(mut f: impl FnMut(&CFRetained<IOSurfaceRef>)) {
    held(&BOARDS).iter().flat_map(Board::surfaces).for_each(&mut f);
}

/// Whether the window server has something to move many times a second.
pub fn moving() -> bool {
    gauge::pace().is_some_and(|p| p.sounds && p.gap < 0.25) && !held(&BOARDS).is_empty()
}

fn wake() {
    if let Some(t) = THREAD.get() {
        t.unpark();
    }
}

/// The thread: looks at the sound, and sleeps until the next time.
fn run() {
    extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    }
    /// As the main thread has it: what it does is seen.
    const USER_INTERACTIVE: u32 = 0x21;
    // SAFETY: of this thread.
    unsafe { pthread_set_qos_class_self_np(USER_INTERACTIVE, 0) };
    let ways = Ways::new();
    let (mut last, mut next, mut wrote) = (Instant::now(), None::<Instant>, None::<Instant>);
    loop {
        let now = Instant::now();
        // Rung for before it is time: what the page changed is shown, the sound waits for its turn.
        let Some(pace) = gauge::pace() else {
            autoreleasepool(|_| show_all(&ways, None));
            next = None;
            std::thread::park();
            continue;
        };
        if let Some(wait) = next.map(|n| n.saturating_duration_since(now)).filter(|w| !w.is_zero()) {
            autoreleasepool(|_| show_all(&ways, None));
            std::thread::park_timeout(wait);
            continue;
        }
        let gap = if pace.sounds && gauge::quiet() { pace.gap.max(0.1) } else { pace.gap };
        let words = wrote.is_none_or(|t| now.duration_since(t).as_millis() >= 190);
        if words {
            wrote = Some(now);
        }
        let look = Look { at: now, since: now.duration_since(last).as_secs_f64().min(0.2), gap, glides: pace.glides, sounds: pace.sounds, words: words || !pace.sounds };
        last = now;
        LOOKS.fetch_add(1, Relaxed);
        let again = autoreleasepool(|_| show_all(&ways, Some(&look)));
        // By the clock, not by the end of this look: else each would come later than the one before.
        let again = if pace.sounds { Some(gap) } else { again };
        next = again.map(|s| next.map_or(now, |n| n + Duration::from_secs_f64(s)).max(now + Duration::from_secs_f64(0.5 * s)));
        match next {
            Some(n) => std::thread::park_timeout(n.saturating_duration_since(Instant::now())),
            None => std::thread::park(),
        }
    }
}

/// Reads all gauges, if there is a `look`, and shows what is new. Returns after how many seconds one wants to be asked again.
fn show_all(ways: &Ways, look: Option<&Look>) -> Option<f64> {
    let mut boards = held(&BOARDS);
    let (mut change, mut again) = (Change::default(), None::<f64>);
    for b in boards.iter_mut() {
        if let Some(look) = look {
            let mut g = held(&b.known.0);
            let g = &mut *g;
            if let Some(read) = &mut g.read {
                let wants = read(look, &mut g.values);
                again = wants.map(|w| again.map_or(w, |a| a.min(w))).or(again);
            }
        }
        b.show(look.filter(|l| l.glides).map_or(0.0, |l| l.gap), Some(ways), &mut change);
    }
    again
}

/// For checks: what the gauge of a canvas shows now.
pub fn shown<T>(slot: usize, f: impl FnOnce(&Values) -> T) -> Option<T> {
    held(&BOARDS).iter().find(|b| b.slot == slot).map(|b| f(&held(&b.known.0).values))
}
