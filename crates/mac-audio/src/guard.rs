//! If this process is killed while it taps others, Core Audio keeps them muted. A second, tiny
//! process then restarts the output device, which ends that (phase 0). It learns of our end
//! because its standard input closes.

use std::{io::{BufRead, Write}, os::unix::process::CommandExt, process::{Child, Command, Stdio}};

use crate::hal;

/// First argument of the program that makes it the guard: call `run` then, before anything else.
pub const ARGUMENT: &str = "--guard-the-output";

#[derive(Default)]
pub struct Guard {
    child: Option<Child>,
    uid: String,
}

impl Guard {
    /// The device to restart if we die, or none.
    pub fn set(&mut self, uid: Option<&str>) {
        self.uid = uid.unwrap_or_default().into();
        if self.uid.is_empty() && self.child.is_none() {
            return;
        }
        // Started with the first route, and again if it is gone.
        for _ in 0..2 {
            if self.child.is_none() {
                self.child = std::env::current_exe()
                    .and_then(|exe| Command::new(exe).arg(ARGUMENT).process_group(0).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn())
                    .ok();
            }
            let sent = self.child.as_mut().and_then(|c| c.stdin.as_mut()).is_some_and(|i| writeln!(i, "{}", self.uid).and_then(|_| i.flush()).is_ok());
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
            let _ = c.wait();
        }
    }
}

impl Drop for Guard {
    /// A proper end: the guard has nothing to do.
    fn drop(&mut self) {
        if self.child.is_some() {
            self.set(None);
            self.close();
        }
    }
}

/// What the guard has to restart after reading `input` to its end.
pub fn left_behind(input: impl BufRead) -> Option<String> {
    input.lines().map_while(Result::ok).last().filter(|uid| !uid.is_empty())
}

/// The guard's whole life.
pub fn run() {
    if let Some(uid) = left_behind(std::io::stdin().lock()) {
        if let Some(device) = hal::devices().unwrap_or_default().iter().find(|d| d.uid == uid) {
            let _ = hal::restart(device.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::left_behind;

    #[test]
    fn only_a_device_in_use_is_left_behind() {
        assert_eq!(left_behind(&b"A\n\nB\n"[..]).as_deref(), Some("B"));
        assert_eq!(left_behind(&b"A\n\n"[..]), None);
        assert_eq!(left_behind(&b""[..]), None);
    }
}
