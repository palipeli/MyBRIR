//! Level meters, lying in the player bar or standing beside the graph: bars and dB readouts on one small canvas over their (static) tracks and
//! labels. Here they are described; the window's thread reads the sound and moves them (`webish::gauge`).

use std::{cell::RefCell, sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc}, time::Instant};

use futures_channel::mpsc;
use futures_util::StreamExt;
use kurbo::{Point, Rect};
use mac_core::scope::Scope;
use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement, Window};
use webish::{canvas::{letters, rgba}, gauge::{self, Bar, Gauge, Look, Values, Words}};

use crate::{app::{quick, simd, sound}, dom, graph_render as graph};

const FLOOR_DB: f64 = -60.0;
const COLOURS: [[&str; 3]; 2] = [["#34d399", "#67e8f9", "#fcd34d"], ["#34d399", "#fdba74", "#fb7185"]];
/// Below this nothing is heard.
const SILENT: f64 = 3.2e-5;

/// Peak (linear) to dBFS and to the filled share of the bar.
fn level(peak: f64) -> (f64, f64) {
    let db = if peak > 1e-6 { 20.0 * peak.log10() } else { -96.0 };
    (db, ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0))
}

/// In tenths of a dB, so that a figure is only written when it is another one (i32::MIN for -∞).
fn db_tenths(db: f64) -> i32 {
    if db <= -90.0 { i32::MIN } else { (db * 10.0).round() as i32 }
}

fn format_tenths(t: i32) -> String {
    if t == i32::MIN {
        "-∞".into()
    } else {
        format!("{:.1}", f64::from(t) / 10.0)
    }
}

#[cfg(test)]
fn readout(db: f64) -> String {
    format_tenths(db_tenths(db))
}

/// The clip light is on; the user puts it out.
static CLIPPED: AtomicBool = AtomicBool::new(false);

pub fn unclip() {
    CLIPPED.store(false, Relaxed);
}

/// What the window's thread knows of both sides.
struct Levels {
    scopes: [Arc<Scope>; 3],
    samples: Vec<f32>,
    /// Of the bars, in CSS pixels: they go in steps of one.
    lengths: Vec<f64>,
    tenths: [i32; 2],
    heard: Instant,
    clips: mpsc::UnboundedSender<()>,
}

impl Levels {
    fn read(&mut self, look: &Look, to: &mut Values) -> Option<f64> {
        let mut highest = 0f64;
        for side in 0..2 {
            let peak = if look.sounds {
                self.samples.fill(0.0);
                self.scopes.iter().for_each(|s| s.add_last(side, &mut self.samples));
                f64::from(simd::peak(&self.samples))
            } else {
                0.0
            };
            highest = highest.max(peak);
            let (db, share) = level(peak);
            to.bars[side] = (share * self.lengths[side]).round() / self.lengths[side];
            let t = db_tenths(db);
            if look.words && t != self.tenths[side] {
                self.tenths[side] = t;
                to.words[side] = format_tenths(t);
            }
        }
        if highest > SILENT || !look.sounds {
            self.heard = look.at;
        }
        gauge::set_quiet(look.at.duration_since(self.heard).as_secs_f64() > 2.0);
        if highest >= 0.99 && !CLIPPED.swap(true, Relaxed) {
            let _ = self.clips.unbounded_send(());
        }
        None
    }
}

struct Meters {
    canvas: HtmlCanvasElement,
    tracks: Vec<HtmlElement>,
    /// What it is described for: the canvas and both tracks, pixel ratio, theme.
    look: ([[f64; 4]; 3], f64, bool),
    clips: mpsc::UnboundedSender<()>,
}

impl Meters {
    fn new(window: &Window) -> Option<Meters> {
        let canvas: HtmlCanvasElement = dom::by_id(&window.document()?, "playerMeters")?.dyn_into().ok()?;
        let tracks = dom::elements(&canvas.parent_element()?.query_selector_all("[data-meter-track]").ok()?).into_iter().filter_map(|t| t.dyn_into().ok()).collect();
        let (clips, mut told) = mpsc::unbounded();
        wasm_bindgen_futures::spawn_local(async move {
            while told.next().await.is_some() {
                crate::app::engine::clipped();
            }
        });
        Some(Meters { canvas, tracks, look: Default::default(), clips })
    }

    /// Describes them anew if they are in another place, or look otherwise.
    fn follow(&mut self, window: &Window) {
        let of = |e: &web_sys::Element| {
            let r = e.get_bounding_client_rect();
            [r.left(), r.top(), r.width(), r.height()]
        };
        let [Some(a), Some(b)] = [0, 1].map(|i| self.tracks.get(i)) else { return };
        let look = ([of(&self.canvas), of(a), of(b)], window.device_pixel_ratio(), graph::is_light(window));
        // Where it is in the window does not matter, only where the tracks are on it.
        let on = |(all, ratio, light): &([[f64; 4]; 3], f64, bool)| ([1, 2].map(|i| [all[i][0] - all[0][0], all[i][1] - all[0][1], all[i][2], all[i][3]]), all[0][2], all[0][3], *ratio, *light);
        if on(&self.look) == on(&look) {
            return;
        }
        self.look = look;
        let ([all, ..], ratio, _) = look;
        if all[2] == 0.0 {
            // They are not shown.
            return gauge::describe(self.canvas.as_ref(), None);
        }
        self.canvas.set_width((all[2] * ratio).round() as u32);
        self.canvas.set_height((all[3] * ratio).round() as u32);
        let style = window.get_computed_style(&self.canvas).ok().flatten();
        let get = |key: &str| style.as_ref().and_then(|s| s.get_property_value(key).ok()).unwrap_or_default();
        let letters = Arc::new(letters(&format!("{} {}", get("font-size"), get("font-family")), "0123456789.-∞", ratio, false));
        let colour = rgba(&get("color"));
        let (bars, _, _, _, _) = on(&self.look);
        let (mut lengths, mut described, mut words) = (Vec::new(), Vec::new(), Vec::new());
        for ([x, y, w, h], colours) in bars.into_iter().zip(COLOURS) {
            // Inside the border.
            let area = Rect::new(x + 1.0, y + 1.0, x + w - 1.0, y + h - 1.0);
            let stands = area.height() > area.width();
            lengths.push(area.height().max(area.width()).max(1.0));
            let at = if stands { Point::new(area.center().x, area.y1 + 14.0) } else { Point::new(all[2], area.center().y + 0.5) };
            words.push(Words { letters: letters.clone(), at: Point::new(at.x * ratio, at.y * ratio + letters.middle), before: if stands { 0.5 } else { 1.0 }, colour, longest: "-88.8".into() });
            described.push(Bar { area: area.scale_from_origin(ratio), colours: [0.0, 0.5, 1.0].into_iter().zip(colours.map(rgba)).collect() });
        }
        let mut levels = Levels { scopes: sound::scopes(), samples: vec![0.0; 512], lengths, tenths: [i32::MAX; 2], heard: Instant::now(), clips: self.clips.clone() };
        gauge::describe(self.canvas.as_ref(), Some(Gauge {
            bars: described,
            words,
            values: Values { bars: vec![0.0; 2], words: vec!["-∞".into(); 2], ..Default::default() },
            read: Some(Box::new(move |look, to| levels.read(look, to))),
            ..Default::default()
        }));
    }
}

/// The ring of the Spatial menu icon, which turns while the player sounds. It turns as a picture on a canvas, which the window server moves by
/// itself; the SVG takes over at rest.
struct Ring {
    svg: web_sys::CssStyleDeclaration,
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// Live: the icon's colour now.
    style: web_sys::CssStyleDeclaration,
    /// Pixels and colour that it is drawn with.
    drawn: (u32, String),
    /// Since when it turns, and from where.
    turning: Option<Instant>,
    from: f64,
}

/// One turn. Slow enough that a step at 10 fps is under a pixel.
const TURN_S: f64 = 8.0;

/// macOS's "Reduce motion".
pub fn reduced_motion() -> bool {
    web_sys::window().and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten()).is_some_and(|q| q.matches())
}

impl Ring {
    fn new(window: &Window) -> Option<Ring> {
        let doc = window.document()?;
        let svg = dom::by_id(&doc, "spatialRing")?.unchecked_ref::<HtmlElement>().style();
        let canvas: HtmlCanvasElement = dom::by_id(&doc, "spatialRingTurning")?.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        let style = window.get_computed_style(&canvas).ok()??;
        Some(Ring { svg, canvas, ctx, style, drawn: Default::default(), turning: None, from: 0.0 })
    }

    /// Share of a turn.
    fn place(&self) -> f64 {
        (self.from + self.turning.map_or(0.0, |t| t.elapsed().as_secs_f64() / TURN_S)).fract()
    }

    fn turn(&mut self, on: bool) {
        if on == self.turning.is_some() {
            return;
        }
        if on {
            self.turning = Some(Instant::now());
            let _ = self.canvas.style().set_property("display", "block");
            let _ = self.svg.set_property("visibility", "hidden");
            webish::canvas::turns(self.canvas.as_ref(), Some((self.from, TURN_S)));
            return;
        }
        // The SVG where the canvas stopped; the canvas gives its memory back.
        self.from = self.place();
        self.turning = None;
        let _ = self.svg.set_property("transform", &format!("rotate({:.1}deg)", self.from * 360.0));
        let _ = self.svg.remove_property("visibility");
        let _ = self.canvas.style().remove_property("display");
        webish::canvas::turns(self.canvas.as_ref(), None);
        self.canvas.set_width(0);
        self.canvas.set_height(0);
        self.drawn = Default::default();
    }

    /// After a layout: the path and the dot of `#spatialRing`, 24 units wide.
    fn follow(&mut self, window: &Window) {
        if self.turning.is_none() {
            return;
        }
        let look = ((f64::from(self.canvas.client_width()) * window.device_pixel_ratio()).round() as u32, self.style.get_property_value("color").unwrap_or_default());
        if look.0 == 0 || look == self.drawn {
            return;
        }
        self.canvas.set_width(look.0);
        self.canvas.set_height(look.0);
        let (ctx, scale) = (&self.ctx, f64::from(look.0) / 24.0);
        let _ = ctx.set_transform(scale, 0.0, 0.0, scale, 12.0 * scale, 12.0 * scale);
        ctx.set_stroke_style_str(&look.1);
        ctx.set_fill_style_str(&look.1);
        ctx.set_line_width(2.2);
        ctx.set_line_cap("round");
        ctx.begin_path();
        let _ = ctx.arc(0.0, 0.0, 9.0, (-2.3f64).atan2(8.7), (-8.7f64).atan2(2.3) + std::f64::consts::TAU);
        ctx.stroke();
        ctx.begin_path();
        let _ = ctx.arc(6.4, -6.4, 2.3, 0.0, std::f64::consts::TAU);
        ctx.fill();
        self.drawn = look;
    }
}

struct Panel {
    window: Window,
    meters: Option<Meters>,
    ring: Option<Ring>,
}

thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

/// After a layout: what is in another place now, or looks otherwise.
pub fn settle() {
    PANEL.with_borrow_mut(|p| {
        let Some(Panel { window, meters, ring }) = p else { return };
        meters.iter_mut().for_each(|m| m.follow(window));
        ring.iter_mut().for_each(|r| r.follow(window));
    });
}

/// The Spatial menu icon turns while the player sounds and somebody sees it.
pub fn turn_icon(hidden: bool) {
    PANEL.with_borrow_mut(|p| {
        if let Some(Panel { ring: Some(ring), .. }) = p {
            ring.turn(quick::spatial_playing() && !hidden && !reduced_motion());
        }
    });
}

pub fn init(window: &Window) {
    PANEL.set(Some(Panel { window: window.clone(), meters: Meters::new(window), ring: Ring::new(window) }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_readouts() {
        assert_eq!(level(1.0), (0.0, 1.0));
        assert_eq!(level(0.0), (-96.0, 0.0));
        assert!((level(0.0316227766).1 - 0.5).abs() < 1e-6);
        
        assert_eq!(readout(level(0.5).0), "-6.0");
        assert_eq!(readout(level(0.0).0), "-∞");
    }

    /// A look at silence, at a pause and at nothing that plays.
    #[test]
    fn says_when_nothing_is_heard() {
        let (clips, _told) = mpsc::unbounded();
        let mut l = Levels { scopes: Default::default(), samples: vec![0.0; 512], lengths: vec![100.0, 100.0], tenths: [i32::MAX; 2], heard: Instant::now(), clips };
        let mut v = Values { bars: vec![1.0; 2], words: vec!["0.0".into(); 2], ..Default::default() };
        let look = |s: f64, sounds: bool| Look { at: Instant::now() + std::time::Duration::from_secs_f64(s), since: 0.1, gap: 0.1, glides: true, sounds, words: true };
        assert_eq!(l.read(&look(0.5, true), &mut v), None);
        assert!(!gauge::quiet() && v.bars == [0.0; 2] && v.words == ["-∞"; 2]);
        l.read(&look(3.0, true), &mut v);
        assert!(gauge::quiet());
        l.read(&look(3.1, false), &mut v);
        assert!(!gauge::quiet(), "nothing plays: that is no silence");
    }
}
