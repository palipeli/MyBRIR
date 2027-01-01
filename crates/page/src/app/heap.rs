//! Calls into ash-core with its flat interface: scratch space of its own, given back when the
//! value is dropped. The pages' code speaks to it as in the web app, where the core was a WASM
//! instance.

use std::cell::{Cell, RefCell};

use js_sys::{Float32Array, Float64Array, Uint8Array};
use wasm_bindgen::JsValue;
use webish::value::{Bytes, Kind};

use crate::js::*;

/// Memory of the app in MB, as Activity Monitor shows it.
pub fn footprint() -> f64 {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
    }
    let mut info = [0u64; 64];
    // SAFETY: larger than `rusage_info_v4`.
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, info.as_mut_ptr()) };
    info[9] as f64 / 1048576.0
}

/// Some seconds after the last job the tables go that the core has made for it.
fn release_later() {
    const KEEP_MS: f64 = 5000.0;
    thread_local! {
        static USED: Cell<f64> = const { Cell::new(0.0) };
        static WAITS: Cell<bool> = const { Cell::new(false) };
    }
    fn look() {
        let left = KEEP_MS - (now() - USED.get());
        if left > 0.0 {
            return after(left as u32 + 1, look);
        }
        WAITS.set(false);
        ash_core::release_caches();
    }
    USED.set(now());
    if !WAITS.replace(true) {
        after(KEEP_MS as u32, look);
    }
}

/// Space for one job. A "pointer" is a place in it.
pub struct Heap {
    memory: Bytes,
    held: RefCell<Vec<(u32, u32)>>,
}

macro_rules! typed {
    ($put:ident, $view:ident, $read:ident, $t:ty, $size:expr) => {
        /// A view of the memory.
        pub fn $view(&self, ptr: u32, len: usize) -> $t {
            <$t>::new_with_byte_offset_and_length(&JsValue::new(Kind::Buffer(self.memory.clone())), ptr, len as u32)
        }
        pub fn $put(&self, src: &$t) -> u32 {
            let ptr = self.alloc(src.length() as usize * $size);
            self.$view(ptr, src.length() as usize).set(src, 0);
            ptr
        }
        pub fn $read(&self, ptr: u32, len: usize) -> $t {
            self.$view(ptr, len).slice(0, len as u32)
        }
    };
}

impl Heap {
    /// `_` was the instance to work in; natively the cores are functions like any other.
    pub fn new(_: J) -> Heap {
        Heap { memory: Bytes::default(), held: RefCell::default() }
    }

    pub fn alloc(&self, bytes: usize) -> u32 {
        // Every number at a place that suits it.
        let bytes = bytes.max(16).next_multiple_of(16);
        let mut held = self.held.borrow_mut();
        let ptr = held.iter().map(|h| h.0 + h.1).max().unwrap_or(16);
        let mut memory = self.memory.borrow_mut();
        let end = ptr as usize + bytes;
        if memory.len() < end {
            memory.own().resize(end, 0);
        }
        held.push((ptr, bytes as u32));
        ptr
    }

    /// Give back the allocation at `ptr` now.
    pub fn free(&self, ptr: u32) {
        self.held.borrow_mut().retain(|h| h.0 != ptr);
    }

    typed!(put_f32, f32_view, read_f32, Float32Array, 4);
    typed!(put_f64, f64_view, read_f64, Float64Array, 8);
    typed!(put_u8, u8_view, read_u8, Uint8Array, 1);

    pub fn put(&self, v: &[f64]) -> u32 {
        self.put_f64(&Float64Array::from(v))
    }

    pub fn run(&self, name: &str, args: &[JsValue]) -> R<f64> {
        release_later();
        // Held for the whole call: the memory cannot move.
        let mut memory = self.memory.borrow_mut();
        let base = memory.as_mut_ptr() as usize;
        let n = |i: usize| args.get(i).map_or(0.0, JsValue::number);
        let at = |i: usize| if n(i) == 0.0 { 0 } else { base + n(i) as usize };
        Ok(match name {
            "wav_info" => ash_core::wav_info(at(0), n(1) as i32, at(2)) as f64,
            "wav_format_code" => ash_core::wav_format_code(n(0) as i32, n(1) as i32) as f64,
            "wav_decode" => ash_core::wav_decode(at(0), n(1) as i32, at(2), n(3) as i32, n(4) as i32, n(5) as i32, n(6) as i32, n(7) as i32, n(8) as i32) as f64,
            "npy_info" => ash_core::npy_info(at(0), n(1) as i32, at(2), at(3), n(4) as i32) as f64,
            "npy_decode" => ash_core::npy_decode(at(0), n(1) as i32, n(2) as i32, n(3) as i32, at(4), n(5) as i32) as f64,
            "sofa_info" => ash_core::sofa_info(at(0), n(1) as i32, at(2), at(3), n(4) as i32) as f64,
            "sofa_ir_rows" => ash_core::sofa_ir_rows(at(0), n(1) as i32, n(2) as u32, n(3) as u32, at(4), n(5) as i32) as f64,
            "sofa_decode_f32" => ash_core::sofa_decode_f32(at(0), n(1) as i32, n(2) as u32, at(3), n(4) as i32) as f64,
            "sofa_decode_f64" => ash_core::sofa_decode_f64(at(0), n(1) as i32, n(2) as u32, at(3), n(4) as i32) as f64,
            "resample_poly" => ash_core::resample_poly(at(0), n(1) as i32, at(2), n(3) as i32, n(4) as i32, n(5) as i32, n(6) as i32, at(7), n(8) as i32) as f64,
            "prepare_ir" => ash_core::prepare_ir(at(0), n(1) as i32, n(2) as i32, n(3), n(4) as i32, n(5), n(6), n(7), at(8), at(9)) as f64,
            "analyze_spectra_windowed" => {
                ash_core::analyze_spectra_windowed(at(0), at(1), at(2), at(3), n(4) as i32, n(5) as i32, n(6), at(7), n(8) as i32, n(9) as i32, at(10));
                0.0
            }
            "brir_telemetry" => {
                ash_core::brir_telemetry(at(0), at(1), at(2), at(3), n(4) as i32, n(5), n(6) as i32, n(7) as i32, at(8), at(9), n(10) as i32, at(11));
                0.0
            }
            _ => return Err(error(&format!("{name} is not part of this version yet"))),
        })
    }
}
