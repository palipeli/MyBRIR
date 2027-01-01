//! What it takes this process to change something on the screen from a thread of its own, twenty times a second, by the way it is done; and
//! whether that wakes the main thread (`gauges.rs` is made by these figures). A window behind all others, no sound.
//! `cargo run --profile quick -p mac-app --example ways`
#![cfg(target_os = "macos")]
use std::{sync::atomic::{AtomicUsize, Ordering::Relaxed}, time::Duration};

use objc2::{rc::{autoreleasepool, Retained}, runtime::AnyObject, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{kCFRunLoopCommonModes, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{ns_string, NSArray, NSDate, NSDefaultRunLoopMode, NSNumber, NSPoint, NSRect, NSSize, NSString, NSValue};
use objc2_quartz_core::*;

extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
    fn thread_selfcounts(kind: i32, to: *mut u64, size: usize) -> i32;
}

static PASSES: AtomicUsize = AtomicUsize::new(0);

fn whole() -> [u64; 3] {
    let mut u = [0u64; 64];
    // SAFETY: larger than what it writes.
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, u.as_mut_ptr()) };
    [u[31], u[32], (u[2] + u[3]) * 125 / 3]
}

fn own() -> u64 {
    let mut c = [0u64; 2];
    // SAFETY: instructions and cycles of this thread.
    unsafe { thread_selfcounts(1, c.as_mut_ptr(), 16) };
    c[0]
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } }
}

struct Sent<T>(T);
// SAFETY: only one thread has them at a time.
unsafe impl<T> Send for Sent<T> {}

fn way(key: &NSString, stays: bool) -> Retained<CABasicAnimation> {
    let a = CABasicAnimation::animationWithKeyPath(Some(key));
    a.setDuration(1.0 / 15.0);
    if stays {
        a.setRemovedOnCompletion(false);
        // SAFETY: a constant of the framework.
        a.setFillMode(unsafe { kCAFillModeBoth });
    }
    a
}

fn change(f: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    f();
    CATransaction::commit();
}

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // SAFETY: a plain window that lives as long as the program.
    let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), NSRect::new(NSPoint::new(40.0, 40.0), NSSize::new(600.0, 300.0)), NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false) };
    unsafe { window.setReleasedWhenClosed(false) };
    let view = window.contentView().unwrap();
    let root = CALayer::new();
    view.setLayer(Some(&root));
    view.setWantsLayer(true);
    window.setLevel(NSNormalWindowLevel - 1);
    window.setIgnoresMouseEvents(true);
    window.orderBack(None);
    let l = CALayer::new();
    l.setFrame(rect(10.0, 10.0, 20.0, 20.0));
    l.setBackgroundColor(Some(&CGColor::new_srgb(1.0, 0.0, 0.0, 1.0)));
    root.addSublayer(&l);
    CATransaction::flush();
    unsafe extern "C-unwind" fn pass(_: *mut CFRunLoopObserver, _: CFRunLoopActivity, _: *mut std::ffi::c_void) {
        PASSES.fetch_add(1, Relaxed);
    }
    // SAFETY: no context; a constant of the framework.
    unsafe {
        let o = CFRunLoopObserver::new(None, CFRunLoopActivity::AfterWaiting.0, true, 0, Some(pass), std::ptr::null_mut()).unwrap();
        CFRunLoop::main().unwrap().add_observer(Some(&o), kCFRunLoopCommonModes);
    }
    let wait = |s: f64| autoreleasepool(|_| {
        let until = NSDate::dateWithTimeIntervalSinceNow(s);
        // SAFETY: the usual mode.
        while let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), unsafe { NSDefaultRunLoopMode }, true) {
            app.sendEvent(&e);
        }
    });
    wait(1.5);
    println!("{:<52} passes of the main loop | thousands of instructions: thread, process | cycles | us", "each time");
    let run = |name: &str, f: Box<dyn FnMut(usize)>| {
        const N: usize = 40;
        let f = Sent(f);
        let used = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let sum = used.clone();
        let t = std::thread::spawn(move || {
            let f = f;
            let Sent(mut f) = f;
            for i in 0..N {
                std::thread::sleep(Duration::from_millis(50));
                let a = own();
                autoreleasepool(|_| f(i));
                sum.fetch_add(own() - a, Relaxed);
            }
            Sent(f)
        });
        wait(0.3);
        let (a, p) = (whole(), PASSES.load(Relaxed));
        wait(1.5);
        let (b, q) = (whole(), PASSES.load(Relaxed));
        let _ = t.join();
        let n = 30.0;
        let k = |i: usize| (b[i] - a[i]) as f64 / n / 1e3;
        println!("{name:<52} {:>6.2} | {:>7.1} {:>7.1} | {:>7.1} | {:>5.0}", (q - p) as f64 / n, used.load(Relaxed) as f64 / N as f64 / 1e3, k(0), k(1), k(2));
        wait(0.1);
    };
    run("nothing", Box::new(|_| {}));
    run("an empty transaction", Box::new(|_| change(|| {})));
    let small = CALayer::new();
    small.setFrame(rect(100.0, 10.0, 65.0, 13.0));
    root.addSublayer(&small);
    CATransaction::flush();
    for (wide, high) in [(40usize, 24usize), (130, 26), (392, 96)] {
        let all: Vec<_> = (0..2).map(|_| mac_app::tiles::surface(wide as u32, high as u32).unwrap()).collect();
        let x = small.clone();
        run(&format!("a surface of {wide}x{high}, filled"), Box::new(move |i| change(|| {
            let s = &all[i % 2];
            mac_app::live::pixels(s, |p, _| p.fill(0x8000_0000 | i as u32));
            // SAFETY: a layer takes a surface as its contents.
            unsafe { x.setContents(Some(&*(objc2_core_foundation::CFRetained::as_ptr(s).as_ptr() as *const AnyObject))) };
        })));
        let x = small.clone();
        run(&format!("a bitmap of {wide}x{high}, filled"), Box::new(move |i| change(|| {
            use objc2_core_foundation::CFData;
            use objc2_core_graphics::*;
            let data = vec![0x80u8 ^ i as u8; 4 * wide * high];
            let p = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&data)));
            let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
            // SAFETY: as much data as the size says.
            let image = unsafe { CGImage::new(wide, high, 8, 32, 4 * wide, space.as_deref(), CGBitmapInfo(CGImageAlphaInfo::PremultipliedFirst.0 | CGBitmapInfo::ByteOrder32Little.0), p.as_deref(), std::ptr::null(), false, CGColorRenderingIntent::RenderingIntentDefault) }.unwrap();
            // SAFETY: a layer takes an image as its contents.
            unsafe { x.setContents(Some(&*(objc2_core_foundation::CFRetained::as_ptr(&image).as_ptr() as *const AnyObject))) };
        })));
    }
    // A part of a picture that stays: another letter of a sheet.
    let sheet = mac_app::tiles::surface(256, 32).unwrap();
    let five: Vec<_> = (0..5).map(|n| {
        let c = CALayer::new();
        c.setFrame(rect(200.0 + 8.0 * n as f64, 10.0, 8.0, 13.0));
        // SAFETY: a layer takes a surface as its contents.
        unsafe { c.setContents(Some(&*(objc2_core_foundation::CFRetained::as_ptr(&sheet).as_ptr() as *const AnyObject))) };
        root.addSublayer(&c);
        c
    }).collect();
    CATransaction::flush();
    for n in [1usize, 3] {
        let five = five.clone();
        run(&format!("{n} letters of a sheet"), Box::new(move |i| change(|| five.iter().take(n).for_each(|c| c.setContentsRect(rect((i % 16) as f64 / 16.0, 0.0, 1.0 / 16.0, 1.0))))));
    }
}
