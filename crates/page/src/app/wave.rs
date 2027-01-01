//! The pictures of the recorder. What comes in goes by from right to left in bars of a fifteenth of a second: left above the middle and
//! right below it, the highest sample pale and the mean power full, what is recorded in red. Each bar is drawn once, a moment before it
//! comes into view, and Core Animation moves them (`webish::gauge::Row`). Also the clock, the ring around the button that swells with the
//! sound, and a whole recording in one picture. Here all of it gets its place and its colours; the window's thread reads the sound.

use std::{cell::RefCell, ops::Range, sync::{Arc, Mutex}, time::Instant};

use kurbo::Point;
use mac_core::{record::Overview, scope::{Level, Scope, STEPS}};
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};
use webish::{canvas::{letters, make_live, rgba}, gauge::{self, held, Colour, Disc, Gauge, Look, Pieces, Row, Values, Words}};

use super::{capture, sound};
use crate::{dom, graph_render};

/// CSS pixels from one bar to the next, and of a bar. Eight and five on the screen: at 60 frames a second a bar goes on by two each time.
const PITCH: f64 = 5.0;
const WIDE: f64 = 3.125;
/// Bars of a second, and the scope's steps of a bar.
const RATE: u64 = 15;
const EACH: u64 = STEPS as u64 / RATE;
/// Seconds from a sound's arrival until its bar comes into view, without the time from one look to the next: the bar itself, a block of sound,
/// and a little for looks that come late.
const LATE: f64 = 0.1;
/// A row is told anew after this many seconds, with the speed that puts it right again: our clock and the device's are not the same.
const ANEW: f64 = 8.0;
/// Further off than this it jumps.
const OFF: f64 = 0.12;

thread_local!(static WAVE: RefCell<Option<Wave>> = const { RefCell::new(None) });

/// What the page tells the window's thread.
#[derive(Default)]
struct Told {
    scope: Arc<Scope>,
    /// Steps that were recorded, each time.
    recorded: Vec<Range<u64>>,
    /// The highest sample since the clock began.
    highest: f32,
    /// Seconds of a recording that runs, and when that was so.
    recording: Option<(f64, Instant)>,
}

/// A canvas that is as large as its place.
struct Board {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// CSS pixels, and the screen's for one of them.
    size: (f64, f64),
    ratio: f64,
}

impl Board {
    fn new(name: &str, live: bool) -> Option<Board> {
        let canvas: HtmlCanvasElement = dom::by_id(&web_sys::window()?.document()?, name)?.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        if live {
            make_live(&canvas);
        }
        Some(Board { canvas, ctx, size: (0.0, 0.0), ratio: 1.0 })
    }

    /// Whether it has another size than before, when all has to be drawn anew.
    fn fit(&mut self) -> bool {
        let r = self.canvas.get_bounding_client_rect();
        let ratio = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio());
        if r.width() < 1.0 || r.height() < 1.0 || (r.width(), r.height(), ratio) == (self.size.0, self.size.1, self.ratio) {
            return false;
        }
        (self.size, self.ratio) = ((r.width(), r.height()), ratio);
        self.canvas.set_width((r.width() * ratio).round() as u32);
        self.canvas.set_height((r.height() * ratio).round() as u32);
        let _ = self.ctx.set_transform(ratio, 0.0, 0.0, ratio, 0.0, 0.0);
        true
    }

    fn describe(&self, gauge: Option<Gauge>) {
        gauge::describe(self.canvas.as_ref(), gauge.filter(|_| self.size.0 > 0.0));
    }
}

/// Share of the height: a sample of half the height is 12 dB below full scale.
fn height(level: f32) -> f64 {
    f64::from(level.clamp(0.0, 1.0)).sqrt()
}

/// Where the right edge is in the sound's time, in seconds, and how fast it goes on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    edge: f64,
    speed: f64,
    /// Our time, in milliseconds.
    since: f64,
}

impl Run {
    fn now(&self, at: f64) -> f64 {
        self.edge + self.speed * (at - self.since) / 1000.0
    }
}

/// How it goes on, if it has to be told anew. `known`: seconds of sound so far; `late`: how far behind it is to be; `stands`: there is no more
/// sound at the moment; `off`: by how much it was ahead of its place, in the middle of some looks; `glides`: it moves by itself between two.
fn goes_on(run: Option<Run>, at: f64, known: f64, late: f64, stands: bool, off: f64, glides: bool) -> Option<Run> {
    let want = known - late;
    let Some(r) = run else { return Some(Run { edge: want, speed: if glides && !stands { 1.0 } else { 0.0 }, since: at }) };
    let now = r.now(at);
    if stands {
        // The last bars still come into view.
        let end = now.min(known);
        return (r.speed != 0.0 && now >= known || !glides && r.edge != known).then_some(Run { edge: if glides { end } else { known }, speed: 0.0, since: at });
    }
    if !glides {
        return (r.speed != 0.0 || r.edge != want).then_some(Run { edge: want, speed: 0.0, since: at });
    }
    if r.speed == 0.0 || (now - want).abs() > OFF {
        return Some(Run { edge: want, speed: 1.0, since: at });
    }
    (at - r.since > ANEW * 1000.0).then(|| Run { edge: now, speed: (1.0 - off / ANEW).clamp(0.97, 1.03), since: at })
}

/// The row, as the window's thread goes on with it.
struct Goes {
    told: Arc<Mutex<Told>>,
    begun: Instant,
    size: (f64, f64),
    ratio: f64,
    /// Of left, right and what is recorded.
    colours: [Colour; 3],
    /// The bar after the last one that is drawn.
    drawn: u64,
    run: Option<Run>,
    off: f64,
    /// Steps at the last look, and when there were more last.
    steps: u64,
    grew: f64,
}

impl Goes {
    /// A bar in the canvas's pixels: of each side the highest sample, and over it the mean power.
    fn bar(&self, told: &Told, n: u64) -> Pieces {
        let level = Level::of((n * EACH..(n + 1) * EACH).map(|s| told.scope.step(s)));
        let recorded = told.recorded.iter().any(|r| r.start < (n + 1) * EACH && n * EACH < r.end);
        let (middle, k) = (self.size.1 / 2.0, self.ratio);
        std::array::from_fn(|i| {
            let (side, pale) = (i / 2, i % 2 == 0);
            // Silence is a row of dots.
            let long = (height(if pale { level.peak[side] } else { level.rms[side] }) * (middle - 1.0)).max(1.25);
            let (from, to) = if side == 0 { (middle - 0.625 - long, middle - 0.625) } else { (middle + 0.625, middle + 0.625 + long) };
            let [r, g, b, a] = self.colours[if recorded { 2 } else { side }];
            ((from * k) as f32, (to * k) as f32, [r, g, b, if pale { 0.42 * a } else { a }])
        })
    }

    fn look(&mut self, look: &Look, row: &mut Row) {
        let told = self.told.clone();
        let told = held(&told);
        let steps = told.scope.steps();
        if steps.end == 0 {
            // Nothing has come in yet.
            row.bars.clear();
            (self.drawn, self.run) = (0, None);
            return;
        }
        let at = look.at.saturating_duration_since(self.begun).as_secs_f64() * 1000.0;
        if steps.end != self.steps {
            // Counted from the start of the app, so it only ever goes up.
            (self.steps, self.grew) = (steps.end, at);
        }
        let (known, wide, late) = (steps.end as f64 / f64::from(STEPS), self.size.0, LATE + if look.sounds { look.gap } else { 0.0 });
        if let Some(r) = self.run {
            self.off += 0.05 * (r.now(at) - (known - late) - self.off);
        }
        let next = if look.sounds {
            goes_on(self.run, at, known, late, at - self.grew > 250.0 + 1000.0 * look.gap, self.off, look.glides)
        } else {
            Some(Run { edge: known, speed: 0.0, since: at })
        };
        let (pixels, ratio, seconds) = (RATE as f64 * PITCH, self.ratio, wide / (RATE as f64 * PITCH));
        if next.is_some() {
            self.run = next;
            // It is put right with this.
            self.off = 0.0;
        }
        let edge = self.run.map_or(known, |r| r.now(at));
        let oldest = ((edge - seconds) * RATE as f64).floor().max(0.0) as u64;
        let end = steps.end / EACH;
        // Those before a pause in which nobody looked are drawn already, or lost.
        row.bars.extend((self.drawn.max(oldest).max(steps.start.div_ceil(EACH))..end).map(|n| (n as i64, self.bar(&told, n))));
        self.drawn = end;
        (row.pitch, row.wide) = (PITCH * ratio, WIDE * ratio);
        if let Some(r) = next {
            (row.at, row.speed, row.since) = ((r.edge * pixels - wide) * ratio, r.speed * pixels * ratio, Some(look.at));
        }
        while row.bars.front().is_some_and(|b| b.0 < oldest as i64) {
            row.bars.pop_front();
        }
    }
}

/// The last fifteenth of a second.
fn level_now(told: &Told, sounds: bool) -> Level {
    let steps = told.scope.steps();
    if sounds { Level::of((steps.end.saturating_sub(EACH).max(steps.start)..steps.end).map(|n| told.scope.step(n))) } else { Level::default() }
}

/// Time and levels.
fn tell(told: &mut Told, look: &Look, to: &mut Values) {
    let now = level_now(told, look.sounds);
    let peak = now.peak[0].max(now.peak[1]);
    told.highest = told.highest.max(peak);
    if !look.words {
        return;
    }
    let db = |x: f32| if x > 1e-4 { format!("{:.1}", 20.0 * x.log10()) } else { "-\u{221e}".into() };
    // Between the reports of a recording, which come once a second.
    let t = told.recording.map_or(0.0, |(s, at)| s + if look.sounds && s > 0.0 { look.at.saturating_duration_since(at).as_secs_f64().min(1.5) } else { 0.0 });
    to.words = vec![format!("{}.{}", super::recorder::clock(t as u64), (t * 10.0) as u64 % 10), format!("in {} dB", db(peak)), format!("peak {} dB", db(told.highest))];
}

/// What all of it is described for: theme, colours of left and right, which sound, whether it is recorded.
type Shown = (bool, [&'static str; 2], usize, bool);

struct Wave {
    row: Board,
    clock: Board,
    ring: Board,
    take: Board,
    head: Board,
    told: Arc<Mutex<Told>>,
    /// 0: what is captured, 2: Spatial.
    source: usize,
    shown: Option<Shown>,
    overview: Overview,
    /// How the head goes: the place as a share, and shares a second.
    playing: Option<(f64, f64)>,
}

fn red(light: bool) -> &'static str {
    if light { "#d70015" } else { "#ff453a" }
}

impl Wave {
    /// After a layout, or something else that is to be seen in them: describes them anew if they have another size or look.
    fn follow(&mut self) {
        let Some(w) = web_sys::window() else { return };
        let light = graph_render::is_light(&w);
        let recording = held(&self.told).recording.is_some();
        let shown = Some((light, graph_render::side_colours(light), self.source, recording));
        let (other, known) = (self.shown != shown, self.shown);
        let sized = [&mut self.row, &mut self.clock, &mut self.ring, &mut self.take, &mut self.head].map(Board::fit);
        self.shown = shown;
        // The row goes on as it is when a recording begins: its bars are drawn one by one.
        if sized[0] || known.is_none_or(|k| (k.0, k.1, k.2) != (light, graph_render::side_colours(light), self.source)) {
            let sides = graph_render::side_colours(light);
            let mut goes = Goes { told: self.told.clone(), begun: Instant::now(), size: self.row.size, ratio: self.row.ratio, colours: [sides[0], sides[1], red(light)].map(rgba), drawn: 0, run: None, off: 0.0, steps: 0, grew: 0.0 };
            self.row.describe(Some(Gauge {
                read: Some(Box::new(move |look, to| {
                    goes.look(look, &mut to.row);
                    None
                })),
                ..Default::default()
            }));
        }
        if sized[1] || other {
            self.describe_clock(&w, light, recording);
        }
        if sized[2] || other {
            let (told, middle, k) = (self.told.clone(), self.ring.size.0 / 2.0, self.ring.ratio);
            self.ring.describe(recording.then(|| Gauge {
                discs: vec![Disc { at: Point::new(middle * k, middle * k), radius: LARGEST * k, colour: rgba(if light { "rgba(215, 0, 21, 0.22)" } else { "rgba(255, 69, 58, 0.30)" }) }],
                values: Values { discs: vec![RING / LARGEST], ..Default::default() },
                read: Some(Box::new(move |look, to| {
                    let now = level_now(&held(&told), look.sounds);
                    to.discs[0] = (RING + (LARGEST - RING) * height(now.rms[0].max(now.rms[1]))) / LARGEST;
                    None
                })),
                ..Default::default()
            }));
        }
        if sized[3] || other {
            self.show_take(light);
        }
        if sized[4] || other {
            self.show_head(light);
        }
    }

    fn describe_clock(&self, w: &web_sys::Window, light: bool, recording: bool) {
        let family = w.get_computed_style(&self.clock.canvas).ok().flatten().and_then(|s| s.get_property_value("font-family").ok()).unwrap_or_default();
        let k = self.clock.ratio;
        let (strong, weak) = if light { ("#2e3436", "#525252") } else { ("#ffffff", "#9a9a9a") };
        // Figures of one width: nothing moves but what changes.
        let clock = Arc::new(letters(&format!("600 27px {family}"), "0123456789:.", k, true));
        let small = Arc::new(letters(&format!("11px {family}"), "0123456789.-\u{221e} indBpeak", k, false));
        let words = [(clock, 0.0, 25.0, if recording { red(light) } else { strong }, "0:00:00.0"), (small.clone(), 1.0, 43.0, weak, "in -88.8 dB"), (small, 86.0, 43.0, weak, "peak -88.8 dB")];
        let told = self.told.clone();
        let mut values = Values::default();
        tell(&mut held(&told), &Look { at: Instant::now(), since: 0.0, gap: 0.0, glides: false, sounds: false, words: true }, &mut values);
        self.clock.describe(Some(Gauge {
            words: words.into_iter().map(|(letters, x, y, colour, longest)| Words { letters, at: Point::new(x * k, y * k), before: 0.0, colour: rgba(colour), longest: longest.into() }).collect(),
            values,
            read: Some(Box::new(move |look, to| {
                tell(&mut held(&told), look, to);
                None
            })),
            ..Default::default()
        }));
    }

    /// Nobody sees the page: its pictures go.
    fn rest(&mut self) {
        for b in [&mut self.row, &mut self.clock, &mut self.ring, &mut self.head] {
            b.size = (0.0, 0.0);
            b.describe(None);
        }
        self.shown = None;
    }

    /// The whole recording, as wide as its place.
    fn show_take(&mut self, light: bool) {
        let (ctx, (wide, high)) = (&self.take.ctx, self.take.size);
        if wide < 1.0 {
            return;
        }
        ctx.clear_rect(0.0, 0.0, wide, high);
        let pitch = 4.0;
        let bars = self.overview.bars((wide / pitch) as usize);
        // A short one has fewer levels than there is room for.
        let each = wide / bars.len().max(1) as f64;
        ctx.set_fill_style_str(red(light));
        for (alpha, of) in [(0.42, (|l: &Level, s: usize| l.peak[s]) as fn(&Level, usize) -> f32), (1.0, |l, s| l.rms[s])] {
            ctx.set_global_alpha(alpha);
            ctx.begin_path();
            for (i, l) in bars.iter().enumerate() {
                let [up, down] = [0, 1].map(|s| (height(of(l, s)) * (high / 2.0)).max(0.75));
                let _ = ctx.round_rect_with_f64(i as f64 * each, high / 2.0 - up, each * 0.62, up + down, (each * 0.31).min((up + down) / 2.0));
            }
            ctx.fill();
        }
        ctx.set_global_alpha(1.0);
    }

    fn show_head(&mut self, light: bool) {
        let Some((place, speed)) = self.playing else { return self.head.describe(None) };
        let ((wide, high), ratio) = (self.head.size, self.head.ratio);
        const LINE: f64 = 2.5;
        let c = if light { 0.18 } else { 1.0 };
        let line = [(0.0, (high * ratio) as f32, [c, c, c, 1.0]), Default::default(), Default::default(), Default::default()];
        // The line goes on, so the edge beside it goes back.
        let (at, speed) = ((LINE / 2.0 - place * wide) * ratio, -speed * wide * ratio);
        self.head.describe(Some(Gauge { values: Values { row: Row { bars: [(0, line)].into(), pitch: 8.0 * ratio, wide: LINE * ratio, look: 0, at, speed, since: Some(Instant::now()) }, ..Default::default() }, ..Default::default() }));
    }
}

/// Of the ring around the button: at rest, and at full scale.
const RING: f64 = 26.0;
const LARGEST: f64 = 37.5;

fn with<T>(f: impl FnOnce(&mut Wave) -> T) -> Option<T> {
    WAVE.with_borrow_mut(|w| w.as_mut().map(f))
}

/// Another size, theme or state, while the page is seen.
pub fn follow() {
    if capture::looks() {
        with(Wave::follow);
    }
}

/// Nobody sees the page: its pictures go.
pub fn rest() {
    with(Wave::rest);
}

/// What is shown: 0: what is captured, 2: Spatial.
pub fn source(which: usize) {
    with(|w| {
        if w.source != which {
            w.source = which;
            let mut told = held(&w.told);
            told.recorded.clear();
            told.scope = sound::scopes()[which].clone();
        }
    });
    follow();
}

/// Has anything come in from there?
pub fn empty() -> bool {
    with(|w| held(&w.told).scope.steps().is_empty()).unwrap_or(true)
}

/// From here on it is recorded, or no longer.
pub fn records(on: bool) {
    with(|w| {
        let mut told = held(&w.told);
        let now = told.scope.steps().end;
        told.recording = on.then(|| (0.0, Instant::now()));
        if on {
            told.recorded.push(now..u64::MAX);
            told.highest = 0.0;
            // Only a minute of it can be seen.
            let kept = told.recorded.len().saturating_sub(8);
            told.recorded.drain(..kept);
        } else if let Some(r) = told.recorded.last_mut().filter(|r| r.end == u64::MAX) {
            r.end = now;
        }
    });
    follow();
}

/// So much is recorded by now.
pub fn recorded(seconds: f64) {
    with(|w| held(&w.told).recording = Some((seconds, Instant::now())));
}

/// The levels begin anew: another capture.
pub fn begins() {
    with(|w| held(&w.told).highest = 0.0);
}

pub fn take(overview: Overview) {
    with(|w| {
        w.overview = overview;
        let light = web_sys::window().is_some_and(|w| graph_render::is_light(&w));
        w.show_take(light);
    });
}

/// The head of a recording that plays: where it is as a share of all, and shares a second; `None`: it is not shown.
pub fn head(playing: Option<(f64, f64)>) {
    with(|w| {
        w.playing = playing;
        w.show_head(web_sys::window().is_some_and(|w| graph_render::is_light(&w)));
    });
}

/// `live`: the window shows by itself what moves (`crate::live_layers`).
pub fn init(live: bool) {
    let board = |name, live| Board::new(name, live);
    let (Some(row), Some(clock), Some(ring), Some(take), Some(head)) = (board("recLive", live), board("recClock", live), board("recRing", live), board("recTakeBars", false), board("recTakeHead", live)) else { return };
    let told = Told { scope: sound::scopes()[0].clone(), ..Default::default() };
    WAVE.set(Some(Wave { row, clock, ring, take, head, told: Arc::new(Mutex::new(told)), source: 0, shown: None, overview: Overview::default(), playing: None }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks fifteen times a second at sound that comes in blocks by a clock which is 0.02% faster than ours.
    #[test]
    fn the_row_keeps_up_without_a_jump() {
        let (mut run, mut off, mut told, mut worst) = (None::<Run>, 0.0, 0, 0f64);
        let late = LATE + 1.0 / 15.0;
        for look in 0..15 * 600 {
            // Not quite evenly.
            let at = look as f64 * 1000.0 / 15.0 + (look % 7) as f64;
            let known = ((at / 1000.0 * 1.0002 * 93.75).floor() / 93.75 * 60.0).floor() / 60.0;
            if let Some(r) = run {
                off += 0.05 * (r.now(at) - (known - late) - off);
            }
            if let Some(r) = goes_on(run, at, known, late, false, off, true) {
                if let Some(old) = run.filter(|_| look > 15) {
                    assert!((old.now(at) - r.edge).abs() < 1e-9, "a jump at {at}");
                }
                (run, off, told) = (Some(r), 0.0, told + 1);
            }
            // All that comes into view until the next look has come in, and not long ago.
            let is = known - run.unwrap().now(at);
            worst = worst.max((is - late).abs());
            assert!(is > 2.0 / RATE as f64, "{is} at {at}");
        }
        assert!(worst < 0.06 && told < 80, "{worst}, told {told} times");
    }

    #[test]
    fn it_stands_when_there_is_no_more_and_goes_on_after() {
        let goes_on = |run, at, known, stands, off, glides| super::goes_on(run, at, known, 0.15, stands, off, glides);
        let r = goes_on(None, 0.0, 10.0, false, 0.0, true).unwrap();
        assert_eq!((r.edge, r.speed), (9.85, 1.0));
        // The last bars come into view, then it stands.
        assert_eq!(goes_on(Some(r), 100.0, 10.0, true, 0.0, true), None);
        let still = goes_on(Some(r), 200.0, 10.0, true, 0.0, true).unwrap();
        assert_eq!((still.edge, still.speed), (10.0, 0.0));
        assert_eq!(goes_on(Some(still), 300.0, 10.0, true, 0.0, true), None);
        assert_eq!(goes_on(Some(still), 400.0, 10.1, false, 0.0, true).unwrap().speed, 1.0);
        // In steps, if it is not to glide: it is told only when there is something new.
        let step = goes_on(Some(r), 200.0, 10.2, false, 0.0, false).unwrap();
        assert_eq!((step.edge, step.speed), (10.2 - 0.15, 0.0));
        assert_eq!(goes_on(Some(step), 260.0, 10.2, false, 0.0, false), None);
        assert_eq!(goes_on(Some(step), 800.0, 10.2, true, 0.0, false).unwrap().edge, 10.2);
    }

    #[test]
    fn half_the_height_is_twelve_decibels() {
        assert!((height(0.251_188_6) - 0.5).abs() < 2e-3 && height(3.0) == 1.0 && height(0.0) == 0.0);
    }
}
