//! Sound of our own on an output device, without any tap.

use std::{ffi::c_void, ptr::NonNull, sync::{atomic::Ordering::Relaxed, Arc}};

use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};

use crate::{hal::{self, check, Result, GLOBAL}, route::{buffers, write_out, Stats, MAX_FRAMES}};

/// Called on the real-time thread: must not allocate, lock or wait. Both sides are to be filled.
pub trait Play: Send {
    fn play(&mut self, left: &mut [f32], right: &mut [f32]);
}

struct Client {
    play: Box<dyn Play>,
    stats: Arc<Stats>,
    left: Vec<f32>,
    right: Vec<f32>,
}

/// Runs from `start` until it is dropped.
pub struct Output {
    device: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    client: *mut Client,
    pub stats: Arc<Stats>,
    pub rate: f64,
    pub buffer: u32,
}

// SAFETY: the raw pointer is only used by the audio thread, and freed after that has stopped.
unsafe impl Send for Output {}

impl Output {
    /// `buffer`: frames of a call; the device may give another size.
    pub fn start(device: &hal::Device, buffer: u32, make: impl FnOnce(f64, usize) -> Option<Box<dyn Play>>) -> Result<Output> {
        let id = device.id;
        let buffer = hal::clamp_buffer(id, buffer);
        // SAFETY: the properties are of these types; the client lives until the callback is gone.
        unsafe {
            hal::set(id, kAudioDevicePropertyBufferFrameSize, GLOBAL, &buffer, "output buffer size")?;
            let buffer: u32 = hal::get(id, kAudioDevicePropertyBufferFrameSize, GLOBAL, "output buffer size")?;
            let rate: f64 = hal::get(id, kAudioDevicePropertyNominalSampleRate, GLOBAL, "output sample rate")?;
            let play = make(rate, buffer as usize).ok_or(hal::Error { what: "make the engine", status: -1 })?;
            let stats = Arc::<Stats>::default();
            let client = Box::into_raw(Box::new(Client { play, stats: stats.clone(), left: vec![0.0; MAX_FRAMES], right: vec![0.0; MAX_FRAMES] }));
            let mut out = Output { device: id, proc_id: None, client, stats, rate, buffer };
            check(AudioDeviceCreateIOProcID(id, Some(callback), client.cast(), NonNull::from(&mut out.proc_id)), "create the callback")?;
            check(AudioDeviceStart(id, out.proc_id), "start the output")?;
            Ok(out)
        }
    }

    /// Changes the output device's buffer frame size in place without stopping the IOProc.
    pub fn resize(&mut self, buffer: u32) -> Result<u32> {
        let target = hal::clamp_buffer(self.device, buffer);
        if target == self.buffer {
            return Ok(self.buffer);
        }
        // SAFETY: `kAudioDevicePropertyBufferFrameSize` is a u32 global property.
        let actual: u32 = unsafe {
            hal::set(self.device, kAudioDevicePropertyBufferFrameSize, GLOBAL, &target, "output buffer size")?;
            hal::get(self.device, kAudioDevicePropertyBufferFrameSize, GLOBAL, "output buffer size")?
        };
        self.buffer = actual;
        Ok(actual)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: after the callback is destroyed nobody uses the client.
        unsafe {
            if self.proc_id.is_some() {
                AudioDeviceStop(self.device, self.proc_id);
                AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            }
            drop(Box::from_raw(self.client));
        }
    }
}

unsafe extern "C-unwind" fn callback(
    _: AudioObjectID,
    _: NonNull<AudioTimeStamp>,
    _: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let Client { play, stats, left, right } = &mut *(client as *mut Client);
    let outs = buffers(output);
    let Some(first) = outs.first().filter(|b| b.mNumberChannels > 0) else { return 0 };
    let frames = (first.mDataByteSize as usize / 4 / first.mNumberChannels as usize).min(MAX_FRAMES);
    play.play(&mut left[..frames], &mut right[..frames]);
    write_out(outs, &left[..frames], &right[..frames]);
    stats.calls.fetch_add(1, Relaxed);
    stats.frames.fetch_add(frames as u64, Relaxed);
    0
}
