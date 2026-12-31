//! If this process is killed while it taps others, Core Audio keeps them muted. A second, tiny
//! process then restarts the output device, which ends that (phase 0). It learns of our end
//! because its standard input closes. It also gives back what surround has borrowed (`borrow`).

use std::{io::{BufRead, Write}, os::unix::process::CommandExt, path::{Path, PathBuf}, process::{Child, Command, Stdio}, time::{Duration, Instant}};

use crate::hal;

/// First argument of the program that makes it the guard: call `run` then, before anything else.
pub const ARGUMENT: &str = "--guard-the-output";

/// The guard's time for its work: with a wedged `coreaudiod` it would stay for ever and look like the app.
const WORK: Duration = Duration::from_secs(10);
/// Our wait for its end.
const PATIENCE: Duration = Duration::from_secs(1);

extern "C" {
    /// Without the exit handlers, which might wait for Core Audio too.
    fn _exit(status: i32) -> !;
}

#[derive(Default)]
pub struct Guard {
    child: Option<Child>,
    uid: String,
    /// File of what is to be given back.
    borrowed: Option<PathBuf>,
}

impl Guard {
    /// The device to restart if we die, or none.
    pub fn set(&mut self, uid: Option<&str>) {
        self.uid = uid.unwrap_or_default().into();
        self.tell();
    }

    /// The file by which `borrow` can give things back if we die, or none.
    pub fn borrowed(&mut self, path: Option<&Path>) {
        self.borrowed = path.map(Path::to_path_buf);
        self.tell();
    }

    fn tell(&mut self) {
        let nothing = self.uid.is_empty() && self.borrowed.is_none();
        if nothing && self.child.is_none() {
            return;
        }
        // Started with the first route, and again if it is gone.
        for _ in 0..2 {
            if self.child.is_none() {
                self.child = std::env::current_exe()
                    .and_then(|exe| Command::new(exe).arg(ARGUMENT).process_group(0).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn())
                    .ok();
            }
            let sent = self.child.as_mut().and_then(|c| c.stdin.as_mut()).is_some_and(|i| writeln!(i, "{}\t{}", self.uid, self.borrowed.as_ref().map_or("".into(), |p| p.to_string_lossy())).and_then(|_| i.flush()).is_ok());
            if sent {
                return;
            }
            self.close();
        }
    }

    pub fn pid(&self) -> Option<i32> {
        self.child.as_ref().map(|c| c.id() as i32)
    }

    fn close(&mut self) {
        if let Some(mut c) = self.child.take() {
            drop(c.stdin.take());
            // Else it is left to itself: with its input closed it ends by its own.
            ended(&mut c, PATIENCE);
        }
    }
}

impl Drop for Guard {
    /// A proper end: the guard has nothing to do.
    fn drop(&mut self) {
        if self.child.is_some() {
            (self.uid, self.borrowed) = (String::new(), None);
            self.tell();
            self.close();
        }
    }
}

/// Whether it ended within `patience`.
fn ended(child: &mut Child, patience: Duration) -> bool {
    let begun = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if begun.elapsed() >= patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// The device to restart and the file to give things back by, after reading `input` to its end.
pub fn left_behind(input: impl BufRead) -> (Option<String>, Option<PathBuf>) {
    let last = input.lines().map_while(Result::ok).last().unwrap_or_default();
    let (uid, path) = last.split_once('\t').unwrap_or((&last, ""));
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    (some(uid), some(path).map(PathBuf::from))
}

/// The guard's whole life.
pub fn run() {
    let (uid, borrowed) = left_behind(std::io::stdin().lock());
    std::thread::spawn(|| {
        std::thread::sleep(WORK);
        // SAFETY: ends the process.
        unsafe { _exit(1) }
    });
    if let Some(path) = borrowed {
        let _ = crate::borrow::give_back(&mut hal::Mac, &path);
    }
    if let Some(uid) = uid {
        if let Some(device) = hal::devices().unwrap_or_default().iter().find(|d| d.uid == uid) {
            let _ = hal::restart(device.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{process::Command, time::{Duration, Instant}};

    use super::{ended, left_behind};

    #[test]
    fn a_child_is_not_waited_for_for_ever() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let begun = Instant::now();
        assert!(!ended(&mut child, Duration::from_millis(100)));
        assert!(begun.elapsed() < Duration::from_secs(2));
        child.kill().unwrap();
        assert!(ended(&mut child, Duration::from_secs(5)));
    }

    #[test]
    fn only_a_device_in_use_is_left_behind() {
        let left = |s: &str| left_behind(s.as_bytes());
        assert_eq!(left("A\t\n\t\nB\t\n"), (Some("B".into()), None));
        assert_eq!(left("A\t\n\t\n"), (None, None));
        assert_eq!(left(""), (None, None));
        assert_eq!(left("\t/a b/c\n"), (None, Some("/a b/c".into())));
        assert_eq!(left("A\t/a\nA\t\n"), (Some("A".into()), None));
    }
}
