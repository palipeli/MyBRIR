//! If this process is killed while it taps others, Core Audio keeps them muted. A second, tiny
//! process, `mybrir-guard`, then restarts the output device, which ends that (phase 0). It learns of our end
//! because its standard input closes. It is a program of its own, beside ours, for its memory: 1.5 instead of 2.8 MB.

use std::{io::{BufRead, Write}, os::unix::process::CommandExt, path::PathBuf, process::{Child, Command, Stdio}, time::{Duration, Instant}};

use crate::hal;

/// The guard's file, in the folder of the program that starts it.
pub const PROGRAM: &str = "mybrir-guard";

/// The guard's time for its work: with a wedged `coreaudiod` it would stay for ever and look like the app.
const WORK: Duration = Duration::from_secs(10);
/// Our wait for its end.
const PATIENCE: Duration = Duration::from_secs(1);

extern "C" {
    /// Without the exit handlers, which might wait for Core Audio too.
    fn _exit(status: i32) -> !;
}

pub struct Guard {
    program: PathBuf,
    child: Option<Child>,
    uid: String,
}

impl Default for Guard {
    fn default() -> Guard {
        // Without a path of ours its start fails, and says so.
        Guard::with(std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(PROGRAM))).unwrap_or_else(|| PROGRAM.into()))
    }
}

impl Guard {
    /// With the guard's program somewhere else.
    pub fn with(program: PathBuf) -> Guard {
        Guard { program, child: None, uid: String::new() }
    }

    /// The device to restart if we die, or none. On an error nobody watches over it: do not mute the others then.
    pub fn set(&mut self, uid: Option<&str>) -> Result<(), String> {
        self.uid = uid.unwrap_or_default().into();
        self.tell()
    }

    fn tell(&mut self) -> Result<(), String> {
        if self.uid.is_empty() && self.child.is_none() {
            return Ok(());
        }
        let mut why = "it ended at once".to_string();
        // Started with the first route, and again if it is gone.
        for _ in 0..2 {
            if self.child.is_none() {
                match Command::new(&self.program).process_group(0).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                    Ok(c) => self.child = Some(c),
                    Err(e) => {
                        why = e.to_string();
                        break;
                    }
                }
            }
            let sent = self.child.as_mut().and_then(|c| c.stdin.as_mut()).is_some_and(|i| writeln!(i, "{}", self.uid).and_then(|_| i.flush()).is_ok());
            if sent {
                return Ok(());
            }
            self.close();
        }
        Err(format!("The guard of the sound output does not start ({why}): {}. Please install MyBRIR again.", self.program.display()))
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
            self.uid = String::new();
            // If it is gone there is nobody to tell.
            let _ = self.tell();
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

/// The device to restart, after reading `input` to its end.
pub fn left_behind(input: impl BufRead) -> Option<String> {
    input.lines().map_while(Result::ok).last().filter(|uid| !uid.is_empty())
}

/// The guard's whole life.
pub fn run() {
    let uid = left_behind(std::io::stdin().lock());
    std::thread::spawn(|| {
        std::thread::sleep(WORK);
        // SAFETY: ends the process.
        unsafe { _exit(1) }
    });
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
        assert_eq!(left("A\n\nB\n"), Some("B".into()));
        assert_eq!(left("A\n\n"), None);
        assert_eq!(left(""), None);
        assert_eq!(left("A\nA\n"), Some("A".into()));
    }
}
