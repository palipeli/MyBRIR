//! Core Audio's notices: another output, another rate, another process that plays.

#![allow(non_upper_case_globals)] // Core Audio's names in patterns

use std::{collections::HashMap, ffi::c_void, ptr::NonNull};

use objc2_core_audio::*;

use crate::hal::{self, address, GLOBAL, OUTPUT, SYSTEM};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Notice {
    /// The default output, or the rate or life of it.
    Devices,
    /// The processes, or what one of them plays.
    Playing,
    /// `coreaudiod` was started anew: all objects are gone.
    Restarted,
    /// The volume of a device given to `also`.
    Volume,
}

fn scope(selector: u32) -> u32 {
    if matches!(selector, kAudioDevicePropertyVolumeScalar | kAudioDevicePropertyMute) { OUTPUT } else { GLOBAL }
}

type Tell = Box<dyn Fn(Notice) + Send + Sync>;

struct Client {
    tell: Tell,
}

unsafe extern "C-unwind" fn heard(id: AudioObjectID, count: u32, at: NonNull<AudioObjectPropertyAddress>, client: *mut c_void) -> i32 {
    let client = &*(client as *const Client);
    for at in std::slice::from_raw_parts(at.as_ptr(), count as usize) {
        (client.tell)(match at.mSelector {
            kAudioHardwarePropertyServiceRestarted => Notice::Restarted,
            kAudioHardwarePropertyProcessObjectList | kAudioProcessPropertyIsRunningOutput | kAudioDevicePropertyDeviceIsRunningSomewhere => Notice::Playing,
            kAudioDevicePropertyVolumeScalar | kAudioDevicePropertyMute => Notice::Volume,
            _ => Notice::Devices,
        });
    }
    let _ = id;
    0
}

/// Notices from `new` until it is dropped.
pub struct Watch {
    client: *mut Client,
    on: HashMap<(AudioObjectID, u32), ()>,
    /// Devices besides the default output: their rate and life, and of the second the volume.
    also: [Option<AudioObjectID>; 2],
}

// SAFETY: the client is only read, by any thread.
unsafe impl Send for Watch {}

impl Watch {
    /// `tell` is called on Core Audio's threads.
    pub fn new(tell: impl Fn(Notice) + Send + Sync + 'static) -> Watch {
        let mut w = Watch { client: Box::into_raw(Box::new(Client { tell: Box::new(tell) })), on: HashMap::new(), also: [None; 2] };
        w.refresh();
        w
    }

    /// Listens to these as well: rate and life of both, and the volume of the second.
    pub fn also(&mut self, devices: [Option<AudioObjectID>; 2]) {
        if self.also != devices {
            self.also = devices;
            self.refresh();
        }
    }

    fn add(&mut self, id: AudioObjectID, selector: u32) {
        if self.on.contains_key(&(id, selector)) {
            return;
        }
        let at = address(selector, scope(selector));
        if unsafe { AudioObjectAddPropertyListener(id, NonNull::from(&at), Some(heard), self.client.cast()) } == 0 {
            self.on.insert((id, selector), ());
        }
    }

    fn remove(&mut self, id: AudioObjectID, selector: u32) {
        let at = address(selector, scope(selector));
        // The object may be gone already.
        unsafe { AudioObjectRemovePropertyListener(id, NonNull::from(&at), Some(heard), self.client.cast()) };
        self.on.remove(&(id, selector));
    }

    /// Listens to the processes and the output there are now. To be called after each notice.
    pub fn refresh(&mut self) {
        let mut wanted: Vec<(AudioObjectID, u32)> =
            [kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyServiceRestarted].map(|s| (SYSTEM, s)).to_vec();
        if let Ok(id) = unsafe { hal::get::<AudioObjectID>(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice, GLOBAL, "default output") } {
            wanted.extend([kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyDeviceIsRunningSomewhere].map(|s| (id, s)));
        }
        for id in self.also.into_iter().flatten() {
            wanted.extend([kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyDeviceIsAlive].map(|s| (id, s)));
        }
        if let Some(id) = self.also[1] {
            wanted.extend([kAudioDevicePropertyVolumeScalar, kAudioDevicePropertyMute].map(|s| (id, s)));
        }
        for id in hal::ids(SYSTEM, kAudioHardwarePropertyProcessObjectList, GLOBAL, "process list").unwrap_or_default() {
            wanted.push((id, kAudioProcessPropertyIsRunningOutput));
        }
        for (id, s) in self.on.keys().copied().filter(|k| !wanted.contains(k)).collect::<Vec<_>>() {
            self.remove(id, s);
        }
        for (id, s) in wanted {
            self.add(id, s);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for (id, s) in self.on.keys().copied().collect::<Vec<_>>() {
            self.remove(id, s);
        }
        // A notice may still be on its way on another thread: the client stays.
    }
}
