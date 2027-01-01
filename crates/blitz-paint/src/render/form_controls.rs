//! Check marks, sliders and the arrows of number fields as Chrome draws them with the web app's
//! styles (matched in phase 0). Changed for MyBRIR; the original draws plain ones.
use super::ElementCx;
use crate::color::{Color, ToColorColor as _};
use anyrender::{AntiAliasing, BoxShadowKind, NonUniformRoundedRect, PaintScene};
use blitz_dom::{CopyStyleGetters, LocalName, local_name};
use kurbo::{Affine, BezPath, Circle, Point, Rect, RoundedRect, Shape, Stroke, Vec2};
use peniko::{Fill, Gradient};

fn white(a: f32) -> Color {
    Color::new([1.0, 1.0, 1.0, a])
}

fn rgb(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgb8(r, g, b).with_alpha(a)
}

impl ElementCx<'_, '_> {
    fn number(&self, name: &str) -> Option<f64> {
        self.node.attr(LocalName::from(name))?.trim().parse().ok()
    }

    pub(super) fn draw_input(&self, scene: &mut impl PaintScene) {
        if self.element.name.local != local_name!("input") {
            return;
        }
        let r = self.frame.border_box;
        let px = self.scale;
        match self.node.attr(local_name!("type")) {
            Some("checkbox") => self.check(scene, r),
            Some("radio") => self.radio(scene, r),
            Some("range") => {
                let (min, max) = (self.number("min").unwrap_or(0.0), self.number("max").unwrap_or(100.0));
                let value = self.number("value").unwrap_or((min + max) / 2.0);
                self.range(scene, r, ((value - min) / (max - min).max(1e-9)).clamp(0.0, 1.0));
            }
            Some("number") if self.node.attr(local_name!("disabled")).is_none() => {
                let c = self.frame.content_box();
                let at = Rect::new(c.x1 - 11.0 * px, r.center().y - 8.0 * px, c.x1, r.center().y + 8.0 * px);
                let light = self.light();
                let fill = |scene: &mut _, color, shape: &BezPath| PaintScene::fill(scene, Fill::NonZero, self.transform, color, None, shape, AntiAliasing::Enabled);
                fill(scene, if light { rgb(239, 239, 239, 0.55) } else { rgb(66, 66, 66, 0.55) }, &at.to_path(0.1));
                let both = BezPath::from_svg("M3 7L8 7L5.5 4ZM3 10L8 10L5.5 13Z").unwrap();
                fill(scene, if light { rgb(80, 80, 80, 0.55) } else { white(0.486) }, &(Affine::translate(at.origin().to_vec2()) * Affine::scale(px) * both));
            }
            _ => {}
        }
    }

    /// The page's text is dark.
    fn light(&self) -> bool {
        let [r, g, b, _] = self.style.clone_color().as_srgb_color().components;
        r + g + b < 1.5
    }

    fn check(&self, scene: &mut impl PaintScene, r: Rect) {
        let on = self.element.checkbox_input_checked().unwrap_or(false);
        let accent = self.style.clone_color().as_srgb_color();
        let off = self.node.attr(local_name!("disabled")).is_some();
        let k = r.width() / 16.0;
        let frame = RoundedRect::from_rect(r, 2.5 * k);
        let mut fill = |color: Color, shape: &RoundedRect| scene.fill(Fill::NonZero, self.transform, color, None, shape, AntiAliasing::Enabled);
        if !on {
            // Chrome's own, by the page's colour scheme.
            let light = self.dark_scheme_off();
            fill(if light { rgb(118, 118, 118, 1.0) } else { rgb(133, 133, 133, 1.0) }, &frame);
            fill(if light { white(1.0) } else { rgb(59, 59, 59, 1.0) }, &RoundedRect::from_rect(r.inflate(-self.scale, -self.scale), 1.5 * k));
            return;
        }
        fill(if off { rgb(117, 117, 117, 1.0) } else { accent }, &frame);
        let [cr, cg, cb, _] = accent.components;
        // Dark on light accents.
        let ink = if !off && 0.2126 * cr + 0.7152 * cg + 0.0722 * cb > 0.45 { rgb(59, 59, 59, 1.0) } else { white(1.0) };
        let mark = Affine::translate(r.origin().to_vec2()) * Affine::scale(k) * BezPath::from_svg("M3.4 8L6.7 11.2L12.8 4").unwrap();
        scene.stroke(&Stroke::new(2.3 * k).with_caps(kurbo::Cap::Butt).with_join(kurbo::Join::Miter), self.transform, ink, None, &mark, AntiAliasing::Enabled);
    }

    /// The theme is an attribute of the root element.
    fn dark_scheme_off(&self) -> bool {
        self.context.dom.try_root_element().and_then(|e| e.attr(LocalName::from("data-theme"))) == Some("light")
    }

    fn radio(&self, scene: &mut impl PaintScene, r: Rect) {
        let on = self.element.checkbox_input_checked().unwrap_or(false);
        let accent = self.style.clone_color().as_srgb_color();
        let (c, radius) = (r.center(), r.width() / 2.0);
        let mut disc = |color: Color, radius: f64| scene.fill(Fill::NonZero, self.transform, color, None, &Circle::new(c, radius), AntiAliasing::Enabled);
        let light = self.dark_scheme_off();
        disc(if on { accent } else if light { rgb(118, 118, 118, 1.0) } else { rgb(133, 133, 133, 1.0) }, radius);
        disc(if light { white(1.0) } else { rgb(59, 59, 59, 1.0) }, radius - self.scale);
        if on {
            disc(accent, radius * 0.6);
        }
    }

    /// `input[type=range].lg-range`: the track, then the thumb.
    fn range(&self, scene: &mut impl PaintScene, r: Rect, at: f64) {
        let class = self.node.attr(local_name!("class")).unwrap_or("");
        let has = |c: &str| class.split_ascii_whitespace().any(|x| x == c);
        let (px, light) = (self.scale, self.dark_scheme_off());
        let mid = r.center().y;
        let track = Rect::new(r.x0, mid - 3.0 * px, r.x1, mid + 3.0 * px);
        let (hover, active) = (self.node.is_hovered(), self.node.is_active());
        if !has("scrub") {
            let shape = RoundedRect::from_rect(track, 3.0 * px);
            let inner = NonUniformRoundedRect::from(RoundedRect::from_rect(track.inflate(-px, -px), 2.0 * px));
            scene.fill(Fill::NonZero, self.transform, if light { rgb(0, 0, 0, 0.18) } else { white(0.14) }, None, &shape, AntiAliasing::Enabled);
            // As a Mac's sliders: what is chosen has the accent, which the styles give as the text's colour.
            if !has("mushra-range") && self.node.attr(local_name!("disabled")).is_none() {
                let end = r.x0 + 13.0 * px + at * (r.width() - 26.0 * px);
                scene.push_clip_layer(Fill::NonZero, self.transform, &shape);
                scene.fill(Fill::NonZero, self.transform, self.style.clone_color().as_srgb_color().with_alpha(0.72), None, &Rect { x1: end, ..track }, AntiAliasing::Enabled);
                scene.pop_layer();
            }
            if has("mushra-range") {
                let end = track.x0 + at * track.width();
                let fill = Gradient::new_linear((track.x0, mid), (end.max(track.x0 + 1.0), mid)).with_stops([rgb(2, 132, 199, 1.0), rgb(79, 70, 229, 1.0)]);
                scene.push_clip_layer(Fill::NonZero, self.transform, &shape);
                scene.fill(Fill::NonZero, self.transform, &fill, None, &Rect { x1: end, ..track }, AntiAliasing::Enabled);
                scene.pop_layer();
            }
            scene.draw_box_shadow(self.transform, &inner, Vec2::new(0.0, px), 0.0, 1.5 * px, rgb(0, 0, 0, 0.65), BoxShadowKind::Inset);
            let ring = RoundedRect::from_rect(track.inflate(-0.5 * px, -0.5 * px), 2.5 * px);
            scene.stroke(&Stroke::new(px), self.transform, white(0.14), None, &ring, AntiAliasing::Enabled);
        } else if !hover {
            // The seek bar shows its thumb only under the pointer.
            return;
        }
        let large = has("mushra-range");
        let (w, h) = if large { (36.0 * px, 36.0 * px) } else { (24.0 * px, 16.0 * px) };
        let grown = match (active, hover, large) {
            (true, _, true) => (1.12, 1.12),
            (true, _, false) => (1.22, 1.12),
            (_, true, true) => (1.08, 1.08),
            (_, true, false) => (1.14, 1.14),
            _ => (1.0, 1.0),
        };
        let c = Point::new(r.x0 + px + w / 2.0 + at * (r.width() - w - 2.0 * px), mid);
        let (w, h) = (w * grown.0, h * grown.1);
        let thumb = Rect::new(c.x - w / 2.0, c.y - h / 2.0, c.x + w / 2.0, c.y + h / 2.0);
        let shape = RoundedRect::from_rect(thumb, h.min(w) / 2.0);
        scene.draw_box_shadow(self.transform, &shape.into(), Vec2::new(0.0, 2.0 * px), 0.0, 3.0 * px, rgb(0, 0, 0, 0.5), BoxShadowKind::Outset);
        let shine = Gradient::new_linear((c.x, thumb.y0 + px), (c.x, thumb.y1 - px)).with_stops([(0.0, white(0.96)), (0.55, rgb(232, 241, 255, 0.86)), (1.0, rgb(176, 196, 222, 0.80))]);
        scene.fill(Fill::NonZero, self.transform, &shine, None, &shape, AntiAliasing::Enabled);
        let ring = RoundedRect::from_rect(thumb.inflate(-0.5 * px, -0.5 * px), (h.min(w) - px) / 2.0);
        scene.stroke(&Stroke::new(px), self.transform, if light { rgb(0, 0, 0, 0.35) } else { white(0.92) }, None, &ring, AntiAliasing::Enabled);
    }
}
