//! Typed access to the properties of Core Audio objects.

use std::{ffi::c_void, fmt, mem::MaybeUninit, ptr::{null, NonNull}};

use objc2_core_audio::*;
use objc2_core_foundation::{CFRetained, CFString};

pub const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

/// A failed Core Audio call: what was tried and the status it gave.
#[derive(Debug, Clone)]
pub struct Error {
    pub what: &'static str,
    pub status: i32,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let code = self.status.to_be_bytes();
        if code.iter().all(|c| (32..127).contains(c)) {
            write!(f, "{}: '{}'", self.what, String::from_utf8_lossy(&code))
        } else {
            write!(f, "{}: {}", self.what, self.status)
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub fn check(status: i32, what: &'static str) -> Result<()> {
    if status == 0 { Ok(()) } else { Err(Error { what, status }) }
}

pub fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain }
}

pub const GLOBAL: u32 = kAudioObjectPropertyScopeGlobal;
pub const INPUT: u32 = kAudioObjectPropertyScopeInput;
pub const OUTPUT: u32 = kAudioObjectPropertyScopeOutput;

/// A property of plain data.
///
/// # Safety
/// `T` must be the type Core Audio documents for the property.
pub unsafe fn get<T: Copy>(id: AudioObjectID, selector: u32, scope: u32, what: &'static str) -> Result<T> {
    get_for(id, selector, scope, &(), what)
}

/// The same with a qualifier.
///
/// # Safety
/// As `get`, also for the qualifier `Q`.
pub unsafe fn get_for<T: Copy, Q>(id: AudioObjectID, selector: u32, scope: u32, qualifier: &Q, what: &'static str) -> Result<T> {
    let at = address(selector, scope);
    let mut size = size_of::<T>() as u32;
    let mut value = MaybeUninit::<T>::zeroed();
    let q = size_of::<Q>() as u32;
    let q_ptr = if q == 0 { null() } else { qualifier as *const Q as *const c_void };
    let status = AudioObjectGetPropertyData(id, NonNull::from(&at), q, q_ptr, NonNull::from(&mut size), NonNull::from(&mut value).cast());
    check(status, what)?;
    if size as usize != size_of::<T>() {
        return Err(Error { what, status: -1 });
    }
    Ok(value.assume_init())
}

/// # Safety
/// As `get`.
pub unsafe fn set<T: Copy>(id: AudioObjectID, selector: u32, scope: u32, value: &T, what: &'static str) -> Result<()> {
    let at = address(selector, scope);
    check(AudioObjectSetPropertyData(id, NonNull::from(&at), 0, null(), size_of::<T>() as u32, NonNull::from(value).cast()), what)
}

/// A property of variable length, as 8-byte aligned words, with its length in bytes.
pub fn get_bytes(id: AudioObjectID, selector: u32, scope: u32, what: &'static str) -> Result<(Vec<u64>, usize)> {
    let at = address(selector, scope);
    let mut size = 0u32;
    unsafe {
        check(AudioObjectGetPropertyDataSize(id, NonNull::from(&at), 0, null(), NonNull::from(&mut size)), what)?;
        let mut data = vec![0u64; (size as usize).div_ceil(8).max(1)];
        check(AudioObjectGetPropertyData(id, NonNull::from(&at), 0, null(), NonNull::from(&mut size), NonNull::new_unchecked(data.as_mut_ptr()).cast()), what)?;
        Ok((data, size as usize))
    }
}

pub fn ids(id: AudioObjectID, selector: u32, scope: u32, what: &'static str) -> Result<Vec<AudioObjectID>> {
    let (data, size) = get_bytes(id, selector, scope, what)?;
    Ok(unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u32, size / 4) }.to_vec())
}

pub fn text(id: AudioObjectID, selector: u32, what: &'static str) -> Result<String> {
    let s: *mut CFString = unsafe { get(id, selector, GLOBAL, what)? };
    // SAFETY: the caller owns the string of a string property.
    let s = NonNull::new(s).map(|s| unsafe { CFRetained::from_raw(s) });
    Ok(s.map(|s| s.to_string()).unwrap_or_default())
}

/// Channels of each stream of a device, in the order of its buffers.
pub fn streams(device: AudioObjectID, scope: u32) -> Result<Vec<u32>> {
    let (data, size) = get_bytes(device, kAudioDevicePropertyStreamConfiguration, scope, "stream configuration")?;
    // An AudioBufferList: a count, padding, then buffers of 16 bytes that begin with their channels.
    let words = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u32, size / 4) };
    let count = words.first().copied().unwrap_or(0) as usize;
    Ok((0..count).filter_map(|i| words.get(2 + 4 * i).copied()).collect())
}

pub struct Device {
    pub id: AudioObjectID,
    pub name: String,
    pub uid: String,
    pub outputs: u32,
    pub inputs: u32,
    pub rate: f64,
}

pub fn device(id: AudioObjectID) -> Result<Device> {
    Ok(Device {
        id,
        name: text(id, kAudioObjectPropertyName, "device name")?,
        uid: text(id, kAudioDevicePropertyDeviceUID, "device UID")?,
        outputs: streams(id, OUTPUT)?.iter().sum(),
        inputs: streams(id, INPUT)?.iter().sum(),
        rate: unsafe { get(id, kAudioDevicePropertyNominalSampleRate, GLOBAL, "sample rate")? },
    })
}

pub fn devices() -> Result<Vec<Device>> {
    ids(SYSTEM, kAudioHardwarePropertyDevices, GLOBAL, "device list")?.into_iter().map(device).collect()
}

pub fn default_output() -> Result<Device> {
    device(unsafe { get(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice, GLOBAL, "default output")? })
}

pub fn device_by_uid(uid: &str) -> Result<Device> {
    devices()?.into_iter().find(|d| d.uid == uid).ok_or(Error { what: "find the device", status: -1 })
}

/// The audio object of a process, or `None` if it has not used audio.
pub fn process(pid: i32) -> Result<Option<AudioObjectID>> {
    let id: AudioObjectID = unsafe { get_for(SYSTEM, kAudioHardwarePropertyTranslatePIDToProcessObject, GLOBAL, &pid, "process object")? };
    Ok((id != kAudioObjectUnknown).then_some(id))
}

/// A process other than these has a sound output open.
pub fn others_play(own: &[i32]) -> bool {
    ids(SYSTEM, kAudioHardwarePropertyProcessObjectList, GLOBAL, "process list").unwrap_or_default().into_iter().any(|id| unsafe {
        get::<u32>(id, kAudioProcessPropertyIsRunningOutput, GLOBAL, "process state").unwrap_or(0) != 0
            && !own.contains(&get::<i32>(id, kAudioProcessPropertyPID, GLOBAL, "process id").unwrap_or(-1))
    })
}

/// Devices that sound can be played to, without our own.
pub fn outputs() -> Result<Vec<Device>> {
    Ok(devices()?.into_iter().filter(|d| d.outputs > 0 && !d.uid.starts_with("eu.kamikami.mybrir.")).collect())
}

/// A process that has used sound.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Process {
    pub object: AudioObjectID,
    pub pid: i32,
    /// It has an output open now.
    pub plays: bool,
}

/// All of them but these.
pub fn processes(own: &[i32]) -> Vec<Process> {
    ids(SYSTEM, kAudioHardwarePropertyProcessObjectList, GLOBAL, "process list").unwrap_or_default().into_iter().filter_map(|object| {
        // One may end in between.
        let pid = unsafe { get::<i32>(object, kAudioProcessPropertyPID, GLOBAL, "process id") }.ok()?;
        let plays = unsafe { get::<u32>(object, kAudioProcessPropertyIsRunningOutput, GLOBAL, "process state") }.unwrap_or(0) != 0;
        (!own.contains(&pid)).then_some(Process { object, pid, plays })
    }).collect()
}

/// Processes that play now: object, process id, bundle id.
pub fn playing() -> Result<Vec<(AudioObjectID, i32, String)>> {
    let mut found = Vec::new();
    for id in ids(SYSTEM, kAudioHardwarePropertyProcessObjectList, GLOBAL, "process list")? {
        // A process may end in between.
        let running: Result<u32> = unsafe { get(id, kAudioProcessPropertyIsRunningOutput, GLOBAL, "process state") };
        if running.unwrap_or(0) != 0 {
            let pid = unsafe { get(id, kAudioProcessPropertyPID, GLOBAL, "process id") }.unwrap_or(-1);
            found.push((id, pid, text(id, kAudioProcessPropertyBundleID, "bundle id").unwrap_or_default()));
        }
    }
    Ok(found)
}

/// Makes Core Audio stop and restart a device, by another sample rate and back. When a process
/// that taps others is killed, Core Audio keeps its callback on the device and the others stay
/// muted; this ends both. Says whether the device could do it.
pub fn restart(device: AudioObjectID) -> Result<bool> {
    let what = "restart the device";
    let rate: f64 = unsafe { get(device, kAudioDevicePropertyNominalSampleRate, GLOBAL, what)? };
    let (data, size) = get_bytes(device, kAudioDevicePropertyAvailableNominalSampleRates, GLOBAL, what)?;
    // Ranges: lowest, highest.
    let ranges: Vec<f64> = data[..size / 8].iter().map(|&x| f64::from_bits(x)).collect();
    let Some(&other) = ranges.iter().filter(|&&x| x != rate).min_by(|a, b| (*a - rate).abs().total_cmp(&(*b - rate).abs())) else {
        return Ok(false);
    };
    for to in [other, rate] {
        unsafe { set(device, kAudioDevicePropertyNominalSampleRate, GLOBAL, &to, what)? };
        // The change is made by another process, some time later.
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if unsafe { get::<f64>(device, kAudioDevicePropertyNominalSampleRate, GLOBAL, what)? } == to {
                break;
            }
        }
    }
    Ok(true)
}

/// Clamps a requested buffer frame size to the device's supported range when reported.
pub fn clamp_buffer(id: AudioObjectID, want: u32) -> u32 {
    // SAFETY: `kAudioDevicePropertyBufferFrameSizeRange` is documented as `AudioValueRange`.
    let range = unsafe { get::<objc2_core_audio_types::AudioValueRange>(id, kAudioDevicePropertyBufferFrameSizeRange, GLOBAL, "buffer size range") };
    match range {
        Ok(r) if r.mMinimum.is_finite() && r.mMaximum.is_finite() && r.mMaximum >= r.mMinimum && r.mMinimum >= 1.0 => {
            (want as f64).clamp(r.mMinimum, r.mMaximum).round() as u32
        }
        _ => want,
    }
}

/// Frames from handing sound to a device until it is heard, as the device tells; 0 for what it does not.
pub fn output_latency(id: AudioObjectID) -> u32 {
    // SAFETY: all three are documented as 32-bit counts of frames.
    let of = |id, scope, selector| unsafe { get::<u32>(id, selector, scope, "latency") }.unwrap_or(0);
    let stream = ids(id, kAudioDevicePropertyStreams, OUTPUT, "streams").ok().and_then(|s| s.first().copied());
    of(id, OUTPUT, kAudioDevicePropertyLatency) + of(id, OUTPUT, kAudioDevicePropertySafetyOffset) + stream.map_or(0, |s| of(s, GLOBAL, kAudioStreamPropertyLatency))
}

/// Host ticks, as in time stamps, in milliseconds.
pub fn ticks_to_ms(t: u64) -> f64 {
    static BASE: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
    let &(numer, denom) = BASE.get_or_init(|| {
        extern "C" {
            fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
        }
        let mut base = [0u32; 2];
        // SAFETY: the structure is two 32-bit numbers.
        unsafe { mach_timebase_info(&mut base) };
        (base[0].max(1), base[1].max(1))
    });
    t as f64 * numer as f64 / denom as f64 / 1e6
}
