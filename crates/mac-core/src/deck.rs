//! Plays one track at a time. A thread decodes a little ahead into a queue, the audio thread takes from
//! it; the track itself is never decoded as a whole. When and on what device: `follow`, as for the
//! sound of other apps.

use std::{
    sync::{atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}}, mpsc::{channel, RecvTimeoutError, Sender}, Arc, Mutex},
    time::Duration,
};

use mac_audio::decode::Decoder;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::mixer::Mixer;

/// Seconds that are decoded ahead.
const AHEAD: f64 = 0.5;
/// Seconds from silence to full level and back, so that nothing clicks.
const RAMP: f64 = 0.008;

/// What a deck plays: stereo, at any rate, from any place.
pub trait Track: Send {
    fn seconds(&self) -> f64;
    /// The rate of what `read` gives from now on.
    fn set_rate(&mut self, rate: f64) -> Result<(), String>;
    fn seek(&mut self, seconds: f64) -> Result<(), String>;
    /// Frames, interleaved, into `to`; 0 at the end.
    fn read(&mut self, to: &mut [f32]) -> Result<usize, String>;
    /// Nothing waits for sound now: time to work ahead.
    fn idle(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl Track for Decoder {
    fn seconds(&self) -> f64 {
        Decoder::seconds(self)
    }
    fn set_rate(&mut self, rate: f64) -> Result<(), String> {
        Decoder::set_rate(self, rate).map_err(|e| e.to_string())
    }
    fn seek(&mut self, seconds: f64) -> Result<(), String> {
        Decoder::seek(self, seconds).map_err(|e| e.to_string())
    }
    fn read(&mut self, to: &mut [f32]) -> Result<usize, String> {
        Decoder::read(self, to).map_err(|e| e.to_string())
    }
}

#[derive(Default)]
struct Shared {
    playing: AtomicBool,
    /// Seconds into the track, f64 bits.
    at: AtomicU64,
    /// Of the track, f64 bits.
    length: AtomicU64,
    ended: AtomicBool,
    again: AtomicBool,
    /// How often there was nothing to play although it should.
    late: AtomicU64,
    /// Why the track stopped before its end.
    error: Mutex<Option<String>>,
}

impl Shared {
    fn set_at(&self, seconds: f64) {
        self.at.store(seconds.to_bits(), Relaxed);
    }

    /// Not from the audio thread.
    fn fail(&self, error: Option<String>) {
        *self.error.lock().unwrap() = error;
    }
}

/// A stretch of the track from `start` on, up to the next jump.
struct Pipe {
    samples: Consumer<f32>,
    start: f64,
    /// All of the track is in it.
    done: Arc<AtomicBool>,
}

enum Order {
    Load(Option<Box<dyn Track>>),
    Seek(f64),
    /// An output has been opened: its rate, and where its pipes go to.
    Open(f64, Producer<Pipe>),
    /// There may be something to do.
    Look,
}

/// The user's side. Cheap to clone; the thread ends with the last one.
#[derive(Clone)]
pub struct Deck {
    shared: Arc<Shared>,
    orders: Sender<Order>,
}

/// The bytes of a file in memory that macOS can take back at any time: kept in a file without a name.
pub fn set_aside(bytes: &[u8]) -> std::io::Result<Arc<dyn AsRef<[u8]> + Send + Sync>> {
    use std::io::Write;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!("mybrir-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let mut file = std::fs::File::options().read(true).write(true).create_new(true).open(&path)?;
    // Gone with the last use, also after a crash.
    std::fs::remove_file(&path)?;
    file.write_all(bytes)?;
    // SAFETY: nobody else can open the file any more, and we never write to it again.
    Ok(Arc::new(unsafe { memmap2::Mmap::map(&file)? }))
}

impl Default for Deck {
    fn default() -> Deck {
        Deck::new()
    }
}

impl Deck {
    pub fn new() -> Deck {
        let (orders, inbox) = channel();
        let shared = Arc::<Shared>::default();
        let s = shared.clone();
        let made = std::thread::Builder::new().name("decoder".into()).spawn(move || {
            let (mut decoder, mut to, mut rate, mut pipe) = (None::<Box<dyn Track>>, None::<Producer<Pipe>>, 0.0, None::<(Producer<f32>, Arc<AtomicBool>)>);
            let mut read_since_seek = false;
            let mut part = vec![0f32; 2 * 2048];
            loop {
                // Full, at the end or paused: only an order changes that, or time while it plays.
                let filling = pipe.as_ref().is_some_and(|(_, done)| !done.load(Relaxed)) && s.playing.load(Relaxed);
                let order = if filling {
                    match inbox.recv_timeout(Duration::from_secs_f64(AHEAD / 3.0)) {
                        Ok(o) => Some(o),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                } else {
                    match inbox.recv() {
                        Ok(o) => Some(o),
                        Err(_) => return,
                    }
                };
                let start = match order {
                    Some(Order::Load(d)) => {
                        decoder = d;
                        Some(0.0)
                    }
                    Some(Order::Seek(at)) => Some(at),
                    Some(Order::Open(r, pipes)) => {
                        (rate, to) = (r, Some(pipes));
                        Some(f64::from_bits(s.at.load(Relaxed)))
                    }
                    Some(Order::Look) | None => None,
                };
                if let Some(start) = start {
                    pipe = None;
                    read_since_seek = false;
                    let ready = match decoder.as_mut().filter(|_| rate > 0.0) {
                        Some(d) => d.set_rate(rate).and_then(|_| d.seek(start)).map_err(|e| s.fail(Some(e))).is_ok(),
                        None => false,
                    };
                    if let (true, Some(to)) = (ready, &mut to) {
                        let (samples, queue) = RingBuffer::new(2 * (rate * AHEAD) as usize);
                        let done = Arc::<AtomicBool>::default();
                        // Full only if the output is gone; the next one asks again.
                        if to.push(Pipe { samples: queue, start, done: done.clone() }).is_ok() {
                            pipe = Some((samples, done));
                        }
                    }
                }
                let (Some(d), Some((samples, done))) = (&mut decoder, &mut pipe) else { continue };
                while !done.load(Relaxed) && samples.slots() >= part.len() {
                    let n = d.read(&mut part).unwrap_or_else(|e| {
                        s.fail(Some(e));
                        0
                    });
                    if n == 0 {
                        // From the beginning again, without a gap. Stop if repeating yields no frames (corrupt file).
                        if read_since_seek && s.again.load(Relaxed) && s.error.lock().unwrap().is_none() && d.seconds() > 0.0 && d.seek(0.0).is_ok() {
                            read_since_seek = false;
                            continue;
                        }
                        done.store(true, Release);
                    } else {
                        read_since_seek = true;
                    }
                    if let Ok(chunk) = samples.write_chunk_uninit(2 * n) {
                        chunk.fill_from_iter(part[..2 * n].iter().copied());
                    }
                }
                if !done.load(Relaxed) {
                    if let Err(e) = d.idle() {
                        s.fail(Some(e));
                        done.store(true, Release);
                    }
                }
            }
        });
        // Without the thread every order fails and nothing ever plays; `load` says so.
        drop(made);
        Deck { shared, orders }
    }

    fn order(&self, o: Order) {
        let _ = self.orders.send(o);
    }

    /// Takes a track and stops at its beginning. Returns its length in seconds.
    pub fn load(&self, bytes: Arc<dyn AsRef<[u8]> + Send + Sync>, name: &str) -> Result<f64, String> {
        self.shared.playing.store(false, Relaxed);
        self.put(Box::new(Decoder::open(bytes, name, 0.0).map_err(|e| e.to_string())?))
    }

    /// As `load`, for a track of any kind.
    pub fn put(&self, track: Box<dyn Track>) -> Result<f64, String> {
        self.shared.playing.store(false, Relaxed);
        self.shared.fail(None);
        self.shared.late.store(0, Relaxed);
        let seconds = track.seconds();
        self.shared.length.store(seconds.to_bits(), Relaxed);
        self.shared.ended.store(false, Relaxed);
        self.shared.set_at(0.0);
        self.orders.send(Order::Load(Some(track))).map_err(|_| "the decoder does not run")?;
        Ok(seconds)
    }

    pub fn unload(&self) {
        self.shared.playing.store(false, Relaxed);
        self.shared.length.store(0, Relaxed);
        self.shared.set_at(0.0);
        self.order(Order::Load(None));
    }

    pub fn play(&self) {
        if self.shared.ended.swap(false, Relaxed) {
            self.seek(0.0);
        }
        self.shared.playing.store(true, Relaxed);
        self.order(Order::Look);
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Relaxed);
    }

    pub fn seek(&self, seconds: f64) {
        let seconds = seconds.clamp(0.0, self.length().max(0.0));
        self.shared.ended.store(false, Relaxed);
        self.shared.set_at(seconds);
        self.order(Order::Seek(seconds));
    }

    /// At the end from the beginning again.
    pub fn repeat(&self, on: bool) {
        self.shared.again.store(on, Relaxed);
    }

    pub fn playing(&self) -> bool {
        self.shared.playing.load(Relaxed)
    }

    /// It has played to its end, and nothing was asked for since.
    pub fn ended(&self) -> bool {
        self.shared.ended.load(Relaxed)
    }

    /// How often the decoder was too late since the track was loaded.
    pub fn late(&self) -> u64 {
        self.shared.late.load(Relaxed)
    }

    /// Why it stopped before its end, once.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().take()
    }

    pub fn at(&self) -> f64 {
        f64::from_bits(self.shared.at.load(Relaxed))
    }

    pub fn length(&self) -> f64 {
        f64::from_bits(self.shared.length.load(Relaxed))
    }

    /// The part for the audio thread of an output that was just opened.
    pub fn feed(&self, rate: f64, mixer: Mixer) -> Feed {
        let ((to, pipes), (old, back)) = (RingBuffer::new(16), RingBuffer::new(16));
        self.order(Order::Open(rate, to));
        Feed { shared: self.shared.clone(), mixer, pipes, old, _back: back, now: None, taken: 0, level: 0.0, rate }
    }
}

/// Belongs to the audio thread: neither allocates nor frees nor waits.
pub struct Feed {
    shared: Arc<Shared>,
    mixer: Mixer,
    pipes: Consumer<Pipe>,
    /// What was played goes here and is freed with the output.
    old: Producer<Pipe>,
    _back: Consumer<Pipe>,
    now: Option<Pipe>,
    /// Frames taken of the present pipe.
    taken: u64,
    level: f32,
    rate: f64,
}

impl Feed {
    /// Whether there is enough for the next `frames`, or nothing more to come: for tests without a clock.
    pub fn ready(&self, frames: usize) -> bool {
        self.pipes.is_empty() && self.now.as_ref().is_some_and(|p| p.done.load(Acquire) || p.samples.slots() >= 2 * frames)
    }

    pub fn play(&mut self, left: &mut [f32], right: &mut [f32]) {
        // A jump is taken when the old place has faded out, or was silent anyway.
        while self.level == 0.0 || self.now.is_none() {
            // Without room for the old one the new one has to wait.
            if self.old.is_full() {
                break;
            }
            let Ok(new) = self.pipes.pop() else { break };
            self.taken = 0;
            if let Some(old) = self.now.replace(new) {
                let _ = self.old.push(old);
            }
        }
        let jumps = !self.pipes.is_empty() && !self.old.is_full();
        let wanted = if self.shared.playing.load(Relaxed) && !jumps { 1.0 } else { 0.0 };
        let step = (1.0 / (RAMP * self.rate)) as f32;
        left.fill(0.0);
        right.fill(0.0);
        self.mixer.paused = true;
        if let Some(pipe) = self.now.as_mut().filter(|_| wanted > 0.0 || self.level > 0.0) {
            // Before the samples are counted: after it nothing more comes.
            let done = pipe.done.load(Acquire);
            let n = left.len().min(pipe.samples.slots() / 2);
            let mut used = 0;
            if let Ok(chunk) = pipe.samples.read_chunk(2 * n) {
                let (a, b) = chunk.as_slices();
                let mut from = a.iter().chain(b);
                for (l, r) in left.iter_mut().zip(right.iter_mut()).take(n) {
                    self.level = if self.level < wanted { (self.level + step).min(wanted) } else { (self.level - step).max(wanted) };
                    if self.level == 0.0 && wanted == 0.0 {
                        break;
                    }
                    if let (Some(x), Some(y)) = (from.next(), from.next()) {
                        (*l, *r) = (x * self.level, y * self.level);
                    }
                    used += 1;
                }
                chunk.commit(2 * used);
            }
            self.taken += used as u64;
            self.mixer.paused = used == 0;
            if n == 0 {
                // Nothing there: at the end, or the decoder is late.
                self.level = 0.0;
                if !done && wanted > 0.0 && self.taken > 0 {
                    self.shared.late.fetch_add(1, Relaxed);
                }
                if done && wanted > 0.0 {
                    self.shared.playing.store(false, Relaxed);
                    self.shared.ended.store(true, Relaxed);
                }
            }
            let length = f64::from_bits(self.shared.length.load(Relaxed));
            let at = pipe.start + self.taken as f64 / self.rate;
            // Not over a place that was just asked for.
            if used > 0 && self.pipes.is_empty() {
                self.shared.set_at(if self.shared.again.load(Relaxed) && length > 0.0 { at % length } else { at.min(length) });
            }
        }
        self.mixer.process(left, right);
    }
}
