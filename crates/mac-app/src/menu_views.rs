//! What the menu of the menu bar's item has besides texts: rows with a slider, and a small spectrum with the
//! levels of both sides. All of it is made when the menu opens and goes after it has closed.

use std::cell::Cell;

use mac_core::scope::Analyser;
use objc2::{define_class, msg_send, rc::{Retained, Weak}, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::*;
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};
use page::menubar::{Control, Row};

use crate::menu::Menus;

/// Where macOS begins the texts of a menu, and what it leaves at the right.
pub const TEXT: f64 = 24.0;
const RIGHT: f64 = 14.0;
pub const WIDTH: f64 = 300.0;
const ROW: f64 = 24.0;
const LABEL: f64 = 72.0;
const VALUE: f64 = 56.0;
const GAP: f64 = 8.0;

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } }
}

define_class!(
    // SAFETY: NSSlider's rules for subclasses are kept: `mouseDown:` calls the original.
    #[unsafe(super(NSSlider))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Weak<Menus>]
    pub struct Slider;

    unsafe impl NSObjectProtocol for Slider {}

    impl Slider {
        /// Follows the pointer until it is let go: one step to undo.
        #[unsafe(method(mouseDown:))]
        fn pressed(&self, e: &NSEvent) {
            // SAFETY: the original with its own argument.
            let _: () = unsafe { msg_send![super(self), mouseDown: e] };
            if let Some(m) = self.ivars().load() {
                m.held(false);
            }
        }
    }
);

fn label(mtm: MainThreadMarker, text: &str, font: &NSFont, frame: CGRect) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(font));
    l.setFrame(frame);
    l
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

pub struct SliderRow {
    pub control: Control,
    pub view: Retained<NSView>,
    pub slider: Retained<Slider>,
    /// Only the volume's: sound on or off.
    pub mute: Option<Retained<NSButton>>,
    /// What its button shows.
    shown: Cell<Option<bool>>,
    value: Retained<NSTextField>,
    lit: Retained<NSBox>,
    /// What an arrow key changes.
    pub step: f64,
}

impl SliderRow {
    /// `menus` has the actions `slid:` and `toggleMute:`.
    pub fn new(row: &Row, tag: isize, menus: &Menus) -> SliderRow {
        let mtm = menus.mtm();
        let size = NSFont::systemFontSize();
        let view = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, WIDTH, ROW));
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let lit = plate(mtm, rect(5.0, 0.0, WIDTH - 10.0, ROW), &NSColor::quaternaryLabelColor(), 4.0);
        lit.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        lit.setHidden(true);
        // A label's text begins 2 points into its frame.
        let name = label(mtm, row.label, &NSFont::menuFontOfSize(size), rect(TEXT - 2.0, 4.0, LABEL + 2.0, 16.0));
        // SAFETY: a constant of the framework.
        let value = label(mtm, &row.text, &NSFont::monospacedDigitSystemFontOfSize_weight(size, unsafe { NSFontWeightRegular }), rect(WIDTH - RIGHT - VALUE, 4.0, VALUE + 2.0, 16.0));
        value.setAlignment(NSTextAlignment::Right);
        value.setTextColor(Some(&NSColor::secondaryLabelColor()));
        value.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        let slider = Slider::alloc(mtm).set_ivars(Weak::from(menus));
        let from = TEXT + LABEL + GAP;
        // SAFETY: NSSlider's initializer; the target has the action.
        let slider: Retained<Slider> = unsafe { msg_send![super(slider), initWithFrame: rect(from, 2.0, WIDTH - RIGHT - VALUE - GAP - from, 20.0)] };
        slider.setControlSize(NSControlSize::Small);
        slider.setMinValue(row.range[0]);
        slider.setMaxValue(row.range[1]);
        slider.setDoubleValue(row.value);
        slider.setContinuous(true);
        slider.setEnabled(row.on);
        slider.setTag(tag);
        slider.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        // SAFETY: as above.
        unsafe {
            slider.setTarget(Some(menus));
            slider.setAction(Some(sel!(slid:)));
        }
        slider.setAccessibilityLabel(Some(&NSString::from_str(row.label)));
        slider.setAccessibilityValueDescription(Some(&NSString::from_str(&row.text)));
        if !row.on {
            name.setTextColor(Some(&NSColor::disabledControlTextColor()));
            value.setTextColor(Some(&NSColor::disabledControlTextColor()));
        }
        // The slider says it all to VoiceOver.
        name.setAccessibilityElement(false);
        value.setAccessibilityElement(false);
        let mute = (row.control == Control::Volume).then(|| {
            // Where the other entries have their check mark.
            let b = NSButton::initWithFrame(mtm.alloc(), rect(4.0, 2.0, TEXT - 5.0, 20.0));
            b.setBordered(false);
            b.setImagePosition(NSCellImagePosition::ImageOnly);
            // SAFETY: as above.
            unsafe {
                b.setTarget(Some(menus));
                b.setAction(Some(sel!(toggleMute:)));
            }
            b
        });
        view.addSubview(&lit);
        view.addSubview(&name);
        view.addSubview(&slider);
        view.addSubview(&value);
        if let Some(b) = &mute {
            view.addSubview(b);
        }
        SliderRow { control: row.control, view, slider, mute, shown: Cell::new(None), value, lit, step: row.range[2] }
    }

    pub fn read(&self, text: &str) {
        let text = NSString::from_str(text);
        if *self.value.stringValue() == *text {
            return;
        }
        self.value.setStringValue(&text);
        self.slider.setAccessibilityValueDescription(Some(&text));
    }

    pub fn light(&self, on: bool) {
        self.lit.setHidden(!on);
    }

    pub fn muted(&self, on: bool) {
        let Some(b) = &self.mute else { return };
        if self.shown.replace(Some(on)) == Some(on) {
            return;
        }
        let (sign, what) = if on { ("speaker.slash.fill", "Unmute") } else { ("speaker.wave.2.fill", "Mute") };
        let what = NSString::from_str(what);
        if let Some(i) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(sign), Some(&what)) {
            // SAFETY: a constant of the framework.
            let small = NSImageSymbolConfiguration::configurationWithPointSize_weight(10.0, unsafe { NSFontWeightRegular });
            b.setImage(i.imageWithSymbolConfiguration(&small).as_deref());
        }
        let tint = if on { NSColor::systemRedColor() } else { NSColor::secondaryLabelColor() };
        b.setContentTintColor(Some(&tint));
        b.setAccessibilityLabel(Some(&what));
    }
}

const BARS: usize = 44;
/// Enough for bars that wide, and a fourth of the page's.
const POINTS: usize = 2048;
const LOW: f32 = 30.0;
const HIGH: f32 = 18000.0;
const SPECTRUM: f64 = 40.0;
const TRACK: f64 = 4.0;
/// What the levels show, in dB.
const FLOOR: f32 = -60.0;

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
    bars: Retained<CAShapeLayer>,
    sides: [Retained<CALayer>; 2],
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
        let colour = CGColor::new_srgb(accent[0] as f64 / 255.0, accent[1] as f64 / 255.0, accent[2] as f64 / 255.0, 1.0);
        let bars = CAShapeLayer::new();
        bars.setFillColor(Some(&colour));
        // SAFETY: a constant of the framework.
        let small = NSFont::monospacedDigitSystemFontOfSize_weight(9.0, unsafe { NSFontWeightMedium });
        let sides = std::array::from_fn(|i| {
            let y = if i == 0 { 16.0 } else { 6.0 };
            let l = label(mtm, ["L", "R"][i], &small, rect(TEXT - 14.0, y - 4.0, 12.0, 12.0));
            l.setAlignment(NSTextAlignment::Center);
            l.setTextColor(Some(&NSColor::secondaryLabelColor()));
            l.setAccessibilityElement(false);
            view.addSubview(&l);
            let track = plate(mtm, rect(TEXT, y, WIDTH - TEXT - RIGHT, TRACK), &NSColor::quaternaryLabelColor(), TRACK / 2.0);
            track.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            view.addSubview(&track);
            let fill = CALayer::new();
            fill.setBackgroundColor(Some(&colour));
            fill.setCornerRadius(TRACK / 2.0);
            // Over the track, which is a view.
            fill.setZPosition(1.0);
            fill.setFrame(rect(TEXT, y, 0.0, TRACK));
            fill
        });
        if let Some(layer) = view.layer() {
            bars.setFrame(rect(TEXT, 27.0, WIDTH - TEXT - RIGHT, SPECTRUM));
            layer.addSublayer(&bars);
            sides.iter().for_each(|s: &Retained<CALayer>| layer.addSublayer(s));
        }
        let mut m = Meter { view, bars, sides, reader: None, high: [0.0; BARS], level: [0.0; 2], rests: true };
        m.draw();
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
                let db = if more == 0 { r.bins[at] + share * (r.bins[at + 1] - r.bins[at]) } else { r.bins[at..=at + more].iter().fold(f32::NEG_INFINITY, |m, x| m.max(*x)) };
                *h = ((db + add + 80.0) / 62.0).clamp(0.0, 1.0);
            }
            for (i, l) in level.iter_mut().enumerate() {
                page::levels(i == 1, &mut r.side);
                let peak = r.side.iter().fold(0f32, |m, x| m.max(x.abs()));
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
        let wide = self.view.bounds().size.width - TEXT - RIGHT;
        let step = (wide + 2.0) / BARS as f64;
        let path = CGMutablePath::new();
        for (i, h) in self.high.iter().enumerate() {
            // At rest a line of dots.
            // SAFETY: no transform is given.
            unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), rect(i as f64 * step, 0.0, step - 2.0, 1.0 + (SPECTRUM - 1.0) * *h as f64)) };
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.bars.setPath(Some(&path));
        for (layer, l) in self.sides.iter().zip(self.level) {
            let f = layer.frame();
            layer.setFrame(rect(f.origin.x, f.origin.y, wide * l as f64, TRACK));
        }
        CATransaction::commit();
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
