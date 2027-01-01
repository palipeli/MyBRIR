//! The apps behind Core Audio's processes. A browser's sound comes from a helper of it, that of a web view from a process of macOS's:
//! what the user knows, and chooses, is the app that they belong to. Nothing here opens a device or needs a permission.

use std::{collections::HashMap, ffi::{c_char, c_int, c_void, CStr}, sync::OnceLock};

use mac_audio::hal::{self, Process};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication};
use objc2_foundation::{NSBundle, NSString};

use crate::follow::{App, Apps};

#[derive(Clone, Debug)]
struct Owner {
    id: String,
    name: String,
    /// It has a place in the Dock: one that the user knows, also while it is silent.
    known: bool,
}

/// Who a process belongs to does not change while it lives, so each is asked for once.
#[derive(Default)]
pub struct Owners(HashMap<(u32, i32), Owner>);

extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn proc_pidpath(pid: c_int, to: *mut c_char, size: u32) -> c_int;
}

/// The process that macOS holds responsible for another one: for a helper the app that started it. The function is not documented, so it is
/// looked up, and without it only helpers within their app's folder are known.
fn responsible(pid: i32) -> i32 {
    type Ask = unsafe extern "C" fn(c_int) -> c_int;
    static ASK: OnceLock<Option<Ask>> = OnceLock::new();
    let ask = ASK.get_or_init(|| {
        // SAFETY: a lookup in what is loaded; -2 is `RTLD_DEFAULT`. The signature is the one that others use, too.
        let f = unsafe { dlsym(-2isize as *mut c_void, c"responsibility_get_pid_responsible_for_pid".as_ptr()) };
        (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Ask>(f) })
    });
    // SAFETY: a number for a number.
    ask.map(|f| unsafe { f(pid) }).filter(|p| *p > 0).unwrap_or(pid)
}

fn path(pid: i32) -> String {
    let mut to = [0 as c_char; 4096];
    // SAFETY: writes no more than it is told, with a zero at the end.
    let n = unsafe { proc_pidpath(pid, to.as_mut_ptr(), to.len() as u32) };
    if n <= 0 { String::new() } else { unsafe { CStr::from_ptr(to.as_ptr()) }.to_string_lossy().into_owned() }
}

fn owner(pid: i32) -> Owner {
    for p in [responsible(pid), pid] {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(p) else { continue };
        let (Some(id), Some(name)) = (app.bundleIdentifier(), app.localizedName()) else { continue };
        return Owner { id: id.to_string(), name: name.to_string(), known: app.activationPolicy() == NSApplicationActivationPolicy::Regular };
    }
    // No app that runs: one whose folder it lies in, or a service of macOS's.
    let path = path(pid);
    if let Some(at) = path.find(".app/") {
        if let Some(id) = NSBundle::bundleWithPath(&NSString::from_str(&path[..at + 4])).and_then(|b| b.bundleIdentifier()) {
            let name = path[..at].rsplit('/').next().unwrap_or_default();
            return Owner { id: id.to_string(), name: name.into(), known: false };
        }
    }
    let program = path.rsplit('/').next().unwrap_or_default().to_string();
    let name = if program == "systemsoundserverd" { "System sounds".into() } else { program.clone() };
    Owner { id: if program.is_empty() { format!("process.{pid}") } else { program }, name, known: false }
}

impl Owners {
    /// All processes but these, each with the app it belongs to.
    fn all(&mut self, own: &[i32]) -> Vec<(Process, Owner)> {
        let now = hal::processes(own);
        self.0.retain(|k, _| now.iter().any(|p| (p.object, p.pid) == *k));
        now.into_iter().map(|p| (p, self.0.entry((p.object, p.pid)).or_insert_with(|| autoreleasepool(|_| owner(p.pid))).clone())).collect()
    }

    /// For a list to choose from: what plays, and apps with a place in the Dock.
    pub fn list(&mut self, own: &[i32]) -> Vec<App> {
        let mut apps: Vec<App> = Vec::new();
        for (p, o) in self.all(own) {
            match apps.iter_mut().find(|a| a.id == o.id) {
                Some(a) => a.plays |= p.plays,
                None if p.plays || o.known => apps.push(App { id: o.id, name: o.name, plays: p.plays }),
                None => {}
            }
        }
        apps.sort_by_key(|a| a.name.to_lowercase());
        apps
    }

    /// Whether any of those that are captured plays.
    pub fn plays(&mut self, own: &[i32], apps: &Apps) -> bool {
        match apps {
            // The usual case asks for no names.
            Apps::All => hal::others_play(own),
            _ => self.all(own).iter().any(|(p, o)| p.plays && apps.takes(&o.id)),
        }
    }

    /// The processes that a tap has to name: of the apps that are captured alone, or of those that are left out.
    pub fn named(&mut self, own: &[i32], apps: &Apps) -> Vec<(u32, bool)> {
        let wanted = match apps {
            Apps::All => return Vec::new(),
            Apps::Only(_) => true,
            Apps::Except(_) => false,
        };
        self.all(own).iter().filter(|(_, o)| apps.takes(&o.id) == wanted).map(|(p, _)| (p.object, p.plays)).collect()
    }
}
