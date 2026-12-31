//! Drawing with Core Graphics what CSS describes: boxes with gradients, borders and
//! shadows, texts, icons. Coordinates are CSS pixels from the top left.

use std::{cell::RefCell, ffi::c_void};

use kurbo::{BezPath, PathEl};
use objc2_core_foundation::{CFArray, CFData, CFMutableAttributedString, CFRange, CFRetained, CFString, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_core_text::*;

pub type Rgba = [f64; 4];

#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn inset(self, d: f64) -> Rect {
        Rect { x: self.x + d, y: self.y + d, w: (self.w - 2.0 * d).max(0.0), h: (self.h - 2.0 * d).max(0.0) }
    }

    fn shifted(self, x: f64, y: f64) -> Rect {
        Rect { x: self.x + x, y: self.y + y, ..self }
    }

    fn cg(self) -> CGRect {
        CGRect { origin: CGPoint { x: self.x, y: self.y }, size: CGSize { width: self.w, height: self.h } }
    }
}

pub struct Gradient {
    /// CSS angle: 0 up, 90 to the right.
    pub angle: f64,
    pub stops: Vec<(f64, Rgba)>,
}

pub struct Shadow {
    pub color: Rgba,
    pub x: f64,
    pub y: f64,
    pub blur: f64,
    pub spread: f64,
    pub inset: bool,
}

#[derive(Default)]
pub struct BoxStyle {
    pub radius: f64,
    pub fill: Rgba,
    /// The first is on top, as in CSS.
    pub gradients: Vec<Gradient>,
    /// Top, right, bottom, left.
    pub border: [(f64, Rgba); 4],
    pub shadows: Vec<Shadow>,
}

pub struct Stroke {
    pub color: Rgba,
    pub width: f64,
    pub round_cap: bool,
    pub round_join: bool,
}

/// The app's font in its two weights.
pub struct Fonts {
    faces: [CFRetained<CTFontDescriptor>; 2],
    /// By weight and size.
    made: RefCell<Vec<(bool, f64, CFRetained<CTFont>)>>,
}

impl Fonts {
    /// From the web app's own files; Core Text reads WOFF2.
    pub fn load(regular: &[u8], bold: &[u8]) -> Option<Fonts> {
        let one = |b: &[u8]| {
            let data = CFData::from_bytes(b);
            // SAFETY: the array holds font descriptors.
            let all: CFRetained<CFArray<CTFontDescriptor>> = unsafe { CFRetained::cast_unchecked(CTFontManagerCreateFontDescriptorsFromData(&data)) };
            all.get(0)
        };
        Some(Fonts { faces: [one(regular)?, one(bold)?], made: RefCell::default() })
    }

    fn get(&self, bold: bool, size: f64) -> CFRetained<CTFont> {
        let mut made = self.made.borrow_mut();
        if let Some((.., font)) = made.iter().find(|(b, s, _)| (*b, *s) == (bold, size)) {
            return font.clone();
        }
        // SAFETY: no matrix is given.
        let font = unsafe { CTFont::with_font_descriptor(&self.faces[bold as usize], size, std::ptr::null()) };
        made.push((bold, size, font.clone()));
        font
    }
}

pub struct Painter<'a> {
    pub cg: &'a CGContext,
    pub fonts: &'a Fonts,
    /// Device pixels per CSS pixel.
    pub scale: f64,
}

fn space() -> CFRetained<CGColorSpace> {
    // SAFETY: a constant of the framework.
    CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).expect("sRGB")
}

fn color(c: Rgba) -> CFRetained<CGColor> {
    CGColor::new_srgb(c[0], c[1], c[2], c[3])
}

impl Painter<'_> {
    fn saved(&self, f: impl FnOnce()) {
        CGContext::save_g_state(Some(self.cg));
        f();
        CGContext::restore_g_state(Some(self.cg));
    }

    fn round(&self, r: Rect, radius: f64) {
        let radius = radius.clamp(0.0, r.w.min(r.h) / 2.0);
        // SAFETY: no transform is given.
        let path = unsafe { CGPath::with_rounded_rect(r.cg(), radius, radius, std::ptr::null()) };
        CGContext::add_path(Some(self.cg), Some(&path));
    }

    pub fn clipped(&self, clips: &[(Rect, f64)], alpha: f64, f: impl FnOnce()) {
        self.saved(|| {
            for &(r, radius) in clips {
                self.round(self.snapped(r), radius);
                CGContext::clip(Some(self.cg));
            }
            CGContext::set_alpha(Some(self.cg), alpha);
            f();
        });
    }

    fn gradient(&self, r: Rect, g: &Gradient) {
        let (sin, cos) = g.angle.to_radians().sin_cos();
        let half = (r.w * sin.abs() + r.h * cos.abs()) / 2.0;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        // CSS mixes colours multiplied by their alpha, Core Graphics without: enough steps make them equal.
        let mut parts: Vec<f64> = Vec::new();
        let mut at: Vec<f64> = Vec::new();
        for pair in g.stops.windows(2) {
            let ((a, ca), (b, cb)) = (pair[0], pair[1]);
            let steps = if ca[3] == cb[3] || ca[..3] == cb[..3] { 1 } else { 8 };
            for i in 0..=steps {
                let t = i as f64 / steps as f64;
                let alpha = ca[3] + (cb[3] - ca[3]) * t;
                for k in 0..3 {
                    parts.push(if alpha > 0.0 { (ca[k] * ca[3] * (1.0 - t) + cb[k] * cb[3] * t) / alpha } else { 0.0 });
                }
                parts.push(alpha);
                at.push(a + (b - a) * t);
            }
        }
        // SAFETY: four components for each place.
        let Some(made) = (unsafe { CGGradient::with_color_components(Some(&space()), parts.as_ptr(), at.as_ptr(), at.len()) }) else { return };
        CGContext::draw_linear_gradient(
            Some(self.cg),
            Some(&made),
            CGPoint { x: cx - sin * half, y: cy + cos * half },
            CGPoint { x: cx + sin * half, y: cy - cos * half },
            CGGradientDrawingOptions::DrawsBeforeStartLocation | CGGradientDrawingOptions::DrawsAfterEndLocation,
        );
    }

    /// Core Graphics measures a shadow in device pixels, y upwards, whatever the transform.
    fn shadow(&self, x: f64, y: f64, blur: f64, c: Rgba) {
        CGContext::set_shadow_with_color(Some(self.cg), CGSize { width: x * self.scale, height: -y * self.scale }, blur * self.scale, Some(&color(c)));
    }

    /// Chrome puts the edges of boxes on whole device pixels.
    pub fn snapped(&self, r: Rect) -> Rect {
        let at = |v: f64| (v * self.scale + 1e-6).round() / self.scale;
        let (x, y) = (at(r.x), at(r.y));
        Rect { x, y, w: at(r.x + r.w) - x, h: at(r.y + r.h) - y }
    }

    pub fn rect(&self, r: Rect, s: &BoxStyle) {
        let r = self.snapped(r);
        let cg = Some(self.cg);
        const FAR: f64 = 4000.0;
        // Outer shadows are not seen through the box.
        for sh in s.shadows.iter().filter(|s| !s.inset).rev() {
            self.saved(|| {
                CGContext::add_rect(cg, r.inset(-FAR / 2.0).cg());
                self.round(r, s.radius);
                CGContext::eo_clip(cg);
                // Only the shadow of a shape that is itself out of sight.
                self.shadow(sh.x + FAR, sh.y, sh.blur, sh.color);
                CGContext::set_rgb_fill_color(cg, 0.0, 0.0, 0.0, 1.0);
                self.round(r.inset(-sh.spread).shifted(-FAR, 0.0), if s.radius > 0.0 { s.radius + sh.spread } else { 0.0 });
                CGContext::fill_path(cg);
            });
        }
        self.saved(|| {
            self.round(r, s.radius);
            CGContext::clip(cg);
            if s.fill[3] > 0.0 {
                CGContext::set_fill_color_with_color(cg, Some(&color(s.fill)));
                CGContext::fill_rect(cg, r.cg());
            }
            // The gradient belongs to the padding box and repeats under the border.
            let widths = s.border.map(|b| b.0);
            let inner = Rect { x: r.x + widths[3], y: r.y + widths[0], w: r.w - widths[1] - widths[3], h: r.h - widths[0] - widths[2] };
            for g in s.gradients.iter().rev() {
                for (dy, h) in [(0.0, inner.h), (-inner.h, inner.h), (inner.h, inner.h)] {
                    let tile = Rect { y: inner.y + dy, h, ..inner };
                    self.saved(|| {
                        CGContext::clip_to_rect(cg, Rect { x: r.x, w: r.w, ..tile }.cg());
                        self.gradient(tile, g);
                    });
                }
            }
        });
        let width = s.border[0].0;
        for sh in s.shadows.iter().filter(|s| s.inset).rev() {
            let hole = r.inset(width);
            let radius = (s.radius - width).max(0.0);
            self.saved(|| {
                self.round(hole, radius);
                CGContext::clip(cg);
                self.shadow(sh.x + FAR, sh.y, sh.blur, sh.color);
                CGContext::set_rgb_fill_color(cg, 0.0, 0.0, 0.0, 1.0);
                CGContext::add_rect(cg, hole.inset(-200.0).shifted(-FAR, 0.0).cg());
                self.round(hole.inset(sh.spread).shifted(-FAR, 0.0), (radius - sh.spread).max(0.0));
                CGContext::eo_fill_path(cg);
            });
        }
        if s.border.iter().all(|b| *b == s.border[0]) {
            let (width, c) = s.border[0];
            if width > 0.0 && c[3] > 0.0 {
                self.round(r, s.radius);
                self.round(r.inset(width), (s.radius - width).max(0.0));
                CGContext::set_fill_color_with_color(cg, Some(&color(c)));
                CGContext::eo_fill_path(cg);
            }
        } else {
            let [t, ri, b, l] = s.border;
            for ((w, c), side) in [
                (t, Rect { h: t.0, ..r }),
                (ri, Rect { x: r.x + r.w - ri.0, w: ri.0, ..r }),
                (b, Rect { y: r.y + r.h - b.0, h: b.0, ..r }),
                (l, Rect { w: l.0, ..r }),
            ] {
                if w > 0.0 && c[3] > 0.0 {
                    CGContext::set_fill_color_with_color(cg, Some(&color(c)));
                    CGContext::fill_rect(cg, side.cg());
                }
            }
        }
    }

    pub fn path(&self, path: &BezPath, fill: Option<Rgba>, stroke: Option<&Stroke>) {
        let cg = Some(self.cg);
        let add = || {
            for el in path.elements() {
                match *el {
                    PathEl::MoveTo(p) => CGContext::move_to_point(cg, p.x, p.y),
                    PathEl::LineTo(p) => CGContext::add_line_to_point(cg, p.x, p.y),
                    PathEl::QuadTo(a, p) => CGContext::add_quad_curve_to_point(cg, a.x, a.y, p.x, p.y),
                    PathEl::CurveTo(a, b, p) => CGContext::add_curve_to_point(cg, a.x, a.y, b.x, b.y, p.x, p.y),
                    PathEl::ClosePath => CGContext::close_path(cg),
                }
            }
        };
        if let Some(c) = fill {
            add();
            CGContext::set_fill_color_with_color(cg, Some(&color(c)));
            CGContext::fill_path(cg);
        }
        if let Some(s) = stroke {
            add();
            CGContext::set_stroke_color_with_color(cg, Some(&color(s.color)));
            CGContext::set_line_width(cg, s.width);
            CGContext::set_line_cap(cg, if s.round_cap { CGLineCap::Round } else { CGLineCap::Butt });
            CGContext::set_line_join(cg, if s.round_join { CGLineJoin::Round } else { CGLineJoin::Miter });
            CGContext::stroke_path(cg);
        }
    }

    /// One line, its baseline at `y`.
    pub fn text(&self, text: &str, x: f64, y: f64, size: f64, bold: bool, c: Rgba) {
        let cg = Some(self.cg);
        let y = (y * self.scale).round() / self.scale;
        // SAFETY: the attributes have the types Core Text documents.
        unsafe {
            let font = self.fonts.get(bold, size);
            let string = CFString::from_str(text);
            let made = CFMutableAttributedString::new(None, 0).expect("attributed string");
            CFMutableAttributedString::replace_string(Some(&made), CFRange { location: 0, length: 0 }, Some(&string));
            let all = CFRange { location: 0, length: string.length() };
            CFMutableAttributedString::set_attribute(Some(&made), all, Some(kCTFontAttributeName), Some(&font));
            CFMutableAttributedString::set_attribute(Some(&made), all, Some(kCTForegroundColorAttributeName), Some(&color(c)));
            let line = CTLine::with_attributed_string(&made);
            CGContext::set_text_matrix(cg, CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: -1.0, tx: 0.0, ty: 0.0 });
            CGContext::set_text_position(cg, x, y);
            line.draw(self.cg);
        }
    }
}

/// An sRGB picture in memory, 8 bits RGBA, that a painter draws on.
pub fn picture(width: usize, height: usize, scale: f64, start: Option<&[u8]>, fonts: &Fonts, paint: impl FnOnce(&Painter)) -> Vec<u8> {
    let mut data = vec![0u8; width * height * 4];
    if let Some(s) = start {
        data.copy_from_slice(s);
    }
    {
        // SAFETY: the context does not outlive its memory.
        let cg = unsafe {
            CGBitmapContextCreate(data.as_mut_ptr() as *mut c_void, width, height, 8, width * 4, Some(&space()), CGImageAlphaInfo::PremultipliedLast.0)
        }
        .expect("bitmap");
        CGContext::translate_ctm(Some(&cg), 0.0, height as f64);
        CGContext::scale_ctm(Some(&cg), scale, -scale);
        CGContext::set_should_smooth_fonts(Some(&cg), false);
        paint(&Painter { cg: &cg, fonts, scale });
    }
    data
}


/// The same as an image for a layer, transparent where nothing is drawn. `area` in CSS pixels.
pub fn image(area: Rect, scale: f64, fonts: &Fonts, paint: impl FnOnce(&Painter)) -> Option<CFRetained<CGImage>> {
    let (w, h) = ((area.w * scale).round() as usize, (area.h * scale).round() as usize);
    // SAFETY: Core Graphics makes and owns the memory.
    let cg = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, 0, Some(&space()), CGImageAlphaInfo::PremultipliedLast.0) }?;
    CGContext::translate_ctm(Some(&cg), 0.0, h as f64);
    CGContext::scale_ctm(Some(&cg), scale, -scale);
    CGContext::translate_ctm(Some(&cg), -area.x, -area.y);
    CGContext::set_should_smooth_fonts(Some(&cg), false);
    paint(&Painter { cg: &cg, fonts, scale });
    CGBitmapContextCreateImage(Some(&cg))
}

/// A picture file, by its data.
pub fn png(data: &[u8]) -> Option<CFRetained<CGImage>> {
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(data)))?;
    // SAFETY: no decode array is given.
    unsafe { CGImage::with_png_data_provider(Some(&provider), std::ptr::null(), true, CGColorRenderingIntent::RenderingIntentDefault) }
}
