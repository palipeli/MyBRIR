//! What the menu of the menu bar's item has besides macOS's own entries: the stack of effects, whose lines can be switched while the menu
//! stays open, and a small spectrum with the levels of both sides. All of it is made when the menu opens and goes after it has closed.

use std::cell::Cell;

use mac_core::scope::Analyser;
use objc2::{define_class, msg_send, rc::{Retained, Weak}, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{kCGColorSpaceSRGB, CGColorSpace};
use objc2_foundation::*;
use objc2_metal::*;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer, CATransaction};

use crate::menu::Menus;

/// Where macOS begins the texts of a menu and its check marks, what it leaves at the right, how high its entries are, and by how much one
/// that belongs to another is moved.
pub const TEXT: f64 = 24.0;
const MARK: f64 = 8.0;
const RIGHT: f64 = 14.0;
const LINE: f64 = 22.0;
const INDENT: f64 = 13.0;
/// What macOS leaves beside the longest text of its own entries, with a column for marks and one for "⌘Q" (measured, macOS 15).
const BESIDE: f64 = 86.0;
/// Of the menu itself (owner, 2027-01-01: a third less than it was). The stack's own menu is as wide as its names.
pub const WIDTH: f64 = 236.0;
/// What macOS adds to a view's width in a menu that has entries with an arrow or a key, and then stretches the view by.
const ADDED: f64 = 10.0;

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } }
}

pub struct Place {
    menus: Weak<Menus>,
    /// Which line of the stack.
    at: usize,
    pressed: Cell<bool>,
}

define_class!(
    // SAFETY: NSView has no rules for a subclass that only hears the mouse.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Place]
    pub struct Line;

    unsafe impl NSObjectProtocol for Line {}

    impl Line {
        /// Not only when it is let go: that is a tenth of a second later.
        #[unsafe(method(mouseDown:))]
        fn down(&self, _: &NSEvent) {
            self.ivars().pressed.set(true);
            self.switch();
        }
        /// The pointer may have been pressed on the menu bar, and let go here.
        #[unsafe(method(mouseUp:))]
        fn up(&self, _: &NSEvent) {
            if !self.ivars().pressed.replace(false) {
                self.switch();
            }
        }
        /// VoiceOver.
        #[unsafe(method(accessibilityPerformPress))]
        fn press(&self) -> bool {
            self.switch();
            true
        }
    }
);

impl Line {
    fn switch(&self) {
        if let Some(m) = self.ivars().menus.load() {
            m.switch(self.ivars().at);
        }
    }
}

fn label(mtm: MainThreadMarker, text: &str, font: &NSFont, frame: CGRect) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(font));
    l.setFrame(frame);
    l
}

/// A text that is too long for the menu ends in an ellipsis there.
pub fn cut(mtm: MainThreadMarker, text: &str) -> String {
    let l = label(mtm, "", &NSFont::menuFontOfSize(0.0), CGRect::default());
    let fits = |t: &str| {
        l.setStringValue(&NSString::from_str(t));
        // 2 points at each side are the label's own.
        l.intrinsicContentSize().width - 4.0 <= WIDTH - BESIDE
    };
    if fits(text) {
        return text.into();
    }
    let all: Vec<char> = text.chars().collect();
    let first = |n: usize| {
        let t: String = all[..n].iter().collect();
        // Not "Capturing all apps · to…".
        let t = t.trim_end_matches([' ', '·']);
        t.strip_suffix(" · to").unwrap_or(t).to_string() + "…"
    };
    let (mut low, mut high) = (0, all.len());
    while high - low > 1 {
        let n = (low + high) / 2;
        if fits(&first(n)) { low = n } else { high = n }
    }
    first(low)
}

/// A filled shape in a colour of the system, which follows light and dark by itself.
fn plate(mtm: MainThreadMarker, frame: CGRect, colour: &NSColor, radius: f64) -> Retained<NSBox> {
    let b = NSBox::initWithFrame(mtm.alloc(), frame);
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    b.setBorderWidth(0.0);
    b.setCornerRadius(radius);
    b.setFillColor(colour);
    b
}

/// What a line of the stack switches.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    /// By its number in the preset.
    Effect(usize),
    /// All of them, on or off.
    All(bool),
}

/// An entry as macOS draws its own, but a click does not close the menu.
pub struct StackRow {
    pub what: What,
    pub view: Retained<Line>,
    name: Retained<NSTextField>,
    mark: Option<Retained<NSImageView>>,
    /// It is on, and its section, too.
    now: Cell<(bool, bool)>,
    lit: Cell<bool>,
}

/// The check mark, one for all lines.
pub fn check_mark() -> Option<Retained<NSImage>> {
    let i = NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("checkmark"), None)?;
    // SAFETY: a constant of the framework.
    i.imageWithSymbolConfiguration(&NSImageSymbolConfiguration::configurationWithPointSize_weight(11.0, unsafe { NSFontWeightBold }))
}

/// Under the line where the pointer or the arrow keys are: one, which goes from line to line.
pub fn light(mtm: MainThreadMarker) -> Retained<NSBox> {
    let b = plate(mtm, rect(5.0, 0.0, WIDTH - 10.0, LINE), &NSColor::selectedContentBackgroundColor(), 5.0);
    b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    b
}

impl StackRow {
    /// `at`: which line it is, for `Menus::switch`. `mark`: as `check_mark` makes it.
    pub fn new(mtm: MainThreadMarker, title: &str, what: What, inside: bool, at: usize, menus: &Menus, mark: Option<&NSImage>) -> StackRow {
        let left = if inside { INDENT } else { 0.0 };
        let view = Line::alloc(mtm).set_ivars(Place { menus: Weak::from(menus), at, pressed: Cell::new(false) });
        // SAFETY: NSView's initializer.
        let view: Retained<Line> = unsafe { msg_send![super(view), initWithFrame: rect(0.0, 0.0, WIDTH, LINE)] };
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let from = TEXT + left;
        // A label's text begins 2 points into its frame.
        let name = label(mtm, title, &NSFont::menuFontOfSize(0.0), rect(from - 2.0, 3.0, WIDTH - RIGHT - from + 2.0, 16.0));
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        name.setAccessibilityElement(false);
        view.addSubview(&name);
        let mark = mark.filter(|_| matches!(what, What::Effect(_))).map(|i| {
            let m = NSImageView::imageViewWithImage(i, mtm);
            m.setFrame(rect(MARK + left, 4.0, 14.0, 14.0));
            m.setAccessibilityElement(false);
            view.addSubview(&m);
            m
        });
        view.setAccessibilityElement(true);
        // SAFETY: constants of the framework.
        view.setAccessibilityRole(Some(unsafe { if mark.is_some() { NSAccessibilityCheckBoxRole } else { NSAccessibilityButtonRole } }));
        view.setAccessibilityLabel(Some(&NSString::from_str(title)));
        StackRow { what, view, name, mark, now: Cell::new((false, true)), lit: Cell::new(false) }
    }

    /// How wide the menu has to be for it. Asked for its intrinsic size, a label says up to 4 points too few and cuts its text off; its cell
    /// says 1 too few (measured, macOS 15).
    pub fn wide(&self) -> f64 {
        let text = self.name.cell().map_or(0.0, |c| c.cellSize().width);
        self.name.frame().origin.x + text + 2.0 + RIGHT
    }

    fn paint(&self) {
        let (on, counts) = self.now.get();
        // Of an effect whose section is off nothing is heard, whatever its own mark says.
        let colour = if self.lit.get() { NSColor::selectedMenuItemTextColor() } else if counts { NSColor::labelColor() } else { NSColor::tertiaryLabelColor() };
        self.name.setTextColor(Some(&colour));
        if let Some(m) = &self.mark {
            m.setContentTintColor(Some(&colour));
            m.setHidden(!on);
        }
    }

    /// Whether it is on, and its section, too.
    pub fn set(&self, on: bool, counts: bool) {
        if self.now.replace((on, counts)) != (on, counts) {
            self.paint();
            // SAFETY: a number is what a check box has.
            unsafe { self.view.setAccessibilityValue(Some(&NSNumber::new_bool(on))) };
        }
    }

    /// Before it is shown for the first time.
    pub fn begin(&self, on: bool, counts: bool) {
        self.now.set((on, counts));
        self.paint();
        // SAFETY: as above.
        unsafe { self.view.setAccessibilityValue(Some(&NSNumber::new_bool(on))) };
    }

    pub fn light(&self, plate: Option<&NSBox>) {
        if self.lit.replace(plate.is_some()) != plate.is_some() {
            self.paint();
        }
        if let Some(p) = plate {
            let mut f = p.frame();
            f.size.width = self.view.bounds().size.width - 10.0;
            p.setFrame(f);
            self.view.addSubview_positioned_relativeTo(p, NSWindowOrderingMode::Below, None);
        }
    }

    /// For checks: on, heard, under the pointer.
    pub fn state(&self) -> (bool, bool, bool) {
        (self.now.get().0, self.now.get().1, self.lit.get())
    }
}

/// Broad ones: half an octave each. Fewer say as much in so small a picture (owner, 2027-01-01).
const BARS: usize = 20;
/// Enough for the lowest of them, and a fourth of the page's.
const POINTS: usize = 2048;
const LOW: f32 = 30.0;
const HIGH: f32 = 18000.0;
const SPECTRUM: f64 = 40.0;
const TRACK: f64 = 4.0;
/// Where the levels of both sides are, from below; the spectrum begins 11 above the first.
const SIDES: [f64; 2] = [16.0, 6.0];
/// The part with something that moves.
const LOWEST: f64 = SIDES[1];
const DRAWN: f64 = SIDES[0] + 11.0 + SPECTRUM - LOWEST;
/// Pixels a point, also on a display with fewer: macOS makes it smaller there.
const SCALE: f64 = 2.0;
/// What the levels show, in dB.
const FLOOR: f32 = -60.0;

/// The highest number, or the highest without its sign: four at once.
fn highest<const SIZE: bool>(x: &[f32]) -> f32 {
    use simd::*;
    let size = |v: v128| if SIZE { f32x4_abs(v) } else { v };
    let (fours, rest) = x.as_chunks::<4>();
    let mut most = f32x4_splat(f32::NEG_INFINITY);
    for four in fours {
        // SAFETY: four numbers are there.
        most = f32x4_pmax(most, size(unsafe { v128_load(four.as_ptr().cast()) }));
    }
    let most = f32x4_extract_lane::<0>(most).max(f32x4_extract_lane::<1>(most)).max(f32x4_extract_lane::<2>(most)).max(f32x4_extract_lane::<3>(most));
    rest.iter().fold(most, |m, x| m.max(if SIZE { x.abs() } else { *x }))
}

/// What is there only once something plays.
struct Reader {
    analyser: Analyser,
    bins: Vec<f32>,
    side: Vec<f32>,
    /// Of each bar: its first bin, the share of the next one or how many more, and what is added in dB.
    parts: Vec<(usize, f32, usize, f32)>,
}

pub struct Meter {
    pub view: Retained<NSView>,
    /// `None`: it could not be made, which was said.
    board: Option<Board>,
    reader: Option<Reader>,
    high: [f32; BARS],
    level: [f32; 2],
    /// Nothing but the resting state is shown.
    pub rests: bool,
}

impl Meter {
    pub fn new(mtm: MainThreadMarker, accent: [u8; 3]) -> Meter {
        let height = 2.0 * 10.0 + SPECTRUM + 13.0;
        let view = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, WIDTH, height));
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        view.setWantsLayer(true);
        view.setAccessibilityElement(true);
        // SAFETY: a constant of the framework.
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityImageRole }));
        view.setAccessibilityLabel(Some(&NSString::from_str("Spectrum and level of what plays")));
        // SAFETY: a constant of the framework.
        let small = NSFont::monospacedDigitSystemFontOfSize_weight(9.0, unsafe { NSFontWeightMedium });
        for i in 0..2 {
            let y = SIDES[i];
            let l = label(mtm, ["L", "R"][i], &small, rect(TEXT - 14.0, y - 4.0, 12.0, 12.0));
            l.setAlignment(NSTextAlignment::Center);
            l.setTextColor(Some(&NSColor::secondaryLabelColor()));
            l.setAccessibilityElement(false);
            view.addSubview(&l);
            let track = plate(mtm, rect(TEXT, y, WIDTH - TEXT - RIGHT, TRACK), &NSColor::quaternaryLabelColor(), TRACK / 2.0);
            track.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            view.addSubview(&track);
        }
        let board = Board::new(accent).map_err(|e| eprintln!("the menu's meter: {e}")).ok();
        if let (Some(b), Some(layer)) = (&board, view.layer()) {
            // Over the tracks, which are views.
            b.layer.setZPosition(1.0);
            layer.addSublayer(&b.layer);
        }
        let mut m = Meter { view, board, reader: None, high: [0.0; BARS], level: [0.0; 2], rests: true };
        m.draw();
        // Drawn for the width it will have: at rest it is not drawn again.
        m.view.setFrameSize(CGSize { width: WIDTH - ADDED, height });
        m
    }

    /// One look at what plays. `seconds` since the last one; `rate` is that of the output, or `None` after the end.
    pub fn look(&mut self, rate: Option<f64>, seconds: f32) {
        let (mut high, mut level) = ([0f32; BARS], [0f32; 2]);
        if let Some(rate) = rate {
            let r = self.reader.get_or_insert_with(|| Reader::new(rate));
            // The smoothing is that of the bars.
            r.analyser.read(0.0, &mut r.bins);
            for (h, &(at, share, more, add)) in high.iter_mut().zip(&r.parts) {
                let db = if more == 0 { r.bins[at] + share * (r.bins[at + 1] - r.bins[at]) } else { highest::<false>(&r.bins[at..=at + more]) };
                *h = ((db + add + 80.0) / 62.0).clamp(0.0, 1.0);
            }
            for (i, l) in level.iter_mut().enumerate() {
                page::levels(i == 1, &mut r.side);
                let peak = highest::<true>(&r.side);
                *l = (1.0 - 20.0 * peak.max(1e-6).log10() / FLOOR).clamp(0.0, 1.0);
            }
        }
        // Up at once, down in half a second or so. A silent one ends exactly at 0.
        let fall = |old: f32, new: f32, by: f32| if new >= old { new } else { (old - by * seconds).max(new) };
        self.high.iter_mut().zip(high).for_each(|(o, n)| *o = fall(*o, n, 1.8));
        self.level.iter_mut().zip(level).for_each(|(o, n)| *o = fall(*o, n, 0.9));
        let rests = self.high.iter().chain(&self.level).all(|x| *x == 0.0);
        if !(rests && self.rests) {
            self.rests = rests;
            self.draw();
        }
    }

    fn draw(&mut self) {
        let Some(board) = &self.board else { return };
        let wide = self.view.bounds().size.width - TEXT - RIGHT;
        board.fit(rect(TEXT, LOWEST, wide, DRAWN));
        let (wide, scale) = ((wide * SCALE) as f32, SCALE as f32);
        // At rest a line of dots.
        let (step, room) = ((wide + 2.0 * scale) / BARS as f32, (SPECTRUM - 1.0) as f32);
        let bar = |i: usize| {
            let from = (i as f32 * step).round();
            [from, ((SIDES[0] - LOWEST + 11.0) * SCALE) as f32, ((i + 1) as f32 * step).round() - from - 2.0 * scale, scale * (1.0 + room * self.high[i])]
        };
        let side = |i: usize| [0.0, ((SIDES[i] - LOWEST) * SCALE) as f32, wide * self.level[i], TRACK as f32 * scale];
        let plates: [Plate; BARS + 2] = std::array::from_fn(|i| if i < BARS { (bar(i), false) } else { (side(i - BARS), true) });
        if let Err(e) = board.draw(&plates) {
            eprintln!("the menu's meter: {e}");
            self.board = None;
        }
    }
}

/// The meter's own small picture. With Core Animation's shapes or layers each look is a transaction that costs the window server ten times as
/// much as it costs to show one of Metal's pictures (figures in AGENTS.md). Nothing is drawn by the GPU: some dozen rectangles are written
/// into the picture's memory, which both share, faster than a command for them is made, and there is no shader to compile when the menu opens.
struct Board {
    layer: Retained<CAMetalLayer>,
    /// As the window server takes it: blue, green, red, alpha.
    colour: [u8; 4],
}

/// A filled rectangle with its lower left corner, in pixels from below; `round`: at its ends.
type Plate = ([f32; 4], bool);

impl Board {
    fn new(accent: [u8; 3]) -> Result<Board, String> {
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&*MTLCreateSystemDefaultDevice().ok_or("there is no GPU")?));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // We write into it ourselves.
        layer.setFramebufferOnly(false);
        // SAFETY: a constant of the framework.
        layer.setColorspace(CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).as_deref());
        layer.setOpaque(false);
        layer.setContentsScale(SCALE);
        // One is shown, one waits for the display, and one is free: with two the menu stood still for 2 ms at each look.
        layer.setMaximumDrawableCount(3);
        let [r, g, b] = accent;
        Ok(Board { layer, colour: [b, g, r, 255] })
    }

    /// The menu can be wider than what we ask for.
    fn fit(&self, frame: CGRect) {
        if self.layer.frame() != frame {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.layer.setFrame(frame);
            self.layer.setDrawableSize(CGSize { width: (frame.size.width * SCALE).round(), height: (frame.size.height * SCALE).round() });
            CATransaction::commit();
        }
    }

    fn draw(&self, plates: &[Plate]) -> Result<(), String> {
        // None while the last ones still wait to be shown: the next look comes soon.
        let Some(picture) = self.layer.nextDrawable() else { return Ok(()) };
        let surface = picture.texture().iosurface().ok_or("the picture has no memory of its own")?;
        crate::live::pixels(&surface, |to, row| {
            to.fill(0);
            plates.iter().for_each(|(r, round)| fill(to, row, *r, *round, self.colour));
        });
        picture.present();
        Ok(())
    }
}

/// Writes a rectangle over nothing else. Its edges lie between pixels; the ends may be round.
fn fill(to: &mut [u32], row: usize, [x, y, w, h]: [f32; 4], round: bool, colour: [u8; 4]) {
    let high = to.len() / row;
    let (left, right) = ((x.round().max(0.0) as usize).min(row), ((x + w).round().max(0.0) as usize).min(row));
    let (low, top) = (y.round().max(0.0) as usize, ((y + h).round().max(0.0) as usize).min(high));
    let (wide, tall, whole) = (right.saturating_sub(left), top.saturating_sub(low), u32::from_le_bytes(colour));
    for n in 0..tall {
        let line = &mut to[(high - 1 - low - n) * row..][left..right];
        line.fill(whole);
        if round {
            let ends = tall.div_ceil(2).min(wide);
            for i in (0..ends).chain(wide - ends..wide) {
                let share = crate::live::covered(i, n, wide as f32, tall as f32);
                line[i] = u32::from_le_bytes(colour.map(|c| (c as f32 * share).round() as u8));
            }
        }
    }
}

impl Reader {
    fn new(rate: f64) -> Reader {
        let bin = |f: f32| f * POINTS as f32 / rate as f32;
        let edge = |i: usize| LOW * (HIGH / LOW).powf(i as f32 / BARS as f32);
        let parts = (0..BARS).map(|i| {
            let (lo, hi) = (bin(edge(i)), bin(edge(i + 1)));
            let (first, last) = (lo.ceil() as usize, (hi.ceil() as usize - 1).min(POINTS / 2 - 1));
            // Music falls by about 3 dB an octave: level bars for that.
            let middle = (edge(i) * edge(i + 1)).sqrt();
            let add = 3.0 * (middle / 1000.0).log2();
            if last > first { (first, 0.0, last - first, add) } else {
                let at = bin(middle).min(POINTS as f32 / 2.0 - 2.0);
                (at as usize, at.fract(), 0, add)
            }
        });
        Reader { analyser: page::menubar::analyser(POINTS), bins: vec![0.0; POINTS / 2], side: vec![0.0; (rate / 20.0) as usize], parts: parts.collect() }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_highest_is_found_wherever_it_is() {
        for n in 1..40 {
            for at in 0..n {
                let mut x = vec![-3.0f32; n];
                x[at] = 2.0;
                assert_eq!([super::highest::<false>(&x), super::highest::<true>(&x)], [2.0, if n == 1 { 2.0 } else { 3.0 }]);
            }
        }
    }
}
