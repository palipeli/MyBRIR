//! A system without any sound, for checks of the page and the window: another app plays a sine of
//! 1 kHz and amplitude 0.25 to "Simulated output", and nobody hears it. No audio device, no permission.

use std::{f32::consts::TAU, sync::{atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}, Arc}, thread::JoinHandle, time::{Duration, Instant}};

use crate::{follow::{Output, Permission, Pulse, System}, mixer::Mixer};

pub const LEVEL: f32 = 0.25;
const RATE: f64 = 48000.0;

/// `plays`: the other app plays. `lively`: not the sine but something as restless as music, for what
/// drawing the meters costs.
#[derive(Clone, Default)]
pub struct Simulated {
    pub plays: Arc<AtomicBool>,
    pub lively: Arc<AtomicBool>,
    /// Live surround has the output.
    pub borrowed: Arc<AtomicBool>,
}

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
    thread: Option<JoinHandle<()>>,
}

impl Running {
    /// Calls as a device would, and throws the sound away.
    fn new(block: usize, mut call: impl FnMut(&mut [f32], &mut [f32]) + Send + 'static) -> Running {
        let (stop, calls) = (Arc::<AtomicBool>::default(), Arc::<AtomicU64>::default());
        let (stopped, called) = (stop.clone(), calls.clone());
        let thread = std::thread::spawn(move || {
            let (mut left, mut right, begun) = (vec![0.0; block], vec![0.0; block], Instant::now());
            for n in 1u64.. {
                if stopped.load(Relaxed) {
                    break;
                }
                call(&mut left, &mut right);
                called.fetch_add(1, Relaxed);
                let due = Duration::from_secs_f64(n as f64 * block as f64 / RATE);
                std::thread::sleep(due.saturating_sub(begun.elapsed()));
            }
        });
        Running { stop, calls, thread: Some(thread) }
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
    fn output(&mut self) -> Result<Output, String> {
        Ok(Output { id: 1, uid: "simulated".into(), name: "Simulated output".into(), rate: RATE })
    }
    fn others_play(&mut self) -> bool {
        self.plays.load(Relaxed)
    }
    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Running, String> {
        let mut mixer = make(output.rate, block)?;
        let lively = self.lively.clone();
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
        }))
    }
    fn pulse(&mut self, route: &mut Running) -> Pulse {
        Pulse { calls: route.calls.load(Relaxed), peak: LEVEL, delay: [30.0, 20.0] }
    }
    fn guard(&mut self, _: Option<&str>) {}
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
    fn output(&mut self) -> Result<Output, String> {
        Ok(Output { id: 1, uid: "simulated".into(), name: "Simulated output".into(), rate: RATE })
    }
    fn others_play(&mut self) -> bool {
        self.0.playing()
    }
    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Running, String> {
        let mut feed = self.0.feed(output.rate, make(output.rate, block)?);
        Ok(Running::new(block, move |left, right| feed.play(left, right)))
    }
    fn pulse(&mut self, route: &mut Running) -> Pulse {
        Pulse { calls: route.calls.load(Relaxed), peak: 1.0, delay: [0.0, 20.0] }
    }
    fn guard(&mut self, _: Option<&str>) {}
}

/// Live surround without BlackHole: another app plays a tone on every channel of 7.1.4, 400 Hz and 100
/// more for each, as Core Audio orders them; `lively`: noise.
#[cfg(target_os = "macos")]
pub struct Surround {
    pub plays: Arc<AtomicBool>,
    pub lively: Arc<AtomicBool>,
    pub link: crate::surround::Link,
    /// Whether the output is borrowed now.
    pub borrowed: Arc<AtomicBool>,
}

#[cfg(target_os = "macos")]
impl System for Surround {
    type Route = (Running, crate::surround::Side);
    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn ask(&mut self) {}
    fn ready(&mut self) -> Result<(), String> {
        if !self.link.has_room() {
            return Err("The room's speakers are not ready.".into());
        }
        self.borrowed.store(true, Relaxed);
        Ok(())
    }
    fn rest(&mut self) {
        self.borrowed.store(false, Relaxed);
    }
    fn output(&mut self) -> Result<Output, String> {
        Ok(Output { id: 1, uid: "simulated".into(), name: "Simulated output".into(), rate: RATE })
    }
    fn others_play(&mut self) -> bool {
        self.plays.load(Relaxed)
    }
    fn open(&mut self, output: &Output, block: usize, make: &mut dyn FnMut(f64, usize) -> Result<Mixer, String>) -> Result<Self::Route, String> {
        let mixer = make(output.rate, block)?;
        let (mut live, side) = crate::surround::live(&self.link, mixer, output.rate, block, std::array::from_fn(|i| i))?;
        let (mut input, mut n) = (vec![0.0; 16 * block], 0usize);
        let (lively, mut seed) = (self.lively.clone(), 1u32);
        let running = Running::new(block, move |left, right| {
            for (i, frame) in input.chunks_exact_mut(16).enumerate() {
                if lively.load(Relaxed) {
                    frame[..12].iter_mut().for_each(|x| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *x = 0.05 * (seed as i32 as f32 / 2147483648.0);
                    });
                    continue;
                }
                let t = ((n + i) % 48000) as f32 / 48000.0;
                frame[..12].iter_mut().enumerate().for_each(|(c, x)| *x = 0.05 * (TAU * (400.0 + 100.0 * c as f32) * t).sin());
            }
            n += block;
            live.process(&input, 16, left, right);
        });
        Ok((running, side))
    }
    fn pulse(&mut self, route: &mut Self::Route) -> Pulse {
        route.1.update(&self.link);
        Pulse { calls: route.0.calls.load(Relaxed), peak: 0.05, delay: [30.0, 20.0] }
    }
    fn guard(&mut self, _: Option<&str>) {}
}

#[cfg(target_os = "macos")]
impl Drop for Surround {
    fn drop(&mut self) {
        self.rest();
    }
}
