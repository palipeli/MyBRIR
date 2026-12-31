//! While live surround runs, macOS plays to BlackHole 16ch with a 7.1.4 speaker layout, and we to the
//! device that was in use. Both are properties of the Mac, not of ours: what they were is written to a
//! file before anything is changed, and put back when surround ends, by the guard if we are killed
//! (`guard`), or else at the next start.

use std::path::{Path, PathBuf};

pub const BLACKHOLE: &str = "BlackHole16ch_UID";

/// L R C LFE, side, rear, top front and top rear pair as Core Audio labels them; the slots of the 7.1.4
/// layout in the same order. Measured 2026-12-31: with these labels all formats arrive as they are.
pub const LABELS: [u32; 12] = [1, 2, 3, 4, 5, 6, 33, 34, 13, 15, 52, 54];
const CHANNELS: usize = 16;

/// An AudioChannelLayout with a label for every channel.
pub fn seven_one_four() -> Vec<u8> {
    let mut b: Vec<u8> = [0u32, 0, CHANNELS as u32].iter().flat_map(|w| w.to_le_bytes()).collect();
    for i in 0..CHANNELS {
        b.extend(LABELS.get(i).copied().unwrap_or(u32::MAX).to_le_bytes());
        b.extend([0; 16]);
    }
    b
}

/// The channel of the device that each speaker of 7.1.4 is on.
pub fn places(layout: &[u8]) -> Option<[usize; 12]> {
    let word = |at: usize| Some(u32::from_le_bytes(layout.get(at..at + 4)?.try_into().ok()?));
    let count = word(8)? as usize;
    let labels: Vec<u32> = (0..count).map(|i| word(12 + 20 * i)).collect::<Option<_>>()?;
    let mut to = [0; 12];
    for (to, label) in to.iter_mut().zip(LABELS) {
        *to = labels.iter().position(|l| *l == label)?;
    }
    Some(to)
}

#[derive(Clone, PartialEq, Debug)]
pub struct Info {
    pub uid: String,
    pub outputs: u32,
    pub built_in: bool,
}

/// What of the Mac is changed: Core Audio, or a stand-in.
pub trait Devices {
    fn default(&self) -> Result<String, String>;
    fn set_default(&mut self, uid: &str) -> Result<(), String>;
    fn list(&self) -> Vec<Info>;
    fn layout(&self, uid: &str) -> Result<Vec<u8>, String>;
    fn set_layout(&mut self, uid: &str, layout: &[u8]) -> Result<(), String>;
}

#[derive(Clone, PartialEq, Debug)]
struct Saved {
    /// Whose it is.
    pid: u32,
    default: String,
    layout: Vec<u8>,
}

impl Saved {
    fn write(&self, path: &Path) -> Result<(), String> {
        let hex: String = self.layout.iter().map(|b| format!("{b:02x}")).collect();
        let new = path.with_extension("new");
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        std::fs::write(&new, format!("{}\n{}\n{hex}\n", self.pid, self.default)).and_then(|_| std::fs::rename(&new, path)).map_err(|e| format!("What the sound output was cannot be saved: {e}"))
    }

    fn read(path: &Path) -> Option<Saved> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut lines = text.lines();
        let (pid, default, hex) = (lines.next()?.parse().ok()?, lines.next()?.to_string(), lines.next()?);
        let layout = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect::<Option<_>>()?;
        Some(Saved { pid, default, layout })
    }
}

/// Puts back what the file says, and removes it. Nothing to do is no error.
pub fn give_back(devices: &mut impl Devices, path: &Path) -> Result<(), String> {
    let Some(saved) = Saved::read(path) else { return Ok(()) };
    // Somebody who has chosen another output meanwhile keeps it.
    let ours = devices.default().as_deref() == Ok(BLACKHOLE);
    let there = |d: &dyn Fn(&Info) -> bool, all: &[Info]| all.iter().find(|i| d(i)).map(|i| i.uid.clone());
    let all = devices.list();
    let mut done = Ok(());
    if ours {
        let to = there(&|i| i.uid == saved.default, &all).or_else(|| there(&|i| i.built_in && i.outputs > 0, &all));
        done = to.ok_or("There is no other sound output.".to_string()).and_then(|to| devices.set_default(&to));
    }
    if there(&|i| i.uid == BLACKHOLE, &all).is_some() {
        done = done.and(devices.set_layout(BLACKHOLE, &saved.layout));
    }
    if done.is_ok() {
        let _ = std::fs::remove_file(path);
    }
    done
}

/// Whether the file is of a process that is gone.
pub fn left_over(path: &Path) -> bool {
    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: signal 0 only asks whether the process is there.
    Saved::read(path).is_some_and(|s| unsafe { kill(s.pid as i32, 0) } != 0)
}

/// Borrowed from `take` until `rest`, or until it is dropped.
pub struct Borrow<D: Devices> {
    pub devices: D,
    path: PathBuf,
    /// What was there, while it is borrowed.
    saved: Option<Saved>,
    /// Where we play to.
    heard: String,
}

impl<D: Devices> Borrow<D> {
    pub fn new(devices: D, path: PathBuf) -> Borrow<D> {
        Borrow { devices, path, saved: None, heard: String::new() }
    }

    /// Makes macOS play to BlackHole, or sees to it that it still does. Returns the device that we are
    /// to play to. Another output chosen in macOS meanwhile, or headphones plugged in, become that.
    pub fn take(&mut self) -> Result<String, String> {
        let all = self.devices.list();
        if !all.iter().any(|i| i.uid == BLACKHOLE && i.outputs >= 12) {
            return Err("BlackHole 16ch is not installed. It is free, from existential.audio/blackhole; choose the 16-channel version.".into());
        }
        if self.saved.is_none() {
            // What could not be given back last time: else that would pass for how it was.
            give_back(&mut self.devices, &self.path)?;
        }
        let now = self.devices.default()?;
        if self.saved.is_none() {
            // Before anything is changed.
            let saved = Saved { pid: std::process::id(), default: now.clone(), layout: self.devices.layout(BLACKHOLE)? };
            saved.write(&self.path)?;
            self.saved = Some(saved);
            self.devices.set_layout(BLACKHOLE, &seven_one_four())?;
        }
        if now != BLACKHOLE {
            if let Some(saved) = self.saved.as_mut().filter(|s| s.default != now) {
                saved.default = now.clone();
                saved.write(&self.path)?;
            }
            self.heard = now;
            self.devices.set_default(BLACKHOLE)?;
        }
        let can = |uid: &str| uid != BLACKHOLE && all.iter().any(|i| i.uid == uid && i.outputs > 0);
        if !can(&self.heard) {
            // Unplugged: as macOS does.
            self.heard = all.iter().find(|i| i.built_in && i.outputs > 0).map(|i| i.uid.clone()).ok_or("There is no sound output but BlackHole.")?;
        }
        Ok(self.heard.clone())
    }

    pub fn rest(&mut self) -> Result<(), String> {
        if self.saved.take().is_none() {
            return Ok(());
        }
        self.heard.clear();
        give_back(&mut self.devices, &self.path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn active(&self) -> bool {
        self.saved.is_some()
    }
}

impl<D: Devices> Drop for Borrow<D> {
    fn drop(&mut self) {
        if let Err(e) = self.rest() {
            eprintln!("The sound output was not put back: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Mac {
        default: String,
        list: Vec<Info>,
        layout: Vec<u8>,
        log: Vec<String>,
        broken: bool,
    }
    #[derive(Clone)]
    struct Fake(Arc<Mutex<Mac>>);
    impl Devices for Fake {
        fn default(&self) -> Result<String, String> {
            Ok(self.0.lock().unwrap().default.clone())
        }
        fn set_default(&mut self, uid: &str) -> Result<(), String> {
            let mut m = self.0.lock().unwrap();
            if m.broken {
                return Err("no".into());
            }
            m.log.push(format!("default {uid}"));
            m.default = uid.into();
            Ok(())
        }
        fn list(&self) -> Vec<Info> {
            self.0.lock().unwrap().list.clone()
        }
        fn layout(&self, _: &str) -> Result<Vec<u8>, String> {
            Ok(self.0.lock().unwrap().layout.clone())
        }
        fn set_layout(&mut self, uid: &str, layout: &[u8]) -> Result<(), String> {
            assert_eq!(uid, BLACKHOLE);
            let mut m = self.0.lock().unwrap();
            m.log.push("layout".into());
            m.layout = layout.to_vec();
            Ok(())
        }
    }

    const OLD: &[u8] = &[9, 8, 7];

    fn mac() -> (Fake, PathBuf) {
        let info = |uid: &str, outputs, built_in| Info { uid: uid.into(), outputs, built_in };
        let list = vec![info("mic", 0, true), info("speakers", 2, true), info("phones", 2, false), info(BLACKHOLE, 16, false)];
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("mybrir-borrow-{}-{n}", std::process::id()));
        (Fake(Arc::new(Mutex::new(Mac { default: "phones".into(), list, layout: OLD.into(), ..Default::default() }))), path)
    }

    fn see(m: &Fake) -> (String, Vec<u8>) {
        let m = m.0.lock().unwrap();
        (m.default.clone(), m.layout.clone())
    }

    #[test]
    fn everything_comes_back() {
        let (m, path) = mac();
        let mut b = Borrow::new(m.clone(), path.clone());
        assert!(!path.exists());
        assert_eq!(b.take().unwrap(), "phones");
        assert_eq!(see(&m), (BLACKHOLE.into(), seven_one_four()));
        assert!(path.exists());
        // Again and again changes nothing.
        m.0.lock().unwrap().log.clear();
        assert_eq!(b.take().unwrap(), "phones");
        assert!(m.0.lock().unwrap().log.is_empty());
        b.rest().unwrap();
        assert_eq!(see(&m), ("phones".into(), OLD.into()));
        assert!(!path.exists());
        // And by being dropped.
        b.take().unwrap();
        drop(b);
        assert_eq!(see(&m), ("phones".into(), OLD.into()));
    }

    #[test]
    fn after_a_crash_the_file_brings_it_back() {
        let (m, path) = mac();
        let mut b = Borrow::new(m.clone(), path.clone());
        b.take().unwrap();
        // Killed: nothing is dropped.
        std::mem::forget(b);
        assert!(!left_over(&path), "its process still runs");
        give_back(&mut m.clone(), &path).unwrap();
        assert_eq!(see(&m), ("phones".into(), OLD.into()));
        assert!(!path.exists());
        give_back(&mut m.clone(), &path).unwrap();
        // One that cannot be put back is kept for the next try.
        let mut b = Borrow::new(m.clone(), path.clone());
        b.take().unwrap();
        m.0.lock().unwrap().broken = true;
        assert!(b.rest().is_err() && path.exists());
        m.0.lock().unwrap().broken = false;
        // Or by the next start, which does not take the borrowed state for the old one.
        b.take().unwrap();
        b.rest().unwrap();
        assert_eq!(see(&m), ("phones".into(), OLD.into()));
        // Of a process that is gone, or no file of ours.
        Saved { pid: 99_999_999, default: "phones".into(), layout: OLD.into() }.write(&path).unwrap();
        assert!(left_over(&path));
        std::fs::write(&path, "nonsense").unwrap();
        assert!(!left_over(&path) && Saved::read(&path).is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn other_devices_meanwhile() {
        let (m, path) = mac();
        let mut b = Borrow::new(m.clone(), path.clone());
        b.take().unwrap();
        // The user chooses the speakers: we play there, macOS still to BlackHole, and they stay chosen.
        m.0.lock().unwrap().default = "speakers".into();
        assert_eq!(b.take().unwrap(), "speakers");
        assert_eq!(see(&m).0, BLACKHOLE);
        m.0.lock().unwrap().default = "phones".into();
        assert_eq!(b.take().unwrap(), "phones");
        // Unplugged.
        m.0.lock().unwrap().list.retain(|i| i.uid != "phones");
        assert_eq!(b.take().unwrap(), "speakers");
        b.rest().unwrap();
        assert_eq!(see(&m).0, "speakers", "the phones are gone");
        // A choice made just before the end is kept.
        b.take().unwrap();
        m.0.lock().unwrap().default = "speakers".into();
        b.rest().unwrap();
        assert_eq!(see(&m), ("speakers".into(), OLD.into()));
    }

    #[test]
    fn without_blackhole_nothing_is_touched() {
        let (m, path) = mac();
        m.0.lock().unwrap().list.retain(|i| i.uid != BLACKHOLE);
        let mut b = Borrow::new(m.clone(), path.clone());
        assert!(b.take().unwrap_err().contains("BlackHole 16ch"));
        assert!(m.0.lock().unwrap().log.is_empty() && !path.exists());
        // It was the default already: heard on the built-in speakers, and it stays the default.
        let (m, path) = mac();
        m.0.lock().unwrap().default = BLACKHOLE.into();
        let mut b = Borrow::new(m.clone(), path);
        assert_eq!(b.take().unwrap(), "speakers");
        b.rest().unwrap();
        assert_eq!(see(&m), (BLACKHOLE.into(), OLD.into()));
    }

    #[test]
    fn channels_are_found_by_their_labels() {
        assert_eq!(places(&seven_one_four()), Some(std::array::from_fn(|i| i)));
        let mut swapped = seven_one_four();
        let (a, b) = (12 + 20 * 4, 12 + 20 * 6);
        for i in 0..4 {
            swapped.swap(a + i, b + i);
        }
        let p = places(&swapped).unwrap();
        assert_eq!((p[4], p[6], p[0]), (6, 4, 0));
        assert_eq!(places(OLD), None);
    }
}
