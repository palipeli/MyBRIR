//! What the menu of the menu bar's item has besides texts: rows with a slider, and a small spectrum with the
//! levels of both sides. All of it is made when the menu opens and goes after it has closed.

use std::{cell::Cell, ptr::NonNull};

use mac_core::scope::Analyser;
use objc2::{define_class, msg_send, rc::{Retained, Weak}, runtime::ProtocolObject, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{kCGColorSpaceSRGB, CGColorSpace};
use objc2_foundation::*;
use objc2_metal::*;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer, CATransaction};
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
    gpu: Option<Gpu>,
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
        let gpu = Gpu::new(accent).map_err(|e| eprintln!("the menu's meter: {e}")).ok();
        if let (Some(g), Some(layer)) = (&gpu, view.layer()) {
            // Over the tracks, which are views.
            g.layer.setZPosition(1.0);
            layer.addSublayer(&g.layer);
        }
        let mut m = Meter { view, gpu, reader: None, high: [0.0; BARS], level: [0.0; 2], rests: true };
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
        let Some(gpu) = &mut self.gpu else { return };
        let wide = self.view.bounds().size.width - TEXT - RIGHT;
        gpu.fit(rect(TEXT, LOWEST, wide, DRAWN));
        let (wide, scale) = ((wide * SCALE) as f32, SCALE as f32);
        // At rest a line of dots.
        let (step, room) = ((wide + 2.0 * scale) / BARS as f32, (SPECTRUM - 1.0) as f32);
        let bar = |i: usize| {
            let from = (i as f32 * step).round();
            [from, ((SIDES[0] - LOWEST + 11.0) * SCALE) as f32, ((i + 1) as f32 * step).round() - from - 2.0 * scale, scale * (1.0 + room * self.high[i])]
        };
        let side = |i: usize| [0.0, ((SIDES[i] - LOWEST) * SCALE) as f32, wide * self.level[i], TRACK as f32 * scale];
        let shapes: [[f32; 4]; BARS + 2] = std::array::from_fn(|i| if i < BARS { bar(i) } else { side(i - BARS) });
        gpu.draw(&shapes);
    }
}

/// The meter's own small picture. With Core Animation's shapes or layers each look is a transaction that costs the window
/// server ten times as much as it costs to show this (figures in AGENTS.md).
struct Gpu {
    layer: Retained<CAMetalLayer>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    pass: Retained<MTLRenderPassDescriptor>,
    colour: [f32; 4],
}

impl Gpu {
    fn new(accent: [u8; 3]) -> Result<Gpu, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("there is no GPU")?;
        // macOS keeps what it has compiled.
        let library = device.newLibraryWithSource_options_error(&NSString::from_str(include_str!("menu.metal")), None).map_err(|e| e.localizedDescription().to_string())?;
        let how = MTLRenderPipelineDescriptor::new();
        how.setVertexFunction(library.newFunctionWithName(ns_string!("shape")).as_deref());
        how.setFragmentFunction(library.newFunctionWithName(ns_string!("colour")).as_deref());
        // SAFETY: the first of eight.
        unsafe { how.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device.newRenderPipelineStateWithDescriptor_error(&how).map_err(|e| e.localizedDescription().to_string())?;
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // SAFETY: a constant of the framework.
        layer.setColorspace(CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).as_deref());
        layer.setOpaque(false);
        layer.setContentsScale(SCALE);
        layer.setMaximumDrawableCount(2);
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: as above.
        let to = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        to.setLoadAction(MTLLoadAction::Clear);
        to.setStoreAction(MTLStoreAction::Store);
        // Else it is black: Metal's own is not transparent.
        to.setClearColor(MTLClearColor { red: 0.0, green: 0.0, blue: 0.0, alpha: 0.0 });
        let [r, g, b] = accent.map(|x| x as f32 / 255.0);
        Ok(Gpu { layer, queue: device.newCommandQueue().ok_or("no command queue")?, pipeline, pass, colour: [r, g, b, 1.0] })
    }

    /// The menu can be wider than what we ask for.
    fn fit(&self, frame: CGRect) {
        if self.layer.frame() != frame {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.layer.setFrame(frame);
            self.layer.setDrawableSize(CGSize { width: frame.size.width * SCALE, height: frame.size.height * SCALE });
            CATransaction::commit();
        }
    }

    fn draw(&self, shapes: &[[f32; 4]; BARS + 2]) {
        // None while the last ones still wait to be shown: the next look comes soon.
        let Some(picture) = self.layer.nextDrawable() else { return };
        // SAFETY: as above.
        let to = unsafe { self.pass.colorAttachments().objectAtIndexedSubscript(0) };
        to.setTexture(Some(&picture.texture()));
        let size = self.layer.drawableSize();
        let size = [size.width as f32, size.height as f32, BARS as f32, 0.0];
        if let Some(b) = self.queue.commandBuffer() {
            if let Some(e) = b.renderCommandEncoderWithDescriptor(&self.pass) {
                e.setRenderPipelineState(&self.pipeline);
                // SAFETY: the shaders read just these numbers, and Metal copies them.
                unsafe {
                    e.setVertexBytes_length_atIndex(NonNull::from(shapes).cast(), size_of_val(shapes), 0);
                    e.setVertexBytes_length_atIndex(NonNull::from(&size).cast(), size_of_val(&size), 1);
                    e.setFragmentBytes_length_atIndex(NonNull::from(&self.colour).cast(), size_of_val(&self.colour), 0);
                    e.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, shapes.len());
                }
                e.endEncoding();
            }
            b.presentDrawable(ProtocolObject::from_ref(&*picture));
            b.commit();
        }
        to.setTexture(None);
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
