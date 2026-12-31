//! Live surround: the twelve channels of 7.1.4, each through the room's response of its speaker, then
//! the usual mixer. The same fold as for files (`spatial::fold`), in the device's own blocks.

use std::sync::{atomic::{AtomicU32, AtomicU64, Ordering::{Acquire, Relaxed, Release}}, Arc, Mutex};

use rtrb::{Consumer, Producer, RingBuffer};
use spatial::{fold::Fold, layouts};

use crate::{joc::SpeakerSet, mixer::Mixer};

pub const SPEAKERS: usize = 12;
/// The layout by its name. Its channels, and so the room's and the levels, are in the decoder's order: the
/// rear pair before the side pair. A channel is found by the speaker's slot (`mac_audio::borrow::LABELS`).
pub const LAYOUT: &str = "7.1.4";

struct Shared {
    room: Mutex<Option<Arc<SpeakerSet>>>,
    /// Counts the rooms, and the levels.
    rooms: AtomicU64,
    changes: AtomicU64,
    gains: [AtomicU32; SPEAKERS],
    volume: AtomicU32,
    /// Highest sample of each speaker since it was last looked at.
    peaks: [AtomicU32; SPEAKERS],
}

/// The user's side. Cheap to clone.
#[derive(Clone)]
pub struct Link(Arc<Shared>);

impl Default for Link {
    fn default() -> Link {
        let one = || AtomicU32::new(1f32.to_bits());
        Link(Arc::new(Shared {
            room: Mutex::new(None),
            rooms: AtomicU64::new(0),
            changes: AtomicU64::new(0),
            gains: std::array::from_fn(|_| one()),
            volume: one(),
            peaks: Default::default(),
        }))
    }
}

impl Link {
    /// The responses of the speakers of 7.1.4. Heard, crossfaded, when the service next looks: send it
    /// an `Event::Tick`.
    pub fn set_room(&self, set: Arc<SpeakerSet>) {
        *self.0.room.lock().unwrap() = Some(set);
        self.0.rooms.fetch_add(1, Release);
    }

    pub fn has_room(&self) -> bool {
        self.0.room.lock().unwrap().is_some()
    }

    /// In the order of the layout's channels.
    pub fn set_gains(&self, gains: &[f32]) {
        for (slot, g) in self.0.gains.iter().zip(gains) {
            slot.store(g.to_bits(), Relaxed);
        }
        self.0.changes.fetch_add(1, Release);
    }

    /// Of the device that macOS plays to: its volume keys act on that.
    pub fn set_volume(&self, volume: f32) {
        self.0.volume.store(volume.to_bits(), Relaxed);
    }

    /// Highest samples since the last call, by the speakers' slots.
    pub fn peaks(&self) -> [f32; layouts::SLOTS] {
        let mut to = [0.0; layouts::SLOTS];
        for (peak, &slot) in self.0.peaks.iter().zip(layouts::by_name(LAYOUT).map_or(&[][..], |l| l.channels)) {
            to[slot as usize] = f32::from_bits(peak.swap(0, Relaxed));
        }
        to
    }

    fn gains(&self) -> [f32; SPEAKERS] {
        std::array::from_fn(|i| f32::from_bits(self.0.gains[i].load(Relaxed)))
    }

    fn fold(&self, rate: f64, block: usize) -> Result<Fold, String> {
        let set = self.0.room.lock().unwrap().clone().ok_or("The room's speakers are not ready.")?;
        let layout = layouts::by_name(LAYOUT).ok_or("Unknown speaker layout.")?;
        if set.irs.is_empty() || set.irs.len() % (2 * SPEAKERS) != 0 {
            return Err("The speaker set has the wrong number of channels.".into());
        }
        let mut taps = set.irs.len() / (2 * SPEAKERS);
        let other;
        let irs = if set.rate as f64 == rate {
            &set.irs
        } else {
            let parts: Vec<Vec<f32>> = set.irs.chunks_exact(taps).map(|x| ash_gen::resample(x, set.rate as f64, rate)).collect();
            taps = parts[0].len();
            other = parts.concat();
            &other
        };
        let mut fold = Fold::read(block, rate, irs.len(), taps, SPEAKERS, layout.fold_centre(), &layout.fold_lfes(), |at, pair| {
            pair.copy_from_slice(&irs[at..at + pair.len()]);
        })?;
        fold.set_gains(&self.gains());
        // Starts at these levels.
        fold.reset();
        Ok(fold)
    }
}

/// Belongs to the audio thread: neither allocates nor frees nor waits.
pub struct Live {
    link: Link,
    mixer: Mixer,
    fold: Box<Fold>,
    rooms: Consumer<Box<Fold>>,
    retired: Producer<Box<Fold>>,
    changes: u64,
    /// For each channel of the layout.
    places: [usize; SPEAKERS],
    block: usize,
    /// `[speaker][block]`, filled up to `filled`.
    input: Vec<f32>,
    filled: usize,
    ready: [Vec<f32>; 2],
    other: [Vec<f32>; 2],
    volume: f32,
}

/// The service's side.
pub struct Side {
    rooms: Producer<Box<Fold>>,
    retired: Consumer<Box<Fold>>,
    known: u64,
    rate: f64,
    block: usize,
    pub error: Option<String>,
}

/// `frames` of a call; `places`: for each slot of 7.1.4 (0 to 11), its channel in what comes in.
pub fn live(link: &Link, mixer: Mixer, rate: f64, frames: usize, places: [usize; SPEAKERS]) -> Result<(Live, Side), String> {
    // The fold works in powers of two. With calls of that length it adds no delay, else one block.
    let block = if frames.is_power_of_two() && (128..=4096).contains(&frames) { frames } else { 512 };
    let layout = layouts::by_name(LAYOUT).ok_or("Unknown speaker layout.")?;
    let places = std::array::from_fn(|i| places[layout.channels[i] as usize]);
    let known = link.0.rooms.load(Acquire);
    let fold = Box::new(link.fold(rate, block)?);
    let ((rooms, new), (retired, old)) = (RingBuffer::new(2), RingBuffer::new(4));
    let empty = || [vec![0.0; block], vec![0.0; block]];
    let live = Live {
        mixer, fold, rooms: new, retired, changes: link.0.changes.load(Acquire), places, block, input: vec![0.0; SPEAKERS * block], filled: 0,
        ready: empty(), other: empty(), volume: f32::from_bits(link.0.volume.load(Relaxed)), link: link.clone(),
    };
    Ok((live, Side { rooms, retired: old, known, rate, block, error: None }))
}

impl Side {
    /// Hands over another room, if there is one, and frees the old.
    pub fn update(&mut self, link: &Link) {
        while self.retired.pop().is_ok() {}
        let now = link.0.rooms.load(Acquire);
        if now == self.known || self.rooms.is_full() {
            return;
        }
        self.known = now;
        // What plays goes on with the old one if this fails.
        self.error = match link.fold(self.rate, self.block) {
            Ok(fold) => {
                let _ = self.rooms.push(Box::new(fold));
                None
            }
            Err(e) => {
                eprintln!("The room of live surround: {e}");
                Some(e)
            }
        };
    }
}

impl Live {
    /// `input`: interleaved, `channels` wide.
    pub fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
        let highest = self.places.iter().fold(0, |m, p| m.max(*p));
        if channels <= highest || input.len() < left.len() * channels {
            left.fill(0.0);
            right.fill(0.0);
            return self.mixer.process(left, right);
        }
        let (frames, mut at) = (left.len(), 0);
        while at < frames {
            let n = (self.block - self.filled).min(frames - at);
            // A whole block at once is folded before it is given out; parts get what the last one left.
            let whole = n == self.block;
            for (s, &place) in self.places.iter().enumerate() {
                let to = &mut self.input[s * self.block + self.filled..][..n];
                let mut peak = 0f32;
                for (to, frame) in to.iter_mut().zip(input[at * channels..].chunks_exact(channels)) {
                    *to = frame[place];
                    peak = peak.max(to.abs());
                }
                let slot = &self.link.0.peaks[s];
                if peak > f32::from_bits(slot.load(Relaxed)) {
                    slot.store(peak.to_bits(), Relaxed);
                }
            }
            if whole {
                self.fold_block();
            }
            left[at..at + n].copy_from_slice(&self.ready[0][self.filled..][..n]);
            right[at..at + n].copy_from_slice(&self.ready[1][self.filled..][..n]);
            self.filled += n;
            at += n;
            if self.filled == self.block {
                self.filled = 0;
                if !whole {
                    self.fold_block();
                }
            }
        }
        self.mixer.process(left, right);
    }

    /// Folds `input` to `ready`.
    fn fold_block(&mut self) {
        let changes = self.link.0.changes.load(Acquire);
        if changes != self.changes {
            self.changes = changes;
            // Reached by a ramp over the block.
            self.fold.set_gains(&self.link.gains());
        }
        let [l, r] = &mut self.ready;
        self.fold.process(&self.input, l, r);
        if !self.retired.is_full() {
            if let Ok(mut next) = self.rooms.pop() {
                next.set_gains(&self.link.gains());
                next.reset();
                let [l2, r2] = &mut self.other;
                next.process(&self.input, l2, r2);
                for (from, to) in [(&mut *l, l2), (&mut *r, r2)] {
                    for (i, (from, to)) in from.iter_mut().zip(to).enumerate() {
                        *from += (*to - *from) * ((i + 1) as f32 / self.block as f32);
                    }
                }
                let _ = self.retired.push(std::mem::replace(&mut self.fold, next));
            }
        }
        let volume = f32::from_bits(self.link.0.volume.load(Relaxed));
        let step = (volume - self.volume) / self.block as f32;
        if volume != 1.0 || step != 0.0 {
            for (i, (l, r)) in l.iter_mut().zip(r).enumerate() {
                let g = self.volume + step * (i + 1) as f32;
                (*l, *r) = (*l * g, *r * g);
            }
        }
        self.volume = volume;
    }
}
