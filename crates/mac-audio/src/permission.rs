//! macOS's permission to capture the sound of other apps.
//!
//! There is no public way to know it or to ask for it but to begin capturing, and then the
//! audio device hangs for everyone until the question is answered. The framework behind the
//! question can be asked directly; it is private, so it is looked up at run time.

use std::{ffi::{c_char, c_int, c_void, CStr}, sync::atomic::{AtomicU8, Ordering::Relaxed}};

use block2::RcBlock;
use objc2_core_foundation::CFString;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Permission {
    Unknown,
    Granted,
    Denied,
}

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

fn symbol(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: plain lookups; the framework stays loaded.
    unsafe {
        let tcc = dlopen(c"/System/Library/PrivateFrameworks/TCC.framework/TCC".as_ptr(), 1);
        (!tcc.is_null()).then(|| dlsym(tcc, name.as_ptr())).filter(|f| !f.is_null())
    }
}

fn service() -> objc2_core_foundation::CFRetained<CFString> {
    CFString::from_static_str("kTCCServiceAudioCapture")
}

/// Shows nothing. `None`: this macOS does not tell.
pub fn state() -> Option<Permission> {
    type Preflight = unsafe extern "C" fn(*const CFString, *const c_void) -> c_int;
    let f = symbol(c"TCCAccessPreflight")?;
    // SAFETY: the signature other open-source tap apps use.
    let answer = unsafe { std::mem::transmute::<*mut c_void, Preflight>(f)(&*service(), std::ptr::null()) };
    Some(match answer {
        0 => Permission::Granted,
        1 => Permission::Denied,
        _ => Permission::Unknown,
    })
}

static OPEN: AtomicU8 = AtomicU8::new(0);

/// macOS shows its question now.
pub fn asking() -> bool {
    OPEN.load(Relaxed) != 0
}

/// Shows macOS's question and returns at once; `done` is called with the answer, on any thread.
/// `false`: it cannot be asked this way.
pub fn ask(done: impl Fn(bool) + Send + 'static) -> bool {
    type Request = unsafe extern "C" fn(*const CFString, *const c_void, *const c_void);
    let Some(f) = symbol(c"TCCAccessRequest") else { return false };
    if OPEN.swap(1, Relaxed) != 0 {
        return true;
    }
    let block = RcBlock::new(move |granted: objc2::runtime::Bool| {
        OPEN.store(0, Relaxed);
        done(granted.as_bool());
    });
    // SAFETY: as above; the framework copies the block.
    unsafe { std::mem::transmute::<*mut c_void, Request>(f)(&*service(), std::ptr::null(), RcBlock::as_ptr(&block) as *const c_void) };
    true
}
