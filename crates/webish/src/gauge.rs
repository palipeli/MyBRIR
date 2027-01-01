//! What moves while something plays: bars, a curve, figures, a row that goes by. The page says once what a live canvas has of it, with a
//! reader of the values; a thread of the window's asks that some times a second and moves layers (`mac-app/src/gauges.rs`), while the
//! page sleeps. Places and lengths are in the canvas's pixels. Without a window nobody asks.

use std::{collections::VecDeque, sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc, Mutex, MutexGuard, OnceLock}, time::Instant};

use anyrender::NormalizedCoord;
use kurbo::{Point, Rect};
use peniko::FontData;

use crate::{canvas, JsValue};

/// Red, green, blue and alpha from 0 to 1.
pub type Colour = [f32; 4];

/// A box with round ends, filled from its beginning: from below if it stands, else from the left.
#[derive(Clone, PartialEq)]
pub struct Bar {
    pub area: Rect,
    /// From its beginning to its end; one: all of it.
    pub colours: Vec<(f32, Colour)>,
}

/// A disc that swells.
#[derive(Clone, PartialEq)]
pub struct Disc {
    pub at: Point,
    /// At its largest.
    pub radius: f64,
    pub colour: Colour,
}

/// A line through heights as far apart as the next ones, and what is under it.
#[derive(Clone, PartialEq)]
pub struct Curve {
    pub area: Rect,
    /// Of what is under it, from above to below.
    pub colours: Vec<(f32, Colour)>,
    pub line: Colour,
    pub wide: f64,
}

/// A text that changes: its first letter, its middle or its end is at `at`, on the baseline.
#[derive(Clone)]
pub struct Words {
    pub letters: Arc<Letters>,
    pub at: Point,
    /// Of its width that is before `at`: 0, 0.5 or 1.
    pub before: f64,
    pub colour: Colour,
    /// As wide as any it will have.
    pub longest: String,
}

/// The letters that such a text can have, each by itself.
pub struct Letters {
    /// Pixels to an em.
    pub size: f32,
    pub fonts: Vec<(FontData, Vec<NormalizedCoord>)>,
    pub all: Vec<Letter>,
    /// From the middle of a line to its baseline.
    pub middle: f64,
}

#[derive(Clone, Copy)]
pub struct Letter {
    pub of: char,
    pub font: usize,
    pub glyph: u32,
    /// How much room it has, and where it begins in that.
    pub wide: f32,
    pub from: f32,
}

impl Letters {
    pub fn get(&self, c: char) -> Option<&Letter> {
        self.all.iter().find(|l| l.of == c)
    }

    pub fn width(&self, text: &str) -> f64 {
        text.chars().filter_map(|c| self.get(c)).map(|l| l.wide as f64).sum()
    }
}

/// Bars that go by from right to left: each is drawn once, before it comes into view, and the window server moves all of them.
#[derive(Default)]
pub struct Row {
    /// By their numbers, which go up. Bar 0 begins at 0.
    pub bars: VecDeque<(i64, Pieces)>,
    /// From one bar to the next, and of a bar.
    pub pitch: f64,
    pub wide: f64,
    /// Another one: all of them look otherwise than before.
    pub look: u32,
    /// Where the canvas's left edge was along the row `since` then, and by how much it goes on in a second.
    pub at: f64,
    pub speed: f64,
    pub since: Option<Instant>,
}

/// Up to four with round ends, one over the other: from, to, and the colour.
pub type Pieces = [(f32, f32, Colour); 4];

impl Row {
    /// Where the canvas's left edge is now.
    pub fn place(&self, now: Instant) -> f64 {
        self.at + self.speed * self.since.map_or(0.0, |s| now.saturating_duration_since(s).as_secs_f64())
    }
}

/// What is to be seen now, in the order of the description.
#[derive(Default)]
pub struct Values {
    /// Shares of the bars' lengths.
    pub bars: Vec<f64>,
    /// Shares of the discs' largest sizes.
    pub discs: Vec<f64>,
    /// Shares of the curve's height, from below. Empty: there is none.
    pub curve: Vec<f32>,
    pub words: Vec<String>,
    pub row: Row,
}

/// One look at the sound.
pub struct Look {
    pub at: Instant,
    /// Seconds since the last one, and until the next.
    pub since: f64,
    pub gap: f64,
    pub glides: bool,
    /// Something plays.
    pub sounds: bool,
    /// Texts change only five times a second: nobody could read them else.
    pub words: bool,
}

/// Puts in what is to be seen. Returns after how many seconds it wants to be asked again though nothing plays, if at all.
pub type Reader = Box<dyn FnMut(&Look, &mut Values) -> Option<f64> + Send>;

#[derive(Default)]
pub struct Gauge {
    pub bars: Vec<Bar>,
    pub discs: Vec<Disc>,
    pub curve: Option<Curve>,
    pub words: Vec<Words>,
    pub values: Values,
    /// None: the page itself says what is to be seen, by `change`.
    pub read: Option<Reader>,
    /// Its bars jump from one value to the next.
    pub jumps: bool,
}

/// How often the sound is looked at.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pace {
    /// Seconds.
    pub gap: f64,
    pub glides: bool,
    pub sounds: bool,
}

/// None: nobody looks.
static PACE: Mutex<Option<Pace>> = Mutex::new(None);
static BELL: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
/// Nothing has been heard for a while, though something plays: a few looks are enough.
static QUIET: AtomicBool = AtomicBool::new(false);

pub fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `ring` is called, from any thread, when there is something new for the window's thread.
pub fn on_ring(ring: impl Fn() + Send + Sync + 'static) {
    let _ = BELL.set(Box::new(ring));
}

fn ring() {
    if let Some(b) = BELL.get() {
        b();
    }
}

pub fn set_pace(new: Option<Pace>) {
    if std::mem::replace(&mut *held(&PACE), new) != new {
        ring();
    }
}

pub fn pace() -> Option<Pace> {
    *held(&PACE)
}

pub fn set_quiet(on: bool) {
    QUIET.store(on, Relaxed);
}

pub fn quiet() -> bool {
    QUIET.load(Relaxed)
}

/// A gauge and its number: another one for each description.
pub type Known = (Arc<Mutex<Gauge>>, u64);

/// From now on the canvas shows this; `None`: nothing. Only if a window shows it by itself (`canvas::make_live`).
pub fn describe(canvas: &JsValue, gauge: Option<Gauge>) {
    static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if canvas::set_gauge(canvas, gauge.map(|g| (Arc::new(Mutex::new(g)), NUMBER.fetch_add(1, Relaxed)))) {
        ring();
    }
}

/// The page changes what a canvas shows, without a new description. False: there is none.
pub fn change(canvas: &JsValue, f: impl FnOnce(&mut Gauge)) -> bool {
    let Some((gauge, _)) = canvas::gauge_of(canvas) else { return false };
    f(&mut held(&gauge));
    ring();
    true
}
