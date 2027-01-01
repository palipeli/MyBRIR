//! The pictures of the recorder. What comes in goes by from right to left in bars of a fifteenth of a second: left above the middle and
//! right below it, the highest sample pale and the mean power full, what is recorded in red. Each bar is drawn once, a moment before it
//! comes into view, and Core Animation moves them (`webish::canvas::Row`): between two looks at the sound nothing of ours runs.
//! Also the clock, the ring around the button that swells with the sound, and a whole recording in one picture.

use std::cell::{Cell, RefCell};

use mac_core::{record::Overview, scope::{Level, STEPS}};
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};
use webish::canvas::{change_row, make_live, no_row, rgba, Bar};

use super::sound;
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

thread_local! {
    static WAVE: RefCell<Option<Wave>> = const { RefCell::new(None) };
    /// Goes up when the canvases may have another size.
    static SIZES: Cell<u32> = const { Cell::new(1) };
}

/// A canvas that is as large as its place.
struct Board {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// Its number, if the window shows it by itself.
    slot: usize,
    /// CSS pixels, and the screen's for one of them.
    size: (f64, f64),
    ratio: f64,
    measured: u32,
}

impl Board {
    fn new(name: &str, live: bool) -> Option<Board> {
        let canvas: HtmlCanvasElement = dom::by_id(&web_sys::window()?.document()?, name)?.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        let slot = if live { make_live(&canvas) } else { usize::MAX };
        Some(Board { canvas, ctx, slot, size: (0.0, 0.0), ratio: 1.0, measured: 0 })
    }

    /// Whether it has a size; and whether that is another one than before, when all has to be drawn anew.
    fn fit(&mut self) -> Option<bool> {
        let turn = SIZES.get();
        if self.measured == turn {
            return (self.size.0 > 0.0).then_some(false);
        }
        let r = self.canvas.get_bounding_client_rect();
        if r.width() < 1.0 || r.height() < 1.0 {
            return None;
        }
        self.measured = turn;
        let ratio = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio());
        if (r.width(), r.height()) == self.size && ratio == self.ratio {
            return Some(false);
        }
        (self.size, self.ratio) = ((r.width(), r.height()), ratio);
        self.canvas.set_width((r.width() * ratio).round() as u32);
        self.canvas.set_height((r.height() * ratio).round() as u32);
        let _ = self.ctx.set_transform(ratio, 0.0, 0.0, ratio, 0.0, 0.0);
        Some(true)
    }

    fn clear(&self) {
        self.ctx.clear_rect(0.0, 0.0, self.size.0, self.size.1);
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

struct Wave {
    row: Board,
    clock: Board,
    ring: Board,
    take: Board,
    head: Board,
    /// The bar after the last one that is drawn.
    drawn: u64,
    run: Option<Run>,
    off: f64,
    /// Steps at the last look, and when there were more last.
    steps: u64,
    grew: f64,
    /// 0: what is captured, 2: Spatial.
    source: usize,
    /// Steps that were recorded, each time.
    recorded: Vec<std::ops::Range<u64>>,
    /// Theme and colours; those of left, right and what is recorded.
    light: bool,
    sides: [&'static str; 2],
    colours: [[f32; 4]; 3],
    font: String,
    shown: String,
    /// The highest sample since the clock began.
    highest: f32,
    overview: Overview,
    /// How the head goes: the place as a share, and shares a second.
    playing: Option<(f64, f64)>,
}

impl Wave {
    fn red(&self) -> &'static str {
        if self.light { "#d70015" } else { "#ff453a" }
    }

    /// Another theme, or another colourway.
    fn restyle(&mut self) -> bool {
        let Some(w) = web_sys::window() else { return false };
        let light = graph_render::is_light(&w);
        let sides = graph_render::side_colours(light);
        let changed = (light, sides) != (self.light, self.sides) || self.font.is_empty();
        if changed {
            (self.light, self.sides) = (light, sides);
            self.colours = [sides[0], sides[1], self.red()].map(rgba);
            if let Ok(Some(style)) = w.get_computed_style(&self.clock.canvas) {
                self.font = style.get_property_value("font-family").unwrap_or_default();
            }
            self.shown.clear();
        }
        changed
    }

    /// A bar in the canvas's pixels: of each side the highest sample, and over it the mean power.
    fn bar(&self, n: u64) -> Bar {
        let scope = &sound::scopes()[self.source];
        let level = Level::of((n * EACH..(n + 1) * EACH).map(|s| scope.step(s)));
        let recorded = self.recorded.iter().any(|r| r.start < (n + 1) * EACH && n * EACH < r.end);
        let (middle, k) = (self.row.size.1 / 2.0, self.row.ratio);
        std::array::from_fn(|i| {
            let (side, pale) = (i / 2, i % 2 == 0);
            // Silence is a row of dots.
            let long = (height(if pale { level.peak[side] } else { level.rms[side] }) * (middle - 1.0)).max(1.25);
            let (from, to) = if side == 0 { (middle - 0.625 - long, middle - 0.625) } else { (middle + 0.625, middle + 0.625 + long) };
            let [r, g, b, a] = self.colours[if recorded { 2 } else { side }];
            ((from * k) as f32, (to * k) as f32, [r, g, b, if pale { 0.42 * a } else { a }])
        })
    }

    /// `gap`: seconds until the next look; `None`: there is none.
    fn look(&mut self, at: f64, gap: Option<f64>, glides: bool) {
        let scope = sound::scopes()[self.source].clone();
        let steps = scope.steps();
        if steps.end == 0 || self.row.slot == usize::MAX {
            return self.forget();
        }
        let Some(other) = self.row.fit() else { return };
        if self.restyle() || other {
            // Also what cannot be drawn anew, for its levels are no longer held.
            self.forget();
        }
        if steps.end != self.steps {
            // Counted from the start of the app, so it only ever goes up.
            (self.steps, self.grew) = (steps.end, at);
        }
        let (known, wide, late) = (steps.end as f64 / f64::from(STEPS), self.row.size.0, LATE + gap.unwrap_or(0.0));
        if let Some(r) = self.run {
            self.off += 0.05 * (r.now(at) - (known - late) - self.off);
        }
        let next = match gap {
            Some(gap) => goes_on(self.run, at, known, late, at - self.grew > 250.0 + 1000.0 * gap, self.off, glides),
            None => Some(Run { edge: known, speed: 0.0, since: at }),
        };
        let (pixels, ratio, seconds) = (RATE as f64 * PITCH, self.row.ratio, wide / (RATE as f64 * PITCH));
        if next.is_some() {
            self.run = next;
            // It is put right with this.
            self.off = 0.0;
        }
        let edge = self.run.map_or(known, |r| r.now(at));
        let oldest = ((edge - seconds) * RATE as f64).floor().max(0.0) as u64;
        let end = steps.end / EACH;
        // Those before a pause in which nobody looked are drawn already, or lost.
        let new: Vec<(i64, Bar)> = (self.drawn.max(oldest).max(steps.start.div_ceil(EACH))..end).map(|n| (n as i64, self.bar(n))).collect();
        self.drawn = end;
        change_row(self.row.slot, |row| {
            (row.pitch, row.wide) = (PITCH * ratio, WIDE * ratio);
            if let Some(r) = next {
                (row.at, row.speed, row.since) = ((r.edge * pixels - wide) * ratio, r.speed * pixels * ratio, Some(std::time::Instant::now()));
            }
            row.bars.extend(new);
            while row.bars.front().is_some_and(|b| b.0 < oldest as i64) {
                row.bars.pop_front();
            }
        });
    }

    /// Nothing has come in yet, or from something else.
    fn forget(&mut self) {
        if self.row.slot != usize::MAX {
            no_row(self.row.slot);
        }
        self.drawn = 0;
        self.run = None;
    }

    /// Time and levels, and the ring. `seconds`: of a recording that runs.
    fn tell(&mut self, seconds: Option<f64>, sounding: bool, texts: bool) {
        if self.clock.slot == usize::MAX {
            return;
        }
        let Some(other) = self.clock.fit() else { return };
        let restyled = self.restyle();
        let scope = &sound::scopes()[self.source];
        let steps = scope.steps();
        let now = if sounding { Level::of((steps.end.saturating_sub(EACH).max(steps.start)..steps.end).map(|n| scope.step(n))) } else { Level::default() };
        let peak = now.peak[0].max(now.peak[1]);
        self.highest = self.highest.max(peak);
        if texts || other || restyled {
            let db = |x: f32| if x > 1e-4 { format!("{:.1}", 20.0 * x.log10()) } else { "-\u{221e}".into() };
            let t = seconds.unwrap_or(0.0);
            let clock = format!("{}.{}", super::recorder::clock(t as u64), (t * 10.0) as u64 % 10);
            let levels = [format!("in {} dB", db(peak)), format!("peak {} dB", db(self.highest))];
            let says = format!("{clock}|{levels:?}|{}", seconds.is_some());
            if says != self.shown || other {
                let ctx = &self.clock.ctx;
                self.clock.clear();
                let (strong, weak) = if self.light { ("#2e3436", "#525252") } else { ("#ffffff", "#9a9a9a") };
                ctx.set_text_align("left");
                ctx.set_text_baseline("alphabetic");
                ctx.set_fill_style_str(if seconds.is_some() { self.red() } else { strong });
                ctx.set_font(&format!("600 27px {}", self.font));
                // Each by itself: figures of one width, and a dozen pictures of letters for all times.
                let (mut x, figure) = (0.0, ctx.measure("0"));
                for c in clock.chars() {
                    let mut c8 = [0; 4];
                    let c: &str = c.encode_utf8(&mut c8);
                    let wide = ctx.measure(c);
                    let room = if c.as_bytes()[0].is_ascii_digit() { figure } else { wide };
                    let _ = ctx.fill_text(c, x + (room - wide) / 2.0, 25.0);
                    x += room;
                }
                ctx.set_fill_style_str(weak);
                ctx.set_font(&format!("11px {}", self.font));
                let _ = ctx.fill_text(&levels[0], 1.0, 43.0);
                let _ = ctx.fill_text(&levels[1], 86.0, 43.0);
                self.shown = says;
            }
        }
        if self.ring.fit().is_some() {
            self.ring.clear();
            if seconds.is_some() {
                let ctx = &self.ring.ctx;
                let middle = self.ring.size.0 / 2.0;
                ctx.set_fill_style_str(if self.light { "rgba(215, 0, 21, 0.22)" } else { "rgba(255, 69, 58, 0.30)" });
                ctx.begin_path();
                let _ = ctx.arc(middle, middle, 26.0 + 11.5 * height(now.rms[0].max(now.rms[1])), 0.0, std::f64::consts::TAU);
                ctx.fill();
            }
        }
    }

    /// The whole recording, as wide as its place.
    fn show_take(&mut self) {
        self.restyle();
        if self.take.fit().is_none() {
            return;
        }
        let (ctx, (wide, high)) = (&self.take.ctx, self.take.size);
        self.take.clear();
        let pitch = 4.0;
        let bars = self.overview.bars((wide / pitch) as usize);
        // A short one has fewer levels than there is room for.
        let each = wide / bars.len().max(1) as f64;
        ctx.set_fill_style_str(self.red());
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

    fn show_head(&mut self) {
        if self.head.slot == usize::MAX {
            return;
        }
        let Some(other) = self.head.fit() else { return };
        let Some((place, speed)) = self.playing else { return no_row(self.head.slot) };
        let ((wide, high), ratio, light) = (self.head.size, self.head.ratio, self.light);
        if other {
            no_row(self.head.slot);
        }
        const LINE: f64 = 2.5;
        change_row(self.head.slot, |row| {
            let c = if light { 0.18 } else { 1.0 };
            row.look += (row.bars.iter().any(|b| b.1[0].2[0] != c)) as u32;
            row.bars = [(0, [(0.0, (high * ratio) as f32, [c, c, c, 1.0]), Default::default(), Default::default(), Default::default()])].into();
            // The line goes on, so the edge beside it goes back.
            (row.pitch, row.wide) = (8.0 * ratio, LINE * ratio);
            (row.at, row.speed, row.since) = ((LINE / 2.0 - place * wide) * ratio, -speed * wide * ratio, Some(std::time::Instant::now()));
        });
    }
}

fn with<T>(f: impl FnOnce(&mut Wave) -> T) -> Option<T> {
    WAVE.with_borrow_mut(|w| w.as_mut().map(f))
}

/// Part of the meters' tick, while the page is seen. `gap`: seconds until the next one, `None`: nothing plays any more. `seconds`: of a
/// recording that runs.
pub fn tick(at: f64, gap: Option<f64>, glides: bool, seconds: Option<f64>, texts: bool) {
    with(|w| {
        w.look(at, gap, glides);
        w.tell(seconds, gap.is_some(), texts);
    });
}

/// Nobody sees the page: its pictures go.
pub fn rest() {
    with(Wave::forget);
}

/// What is shown: 0: what is captured, 2: Spatial.
pub fn source(which: usize) {
    with(|w| {
        if w.source != which {
            w.source = which;
            w.forget();
            w.recorded.clear();
        }
    });
}

/// Has anything come in from there?
pub fn empty() -> bool {
    with(|w| sound::scopes()[w.source].steps().is_empty()).unwrap_or(true)
}

/// From here on it is recorded, or no longer.
pub fn records(on: bool) {
    with(|w| {
        let now = sound::scopes()[w.source].steps().end;
        if on {
            w.recorded.push(now..u64::MAX);
            w.highest = 0.0;
            // Only a minute of it can be seen.
            let kept = w.recorded.len().saturating_sub(8);
            w.recorded.drain(..kept);
        } else if let Some(r) = w.recorded.last_mut().filter(|r| r.end == u64::MAX) {
            r.end = now;
        }
    });
}

/// The levels begin anew: another capture.
pub fn begins() {
    with(|w| w.highest = 0.0);
}

pub fn take(overview: Overview) {
    with(|w| {
        w.overview = overview;
        // Its place may have been hidden until now.
        w.take.measured = 0;
        w.head.measured = 0;
        w.show_take();
    });
}

/// The head of a recording that plays: where it is as a share of all, and shares a second; `None`: it is not shown.
pub fn head(playing: Option<(f64, f64)>) {
    with(|w| {
        w.playing = playing;
        w.show_head();
    });
}

/// Another size, theme or page: what stands still is drawn anew.
pub fn laid_out() {
    SIZES.set(SIZES.get().wrapping_add(1));
    with(|w| {
        w.show_take();
        w.show_head();
        w.tell(None, false, false);
    });
}

/// `live`: the window shows by itself what moves (`crate::live_layers`).
pub fn init(live: bool) {
    let board = |name, live| Board::new(name, live);
    let (Some(row), Some(clock), Some(ring), Some(take), Some(head)) = (board("recLive", live), board("recClock", live), board("recRing", live), board("recTakeBars", false), board("recTakeHead", live)) else { return };
    WAVE.set(Some(Wave {
        row, clock, ring, take, head, drawn: 0, run: None, off: 0.0, steps: 0, grew: 0.0, source: 0, recorded: Vec::new(), light: false, sides: ["", ""], colours: [[0.0; 4]; 3], font: String::new(),
        shown: String::new(), highest: 0.0, overview: Overview::default(), playing: None,
    }));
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
