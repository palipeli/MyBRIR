//! What arrives through BlackHole 16ch: `surround`. Another process of this program plays one tone per
//! channel to it, raw or from a file through AVPlayer; the tap gives them back. No other device is
//! used, and the default output is not changed.
//!
//!   tap-spike layout [restore]          shows its speaker layout, or puts the saved one back
//!   tap-spike surround [--log FILE]     the test
use std::{error::Error, f32::consts::TAU, ffi::c_void, fs, process::{Child, Command}, ptr::NonNull, sync::{atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed}, Arc}, time::{Duration, Instant}};

use mac_audio::{hal::{self, check, OUTPUT}, permission, route::{Mute, Process, Route, Source, Wiring}};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_foundation::NSString;

use super::spike::say;

type R<T = ()> = Result<T, Box<dyn Error>>;
const NAME: &str = "BlackHole 16ch";
const SAVED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/run/blackhole-layout.bin");
const LEVEL: f32 = 0.05;

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

/// Of channel `c`, far enough apart for half a second.
fn tone(c: usize) -> f32 {
    400.0 + 100.0 * c as f32
}

fn blackhole() -> R<hal::Device> {
    Ok(hal::devices()?.into_iter().find(|d| d.name == NAME).ok_or("BlackHole 16ch is not there")?)
}

fn bytes(id: u32) -> R<Vec<u8>> {
    let (words, size) = hal::get_bytes(id, kAudioDevicePropertyPreferredChannelLayout, OUTPUT, "speaker layout")?;
    Ok(words.iter().flat_map(|w| w.to_le_bytes()).take(size).collect())
}

fn set(id: u32, layout: &[u8]) -> R {
    let mut words: Vec<u64> = layout.chunks(8).map(|c| { let mut w = [0; 8]; w[..c.len()].copy_from_slice(c); u64::from_le_bytes(w) }).collect();
    let at = hal::address(kAudioDevicePropertyPreferredChannelLayout, OUTPUT);
    // SAFETY: the bytes of an AudioChannelLayout, 8-byte aligned.
    Ok(check(unsafe { AudioObjectSetPropertyData(id, NonNull::from(&at), 0, std::ptr::null(), layout.len() as u32, NonNull::new_unchecked(words.as_mut_ptr()).cast()) }, "set the speaker layout")?)
}

fn word(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// Tag, bitmap, then the label of every channel.
fn shown(b: &[u8]) -> String {
    let n = word(b, 8) as usize;
    format!("tag {:#x}, bitmap {:#x}, {n} labels {:?}", word(b, 0), word(b, 4), (0..n).map(|i| word(b, 12 + 20 * i)).collect::<Vec<_>>())
}

/// 7.1.4 by labels: left, right, centre, LFE, side pair, rear pair, top front pair, top rear pair; the rest unused.
fn seven_one_four() -> Vec<u8> {
    let labels = [1u32, 2, 3, 4, 5, 6, 33, 34, 13, 15, 52, 54];
    let mut b = [0u32, 0, 16].iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
    for i in 0..16 {
        b.extend(labels.get(i).copied().unwrap_or(u32::MAX).to_le_bytes());
        b.extend([0; 16]);
    }
    b
}

/// Puts the layout back whatever happens in this process.
struct Restore(u32, Vec<u8>);
impl Drop for Restore {
    fn drop(&mut self) {
        match set(self.0, &self.1) {
            Ok(()) => say(&format!("layout put back: {}", bytes(self.0).map_or_else(|e| e.to_string(), |b| format!("{} {}", if b == self.1 { "the same bytes," } else { "NOT THE SAME," }, shown(&b))))),
            Err(e) => say(&format!("THE LAYOUT WAS NOT PUT BACK: {e}")),
        }
    }
}

pub fn layout(restore: bool) -> R {
    let d = blackhole()?;
    if restore {
        set(d.id, &fs::read(SAVED)?)?;
    }
    let at = hal::address(kAudioDevicePropertyPreferredChannelLayout, OUTPUT);
    let mut settable = 0u8;
    // SAFETY: a plain question.
    check(unsafe { AudioObjectIsPropertySettable(d.id, NonNull::from(&at), NonNull::from(&mut settable).cast()) }, "may it be set")?;
    println!("{} channels at {} Hz, may be set: {settable}; {}", d.outputs, d.rate, shown(&bytes(d.id)?));
    Ok(())
}

// ---------------- the other process ----------------

unsafe extern "C-unwind" fn tones(_: u32, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, output: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, at: *mut c_void) -> i32 {
    let at = &mut *(at as *mut u64);
    let b = &(*output.as_ptr()).mBuffers[0];
    let wide = b.mNumberChannels as usize;
    for frame in std::slice::from_raw_parts_mut(b.mData as *mut f32, b.mDataByteSize as usize / 4).chunks_exact_mut(wide) {
        for (c, x) in frame.iter_mut().enumerate() {
            *x = LEVEL * ((*at % 48000) as f32 / 48000.0 * tone(c) * TAU).sin();
        }
        *at += 1;
    }
    0
}

/// Plays until its parent ends it, but never longer than 8 s.
pub fn play(what: &str) -> R {
    let d = blackhole()?;
    if what == "raw" {
        let at = Box::into_raw(Box::new(0u64));
        let mut id = None;
        // SAFETY: `at` lives until the callback has stopped.
        unsafe {
            check(AudioDeviceCreateIOProcID(d.id, Some(tones), at.cast(), NonNull::from(&mut id)), "the player's callback")?;
            check(AudioDeviceStart(d.id, id), "start the player")?;
            std::thread::sleep(Duration::from_secs(3));
            AudioDeviceStop(d.id, id);
            AudioDeviceDestroyIOProcID(d.id, id);
        }
        return Ok(());
    }
    // SAFETY: documented methods of AVPlayer and NSURL; the file ends by itself after 3 s.
    unsafe {
        let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*NSString::from_str(what)];
        let player: Retained<AnyObject> = msg_send![class!(AVPlayer), playerWithURL: &*url];
        let _: () = msg_send![&player, setAudioOutputDeviceUniqueID: &*NSString::from_str(&d.uid)];
        let uid: Option<Retained<NSString>> = msg_send![&player, audioOutputDeviceUniqueID];
        if uid.map(|u| u.to_string()).as_deref() != Some(&*d.uid) {
            return Err("the player did not take the device".into());
        }
        let _: () = msg_send![&player, play];
        // AVPlayer works through the main run loop.
        let until: Retained<AnyObject> = msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 4.0f64];
        let main: Retained<AnyObject> = msg_send![class!(NSRunLoop), mainRunLoop];
        let _: () = msg_send![&main, runUntilDate: &*until];
        let _: () = msg_send![&player, pause];
    }
    Ok(())
}

/// Three seconds of tones as a CAF file with a layout tag.
fn caf(path: &str, channels: u32, tag: u32) -> R {
    let mut b = b"caff\0\x01\0\0desc".to_vec();
    b.extend(32u64.to_be_bytes());
    b.extend(48000f64.to_be_bytes());
    b.extend(b"lpcm");
    // Floats, little-endian.
    for v in [3u32, 4 * channels, 1, channels, 32] {
        b.extend(v.to_be_bytes());
    }
    b.extend(b"chan");
    b.extend(12u64.to_be_bytes());
    for v in [tag, 0, 0] {
        b.extend(v.to_be_bytes());
    }
    let frames = 3 * 48000u32;
    b.extend(b"data");
    b.extend((4 + 4 * channels as u64 * frames as u64).to_be_bytes());
    b.extend(0u32.to_be_bytes());
    for i in 0..frames {
        for c in 0..channels as usize {
            b.extend((LEVEL * ((i % 48000) as f32 / 48000.0 * tone(c) * TAU).sin()).to_le_bytes());
        }
    }
    Ok(fs::write(path, b)?)
}

// ---------------- what comes back ----------------

const HELD: usize = 48000 * 16;

struct Tape {
    samples: Vec<AtomicU32>,
    at: AtomicUsize,
    channels: AtomicUsize,
}

struct Listen(Arc<Tape>);
impl Process for Listen {
    fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
        let t = &self.0;
        t.channels.store(channels, Relaxed);
        // From the first sound on, one second.
        let at = t.at.load(Relaxed);
        if at > 0 || input.iter().any(|x| *x != 0.0) {
            for (slot, x) in t.samples[at.min(HELD)..].iter().zip(input) {
                slot.store(x.to_bits(), Relaxed);
            }
            t.at.store((at + input.len()).min(HELD), Relaxed);
        }
        left.fill(0.0);
        right.fill(0.0);
    }
}

/// Amplitude of a frequency in half a second.
fn amplitude(x: &[f32], hz: f32) -> f32 {
    let (mut re, mut im) = (0f64, 0f64);
    for (i, v) in x.iter().enumerate() {
        let (s, c) = (i as f64 * hz as f64 / 48000.0 * std::f64::consts::TAU).sin_cos();
        (re, im) = (re + *v as f64 * c, im + *v as f64 * s);
    }
    (2.0 * re.hypot(im) / x.len() as f64) as f32
}

struct Player(Child);
impl Drop for Player {
    fn drop(&mut self) {
        // It ends by itself: one that is killed while it plays leaves the device repeating its last buffer.
        let _ = self.0.wait();
    }
}

fn listen(d: &hal::Device, what: &str) -> R {
    let tape = Arc::new(Tape { samples: (0..HELD).map(|_| AtomicU32::new(0)).collect(), at: AtomicUsize::new(0), channels: AtomicUsize::new(0) });
    let t = tape.clone();
    let route = Route::start(Source::Stream { uid: d.uid.clone(), stream: 0 }, Mute::Never, d, 512, Wiring::Split, move |_, _| Some(Box::new(Listen(t))))?;
    let player = Player(Command::new(std::env::current_exe()?).args(["surround-play", what]).spawn()?);
    let end = Instant::now() + Duration::from_secs(5);
    while tape.at.load(Relaxed) < HELD && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let (wide, got) = (tape.channels.load(Relaxed).max(1), tape.at.load(Relaxed));
    drop(player);
    drop(route);
    let name = what.rsplit('/').next().unwrap_or(what);
    if got == 0 {
        say(&format!("{name}: NOTHING ARRIVED, the tap has {wide} channels"));
        return Ok(());
    }
    let mut line = format!("{name}: the tap has {wide} channels, {} frames;", got / wide);
    let all: Vec<f32> = tape.samples[..got].iter().map(|x| f32::from_bits(x.load(Relaxed))).collect();
    for c in 0..wide {
        let x: Vec<f32> = all.iter().skip(c).step_by(wide).skip(12000).take(24000).copied().collect();
        let found: Vec<String> = (0..16).map(|k| (k, amplitude(&x, tone(k)) / LEVEL)).filter(|(_, a)| *a > 0.02).map(|(k, a)| format!("{k}×{a:.2}")).collect();
        line += &format!(" [{c}] {}", if found.is_empty() { "-".into() } else { found.join("+") });
    }
    say(&line);
    Ok(())
}

pub fn run() -> R {
    let d = blackhole()?;
    // The question comes with no device open; until it is answered nothing is.
    if permission::state() != Some(permission::Permission::Granted) {
        say("macOS asks for the permission");
        let (tx, rx) = std::sync::mpsc::channel();
        permission::ask(move |yes| drop(tx.send(yes)));
        if !rx.recv()? {
            return Err("not allowed".into());
        }
    }
    let before = bytes(d.id)?;
    fs::write(SAVED, &before)?;
    say(&format!("{NAME}: {} channels at {} Hz; layout before: {}", d.outputs, d.rate, shown(&before)));
    let dir = std::path::Path::new(SAVED).parent().ok_or("no folder")?;
    let files: Vec<String> = [("stereo", 2, 101 << 16), ("5.1", 6, 121 << 16), ("7.1", 8, 128 << 16), ("7.1.4", 12, 192 << 16)]
        .into_iter()
        .map(|(name, n, tag)| {
            let path = dir.join(format!("tones-{name}.caf")).to_string_lossy().into_owned();
            caf(&path, n, tag | n).map(|_| path)
        })
        .collect::<Result<_, _>>()?;
    listen(&d, "raw")?;
    for f in &files {
        listen(&d, f)?;
    }
    let _restore = Restore(d.id, before);
    match set(d.id, &seven_one_four()) {
        Ok(()) => say(&format!("layout set to 7.1.4, reads back: {}", shown(&bytes(d.id)?))),
        Err(e) => {
            say(&format!("the layout cannot be set: {e}"));
            return Ok(());
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    for f in &files {
        listen(&d, f)?;
    }
    Ok(())
}
