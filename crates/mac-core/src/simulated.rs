//! A system without any sound, for checks of the page and the window: another app plays a sine of
//! 1 kHz and amplitude 0.25 to "Simulated output", and nobody hears it. No audio device, no permission.

use std::{f32::consts::TAU, sync::{atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed}, Arc}, thread::JoinHandle, time::{Duration, Instant}};

use crate::{follow::{App, Apps, Capture, Output, Permission, Pulse, System}, mixer::Mixer};

pub const LEVEL: f32 = 0.25;
const RATE: f64 = 48000.0;

/// `plays`: the other app plays. `lively`: not the sine but something as restless as music, for what
/// drawing the meters costs. `gone`: the headphones are not connected.
#[derive(Clone, Default)]
pub struct Simulated {
    pub plays: Arc<AtomicBool>,
    pub lively: Arc<AtomicBool>,
    pub gone: Arc<AtomicBool>,
    /// Highest sample of the last block that went to the device, f32 bits.
    pub out: Arc<AtomicU64>,
    /// What the last route was opened for.
    pub opened: Arc<std::sync::Mutex<Option<(Capture, String)>>>,
}

/// The apps of this Mac without sound. The first one is the other app that plays.
const APPS: [(&str, &str); 5] = [("com.apple.Music", "Music"), ("com.apple.podcasts", "Podcasts"), ("com.apple.QuickTimePlayerX", "QuickTime Player"), ("com.apple.Safari", "Safari"), ("com.apple.TV", "TV")];
const DEVICES: [(u32, &str, &str); 2] = [(1, "simulated", "Simulated output"), (2, "simulated-headphones", "Simulated headphones")];

/// Noise through a low pass, louder and softer with a beat, other on each side.
struct Lively {
    seed: u32,
    low: [f32; 2],
}

impl Lively {
    fn next(&mut self, frame: usize) -> [f32; 2] {
        let beat = 1.0 - (frame % 24000) as f32 / 24000.0;
        self.low = self.low.map(|low| {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            low + 0.15 * (self.seed as i32 as f32 / 2147483648.0 - low)
        });
        self.low.map(|x| x * (0.1 + beat * beat))
    }
}

/// The device's thread.
pub struct Running {
    stop: Arc<AtomicBool>,
    calls: Arc<AtomicU64>,
    frames: Arc<AtomicU64>,
    /// Nanoseconds that the calls took, and frames of one.
    busy: Arc<AtomicU64>,
    block: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    /// Calls as a device would, and throws the sound away.
    fn new(block: usize, mut call: impl FnMut(&mut [f32], &mut [f32]) + Send + 'static) -> Running {
        let (stop, calls, frames, busy) = (Arc::<AtomicBool>::default(), Arc::<AtomicU64>::default(), Arc::<AtomicU64>::default(), Arc::<AtomicU64>::default());
        let block_size = Arc::new(AtomicUsize::new(block.clamp(1, briq::MAX_FRAMES)));
        let (stopped, called, counted, worked, bs) = (stop.clone(), calls.clone(), frames.clone(), busy.clone(), block_size.clone());
        let thread = std::thread::Builder::new().name("simulated device".into()).spawn(move || {
            let (mut left, mut right, begun) = (vec![0.0; briq::MAX_FRAMES], vec![0.0; briq::MAX_FRAMES], Instant::now());
            let mut total_frames = 0u64;
            loop {
                if stopped.load(Relaxed) {
                    break;
                }
                let b = bs.load(Relaxed).clamp(1, briq::MAX_FRAMES);
                let at = Instant::now();
                call(&mut left[..b], &mut right[..b]);
                worked.fetch_add(at.elapsed().as_nanos() as u64, Relaxed);
                called.fetch_add(1, Relaxed);
                total_frames += b as u64;
                counted.store(total_frames, Relaxed);
                let due = Duration::from_secs_f64(total_frames as f64 / RATE);
                std::thread::sleep(due.saturating_sub(begun.elapsed()));
            }
        });
        Running { stop, calls, frames, busy, block: block_size, thread: Some(thread.expect("a thread")) }
    }

    fn resize(&self, block: usize) -> usize {
        let clamped = block.clamp(1, briq::MAX_FRAMES);
        self.block.store(clamped, Relaxed);
        clamped
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl System for Simulated {
    type Route = Running;
    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn ask(&mut self) {}
    fn output(&mut self, wished: Option<&(String, String)>) -> Result<Output, String> {
        let uid = wished.map_or(DEVICES[0].1, |w| &w.0);
        self.outputs().0.into_iter().find(|o| o.uid == uid).ok_or_else(|| format!("{} is not connected.", wished.map_or("It", |w| &w.1)))
    }
    fn others_play(&mut self, apps: &Apps) -> bool {
        self.plays.load(Relaxed) && apps.takes(APPS[0].0)
    }
    fn apps(&mut self) -> Vec<App> {
        APPS.iter().enumerate().map(|(i, (id, name))| App { id: (*id).into(), name: (*name).into(), plays: i == 0 && self.plays.load(Relaxed) }).collect()
    }
    fn outputs(&mut self) -> (Vec<Output>, Option<String>) {
        let there = if self.gone.load(Relaxed) { 1 } else { 2 };
        (DEVICES[..there].iter().map(|(id, uid, name)| Output { id: *id, uid: (*uid).into(), name: (*name).into(), rate: RATE }).collect(), Some(DEVICES[0].1.into()))
    }
    fn open(&mut self, capture: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Running, String> {
        *self.opened.lock().unwrap() = Some((capture.clone(), output.name.clone()));
        let mut mixer = make(output.rate, block)?;
        let (lively, out) = (self.lively.clone(), self.out.clone());
        // A second of each, made before: making it is not to count as our work.
        let (mut music, mut n) = (Lively { seed: 7, low: [0.0; 2] }, 0);
        let noise: Vec<[f32; 2]> = (0..48000).map(|i| music.next(i)).collect();
        let sine: Vec<[f32; 2]> = (0..48000).map(|i| [LEVEL * (TAU * (i % 48) as f32 / 48.0).sin(); 2]).collect();
        Ok(Running::new(block, move |left, right| {
            let from = if lively.load(Relaxed) { &noise } else { &sine };
            for (l, r) in left.iter_mut().zip(&mut *right) {
                [*l, *r] = from[n];
                n = (n + 1) % from.len();
            }
            mixer.process(left, right);
            out.store(left.iter().chain(&*right).fold(0f32, |m, x| m.max(x.abs())).to_bits().into(), Relaxed);
        }))
    }
    fn resize(&mut self, route: &mut Running, block: usize) -> Result<usize, String> {
        Ok(route.resize(block))
    }
    fn pulse(&mut self, route: &mut Running) -> Pulse {
        let calls = route.calls.load(Relaxed);
        let frames = route.frames.load(Relaxed);
        Pulse { calls, peak: LEVEL, delay: [30.0, 20.0], busy: route.busy.load(Relaxed) as f64 / 1e9, sound: frames as f64 / RATE, gaps: 0, ..Default::default() }
    }
    fn guard(&mut self, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
}

/// The same nothing for the tracks of a deck.
#[cfg(target_os = "macos")]
pub struct Tracks(pub crate::deck::Deck);

#[cfg(target_os = "macos")]
impl System for Tracks {
    type Route = Running;
    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn ask(&mut self) {}
    fn output(&mut self, _: Option<&(String, String)>) -> Result<Output, String> {
        Ok(Output { id: 1, uid: "simulated".into(), name: "Simulated output".into(), rate: RATE })
    }
    fn others_play(&mut self, _: &Apps) -> bool {
        self.0.playing()
    }
    fn open(&mut self, _: &Capture, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Running, String> {
        let mut feed = self.0.feed(output.rate, make(output.rate, block)?);
        Ok(Running::new(block, move |left, right| feed.play(left, right)))
    }
    fn resize(&mut self, route: &mut Running, block: usize) -> Result<usize, String> {
        Ok(route.resize(block))
    }
    fn pulse(&mut self, route: &mut Running) -> Pulse {
        Pulse { calls: route.calls.load(Relaxed), peak: 1.0, delay: [0.0, 20.0], ..Default::default() }
    }
    fn guard(&mut self, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
}
