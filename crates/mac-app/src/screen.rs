//! Draws with Core Graphics what `blitz-paint` finds on the page: fills, strokes, glyphs, layers
//! and shadows, in device pixels from the top left.

use std::{any::Any, collections::HashMap, ffi::c_void, sync::Arc};

use anyrender::{AntiAliasing, BoxShadowKind, Filter, Glyph, GlyphPixelSnap, MaskMode, NonUniformRoundedRect, NormalizedCoord, Paint, PaintRef, PaintScene, RenderContext};
use kurbo::{Affine, Cap, Join, PathEl, Rect, Shape, Stroke, Vec2};
use objc2_core_foundation::{kCFAllocatorNull, CFArray, CFData, CFNumber, CFRetained, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_core_text::*;
use peniko::{color::Srgb, BlendMode, Color, Extend, Fill, FontData, Gradient, GradientKind, ImageAlphaType, ImageBrushRef, ImageData, ImageFormat, StyleRef};

const TOLERANCE: f64 = 0.05;

/// Fonts and pictures in the form Core Graphics wants, kept from frame to frame.
#[derive(Default)]
pub struct Resources(std::sync::Mutex<Store>);
// SAFETY: fonts and pictures of Core Text and Core Graphics never change once made and may be used
// from any thread; the lists of them are behind the lock.
unsafe impl Send for Resources {}
unsafe impl Sync for Resources {}

/// The shadow of one box, ready to be drawn: which patch is stretched to where.
pub struct Blur {
    /// One byte a pixel, `n` pixels a side; 0 is full shadow.
    pub levels: Arc<[u8]>,
    pub n: usize,
    /// From the patch's edge to its middle pixel.
    pub side: f64,
    /// What it covers, in device pixels, and how much of it the patch's corners take.
    pub to: Rect,
    pub corner: (f64, f64),
}

impl Resources {
    /// `at`: scale and place of the box on the screen.
    pub fn blur(&self, box_shape: &NonUniformRoundedRect, offset: Vec2, spread: f64, std_dev: f64, at: [f64; 3], inset: bool) -> Option<Blur> {
        let [scale, tx, ty] = at;
        // The blurred shape, in device pixels.
        let cast = box_shape.spread(if inset { -spread } else { spread });
        let r = cast.rect + offset;
        let shape = Rect::new(r.x0 * scale + tx, r.y0 * scale + ty, r.x1 * scale + tx, r.y1 * scale + ty);
        if shape.width() <= 0.0 || shape.height() <= 0.0 {
            return None;
        }
        let corner = |v: Vec2| (v.x * scale).max(v.y * scale).min(shape.width() / 2.0).min(shape.height() / 2.0).max(0.0);
        let r = cast.radii;
        let p = self.get().shadow([r.top_left, r.top_right, r.bottom_right, r.bottom_left].map(corner), std_dev * scale, inset)?;
        let to = shape.round_out_by(p.margin);
        // A box smaller than its corners: they get less.
        let corner = (p.side.min((to.width() / 2.0).floor()), p.side.min((to.height() / 2.0).floor()));
        Some(Blur { levels: p.levels, n: p.n, side: p.side, to, corner })
    }

    pub fn font_of(&self, font: &FontData, size: f32, coords: &[NormalizedCoord]) -> Option<CFRetained<CTFont>> {
        self.get().font(font, size, coords)
    }

    /// Once a frame, for drawing that does not go through `Screen`.
    pub fn tidy(&self) {
        self.get().tidy();
    }

    /// Nothing is drawn for a while: with the fonts goes what macOS keeps of each of their letters (5 MB after all pages were seen).
    /// Not while `Metal` is there, which knows its letters by the fonts' places in memory.
    pub fn rest(&self) {
        let mut s = self.get();
        (s.fonts, s.faces, s.images, s.shadows) = Default::default();
    }

    fn get(&self) -> std::sync::MutexGuard<'_, Store> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Default)]
struct Store {
    /// By file, index, size and where on its axes (width, weight) the font is.
    fonts: HashMap<(u64, u32, u32, Vec<NormalizedCoord>), Option<CFRetained<CTFont>>>,
    /// The files of the fonts, unpacked once however many sizes are used.
    faces: HashMap<(u64, u32), Option<CFRetained<CTFontDescriptor>>>,
    images: HashMap<u64, (CFRetained<CGImage>, u32)>,
    /// By radii, blur and side.
    shadows: HashMap<([i32; 4], i32, bool), Option<(Patch, u32)>>,
    frame: u32,
}

/// The axes of a font as numbers of their own scales (weight 600), from the -1 to 1 that text
/// layout works with.
fn placed(font: &FontData, coords: &[NormalizedCoord]) -> Vec<(u32, f64)> {
    use skrifa::MetadataProvider;
    let Ok(f) = skrifa::FontRef::from_index(font.data.data(), font.index) else { return Vec::new() };
    // Named even where the font is at its default, which the system takes for something else.
    f.axes().iter().enumerate().map(|(i, axis)| (axis, coords.get(i).copied().unwrap_or(0))).map(|(axis, c)| {
        // The way back is not given, but the way there only ever rises.
        let (mut low, mut high) = (axis.min_value(), axis.max_value());
        for _ in 0..24 {
            let middle = (low + high) / 2.0;
            if axis.normalize(middle).to_bits() < c { low = middle } else { high = middle }
        }
        (u32::from_be_bytes(axis.tag().to_be_bytes()), ((high * 100.0).round() / 100.0) as f64)
    }).collect()
}

impl Store {
    fn font(&mut self, font: &FontData, size: f32, coords: &[NormalizedCoord]) -> Option<CFRetained<CTFont>> {
        let key = (font.data.id(), font.index, size.to_bits(), coords.to_vec());
        if let Some(made) = self.fonts.get(&key) {
            return made.clone();
        }
        let face = self.faces.entry((font.data.id(), font.index)).or_insert_with(|| {
            // The bytes stay where they are, for the system's fonts a mapped file, as long as the app lives.
            std::mem::forget(font.data.clone());
            let bytes = font.data.data();
            // SAFETY: never freed, above, and not to be freed by the system either.
            let data = unsafe { CFData::with_bytes_no_copy(None, bytes.as_ptr(), bytes.len() as isize, kCFAllocatorNull) }?;
            // SAFETY: the array holds font descriptors.
            let all: CFRetained<CFArray<CTFontDescriptor>> = unsafe { CFRetained::cast_unchecked(CTFontManagerCreateFontDescriptorsFromData(&data)) };
            all.get(font.index as usize)
        });
        let mut face = face.clone()?;
        for (tag, value) in placed(font, coords) {
            // SAFETY: a number names the axis.
            face = unsafe { face.copy_with_variation(&CFNumber::new_i64(tag as i64), value) };
        }
        // SAFETY: no matrix is given.
        let made = Some(unsafe { CTFont::with_font_descriptor(&face, size as f64, std::ptr::null()) });
        self.fonts.insert(key, made.clone());
        made
    }

    fn image(&mut self, image: &ImageData) -> Option<CFRetained<CGImage>> {
        let frame = self.frame;
        if let Some((made, used)) = self.images.get_mut(&image.data.id()) {
            *used = frame;
            return Some(made.clone());
        }
        let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(image.data.data())))?;
        let alpha = match image.alpha_type {
            ImageAlphaType::Alpha => CGImageAlphaInfo::Last,
            _ => CGImageAlphaInfo::PremultipliedLast,
        };
        let info = match image.format {
            ImageFormat::Rgba8 => CGBitmapInfo(alpha.0),
            // Blue first is the same with the bytes of a word turned around.
            _ => CGBitmapInfo((if alpha == CGImageAlphaInfo::Last { CGImageAlphaInfo::First } else { CGImageAlphaInfo::PremultipliedFirst }).0 | CGBitmapInfo::ByteOrder32Little.0),
        };
        let (w, h) = (image.width as usize, image.height as usize);
        // SAFETY: no decode array is given, and the data has w x h pixels of four bytes.
        let made = unsafe { CGImage::new(w, h, 8, 32, 4 * w, Some(&space()), info, Some(&provider), std::ptr::null(), true, CGColorRenderingIntent::RenderingIntentDefault) }?;
        self.images.insert(image.data.id(), (made.clone(), frame));
        Some(made)
    }

    /// Pictures not drawn for a while go.
    fn tidy(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        let now = self.frame;
        self.images.retain(|_, (_, used)| now.wrapping_sub(*used) < 120);
        self.shadows.retain(|_, s| s.as_ref().is_some_and(|(_, used)| now.wrapping_sub(*used) < 20000));
    }
}

pub struct Screen<'a> {
    cg: &'a CGContext,
    res: &'a Resources,
    /// Whether each open layer is a transparency layer.
    layers: Vec<bool>,
}

fn space() -> CFRetained<CGColorSpace> {
    // SAFETY: a constant of the framework.
    CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).expect("sRGB")
}

fn cg_rect(r: Rect) -> CGRect {
    CGRect { origin: CGPoint { x: r.x0, y: r.y0 }, size: CGSize { width: r.width(), height: r.height() } }
}

fn cg_color(c: Color) -> CFRetained<CGColor> {
    let [r, g, b, a] = c.components;
    CGColor::new_srgb(r as f64, g as f64, b as f64, a as f64)
}

fn matrix(t: Affine) -> CGAffineTransform {
    let [a, b, c, d, tx, ty] = t.as_coeffs();
    CGAffineTransform { a, b, c, d, tx, ty }
}

impl<'a> Screen<'a> {
    /// `cg` has its origin at the top left, y downwards, one unit a device pixel.
    pub fn new(cg: &'a CGContext, res: &'a Resources) -> Screen<'a> {
        res.get().tidy();
        CGContext::set_should_smooth_fonts(Some(cg), false);
        Screen { cg, res, layers: Vec::new() }
    }

    /// Draws with another origin.
    pub fn shifted(&mut self, x: f64, y: f64, f: impl FnOnce(&mut Self)) {
        self.saved(|s| {
            CGContext::translate_ctm(Some(s.cg), x, y);
            f(s);
        });
    }

    /// Draws nothing outside of `area`.
    pub fn within(&mut self, area: Rect, f: impl FnOnce(&mut Self)) {
        self.saved(|s| {
            CGContext::clip_to_rect(Some(s.cg), cg_rect(area));
            f(s);
        });
    }

    fn saved(&mut self, f: impl FnOnce(&mut Self)) {
        CGContext::save_g_state(Some(self.cg));
        f(self);
        CGContext::restore_g_state(Some(self.cg));
    }

    fn add(&self, shape: &impl Shape) {
        let cg = Some(self.cg);
        if let Some(r) = shape.as_rect() {
            return CGContext::add_rect(cg, cg_rect(r));
        }
        for el in shape.path_elements(TOLERANCE) {
            match el {
                PathEl::MoveTo(p) => CGContext::move_to_point(cg, p.x, p.y),
                PathEl::LineTo(p) => CGContext::add_line_to_point(cg, p.x, p.y),
                PathEl::QuadTo(a, p) => CGContext::add_quad_curve_to_point(cg, a.x, a.y, p.x, p.y),
                PathEl::CurveTo(a, b, p) => CGContext::add_curve_to_point(cg, a.x, a.y, b.x, b.y, p.x, p.y),
                PathEl::ClosePath => CGContext::close_path(cg),
            }
        }
    }

    fn clip(&self, fill: Fill, transform: Affine, shape: &impl Shape) {
        let cg = Some(self.cg);
        CGContext::concat_ctm(cg, matrix(transform));
        self.add(shape);
        match fill {
            // An empty path would clip nothing at all.
            _ if CGContext::is_path_empty(cg) => CGContext::clip_to_rect(cg, CGRect::default()),
            Fill::EvenOdd => CGContext::eo_clip(cg),
            Fill::NonZero => CGContext::clip(cg),
        }
        CGContext::concat_ctm(cg, matrix(transform.inverse()));
    }

    fn gradient(&self, g: &Gradient) {
        let cg = Some(self.cg);
        // CSS mixes colours multiplied by their alpha, Core Graphics without: enough steps make them equal.
        let premultiplied = g.interpolation_alpha_space != peniko::InterpolationAlphaSpace::Unpremultiplied;
        let stops: Vec<(f64, [f64; 4])> = g.stops.iter().map(|s| (s.offset as f64, s.color.to_alpha_color::<Srgb>().components.map(|c| c as f64))).collect();
        let (mut parts, mut at) = (Vec::with_capacity(8 * stops.len()), Vec::with_capacity(2 * stops.len()));
        for pair in stops.windows(2) {
            let ((a, ca), (b, cb)) = (pair[0], pair[1]);
            let steps = if !premultiplied || ca[3] == cb[3] || ca[..3] == cb[..3] { 1 } else { 8 };
            for i in 0..=steps {
                let t = i as f64 / steps as f64;
                let alpha = ca[3] + (cb[3] - ca[3]) * t;
                for k in 0..3 {
                    parts.push(match alpha {
                        _ if steps == 1 && alpha > 0.0 => if i == 0 { if ca[3] > 0.0 { ca[k] } else { cb[k] } } else if cb[3] > 0.0 { cb[k] } else { ca[k] },
                        alpha if alpha > 0.0 => (ca[k] * ca[3] * (1.0 - t) + cb[k] * cb[3] * t) / alpha,
                        _ => if i == 0 { cb[k] } else { ca[k] },
                    });
                }
                parts.push(alpha);
                at.push(a + (b - a) * t);
            }
        }
        // SAFETY: four components for each place.
        let Some(made) = (unsafe { CGGradient::with_color_components(Some(&space()), parts.as_ptr(), at.as_ptr(), at.len()) }) else { return };
        let on = CGGradientDrawingOptions::DrawsBeforeStartLocation | CGGradientDrawingOptions::DrawsAfterEndLocation;
        let p = |p: kurbo::Point| CGPoint { x: p.x, y: p.y };
        match g.kind {
            GradientKind::Linear(l) if g.extend == Extend::Pad => CGContext::draw_linear_gradient(cg, Some(&made), p(l.start), p(l.end), on),
            GradientKind::Linear(l) => {
                let step = l.end - l.start;
                if step.hypot() < 1e-3 {
                    return;
                }
                // As often as the clip needs it.
                let clip = CGContext::clip_bounding_box(cg);
                let along = |x: f64, y: f64| (kurbo::Point::new(x, y) - l.start).dot(step) / step.hypot2();
                let (x0, y0, x1, y1) = (clip.origin.x, clip.origin.y, clip.origin.x + clip.size.width, clip.origin.y + clip.size.height);
                let ends = [along(x0, y0), along(x1, y0), along(x0, y1), along(x1, y1)];
                let (from, to) = (ends.iter().copied().fold(f64::MAX, f64::min).floor(), ends.iter().copied().fold(f64::MIN, f64::max).ceil());
                for i in 0..((to - from).clamp(0.0, 4000.0) as i64) {
                    let start = l.start + step * (from + i as f64);
                    CGContext::draw_linear_gradient(cg, Some(&made), p(start), p(start + step), CGGradientDrawingOptions(0));
                }
            }
            GradientKind::Radial(r) => CGContext::draw_radial_gradient(cg, Some(&made), p(r.start_center), r.start_radius as f64, p(r.end_center), r.end_radius as f64, on),
            GradientKind::Sweep(s) => {
                let turn = std::f64::consts::TAU;
                CGContext::draw_conic_gradient(self.cg, Some(&made), p(s.center), s.start_angle as f64 % turn);
            }
        }
    }

    /// Paints everything within the clip.
    fn flood(&mut self, brush: PaintRef, brush_transform: Option<Affine>) {
        let cg = Some(self.cg);
        if let Some(t) = brush_transform {
            CGContext::concat_ctm(cg, matrix(t));
        }
        match brush {
            Paint::Solid(c) => {
                CGContext::set_fill_color_with_color(cg, Some(&cg_color(c)));
                CGContext::fill_rect(cg, CGContext::clip_bounding_box(cg));
            }
            Paint::Gradient(g) => self.gradient(g),
            Paint::Image(i) => self.picture(i),
            // Nothing here makes these.
            Paint::Resource(_) | Paint::Custom(_) | Paint::Pattern(_) => {}
        }
    }

    fn picture(&mut self, brush: ImageBrushRef) {
        let cg = Some(self.cg);
        let Some(image) = self.res.get().image(brush.image) else { return };
        let (w, h) = (brush.image.width as f64, brush.image.height as f64);
        CGContext::set_alpha(cg, brush.sampler.alpha as f64);
        CGContext::set_interpolation_quality(cg, CGInterpolationQuality::High);
        let clip = CGContext::clip_bounding_box(cg);
        let range = |extend: Extend, from: f64, to: f64, size: f64| if extend == Extend::Pad { (0, 1) } else { ((from / size).floor() as i64, (to / size).ceil() as i64) };
        let (x0, x1) = range(brush.sampler.x_extend, clip.origin.x, clip.origin.x + clip.size.width, w);
        let (y0, y1) = range(brush.sampler.y_extend, clip.origin.y, clip.origin.y + clip.size.height, h);
        for y in y0..y1.min(y0 + 2000) {
            for x in x0..x1.min(x0 + 2000) {
                // Core Graphics puts a picture's first row at the highest y.
                CGContext::save_g_state(cg);
                CGContext::concat_ctm(cg, CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: -1.0, tx: x as f64 * w, ty: (y + 1) as f64 * h });
                CGContext::draw_image(cg, cg_rect(Rect::new(0.0, 0.0, w, h)), Some(&image));
                CGContext::restore_g_state(cg);
            }
        }
    }

    fn set_stroke(&self, s: &Stroke) {
        let cg = Some(self.cg);
        CGContext::set_line_width(cg, s.width);
        CGContext::set_miter_limit(cg, s.miter_limit);
        CGContext::set_line_cap(cg, match s.start_cap {
            Cap::Butt => CGLineCap::Butt,
            Cap::Round => CGLineCap::Round,
            Cap::Square => CGLineCap::Square,
        });
        CGContext::set_line_join(cg, match s.join {
            Join::Bevel => CGLineJoin::Bevel,
            Join::Miter => CGLineJoin::Miter,
            Join::Round => CGLineJoin::Round,
        });
        if !s.dash_pattern.is_empty() {
            // SAFETY: the lengths belong together.
            unsafe { CGContext::set_line_dash(cg, s.dash_offset, s.dash_pattern.as_ptr(), s.dash_pattern.len()) };
        }
    }
}

impl RenderContext for Screen<'_> {
    fn renderer_specific_context(&self) -> Option<Box<dyn Any>> {
        None
    }
}

impl PaintScene for Screen<'_> {
    fn reset(&mut self) {}

    fn push_layer(&mut self, fill: Fill, blend: impl Into<BlendMode>, alpha: f32, transform: Affine, clip: &impl Shape, _: Option<Arc<Filter>>, _: Option<Arc<Filter>>) {
        let cg = Some(self.cg);
        let blend = blend.into();
        CGContext::save_g_state(cg);
        self.clip(fill, transform, clip);
        // The end of a transition may fall short by a rounding error.
        let group = alpha < 0.998 || blend != BlendMode::default();
        if group {
            CGContext::set_alpha(cg, alpha as f64);
            // SAFETY: no further options are given.
            unsafe { CGContext::begin_transparency_layer(cg, None) };
        }
        self.layers.push(group);
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        CGContext::save_g_state(Some(self.cg));
        self.clip(fill, transform, clip);
        self.layers.push(false);
    }

    fn push_mask_layer(&mut self, fill: Fill, _: MaskMode, transform: Affine, clip: &impl Shape) {
        self.push_clip_layer(fill, transform, clip);
    }

    fn pop_layer(&mut self) {
        if self.layers.pop() == Some(true) {
            CGContext::end_transparency_layer(Some(self.cg));
        }
        CGContext::restore_g_state(Some(self.cg));
    }

    fn stroke<'a>(&mut self, style: &Stroke, transform: Affine, brush: impl Into<PaintRef<'a>>, brush_transform: Option<Affine>, shape: &impl Shape, anti_aliasing: AntiAliasing) {
        let brush = brush.into();
        // Core Graphics would work on every pixel of it.
        if matches!(brush, Paint::Solid(c) if c.components[3] <= 0.0) {
            return;
        }
        self.saved(|s| {
            let cg = Some(s.cg);
            CGContext::set_should_antialias(cg, anti_aliasing.is_enabled());
            CGContext::concat_ctm(cg, matrix(transform));
            s.set_stroke(style);
            s.add(shape);
            if let Paint::Solid(c) = brush {
                CGContext::set_stroke_color_with_color(cg, Some(&cg_color(c)));
                CGContext::stroke_path(cg);
            } else {
                CGContext::replace_path_with_stroked_path(cg);
                CGContext::clip(cg);
                s.flood(brush, brush_transform);
            }
        });
    }

    fn fill<'a>(&mut self, style: Fill, transform: Affine, brush: impl Into<PaintRef<'a>>, brush_transform: Option<Affine>, shape: &impl Shape, anti_aliasing: AntiAliasing) {
        let brush = brush.into();
        // Core Graphics would work on every pixel of it.
        if matches!(brush, Paint::Solid(c) if c.components[3] <= 0.0) {
            return;
        }
        self.saved(|s| {
            let cg = Some(s.cg);
            CGContext::set_should_antialias(cg, anti_aliasing.is_enabled());
            if let Paint::Solid(c) = brush {
                CGContext::concat_ctm(cg, matrix(transform));
                CGContext::set_fill_color_with_color(cg, Some(&cg_color(c)));
                s.add(shape);
                match style {
                    Fill::EvenOdd => CGContext::eo_fill_path(cg),
                    Fill::NonZero => CGContext::fill_path(cg),
                }
            } else {
                s.clip(style, transform, shape);
                CGContext::concat_ctm(cg, matrix(transform));
                s.flood(brush, brush_transform);
            }
        });
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self, font: &'a FontData, font_size: f32, pixel_snap: GlyphPixelSnap, coords: &'a [NormalizedCoord], _: Vec2, style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>, brush_alpha: f32, transform: Affine, _: Option<Affine>, glyphs: impl Iterator<Item = Glyph> + Clone, _: AntiAliasing,
    ) {
        let Some(font) = self.res.get().font(font, font_size, coords) else { return };
        let color = match brush.into() {
            Paint::Solid(c) => c.multiply_alpha(brush_alpha),
            _ => return,
        };
        let (mut ids, mut places) = (Vec::new(), Vec::new());
        for g in glyphs {
            let mut y = g.y as f64;
            if pixel_snap.snaps_baseline() {
                // On a whole device pixel, as Chrome does.
                let [.., d, _, ty] = transform.as_coeffs();
                y = ((y * d + ty).round() - ty) / d;
            }
            ids.push(g.id as u16);
            places.push(CGPoint { x: g.x as f64, y: -y });
        }
        if ids.is_empty() {
            return;
        }
        let outline = match style.into() {
            StyleRef::Stroke(s) => Some(s.clone()),
            StyleRef::Fill(_) => None,
        };
        self.saved(|s| {
            let cg = Some(s.cg);
            CGContext::concat_ctm(cg, matrix(transform));
            // Letters stand upright: y goes up in them.
            CGContext::scale_ctm(cg, 1.0, -1.0);
            CGContext::set_text_matrix(cg, CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 });
            CGContext::set_fill_color_with_color(cg, Some(&cg_color(color)));
            if let Some(o) = &outline {
                CGContext::set_stroke_color_with_color(cg, Some(&cg_color(color)));
                s.set_stroke(o);
                CGContext::set_text_drawing_mode(cg, CGTextDrawingMode::Stroke);
            }
            // SAFETY: as many places as glyphs.
            unsafe { font.draw_glyphs(std::ptr::NonNull::new_unchecked(ids.as_mut_ptr()), std::ptr::NonNull::new_unchecked(places.as_mut_ptr()), ids.len(), s.cg) };
        });
    }

    fn draw_box_shadow(&mut self, transform: Affine, box_shape: &NonUniformRoundedRect, offset: Vec2, spread: f64, std_dev: f64, color: Color, kind: BoxShadowKind) {
        let [scale, skew, _, _, tx, ty] = transform.as_coeffs();
        let inset = kind == BoxShadowKind::Inset;
        // Only turned boxes would need more, and there are none.
        if skew != 0.0 || color.components[3] <= 0.0 {
            return;
        }
        let Some(blur) = self.res.blur(box_shape, offset, spread, std_dev, [scale, tx, ty], inset) else { return };
        let place = |r: Rect| Rect::new(r.x0 * scale + tx, r.y0 * scale + ty, r.x1 * scale + tx, r.y1 * scale + ty);
        self.saved(|s| {
            let cg = Some(s.cg);
            if inset {
                s.clip(Fill::NonZero, transform, box_shape);
            } else if kind == BoxShadowKind::Outset {
                CGContext::concat_ctm(cg, matrix(transform));
                let reach = 3.0 * std_dev + spread.abs() + offset.hypot() + 4.0;
                CGContext::add_rect(cg, cg_rect(box_shape.rect.inflate(reach, reach)));
                s.add(box_shape);
                CGContext::eo_clip(cg);
                CGContext::concat_ctm(cg, matrix(transform.inverse()));
            }
            CGContext::set_fill_color_with_color(cg, Some(&cg_color(color)));
            // The middle is under the box, or empty.
            s.stretch(&blur, kind == BoxShadowKind::OutsetUnclipped);
            let (outer, all) = (blur.to, place(box_shape.rect));
            if inset && (outer.x0 > all.x0 || outer.y0 > all.y0 || outer.x1 < all.x1 || outer.y1 < all.y1) {
                // All beyond the patch is in full shadow.
                CGContext::add_rect(cg, cg_rect(place(box_shape.rect).inflate(4.0, 4.0)));
                CGContext::add_rect(cg, cg_rect(outer));
                CGContext::set_fill_color_with_color(cg, Some(&cg_color(color)));
                CGContext::eo_fill_path(cg);
            }
        });
    }
}

trait RoundOut {
    fn round_out_by(self, m: f64) -> Rect;
}

impl RoundOut for Rect {
    /// On whole pixels, `m` larger on every side.
    fn round_out_by(self, m: f64) -> Rect {
        Rect::new(self.x0.round() - m, self.y0.round() - m, self.x1.round() + m, self.y1.round() + m)
    }
}

/// The blur of a small box, whose middle is stretched for larger ones: a stencil for any colour.
#[derive(Clone)]
struct Patch {
    /// One byte a pixel, `n` pixels a side.
    levels: Arc<[u8]>,
    n: usize,
    /// Around the box.
    margin: f64,
    /// From the picture's edge to its middle pixel.
    side: f64,
}

impl Store {
    fn shadow(&mut self, radii: [f64; 4], sigma: f64, inset: bool) -> Option<Patch> {
        let q = |x: f64| (x * 8.0).round() as i32;
        let key = (radii.map(q), q(sigma), inset);
        let frame = self.frame;
        let made = self.shadows.entry(key).or_insert_with(|| {
            let margin = (3.0 * sigma).ceil() + 1.0;
            let round = radii.iter().copied().fold(0.0, f64::max);
            let side = margin + (round + 3.0 * sigma).ceil() + 1.0;
            let size = 2.0 * side + 1.0;
            let n = size as usize;
            // SAFETY: Core Graphics makes and owns the memory.
            let cg = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), n, n, 8, 0, Some(&space()), CGImageAlphaInfo::PremultipliedLast.0) }?;
            let c = Some(&*cg);
            // The memory is not always empty.
            CGContext::clear_rect(c, cg_rect(Rect::new(0.0, 0.0, size, size)));
            const FAR: f64 = 4000.0;
            // Only the shadow is seen of a shape that is itself far to the left. CSS's blur is two
            // standard deviations, and so is that of Core Graphics.
            CGContext::set_shadow_with_color(c, CGSize { width: FAR, height: 0.0 }, 2.0 * sigma, Some(&cg_color(Color::BLACK)));
            CGContext::set_rgb_fill_color(c, 0.0, 0.0, 0.0, 1.0);
            CGContext::translate_ctm(c, 0.0, size);
            CGContext::scale_ctm(c, 1.0, -1.0);
            let b = Rect::new(margin - FAR, margin, size - margin - FAR, size - margin);
            let path = kurbo::RoundedRect::from_rect(b, (radii[0], radii[1], radii[2], radii[3]));
            let nothing = Resources::default();
            let s = Screen { cg: &cg, res: &nothing, layers: Vec::new() };
            if inset {
                CGContext::add_rect(c, cg_rect(b.inflate(3.0 * margin, 3.0 * margin)));
            }
            s.add(&path);
            if inset { CGContext::eo_fill_path(c) } else { CGContext::fill_path(c) };
            let (row, data) = (CGBitmapContextGetBytesPerRow(c), CGBitmapContextGetData(c) as *const u8);
            // SAFETY: the context's own memory, n rows of so many bytes, four a pixel; the last is the alpha.
            let all = unsafe { std::slice::from_raw_parts(data, row * n) };
            // In a stencil 0 is painted and 255 is not.
            let levels: Arc<[u8]> = all.chunks_exact(row).flat_map(|r| r[..4 * n].chunks_exact(4).map(|p| 255 - p[3])).collect();
            Some((Patch { levels, n, margin, side }, frame))
        });
        let (patch, used) = made.as_mut()?;
        *used = frame;
        Some(patch.clone())
    }
}

impl Screen<'_> {
    /// Draws a blurred box in the fill colour; `middle`: that too.
    ///
    /// The stencil is made in its final size, of what is seen only. When Core Graphics stretched the
    /// patch's middle row, there was stray memory in it now and then: wrong stripes (2026-12-31).
    fn stretch(&self, p: &Blur, middle: bool) {
        let cg = Some(self.cg);
        let to = p.to;
        let clip = CGContext::clip_bounding_box(cg);
        let clip = Rect::new(clip.origin.x.floor(), clip.origin.y.floor(), (clip.origin.x + clip.size.width).ceil(), (clip.origin.y + clip.size.height).ceil());
        let seen = to.intersect(clip);
        if seen.width() < 1.0 || seen.height() < 1.0 {
            return;
        }
        let (sx, sy) = p.corner;
        // For each pixel seen, the one of the patch, and whether that lies in the middle.
        let along = |from: f64, to: f64, start: f64, end: f64, side: f64| -> Vec<(usize, bool)> {
            (0..(end - start) as usize).map(|i| {
                let x = start + i as f64;
                if x < from + side {
                    ((x - from) as usize, false)
                } else if x >= to - side {
                    ((p.n as f64 - (to - x)) as usize, false)
                } else {
                    (p.side as usize, true)
                }
            }).collect()
        };
        let (xs, ys) = (along(to.x0, to.x1, seen.x0, seen.x1, sx), along(to.y0, to.y1, seen.y0, seen.y1, sy));
        let mut stencil = Vec::with_capacity(xs.len() * ys.len());
        for (v, v_middle) in &ys {
            let row = &p.levels[v * p.n..][..p.n];
            stencil.extend(xs.iter().map(|(u, u_middle)| if *u_middle && *v_middle && !middle { 255 } else { row[*u] }));
        }
        let (w, h) = (xs.len(), ys.len());
        let Some(provider) = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&stencil))) else { return };
        // SAFETY: one byte for each of w x h pixels, and no decode array.
        let Some(image) = (unsafe { CGImage::mask_create(w, h, 8, 8, w, Some(&provider), std::ptr::null(), false) }) else { return };
        CGContext::save_g_state(cg);
        CGContext::set_interpolation_quality(cg, CGInterpolationQuality::None);
        CGContext::concat_ctm(cg, CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: -1.0, tx: seen.x0, ty: seen.y1 });
        CGContext::draw_image(cg, cg_rect(Rect::new(0.0, 0.0, w as f64, h as f64)), Some(&image));
        CGContext::restore_g_state(cg);
    }
}

/// An sRGB picture in memory, 8 bits RGBA.
pub fn picture(width: usize, height: usize, res: &Resources, paint: impl FnOnce(&mut Screen)) -> Vec<u8> {
    let mut data = vec![0u8; width * height * 4];
    {
        // SAFETY: the context does not outlive its memory.
        let cg = unsafe { CGBitmapContextCreate(data.as_mut_ptr() as *mut c_void, width, height, 8, width * 4, Some(&space()), CGImageAlphaInfo::PremultipliedLast.0) }.expect("bitmap");
        CGContext::translate_ctm(Some(&cg), 0.0, height as f64);
        CGContext::scale_ctm(Some(&cg), 1.0, -1.0);
        paint(&mut Screen::new(&cg, res));
    }
    data
}

/// One letter as Core Text draws it, parts of a pixel to the right and down: width, height, the place of its first
/// pixel from the origin on the baseline (y downwards), and a byte of coverage for each pixel. `None`: no ink.
pub fn letter(font: &CTFont, id: u16, part: f64, down: f64) -> Option<(usize, usize, i32, i32, Vec<u8>)> {
    let mut id = [id];
    // SAFETY: one letter, one box.
    let r = unsafe { font.bounding_rects_for_glyphs(CTFontOrientation::Horizontal, std::ptr::NonNull::from(&mut id[0]), std::ptr::null_mut(), 1) };
    if r.size.width <= 0.0 || r.size.height <= 0.0 {
        return None;
    }
    // A pixel more on every side, for the edges.
    let (left, right) = ((r.origin.x + part).floor() - 1.0, (r.origin.x + part + r.size.width).ceil() + 1.0);
    let (low, high) = ((r.origin.y - down).floor() - 1.0, (r.origin.y - down + r.size.height).ceil() + 1.0);
    let (w, h) = ((right - left) as usize, (high - low) as usize);
    let mut data = vec![0u8; w * h];
    {
        let grey = CGColorSpace::new_device_gray();
        // SAFETY: the context does not outlive its memory, w x h bytes.
        let cg = unsafe { CGBitmapContextCreate(data.as_mut_ptr().cast(), w, h, 8, w, grey.as_deref(), CGImageAlphaInfo::None.0) }?;
        let c = Some(&*cg);
        CGContext::set_should_smooth_fonts(c, false);
        CGContext::set_should_antialias(c, true);
        // Parts of a pixel as asked for, not as Core Text rounds them.
        CGContext::set_allows_font_subpixel_quantization(c, false);
        CGContext::set_should_subpixel_quantize_fonts(c, false);
        CGContext::set_gray_fill_color(c, 1.0, 1.0);
        let mut at = [CGPoint { x: part - left, y: -low - down }];
        // SAFETY: as many places as letters.
        unsafe { font.draw_glyphs(std::ptr::NonNull::from(&mut id[0]), std::ptr::NonNull::from(&mut at[0]), 1, &cg) };
    }
    Some((w, h, left as i32, -(high as i32), data))
}

/// The shape of a letter, y upwards.
pub fn outline_of(font: &CTFont, id: u16) -> kurbo::BezPath {
    let mut out = kurbo::BezPath::new();
    // SAFETY: no matrix is given.
    let Some(path) = (unsafe { font.path_for_glyph(id, std::ptr::null()) }) else { return out };
    unsafe extern "C-unwind" fn add(to: *mut c_void, e: std::ptr::NonNull<CGPathElement>) {
        let (to, e) = (&mut *(to as *mut kurbo::BezPath), e.as_ref());
        let p = |i: usize| {
            let p = *e.points.as_ptr().add(i);
            kurbo::Point::new(p.x, p.y)
        };
        match e.r#type {
            CGPathElementType::MoveToPoint => to.move_to(p(0)),
            CGPathElementType::AddLineToPoint => to.line_to(p(0)),
            CGPathElementType::AddQuadCurveToPoint => to.quad_to(p(0), p(1)),
            CGPathElementType::AddCurveToPoint => to.curve_to(p(0), p(1), p(2)),
            _ => to.close_path(),
        }
    }
    // SAFETY: the function gets what it expects, and only during the call.
    unsafe { CGPath::apply(Some(&path), (&raw mut out).cast(), Some(add)) };
    out
}
