//! A tap on other processes and the real output device in one private aggregate device,
//! with one callback that reads the first and writes the second. The output device is the
//! clock, so nothing has to be buffered between them.

use std::{ffi::c_void, ptr::NonNull, sync::{atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed}, Arc}};

use objc2::{rc::Retained, runtime::AnyObject, AnyThread};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::hal::{self, check, Result, GLOBAL, INPUT, OUTPUT};

/// What is tapped.
pub enum Source {
    /// Everything but this process, mixed down to stereo.
    Everything,
    /// The same without these processes either.
    Except(Vec<AudioObjectID>),
    /// These processes, mixed down to stereo.
    Processes(Vec<AudioObjectID>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mute {
    Never,
    /// While the tap is read. `CATapMuted` is left out on purpose: apps that play when such a
    /// tap ends stay silent until they start their sound anew.
    WhileRead,
}

/// Called on the real-time thread: must not allocate, lock or wait.
pub trait Process: Send {
    /// `input`: interleaved, `channels` wide. `left`, `right`: to be filled.
    fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]);

    /// Optional zero-copy fast path: processes `input` directly into internal buffers and returns
    /// `Some((input_peak, out_left, out_right))`, skipping `highest()` and two copy passes.
    fn process_fast<'a>(&'a mut self, _input: &[f32], _channels: usize, _frames: usize) -> Option<(f32, &'a [f32], &'a [f32])> {
        None
    }
}

/// Written by the audio thread, read by anyone.
#[derive(Default)]
pub struct Stats {
    pub calls: AtomicU64,
    pub frames: AtomicU64,
    /// Time spent in the callback, in host ticks.
    pub ticks: AtomicU64,
    pub slowest: AtomicU64,
    /// Calls whose input was all zero.
    pub silent: AtomicU64,
    /// Calls that came more than a buffer late or underran the split queue.
    pub gaps: AtomicU64,
    /// Split queue underruns (output callback starved).
    pub underruns: AtomicU64,
    /// Split queue overruns (tap callback dropped a buffer).
    pub overruns: AtomicU64,
    /// Output callbacks that arrived more than a buffer late on the sample clock.
    pub late: AtomicU64,
    /// Current adaptive split-queue reserve, in frames.
    pub reserve: AtomicU64,
    /// Peak of the input since it was last taken, f32 bits.
    pub peak: AtomicU32,
    /// From the time stamp of the input to that of the output, in frames, f64 bits.
    pub span: AtomicU64,
    /// Age of the tapped sound when it is handed over, in host ticks.
    pub age: AtomicU64,
    /// Frames waiting in the queue, before each read: sum and largest.
    pub trims: AtomicU64,
    pub waiting: AtomicU64,
    pub waiting_most: AtomicU64,
    /// A buffer that did not have the expected shape; it was faded to silence.
    pub odd: AtomicBool,
}

pub(crate) const MAX_FRAMES: usize = 2048;
/// Baseline frames that stay in the queue for a callback that comes late (0.67 ms @ 48 kHz).
const RESERVE: usize = 32;
/// Upper cap for adaptive reserve after repeated underruns (21.3 ms @ 48 kHz).
const MAX_RESERVE: usize = 1024;
/// Step down size when decaying adaptive reserve back toward `RESERVE`.
const RESERVE_STEP: usize = 64;
/// Clean seconds required before stepping adaptive reserve down one notch.
const RESERVE_DECAY_SECS: usize = 15;
/// Skip latency trims smaller than this to avoid micro-crossfade clicks (1.0 ms @ 48 kHz).
const TRIM_DEADBAND: usize = 48;
/// Fast initial trim window right after start/resize (0.25 s @ 48 kHz), then 1.0 s steady state.
const FIRST_TRIM_FRAMES: usize = 12_000;
const STEADY_TRIM_FRAMES: usize = 48_000;
/// Fade-out length when an unexpected/odd buffer shape arrives.
const ODD_FADE_FRAMES: usize = 64;
/// Fade-in / fade-out length on ring-buffer refill (4 ms @ 48 kHz).
const FADE_FRAMES: usize = 192;
/// Crossfade length when trimming excess queued latency (2.7 ms @ 48 kHz).
const TRIM_FADE: usize = 128;

struct Feed {
    queue: Producer<f32>,
    stats: Arc<Stats>,
}

/// Fault-path-only adaptive reserve for the split ring buffer.
/// Stays at `RESERVE` (64 frames) during clean playback; expands only on underrun.
struct AdaptiveReserve {
    frames: usize,
    clean_secs: usize,
}

impl AdaptiveReserve {
    fn new() -> Self {
        Self { frames: RESERVE, clean_secs: 0 }
    }

    fn on_underrun(&mut self) -> usize {
        self.frames = (self.frames * 2).min(MAX_RESERVE);
        self.clean_secs = 0;
        self.frames
    }

    /// Called once per second of clean reads; returns `Some(new_reserve)` only when it stepped down.
    fn on_clean_second(&mut self) -> Option<usize> {
        if self.frames <= RESERVE {
            return None;
        }
        self.clean_secs += 1;
        if self.clean_secs >= RESERVE_DECAY_SECS {
            self.clean_secs = 0;
            self.frames = self.frames.saturating_sub(RESERVE_STEP).max(RESERVE);
            return Some(self.frames);
        }
        None
    }
}

struct Client {
    process: Box<dyn Process>,
    stats: Arc<Stats>,
    left: Vec<f32>,
    right: Vec<f32>,
    next: f64,
    /// The queue from the tap's callback, if that is another one.
    queue: Option<Consumer<f32>>,
    held: Vec<f32>,
    channels: usize,
    /// The queue has been filled once since start or last underrun.
    flowing: bool,
    /// True once the queue has flowed at least once (preserves initial 2-block startup cushion
    /// even if the output callback wakes up before the tap starts feeding).
    has_flowed: bool,
    /// Adaptive split-queue reserve (stays at `RESERVE` unless an underrun occurred).
    reserve: AdaptiveReserve,
    /// Last stereo output sample written (used to fade out smoothly on odd/oversized buffers).
    last_out: [f32; 2],
    /// Least that was left in the queue after a read, and the reads counted for it.
    least: usize,
    reads: u32,
    /// False until the first fast trim window (`0.25 s`) completes after start or resize.
    settled: bool,
    /// Last callback frame count (resets latency-trim window on live buffer resize).
    last_frames: usize,
    /// Apply a smooth fade-in on the next normal read from the queue.
    fade_in: bool,
    /// Pre-allocated tail buffer for crossfaded queue trims (zero audio-thread alloc).
    trim_tail: Vec<f32>,
    trim_len: usize,
}

/// Runs from `start` until it is dropped.
pub struct Route {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    client: *mut Client,
    /// Of the output device, and the tap's end of the queue, if the wiring is split.
    out_id: AudioObjectID,
    out_proc: AudioDeviceIOProcID,
    feed: *mut Feed,
    pub stats: Arc<Stats>,
    pub rate: f64,
    pub buffer: u32,
    pub channels: u32,
}

// SAFETY: the raw pointer is only used by the audio thread, and freed after that has stopped.
unsafe impl Send for Route {}

extern "C" {
    fn mach_absolute_time() -> u64;
}

fn dictionary(pairs: &[(&std::ffi::CStr, Retained<AnyObject>)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<_> = pairs.iter().map(|(k, _)| NSString::from_str(k.to_str().unwrap())).collect();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<_> = pairs.iter().map(|(_, v)| v.clone()).collect();
    NSDictionary::from_retained_objects(&keys, &values)
}

fn object<T: objc2::Message>(x: Retained<T>) -> Retained<AnyObject> {
    // SAFETY: every class instance is an object.
    unsafe { Retained::cast_unchecked(x) }
}

fn create_tap(source: &Source, mute: Mute) -> Result<(AudioObjectID, String)> {
    let numbers = |ids: &[AudioObjectID]| NSArray::from_retained_slice(&ids.iter().map(|&i| NSNumber::new_u32(i)).collect::<Vec<_>>());
    let mut own: Vec<_> = hal::process(std::process::id() as i32)?.into_iter().collect();
    if let Source::Except(ids) = source {
        own.extend(ids);
    }
    unsafe {
        let new = CATapDescription::alloc();
        let d = match source {
            Source::Everything | Source::Except(_) => CATapDescription::initStereoGlobalTapButExcludeProcesses(new, &numbers(&own)),
            Source::Processes(ids) => CATapDescription::initStereoMixdownOfProcesses(new, &numbers(ids)),
        };
        d.setName(&NSString::from_str("MyBRIR"));
        d.setPrivate(true);
        d.setMuteBehavior(match mute {
            Mute::Never => CATapMuteBehavior::Unmuted,
            Mute::WhileRead => CATapMuteBehavior::MutedWhenTapped,
        });
        let mut tap = 0;
        check(AudioHardwareCreateProcessTap(Some(&d), &mut tap), "create the tap")?;
        Ok((tap, d.UUID().UUIDString().to_string()))
    }
}

/// How the tap reaches the output device.
#[derive(Clone, Copy, PartialEq)]
pub enum Wiring {
    /// Both in one aggregate device, one callback.
    Joined,
    /// The aggregate holds the tap alone, on the output device's clock; the output device has
    /// a callback of its own.
    Split,
    /// The same, on the tap's own clock.
    SplitFree,
}

fn create_aggregate(tap_uid: &str, output_uid: &str, wiring: Wiring) -> Result<AudioObjectID> {
    let s = |x: &str| object(NSString::from_str(x));
    let b = |x: bool| object(NSNumber::new_bool(x));
    let list = |x| object(NSArray::from_retained_slice(&[x]));
    let mut pairs = vec![
        (kAudioAggregateDeviceNameKey, s("MyBRIR")),
        (kAudioAggregateDeviceUIDKey, s(&format!("eu.kamikami.mybrir.{}.{tap_uid}", std::process::id()))),
        (kAudioAggregateDeviceIsPrivateKey, b(true)),
        (kAudioAggregateDeviceIsStackedKey, b(false)),
        (kAudioAggregateDeviceTapAutoStartKey, b(false)),
        (kAudioAggregateDeviceTapListKey, list(dictionary(&[(kAudioSubTapUIDKey, s(tap_uid)), (kAudioSubTapDriftCompensationKey, b(wiring != Wiring::SplitFree))]))),
    ];
    match wiring {
        Wiring::Joined => {
            pairs.push((kAudioAggregateDeviceMainSubDeviceKey, s(output_uid)));
            pairs.push((kAudioAggregateDeviceSubDeviceListKey, list(dictionary(&[(kAudioSubDeviceUIDKey, s(output_uid))]))));
        }
        Wiring::Split => pairs.push((kAudioAggregateDeviceClockDeviceKey, s(output_uid))),
        Wiring::SplitFree => {}
    }
    let d = dictionary(&pairs);
    let mut id = 0;
    // SAFETY: NSDictionary and CFDictionary are toll-free bridged.
    let cf = unsafe { &*(Retained::as_ptr(&d) as *const CFDictionary) };
    check(unsafe { AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut id)) }, "create the aggregate device")?;
    Ok(id)
}

impl Route {
    /// `buffer`: frames of a call; the device may give another size. `make` makes the engine, or
    /// nothing, which ends the start.
    pub fn start(source: Source, mute: Mute, output: &hal::Device, buffer: u32, wiring: Wiring, make: impl FnOnce(f64, usize) -> Option<Box<dyn Process>>) -> Result<Route> {
        let (tap, uid) = create_tap(&source, mute)?;
        // From here on dropping it takes back what was made.
        let mut route = Route { tap, aggregate: 0, proc_id: None, client: std::ptr::null_mut(), out_id: output.id, out_proc: None, feed: std::ptr::null_mut(), stats: Arc::default(), rate: 0.0, buffer, channels: 0 };
        route.aggregate = create_aggregate(&uid, &output.uid, wiring)?;
        let id = route.aggregate;
        let buffer = hal::clamp_buffer(id, buffer);
        unsafe {
            hal::set(id, kAudioDevicePropertyBufferFrameSize, GLOBAL, &buffer, "buffer size")?;
            route.buffer = hal::get(id, kAudioDevicePropertyBufferFrameSize, GLOBAL, "buffer size")?;
            route.rate = hal::get(id, kAudioDevicePropertyNominalSampleRate, GLOBAL, "sample rate")?;
        }
        let inputs = hal::streams(id, INPUT)?;
        route.channels = inputs.last().copied().unwrap_or(0);
        let split = wiring != Wiring::Joined;
        let wide = route.channels.max(1) as usize;
        let (feed, queue) = RingBuffer::new(4 * MAX_FRAMES * wide);
        if split {
            let out_buf = hal::clamp_buffer(output.id, buffer);
            route.feed = Box::into_raw(Box::new(Feed { queue: feed, stats: route.stats.clone() }));
            unsafe {
                hal::set(output.id, kAudioDevicePropertyBufferFrameSize, GLOBAL, &out_buf, "output buffer size")?;
                route.buffer = hal::get(output.id, kAudioDevicePropertyBufferFrameSize, GLOBAL, "output buffer size")?;
                route.rate = hal::get(output.id, kAudioDevicePropertyNominalSampleRate, GLOBAL, "output sample rate")?;
            }
        }
        let process = make(route.rate, route.buffer as usize).ok_or(hal::Error { what: "make the engine", status: -1 })?;
        route.stats.reserve.store(RESERVE as u64, Relaxed);
        route.client = Box::into_raw(Box::new(Client {
            process,
            stats: route.stats.clone(),
            left: vec![0.0; MAX_FRAMES],
            right: vec![0.0; MAX_FRAMES],
            next: f64::NAN,
            queue: split.then_some(queue),
            held: vec![0.0; if split { MAX_FRAMES * wide } else { 0 }],
            channels: wide,
            flowing: false,
            has_flowed: false,
            reserve: AdaptiveReserve::new(),
            last_out: [0.0; 2],
            least: usize::MAX,
            reads: 0,
            settled: false,
            last_frames: 0,
            fade_in: false,
            trim_tail: vec![0.0; if split { TRIM_FADE * wide } else { 0 }],
            trim_len: 0,
        }));
        unsafe {
            if split {
                check(AudioDeviceCreateIOProcID(id, Some(tapped), route.feed.cast(), NonNull::from(&mut route.proc_id)), "create the tap's callback")?;
                check(AudioDeviceCreateIOProcID(output.id, Some(callback), route.client.cast(), NonNull::from(&mut route.out_proc)), "create the callback")?;
                check(AudioDeviceStart(output.id, route.out_proc), "start the output")?;
            } else {
                check(AudioDeviceCreateIOProcID(id, Some(callback), route.client.cast(), NonNull::from(&mut route.proc_id)), "create the callback")?;
            }
        }
        if inputs.len() > 1 {
            route.only_tap(inputs.len())?;
        }
        check(unsafe { AudioDeviceStart(id, route.proc_id) }, "start")?;
        Ok(route)
    }

    /// The device's own inputs stay off: a headset would go to call quality.
    fn only_tap(&self, streams: usize) -> Result<()> {
        // AudioHardwareIOProcStreamUsage: the callback, the count, a flag for each stream.
        let mut words = vec![0u64; 1 + (1 + streams).div_ceil(2)];
        words[0] = self.proc_id.map_or(0, |p| p as usize as u64);
        let flags = unsafe { std::slice::from_raw_parts_mut(words.as_mut_ptr().add(1) as *mut u32, 1 + streams) };
        flags[0] = streams as u32;
        flags[streams] = 1;
        let at = hal::address(kAudioDevicePropertyIOProcStreamUsage, INPUT);
        let size = 12 + 4 * streams as u32;
        check(
            unsafe { AudioObjectSetPropertyData(self.aggregate, NonNull::from(&at), 0, std::ptr::null(), size, NonNull::new_unchecked(words.as_mut_ptr()).cast()) },
            "switch the device's inputs off",
        )
    }

    pub fn out_id(&self) -> AudioObjectID {
        self.out_id
    }

    /// Resizes the active Core Audio buffer frame size in place without stopping IOProcs or
    /// destroying the process tap, keeping `CATapMuteBehavior::MutedWhenTapped` continuously active.
    pub fn resize(&mut self, buffer: u32) -> Result<u32> {
        let split = self.out_proc.is_some();
        let target = hal::clamp_buffer(if split { self.out_id } else { self.aggregate }, buffer);
        if target == self.buffer {
            return Ok(self.buffer);
        }
        // SAFETY: `kAudioDevicePropertyBufferFrameSize` is a u32 global property.
        let actual: u32 = unsafe {
            if split {
                if target > self.buffer {
                    hal::set(self.out_id, kAudioDevicePropertyBufferFrameSize, GLOBAL, &target, "output buffer size")?;
                    let actual: u32 = hal::get(self.out_id, kAudioDevicePropertyBufferFrameSize, GLOBAL, "output buffer size")?;
                    let _ = hal::set(self.aggregate, kAudioDevicePropertyBufferFrameSize, GLOBAL, &actual, "buffer size");
                    actual
                } else {
                    let _ = hal::set(self.aggregate, kAudioDevicePropertyBufferFrameSize, GLOBAL, &target, "buffer size");
                    hal::set(self.out_id, kAudioDevicePropertyBufferFrameSize, GLOBAL, &target, "output buffer size")?;
                    let actual: u32 = hal::get(self.out_id, kAudioDevicePropertyBufferFrameSize, GLOBAL, "output buffer size")?;
                    if actual != target {
                        let _ = hal::set(self.aggregate, kAudioDevicePropertyBufferFrameSize, GLOBAL, &actual, "buffer size");
                    }
                    actual
                }
            } else {
                hal::set(self.aggregate, kAudioDevicePropertyBufferFrameSize, GLOBAL, &target, "buffer size")?;
                hal::get(self.aggregate, kAudioDevicePropertyBufferFrameSize, GLOBAL, "buffer size")?
            }
        };
        self.buffer = actual;
        Ok(actual)
    }

    /// What Core Audio reports for the aggregate and for a device in it, in frames.
    pub fn latencies(&self, device: AudioObjectID) -> String {
        let of = |id, scope, selector| unsafe { hal::get::<u32>(id, selector, scope, "latency") }.map_or("-".into(), |x| x.to_string());
        let mut line = String::new();
        for (name, id) in [("aggregate", self.aggregate), ("device", device)] {
            for (way, scope) in [("in", INPUT), ("out", OUTPUT)] {
                line += &format!("{name} {way}: latency {} safety {}; ", of(id, scope, kAudioDevicePropertyLatency), of(id, scope, kAudioDevicePropertySafetyOffset));
                for s in hal::ids(id, kAudioDevicePropertyStreams, scope, "streams").unwrap_or_default() {
                    line += &format!("stream {}; ", of(s, GLOBAL, kAudioStreamPropertyLatency));
                }
            }
        }
        line
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        unsafe {
            if self.out_proc.is_some() {
                AudioDeviceStop(self.out_id, self.out_proc);
                AudioDeviceDestroyIOProcID(self.out_id, self.out_proc);
            }
            if self.proc_id.is_some() {
                AudioDeviceStop(self.aggregate, self.proc_id);
                AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id);
            }
            if self.aggregate != 0 {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            AudioHardwareDestroyProcessTap(self.tap);
            if !self.client.is_null() {
                drop(Box::from_raw(self.client));
            }
            if !self.feed.is_null() {
                drop(Box::from_raw(self.feed));
            }
        }
    }
}

pub(crate) unsafe fn buffers<'a>(list: NonNull<AudioBufferList>) -> &'a [AudioBuffer] {
    let list = list.as_ptr();
    std::slice::from_raw_parts(std::ptr::addr_of!((*list).mBuffers) as *const AudioBuffer, (*list).mNumberBuffers as usize)
}

/// The highest sample, vectorized with NEON (`simd`).
fn highest(x: &[f32]) -> f32 {
    use simd::*;
    let (blocks, rest) = x.as_chunks::<16>();
    let zero = f32x4_splat(0.0);
    let mut m0 = zero;
    let mut m1 = zero;
    let mut m2 = zero;
    let mut m3 = zero;
    for b in blocks {
        // SAFETY: each chunk has exactly 16 contiguous f32s.
        unsafe {
            let p = b.as_ptr();
            m0 = f32x4_pmax(m0, f32x4_abs(v128_load(p.cast())));
            m1 = f32x4_pmax(m1, f32x4_abs(v128_load(p.add(4).cast())));
            m2 = f32x4_pmax(m2, f32x4_abs(v128_load(p.add(8).cast())));
            m3 = f32x4_pmax(m3, f32x4_abs(v128_load(p.add(12).cast())));
        }
    }
    let m = f32x4_pmax(f32x4_pmax(m0, m1), f32x4_pmax(m2, m3));
    let s = f32x4_pmax(m, i32x4_shuffle::<2, 3, 0, 1>(m, m));
    let s = f32x4_pmax(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
    let mut most = f32x4_extract_lane::<0>(s);
    for &v in rest {
        let a = v.abs();
        if a > most {
            most = a;
        }
    }
    most
}

/// # Safety
/// `outs` are a callback's output buffers.
pub(crate) unsafe fn write_out(outs: &[AudioBuffer], left: &[f32], right: &[f32]) {
    // Nearly every device: two channels, one after the other, as many as there are.
    if let [b] = outs {
        if b.mNumberChannels == 2 && !b.mData.is_null() && b.mDataByteSize as usize == 8 * left.len() && left.len() == right.len() {
            use simd::*;
            let dst = b.mData as *mut f32;
            let lp = left.as_ptr();
            let rp = right.as_ptr();
            let n = left.len();
            let mut i = 0;
            while i + 4 <= n {
                let lv = v128_load(lp.add(i).cast());
                let rv = v128_load(rp.add(i).cast());
                v128_store(dst.add(2 * i).cast(), i32x4_shuffle::<0, 4, 1, 5>(lv, rv));
                v128_store(dst.add(2 * i + 4).cast(), i32x4_shuffle::<2, 6, 3, 7>(lv, rv));
                i += 4;
            }
            while i < n {
                *dst.add(2 * i) = *lp.add(i);
                *dst.add(2 * i + 1) = *rp.add(i);
                i += 1;
            }
            return;
        }
    }
    // The first two channels of the device, whether they share a buffer or not; the rest is silent.
    let mut channel = 0;
    for b in outs {
        let wide = b.mNumberChannels as usize;
        if b.mData.is_null() || wide == 0 {
            continue;
        }
        let data = std::slice::from_raw_parts_mut(b.mData as *mut f32, b.mDataByteSize as usize / 4);
        for (f, frame) in data.chunks_exact_mut(wide).enumerate() {
            for (c, x) in frame.iter_mut().enumerate() {
                *x = match channel + c {
                    0 => left.get(f).copied().unwrap_or(0.0),
                    1 => right.get(f).copied().unwrap_or(0.0),
                    _ => 0.0,
                };
            }
        }
        channel += wide;
    }
}

/// Hands what was tapped to the output's callback.
unsafe extern "C-unwind" fn tapped(
    _: AudioObjectID,
    _: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    from: NonNull<AudioTimeStamp>,
    _: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    feed: *mut c_void,
) -> i32 {
    let Feed { queue: feed, stats } = &mut *(feed as *mut Feed);
    stats.age.store(mach_absolute_time().wrapping_sub(from.as_ref().mHostTime), Relaxed);
    if let Some(b) = buffers(input).last().filter(|b| !b.mData.is_null()) {
        let data = std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4);
        // Whole buffers only, so that the channels stay in order.
        if let Ok(mut chunk) = feed.write_chunk(data.len()) {
            let (a, b) = chunk.as_mut_slices();
            a.copy_from_slice(&data[..a.len()]);
            b.copy_from_slice(&data[a.len()..]);
            chunk.commit_all();
        } else {
            stats.overruns.store(stats.overruns.load(Relaxed) + 1, Relaxed);
        }
    }
    0
}

#[inline(always)]
fn cosine_ramp(i: usize, len: usize) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / len as f32).cos()
}

/// Raised-cosine fade-in from 0 to 1 over the first `max_frames` frames of interleaved `buf`.
fn fade_in_interleaved(buf: &mut [f32], channels: usize, max_frames: usize) {
    if channels == 0 {
        return;
    }
    let frames = (buf.len() / channels).min(max_frames);
    for f in 0..frames {
        let g = cosine_ramp(f, frames);
        for s in &mut buf[f * channels..(f + 1) * channels] {
            *s *= g;
        }
    }
}

/// Raised-cosine fade-out from 1 to 0 over the last `max_frames` frames of interleaved `buf`.
fn fade_out_interleaved(buf: &mut [f32], channels: usize, max_frames: usize) {
    if channels == 0 {
        return;
    }
    let total = buf.len() / channels;
    let frames = total.min(max_frames);
    let start = total - frames;
    for f in 0..frames {
        let g = 1.0 - cosine_ramp(f, frames);
        for s in &mut buf[(start + f) * channels..(start + f + 1) * channels] {
            *s *= g;
        }
    }
}

/// Crossfades pre-discard `tail` (1 -> 0) into the start of `held` (0 -> 1).
fn crossfade_trim_interleaved(tail: &[f32], held: &mut [f32], channels: usize) {
    if channels == 0 {
        return;
    }
    let frames = (tail.len().min(held.len())) / channels;
    for f in 0..frames {
        let k = cosine_ramp(f, frames);
        let inv = 1.0 - k;
        let base = f * channels;
        for c in 0..channels {
            held[base + c] = tail[base + c] * inv + held[base + c] * k;
        }
    }
}

/// Linearly ramps stereo outputs from `last_out` down to 0 over `min(frames, ODD_FADE_FRAMES)` frames.
fn fade_out_last(last_out: [f32; 2], left: &mut [f32], right: &mut [f32]) {
    let n = left.len().min(right.len());
    let fade = n.min(ODD_FADE_FRAMES);
    if (last_out[0] != 0.0 || last_out[1] != 0.0) && fade > 0 {
        for f in 0..fade {
            let g = 1.0 - cosine_ramp(f, fade);
            left[f] = last_out[0] * g;
            right[f] = last_out[1] * g;
        }
        left[fade..n].fill(0.0);
        right[fade..n].fill(0.0);
    } else {
        left[..n].fill(0.0);
        right[..n].fill(0.0);
    }
}

/// Returns how many interleaved floats to trim when excess queued latency exceeds `TRIM_DEADBAND`.
fn trim_spare(least: usize, ready: usize, want: usize, reserve_frames: usize, channels: usize) -> usize {
    if channels == 0 {
        return 0;
    }
    let spare = least.saturating_sub(reserve_frames * channels).min(ready.saturating_sub(want));
    let spare = (spare / channels) * channels;
    if spare >= TRIM_DEADBAND * channels { spare } else { 0 }
}

/// Frames needed in the split queue before transitioning from stopped to flowing.
#[inline(always)]
fn startup_need(_has_flowed: bool, want: usize, reserve_frames: usize, channels: usize) -> usize {
    want + reserve_frames * channels
}

unsafe extern "C-unwind" fn callback(
    _: AudioObjectID,
    _: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    from: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    at: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let began = mach_absolute_time();
    let Client { process, stats, left, right, next, queue, held, channels, flowing, has_flowed, reserve, last_out, least, reads, settled, last_frames, fade_in, trim_tail, trim_len } = &mut *(client as *mut Client);
    let outs = buffers(output);
    let Some(first) = outs.first().filter(|b| b.mNumberChannels > 0) else { return 0 };
    let frames = first.mDataByteSize as usize / 4 / first.mNumberChannels as usize;
    let tap = buffers(input).last().filter(|b| !b.mData.is_null() && b.mNumberChannels > 0);
    let data = if frames > MAX_FRAMES {
        None
    } else if let Some(queue) = queue {
        let want = frames * *channels;
        if frames != *last_frames {
            *last_frames = frames;
            (*least, *reads, *settled) = (usize::MAX, 0, false);
        }
        let mut ready = queue.slots();
        let wait_frames = (ready / *channels) as u64;
        stats.waiting.store(stats.waiting.load(Relaxed) + wait_frames, Relaxed);
        if wait_frames > stats.waiting_most.load(Relaxed) {
            stats.waiting_most.store(wait_frames, Relaxed);
        }
        let need = startup_need(*has_flowed, want, reserve.frames, *channels);
        if !*flowing && ready >= need {
            (*flowing, *has_flowed, *least, *reads, *settled) = (true, true, usize::MAX, 0, false);
        }
        // Shed startup overshoot after 0.25 s, then check excess delay every 1.0 s.
        if *flowing && ready >= want {
            *least = (*least).min(ready.saturating_sub(want));
            *reads += 1;
            let window = if *settled { STEADY_TRIM_FRAMES } else { FIRST_TRIM_FRAMES };
            if *reads as usize * frames >= window {
                let spare = trim_spare(*least, ready, want, reserve.frames, *channels);
                if spare > 0 {
                    let fade = (TRIM_FADE * *channels).min(spare).min(want).min(trim_tail.len());
                    if fade > 0 {
                        if let Ok(chunk) = queue.read_chunk(fade) {
                            let (a, b) = chunk.as_slices();
                            trim_tail[..a.len()].copy_from_slice(a);
                            trim_tail[a.len()..fade].copy_from_slice(b);
                            chunk.commit_all();
                            *trim_len = fade;
                            ready = ready.saturating_sub(fade);
                        }
                    }
                    let drop_n = spare.saturating_sub(*trim_len);
                    if drop_n > 0 {
                        if let Ok(chunk) = queue.read_chunk(drop_n) {
                            chunk.commit_all();
                            ready = ready.saturating_sub(drop_n);
                        }
                    }
                    stats.trims.store(stats.trims.load(Relaxed) + 1, Relaxed);
                }
                if *settled {
                    if let Some(new_reserve) = reserve.on_clean_second() {
                        stats.reserve.store(new_reserve as u64, Relaxed);
                    }
                }
                (*least, *reads, *settled) = (usize::MAX, 0, true);
            }
        }
        let held = &mut held[..want];
        if *flowing {
            if ready >= want {
                if let Ok(chunk) = queue.read_chunk(want) {
                    let (a, b) = chunk.as_slices();
                    held[..a.len()].copy_from_slice(a);
                    held[a.len()..].copy_from_slice(b);
                    chunk.commit_all();
                    if *trim_len > 0 {
                        crossfade_trim_interleaved(&trim_tail[..*trim_len], held, *channels);
                        *trim_len = 0;
                    }
                    if *fade_in {
                        fade_in_interleaved(held, *channels, FADE_FRAMES);
                        *fade_in = false;
                    }
                } else {
                    held.fill(0.0);
                    *flowing = false;
                    *fade_in = true;
                    *trim_len = 0;
                    let r = reserve.on_underrun();
                    stats.reserve.store(r as u64, Relaxed);
                    stats.underruns.store(stats.underruns.load(Relaxed) + 1, Relaxed);
                    stats.gaps.store(stats.gaps.load(Relaxed) + 1, Relaxed);
                }
            } else {
                // Underrun / refill during live resize or CPU spike: fade out available samples,
                // keep baseline reserve, and adapt reserve up for subsequent blocks.
                let avail = (ready.saturating_sub(RESERVE * *channels) / *channels) * *channels;
                let avail = avail.min(want);
                if avail > 0 {
                    if let Ok(chunk) = queue.read_chunk(avail) {
                        let (a, b) = chunk.as_slices();
                        held[..a.len()].copy_from_slice(a);
                        held[a.len()..avail].copy_from_slice(b);
                        chunk.commit_all();
                        fade_out_interleaved(&mut held[..avail], *channels, FADE_FRAMES);
                    } else {
                        held[..avail].fill(0.0);
                    }
                }
                held[avail..want].fill(0.0);
                *flowing = false;
                *fade_in = true;
                *trim_len = 0;
                let r = reserve.on_underrun();
                stats.reserve.store(r as u64, Relaxed);
                stats.underruns.store(stats.underruns.load(Relaxed) + 1, Relaxed);
                stats.gaps.store(stats.gaps.load(Relaxed) + 1, Relaxed);
            }
        } else {
            held.fill(0.0);
            *fade_in = true;
            *trim_len = 0;
        }
        Some((&*held, *channels))
    } else {
        tap.filter(|b| b.mDataByteSize as usize / 4 / b.mNumberChannels as usize == frames)
            .map(|b| (std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4), b.mNumberChannels as usize))
    };
    if let Some((data, channels)) = data {
        if let Some((peak, ol, or)) = process.process_fast(data, channels, frames) {
            if peak == 0.0 {
                stats.silent.store(stats.silent.load(Relaxed) + 1, Relaxed);
            }
            if peak > f32::from_bits(stats.peak.load(Relaxed)) {
                stats.peak.store(peak.to_bits(), Relaxed);
            }
            if frames > 0 {
                *last_out = [ol[frames - 1], or[frames - 1]];
            }
            write_out(outs, ol, or);
        } else {
            let peak = highest(data);
            if peak == 0.0 {
                stats.silent.store(stats.silent.load(Relaxed) + 1, Relaxed);
            }
            if peak > f32::from_bits(stats.peak.load(Relaxed)) {
                stats.peak.store(peak.to_bits(), Relaxed);
            }
            process.process(data, channels, &mut left[..frames], &mut right[..frames]);
            if frames > 0 {
                *last_out = [left[frames - 1], right[frames - 1]];
            }
            write_out(outs, &left[..frames], &right[..frames]);
        }
    } else {
        stats.odd.store(true, Relaxed);
        let n = frames.min(MAX_FRAMES);
        fade_out_last(*last_out, &mut left[..n], &mut right[..n]);
        *last_out = [0.0; 2];
        write_out(outs, &left[..n], &right[..n]);
    }
    let time = at.as_ref().mSampleTime;
    if queue.is_none() {
        stats.age.store(began.wrapping_sub(from.as_ref().mHostTime), Relaxed);
    }
    stats.span.store((time - from.as_ref().mSampleTime).to_bits(), Relaxed);
    if time > *next + 0.5 {
        stats.late.store(stats.late.load(Relaxed) + 1, Relaxed);
        stats.gaps.store(stats.gaps.load(Relaxed) + 1, Relaxed);
    }
    *next = time + frames as f64;
    let took = mach_absolute_time() - began;
    stats.calls.store(stats.calls.load(Relaxed) + 1, Relaxed);
    stats.frames.store(stats.frames.load(Relaxed) + frames as u64, Relaxed);
    stats.ticks.store(stats.ticks.load(Relaxed) + took, Relaxed);
    if took > stats.slowest.load(Relaxed) {
        stats.slowest.store(took, Relaxed);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_sample_is_found_anywhere() {
        for n in [0usize, 1, 15, 16, 17, 1024, 1027] {
            for at in [0, n / 2, n.saturating_sub(1)] {
                let mut x: Vec<f32> = (0..n).map(|i| ((i * 37) % 100) as f32 / -200.0).collect();
                if n > 0 {
                    x[at] = -0.75;
                }
                assert_eq!(highest(&x), x.iter().fold(0f32, |m, x| m.max(x.abs())), "{n}, {at}");
            }
        }
    }

    /// Two channels in one buffer, as most devices have them, in two buffers, and more than two.
    #[test]
    fn both_sides_go_to_the_first_two_channels() {
        let (l, r): (Vec<f32>, Vec<f32>) = ((0..8).map(|i| i as f32).collect(), (0..8).map(|i| -(i as f32)).collect());
        for (channels, buffers) in [(2u32, 1usize), (1, 2), (4, 1), (1, 1)] {
            let mut data = vec![vec![9f32; 8 * channels as usize]; buffers];
            let outs: Vec<AudioBuffer> = data.iter_mut().map(|d| AudioBuffer { mNumberChannels: channels, mDataByteSize: 4 * d.len() as u32, mData: d.as_mut_ptr().cast() }).collect();
            // SAFETY: the buffers are as large as they say.
            unsafe { write_out(&outs, &l, &r) };
            let of = |c: usize, f: usize| data[c / channels as usize][f * channels as usize + c % channels as usize];
            for f in 0..8 {
                assert_eq!(of(0, f), l[f]);
                if channels as usize * buffers > 1 {
                    assert_eq!(of(1, f), r[f]);
                }
                (2..channels as usize * buffers).for_each(|c| assert_eq!(of(c, f), 0.0));
            }
        }
    }

    #[test]
    fn ring_buffer_fades_and_trim_crossfade_avoid_step_jumps() {
        let mut buf = vec![0.5f32; 512 * 2];
        fade_out_interleaved(&mut buf, 2, FADE_FRAMES);
        assert!(buf[0] == 0.5 && buf[buf.len() - 1].abs() < 0.001);
        for f in 1..512 {
            assert!((buf[2 * f] - buf[2 * (f - 1)]).abs() < 0.01);
        }

        let mut buf_in = vec![0.5f32; 512 * 2];
        fade_in_interleaved(&mut buf_in, 2, FADE_FRAMES);
        assert!(buf_in[0].abs() < 0.001 && buf_in[buf_in.len() - 1] == 0.5);
        for f in 1..512 {
            assert!((buf_in[2 * f] - buf_in[2 * (f - 1)]).abs() < 0.01);
        }

        // Crossfading a 1.0 tail into a -1.0 continuation stays smooth with no discontinuity.
        let tail = vec![1.0f32; TRIM_FADE * 2];
        let mut held = vec![-1.0f32; 512 * 2];
        crossfade_trim_interleaved(&tail, &mut held, 2);
        assert!((held[0] - 1.0).abs() < 0.01);
        assert!((held[TRIM_FADE * 2 - 2] + 1.0).abs() < 0.01);
        for f in 1..TRIM_FADE {
            assert!((held[2 * f] - held[2 * (f - 1)]).abs() < 0.03);
        }
    }

    #[test]
    fn adaptive_reserve_bumps_on_underrun_and_decays_when_clean() {
        let mut r = AdaptiveReserve::new();
        assert_eq!(r.frames, RESERVE);
        // Clean seconds at baseline do nothing.
        for _ in 0..30 {
            assert_eq!(r.on_clean_second(), None);
        }
        assert_eq!(r.on_underrun(), 64);
        assert_eq!(r.on_underrun(), 128);
        assert_eq!(r.on_underrun(), 256);
        assert_eq!(r.on_underrun(), 512);
        assert_eq!(r.on_underrun(), MAX_RESERVE);
        assert_eq!(r.on_underrun(), MAX_RESERVE);
        for _ in 0..RESERVE_DECAY_SECS - 1 {
            assert_eq!(r.on_clean_second(), None);
        }
        assert_eq!(r.on_clean_second(), Some(MAX_RESERVE - RESERVE_STEP));
        // An underrun resets the clean-second counter.
        for _ in 0..5 {
            assert_eq!(r.on_clean_second(), None);
        }
        assert_eq!(r.on_underrun(), MAX_RESERVE);
        assert_eq!(r.clean_secs, 0);
    }

    #[test]
    fn trim_deadband_skips_micro_drift() {
        // Excess of 16 frames is below TRIM_DEADBAND (48 frames): skipped.
        let want = 512 * 2;
        assert_eq!(trim_spare((RESERVE + 16) * 2, want + 512 * 2, want, RESERVE, 2), 0);
        // Excess of 47 frames: still skipped.
        assert_eq!(trim_spare((RESERVE + 47) * 2, want + 512 * 2, want, RESERVE, 2), 0);
        // Excess of 48 frames: trimmed cleanly.
        assert_eq!(trim_spare((RESERVE + 48) * 2, want + 512 * 2, want, RESERVE, 2), 48 * 2);
        // Respects expanded adaptive reserve.
        assert_eq!(trim_spare((256 + 32) * 2, want + 1024 * 2, want, 256, 2), 0);
        assert_eq!(trim_spare((256 + 48) * 2, want + 1024 * 2, want, 256, 2), 48 * 2);
    }

    #[test]
    fn initial_fill_cushion_survives_early_output_callbacks() {
        let want = 512 * 2;
        // Single-block startup cushion + reserve (halved vs old 2 * want).
        assert_eq!(startup_need(false, want, RESERVE, 2), want + RESERVE * 2);
        assert_eq!(startup_need(true, want, RESERVE, 2), want + RESERVE * 2);
        assert_eq!(startup_need(true, want, 256, 2), want + 256 * 2);
    }

    #[test]
    fn odd_frame_count_fades_out_smoothly() {
        let mut l = vec![9.0f32; 128];
        let mut r = vec![9.0f32; 128];
        fade_out_last([0.8, -0.6], &mut l, &mut r);
        assert!((l[0] - 0.8).abs() < 0.01 && (r[0] + 0.6).abs() < 0.01);
        assert_eq!(l[127], 0.0);
        assert_eq!(r[127], 0.0);
        for i in 1..ODD_FADE_FRAMES {
            assert!((l[i] - l[i - 1]).abs() < 0.04, "left step at {i}");
            assert!((r[i] - r[i - 1]).abs() < 0.04, "right step at {i}");
        }
    }
}
