//! Records what comes in, before gain, room and effects. The audio thread leaves the samples in a
//! ring (`Tape`, part of the `Scope`); a thread of its own encodes them and writes the file.

use std::{fs::File, io::{Seek, SeekFrom, Write}, path::PathBuf, sync::{atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::{Acquire, Relaxed, Release}}, Arc, Mutex}, thread::JoinHandle, time::Duration};

use recorder::encode::{encoder, Encoder};

use crate::scope::{measure, Level, Scope};

/// Frames that fit between two looks of the writer: 5 s at 48 kHz.
const HELD: usize = 1 << 18;
/// How often it looks.
const LOOK: Duration = Duration::from_millis(100);
/// Encoded bytes before a write.
const WRITE: usize = 128 * 1024;

pub struct Tape {
    on: AtomicBool,
    /// Frames written, and frames taken out, since the start of the app.
    written: AtomicU64,
    taken: AtomicU64,
    /// Of what was written since `on`; 0 = nothing yet.
    rate: AtomicU32,
    fault: AtomicU32,
    frames: Box<[[AtomicU32; 2]]>,
}

const LATE: u32 = 1;
const OTHER_RATE: u32 = 2;

impl Default for Tape {
    fn default() -> Tape {
        let zero = || AtomicU32::new(0);
        Tape { on: AtomicBool::new(false), written: AtomicU64::new(0), taken: AtomicU64::new(0), rate: zero(), fault: zero(), frames: (0..HELD).map(|_| [zero(), zero()]).collect() }
    }
}

impl Tape {
    /// The audio thread's side.
    pub(crate) fn write(&self, rate: u32, left: &[f32], right: &[f32]) {
        if !self.on.load(Acquire) {
            return;
        }
        let known = self.rate.load(Relaxed);
        if known != rate {
            if known != 0 {
                return self.fault.store(OTHER_RATE, Relaxed);
            }
            self.rate.store(rate, Relaxed);
        }
        let at = self.written.load(Relaxed);
        if at + left.len() as u64 - self.taken.load(Acquire) > HELD as u64 {
            return self.fault.store(LATE, Relaxed);
        }
        for (i, (l, r)) in left.iter().zip(right).enumerate() {
            let frame = &self.frames[(at as usize + i) % HELD];
            frame[0].store(l.to_bits(), Relaxed);
            frame[1].store(r.to_bits(), Relaxed);
        }
        self.written.store(at + left.len() as u64, Release);
    }

    /// Of its 2 MB nothing is needed between two recordings: macOS may have the memory. What is read was always written before.
    fn rest(&self, on: bool) {
        extern "C" {
            fn madvise(at: *mut std::ffi::c_void, size: usize, how: i32) -> i32;
        }
        const PAGE: usize = 16384;
        let (from, size) = (self.frames.as_ptr() as usize, std::mem::size_of_val(&*self.frames));
        let (first, end) = (from.next_multiple_of(PAGE), (from + size) / PAGE * PAGE);
        // SAFETY: whole pages of our own, whose numbers nobody asks for. MADV_FREE_REUSABLE, and MADV_FREE_REUSE before they are used again.
        unsafe { madvise(first as *mut _, end.saturating_sub(first), if on { 7 } else { 8 }) };
    }

    fn start(&self) {
        self.rest(false);
        self.taken.store(self.written.load(Acquire), Release);
        self.rate.store(0, Relaxed);
        self.fault.store(0, Relaxed);
        self.on.store(true, Release);
    }

    /// What has been written since the last call.
    fn take(&self, gain: f32, to: &mut [Vec<f32>]) {
        let (from, end) = (self.taken.load(Relaxed), self.written.load(Acquire));
        // At most in two pieces: to the ring's end, and from its beginning.
        let (at, n) = (from as usize % HELD, (end - from) as usize);
        let first = n.min(HELD - at);
        for (c, to) in to.iter_mut().enumerate() {
            to.clear();
            for piece in [&self.frames[at..at + first], &self.frames[..n - first]] {
                to.extend(piece.iter().map(|f| f32::from_bits(f[c].load(Relaxed)) * gain));
            }
        }
        self.taken.store(end, Release);
    }
}

/// The levels of a whole recording, for a picture of it: a few thousand, whether it is a minute or a day long.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub levels: Vec<Level>,
    /// Frames of each, and of the one that is not full yet.
    each: usize,
    filled: usize,
    sums: [f32; 2],
    last: Level,
}

/// Levels at most; then two become one.
const LEVELS: usize = 4096;

impl Overview {
    fn push(&mut self, rate: u32, audio: &[Vec<f32>]) {
        if self.each == 0 {
            self.each = (rate as usize / 20).max(1);
        }
        let (mut at, n) = (0, audio[0].len());
        while at < n {
            let some = (self.each - self.filled).min(n - at);
            for (side, x) in audio.iter().enumerate().take(2) {
                let (peak, sum) = measure(&x[at..at + some]);
                self.last.peak[side] = self.last.peak[side].max(peak);
                self.sums[side] += sum;
            }
            (at, self.filled) = (at + some, self.filled + some);
            if self.filled == self.each {
                self.end();
            }
        }
    }

    /// The last one is as good as it gets.
    fn end(&mut self) {
        if self.filled == 0 {
            return;
        }
        let (sums, n) = (std::mem::take(&mut self.sums), std::mem::take(&mut self.filled) as f32);
        self.levels.push(Level { rms: sums.map(|s| (s / n).sqrt()), ..std::mem::take(&mut self.last) });
        if self.levels.len() == LEVELS {
            self.levels = self.levels.chunks(2).map(|two| Level::of(two.iter().copied())).collect();
            self.each *= 2;
        }
    }

    /// As many as there is room for.
    pub fn bars(&self, n: usize) -> Vec<Level> {
        let all = self.levels.len();
        (0..n.min(all)).map(|i| Level::of(self.levels[i * all / n.min(all)..((i + 1) * all / n.min(all))].iter().copied())).collect()
    }

    pub fn peak(&self) -> f32 {
        self.levels.iter().flat_map(|l| l.peak).fold(0.0, f32::max)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.levels.iter().flat_map(|l| [l.peak[0], l.peak[1], l.rms[0], l.rms[1]]).flat_map(f32::to_le_bytes).collect()
    }

    pub fn from_bytes(bytes: &[u8]) -> Overview {
        let numbers: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let levels = numbers.as_chunks::<4>().0.iter().map(|&[a, b, c, d]| Level { peak: [a, b], rms: [c, d] });
        Overview { levels: levels.collect(), ..Default::default() }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub frames: u64,
    pub rate: u32,
    pub bytes: u64,
    /// The file is complete, as far as it goes.
    pub done: bool,
    /// Why it ended by itself.
    pub error: Option<String>,
}

struct Writer {
    file: File,
    format: String,
    /// Made with the first samples, which tell the rate.
    encoder: Option<Box<dyn Encoder>>,
    out: Vec<u8>,
    report: Report,
}

impl Writer {
    fn push(&mut self, rate: u32, audio: &[Vec<f32>]) -> Result<(), String> {
        if self.encoder.is_none() {
            self.encoder = Some(encoder(&self.format, rate, audio.len()).map_err(|e| e.to_string())?);
            self.report.rate = rate;
        }
        if let Some(e) = &mut self.encoder {
            e.push(audio, &mut self.out).map_err(|e| e.to_string())?;
        }
        self.report.frames += audio[0].len() as u64;
        if self.out.len() >= WRITE {
            self.flush()?;
        }
        Ok(())
    }

    /// Also brings the file's head up to date, so that it can be played if we end here.
    fn flush(&mut self) -> Result<(), String> {
        let head = self.encoder.as_ref().and_then(|e| e.head());
        let mut write = || {
            self.file.write_all(&self.out)?;
            if let Some(head) = head {
                self.file.seek(SeekFrom::Start(0))?;
                self.file.write_all(&head)?;
                self.file.seek(SeekFrom::End(0))?;
            }
            Ok::<_, std::io::Error>(())
        };
        write().map_err(|e| format!("The recording cannot be written: {e}"))?;
        self.report.bytes += self.out.len() as u64;
        self.out.clear();
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        if let Some(e) = &mut self.encoder {
            e.finish(&mut self.out).map_err(|e| e.to_string())?;
        }
        self.flush()?;
        self.file.sync_all().map_err(|e| format!("The recording cannot be written: {e}"))
    }
}

/// A recording in progress. Dropping it completes the file.
pub struct Recording {
    stop: Arc<AtomicBool>,
    gain: Arc<AtomicU32>,
    overview: Arc<Mutex<Overview>>,
    thread: Option<JoinHandle<()>>,
}

impl Recording {
    /// `format` as in the page's list, "flac:24" for one. `tell` hears once a second how far it is, and
    /// at last `done`.
    pub fn start(scope: Arc<Scope>, format: &str, path: PathBuf, gain: f32, tell: impl Fn(Report) + Send + 'static) -> Result<Recording, String> {
        let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Says now that a format is not known, not after the first sound.
        encoder(format, 48000, 2).map_err(|e| e.to_string())?;
        let (stop, gain) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(gain.to_bits())));
        let overview = Arc::<Mutex<Overview>>::default();
        let (s, g, o, format) = (stop.clone(), gain.clone(), overview.clone(), format.to_string());
        scope.tape().start();
        let thread = std::thread::Builder::new().name("recorder".into()).spawn(move || {
            let tape = scope.tape();
            let mut w = Writer { file, format, encoder: None, out: Vec::with_capacity(WRITE + 16 * 1024), report: Report::default() };
            let mut audio = vec![Vec::new(), Vec::new()];
            let (mut told, mut error) = (0, None);
            loop {
                let last = s.load(Acquire);
                if last {
                    tape.on.store(false, Release);
                }
                tape.take(f32::from_bits(g.load(Relaxed)), &mut audio);
                if !audio[0].is_empty() {
                    let rate = tape.rate.load(Relaxed);
                    o.lock().unwrap_or_else(|e| e.into_inner()).push(rate, &audio);
                    error = w.push(rate, &audio).err();
                }
                error = error.or(match tape.fault.load(Relaxed) {
                    LATE => Some("the disk or the encoder was too slow".into()),
                    OTHER_RATE => Some("the output's sample rate changed".into()),
                    _ => None,
                });
                if last || error.is_some() {
                    break;
                }
                if w.report.frames >= told + w.report.rate.max(1) as u64 {
                    told = w.report.frames;
                    tell(Report { bytes: w.report.bytes + w.out.len() as u64, ..w.report.clone() });
                }
                std::thread::park_timeout(LOOK);
            }
            tape.on.store(false, Release);
            o.lock().unwrap_or_else(|e| e.into_inner()).end();
            tape.rest(true);
            error = error.or(w.finish().err());
            tell(Report { done: true, error, ..w.report.clone() });
        }).map_err(|e| e.to_string())?;
        Ok(Recording { stop, gain, overview, thread: Some(thread) })
    }

    /// What it has so far.
    pub fn overview(&self) -> Overview {
        self.overview.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Relaxed);
    }

    /// Ends it; `tell` hears when the file is complete.
    pub fn stop(&self) {
        self.stop.store(true, Release);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten minutes that get louder, in pieces of any length: never more levels than there is room for, and none of the sound is missing.
    #[test]
    fn an_overview_stays_small_and_complete() {
        let (mut o, rate) = (Overview::default(), 8000);
        let all: Vec<f32> = (0..rate as usize * 600).map(|i| i as f32 / (rate as f32 * 600.0) * if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
        for x in all.chunks(3777) {
            o.push(rate, &[x.to_vec(), x.iter().map(|x| x / 2.0).collect()]);
            assert!(o.levels.len() < LEVELS);
        }
        o.end();
        assert!(o.levels.len() > LEVELS / 4, "{}", o.levels.len());
        let bars = o.bars(100);
        assert_eq!(bars.len(), 100);
        for (i, b) in bars.iter().enumerate() {
            let (end, middle) = ((i + 1) as f32 / 100.0, (i as f32 + 0.5) / 100.0);
            assert!((b.peak[0] - end).abs() < 2e-3 && (b.peak[1] - end / 2.0).abs() < 1e-3 && (b.rms[0] - middle).abs() < 4e-3, "{i}: {b:?}");
        }
        assert!((o.peak() - 1.0).abs() < 1e-5);
        assert_eq!(Overview::from_bytes(&o.to_bytes()).levels, o.levels);
        // Shorter than the room there is: as many as there are.
        let mut short = Overview::default();
        short.push(rate, &[vec![0.5; 1000], vec![0.25; 1000]]);
        short.end();
        assert_eq!((short.bars(100).len(), short.levels[2].peak), (3, [0.5, 0.25]));
        assert!(Overview::default().bars(10).is_empty());
    }
}
