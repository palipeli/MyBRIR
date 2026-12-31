//! Node addon with the native cores (see Cargo.toml). `call(core, function, ...numbers)`,
//! `memory` with everything the cores have allocated, and `cycles()` of the process.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
#![allow(unused_unsafe, clippy::missing_safety_doc)]

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

type Call = fn(&[f64; ARGS]) -> f64;
const ARGS: usize = 48;

#[allow(unused_variables)]
mod tables {
    use super::*;
    include!(concat!(env!("OUT_DIR"), "/tables.rs"));
}
use tables::{app_core, ash_core, briq, APP_CORE, ASH_CORE, BRIQ};

// ---------------- memory: one arena, so that addresses fit 32 bits ----------------

const ARENA: usize = 2 << 30;
static BASE: AtomicUsize = AtomicUsize::new(0);

struct Arena {
    busy: AtomicBool,
    next: AtomicUsize,
    /// Freed blocks of 2^i bytes, each holding the address of the next one.
    free: [AtomicUsize; 32],
}

#[global_allocator]
static MEMORY: Arena = Arena { busy: AtomicBool::new(false), next: AtomicUsize::new(0), free: [const { AtomicUsize::new(0) }; 32] };

fn class(layout: Layout) -> usize {
    layout.size().max(layout.align()).max(16).next_power_of_two().ilog2() as usize
}

impl Arena {
    fn locked<R>(&self, f: impl FnOnce() -> R) -> R {
        while self.busy.swap(true, Ordering::Acquire) {
            std::hint::spin_loop();
        }
        let r = f();
        self.busy.store(false, Ordering::Release);
        r
    }
}

unsafe impl GlobalAlloc for Arena {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let c = class(layout);
        if c >= 31 {
            return null_mut();
        }
        self.locked(|| {
            let head = self.free[c].load(Ordering::Relaxed);
            if head != 0 {
                self.free[c].store(unsafe { *(head as *const usize) }, Ordering::Relaxed);
                return head as *mut u8;
            }
            if BASE.load(Ordering::Relaxed) == 0 {
                // At a multiple of 4 GB: the low half of an address, which some functions
                // write as a 32-bit number, is then its offset.
                const ROUND: usize = 1 << 32;
                let p = (unsafe { mmap(null_mut(), ARENA + ROUND, 3, 0x1042, -1, 0) } as usize).next_multiple_of(ROUND);
                BASE.store(p, Ordering::Relaxed);
                // Offset 0 is the null pointer.
                self.next.store(p + 65536, Ordering::Relaxed);
            }
            let at = self.next.load(Ordering::Relaxed).next_multiple_of(1 << c.min(14));
            if at + (1 << c) > BASE.load(Ordering::Relaxed) + ARENA {
                return null_mut();
            }
            self.next.store(at + (1 << c), Ordering::Relaxed);
            at as *mut u8
        })
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        let free = &self.free[class(layout)];
        self.locked(|| {
            unsafe { *(p as *mut usize) = free.load(Ordering::Relaxed) };
            free.store(p as usize, Ordering::Relaxed);
        })
    }
}

fn address(offset: f64) -> usize {
    if offset == 0.0 { 0 } else { BASE.load(Ordering::Relaxed) + offset as usize }
}

/// Buffers in statics lie outside the arena: the caller gets one inside instead. The
/// cores take those back as arguments; only `load_program` reads its static.
fn offset(p: usize) -> f64 {
    static STAND_INS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
    let base = BASE.load(Ordering::Relaxed);
    if p == 0 {
        return 0.0;
    }
    if (base..base + ARENA).contains(&p) {
        return (p - base) as f64;
    }
    let mut all = STAND_INS.lock().unwrap();
    let to = all.iter().find(|x| x.0 == p).map(|x| x.1).unwrap_or_else(|| {
        let to = Box::leak(vec![0u64; 16384].into_boxed_slice()).as_ptr() as usize;
        all.push((p, to));
        to
    });
    (to - base) as f64
}

fn load_program(bytes: u32) -> f64 {
    let own = ::briq::program_ptr();
    let from = address(offset(own as usize)) as *const u8;
    unsafe { std::ptr::copy_nonoverlapping(from, own, ::briq::program_capacity() as usize) };
    ::briq::load_program(bytes) as f64
}

// ---------------- Node ----------------

type Env = *mut c_void;
type Value = *mut c_void;
type Callback = unsafe extern "C" fn(Env, *mut c_void) -> Value;

extern "C" {
    fn mmap(at: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, info: *mut u64) -> c_int;
    fn napi_create_function(env: Env, name: *const c_char, len: usize, cb: Callback, data: *mut c_void, out: *mut Value) -> c_int;
    fn napi_get_cb_info(env: Env, info: *mut c_void, argc: *mut usize, argv: *mut Value, this: *mut Value, data: *mut *mut c_void) -> c_int;
    fn napi_get_value_double(env: Env, v: Value, out: *mut f64) -> c_int;
    fn napi_create_string_utf8(env: Env, s: *const c_char, len: usize, out: *mut Value) -> c_int;
    fn napi_create_double(env: Env, v: f64, out: *mut Value) -> c_int;
    fn napi_get_value_string_utf8(env: Env, v: Value, buf: *mut c_char, size: usize, len: *mut usize) -> c_int;
    fn napi_create_external_arraybuffer(env: Env, data: *mut c_void, len: usize, fin: *const c_void, hint: *mut c_void, out: *mut Value) -> c_int;
    fn napi_set_named_property(env: Env, object: Value, name: *const c_char, v: Value) -> c_int;
}

/// A core function, bound as the callback's data.
unsafe extern "C" fn call(env: Env, info: *mut c_void) -> Value {
    let (mut argc, mut argv, mut data) = (ARGS, [null_mut(); ARGS], null_mut());
    unsafe { napi_get_cb_info(env, info, &mut argc, argv.as_mut_ptr(), null_mut(), &mut data) };
    let mut args = [0.0f64; ARGS];
    for (a, v) in args.iter_mut().zip(argv).take(argc) {
        // Anything but a number is 0.
        if unsafe { napi_get_value_double(env, v, a) } != 0 {
            *a = 0.0;
        }
    }
    let f: Call = unsafe { std::mem::transmute(data) };
    let mut out = null_mut();
    unsafe { napi_create_double(env, f(&args), &mut out) };
    out
}

/// `bind("core.function")`: the function, or undefined.
unsafe extern "C" fn bind(env: Env, info: *mut c_void) -> Value {
    let (mut argc, mut v, mut buf, mut len, mut out) = (1, null_mut(), [0u8; 128], 0, null_mut());
    unsafe {
        napi_get_cb_info(env, info, &mut argc, &mut v, null_mut(), null_mut());
        napi_get_value_string_utf8(env, v, buf.as_mut_ptr().cast(), buf.len(), &mut len);
    }
    let name = std::str::from_utf8(&buf[..len]).unwrap_or("");
    let found = match name.split_once('.') {
        Some(("briq", f)) => briq(f),
        Some(("ash", f)) => ash_core(f),
        Some(("app", f)) => app_core(f),
        _ => None,
    };
    if let Some(f) = found {
        unsafe { napi_create_function(env, null(), 0, call, f as *mut c_void, &mut out) };
    }
    out
}

/// `names("core")`: its functions, with spaces between them.
unsafe extern "C" fn names(env: Env, info: *mut c_void) -> Value {
    let (mut argc, mut v, mut buf, mut len, mut out) = (1, null_mut(), [0u8; 16], 0, null_mut());
    unsafe {
        napi_get_cb_info(env, info, &mut argc, &mut v, null_mut(), null_mut());
        napi_get_value_string_utf8(env, v, buf.as_mut_ptr().cast(), buf.len(), &mut len);
    }
    let all = match &buf[..len] {
        b"briq" => BRIQ,
        b"ash" => ASH_CORE,
        b"app" => APP_CORE,
        _ => "",
    };
    unsafe { napi_create_string_utf8(env, all.as_ptr().cast(), all.len(), &mut out) };
    out
}

/// Cycles and instructions of this process so far: `cycles(0)`, `cycles(1)`.
unsafe extern "C" fn cycles(env: Env, info: *mut c_void) -> Value {
    let (mut argc, mut v, mut which, mut out) = (1, null_mut(), 0.0, null_mut());
    let mut usage = [0u64; 64];
    unsafe {
        napi_get_cb_info(env, info, &mut argc, &mut v, null_mut(), null_mut());
        napi_get_value_double(env, v, &mut which);
        proc_pid_rusage(std::process::id() as c_int, 4, usage.as_mut_ptr());
        napi_create_double(env, usage[if which == 0.0 { CYCLES } else { CYCLES - 1 }] as f64, &mut out);
    }
    out
}
/// `ri_cycles`, counted in words from the start of `rusage_info_v4`.
const CYCLES: usize = 2 + 30;

#[no_mangle]
pub unsafe extern "C" fn napi_register_module_v1(env: Env, exports: Value) -> Value {
    // The arena exists from the first allocation on.
    drop(vec![0u8; 16]);
    let mut v = null_mut();
    unsafe {
        for (name, f) in [(c"bind", bind as Callback), (c"names", names as Callback), (c"cycles", cycles as Callback)] {
            napi_create_function(env, name.as_ptr(), usize::MAX, f, null_mut(), &mut v);
            napi_set_named_property(env, exports, name.as_ptr(), v);
        }
        napi_create_external_arraybuffer(env, BASE.load(Ordering::Relaxed) as *mut c_void, ARENA, null(), null_mut(), &mut v);
        napi_set_named_property(env, exports, c"memory".as_ptr(), v);
    }
    exports
}
