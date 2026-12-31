//! Records what comes in, before gain, room and effects. The audio thread leaves the samples in a
//! ring (`Tape`, part of the `Scope`); a thread of its own encodes them and writes the file.

use std::{fs::File, io::{Seek, SeekFrom, Write}, path::PathBuf, sync::{atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::{Acquire, Relaxed, Release}}, Arc}, thread::JoinHandle, time::Duration};

use recorder::encode::{encoder, Encoder};

use crate::scope::Scope;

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

    fn start(&self) {
        self.taken.store(self.written.load(Acquire), Release);
        self.rate.store(0, Relaxed);
        self.fault.store(0, Relaxed);
        self.on.store(true, Release);
    }

    /// What has been written since the last call.
    fn take(&self, gain: f32, to: &mut [Vec<f32>]) {
        let (from, end) = (self.taken.load(Relaxed), self.written.load(Acquire));
        for (c, to) in to.iter_mut().enumerate() {
            to.clear();
            to.extend((from..end).map(|i| f32::from_bits(self.frames[i as usize % HELD][c].load(Relaxed)) * gain));
        }
        self.taken.store(end, Release);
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
        let (s, g, format) = (stop.clone(), gain.clone(), format.to_string());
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
                    error = w.push(tape.rate.load(Relaxed), &audio).err();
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
            error = error.or(w.finish().err());
            tell(Report { done: true, error, ..w.report.clone() });
        }).map_err(|e| e.to_string())?;
        Ok(Recording { stop, gain, thread: Some(thread) })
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
