//! Phase 0 of the native app: draws what `tests/mac-ui-capture.py` captured.
//!   ui-spike render SCENE.json BACK.rgba WIDTH HEIGHT OUT.rgba [FONTS]
//!   ui-spike show DIR FONTS [--act]
//! `show` opens the player bar as a window with a live play button; `--act` moves the
//! pointer's states by itself and writes pictures of the window to DIR.
#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use mac_app::{draw::{self, Fonts}, scene};
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().is_some_and(|x| x == "show") {
        return show::run(&a[1], &a[2], a.iter().any(|x| x == "--act"));
    }
    let fonts = load(a.get(6).map_or("fonts", |s| s))?;
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&a[1])?)?;
    let (w, h) = (a[3].parse()?, a[4].parse()?);
    let begun = std::time::Instant::now();
    let mut left_out = Vec::new();
    let r = scene::rect(&json["rect"]);
    let data = draw::picture(w, h, 2.0, Some(&std::fs::read(&a[2])?), &fonts, |p| {
        objc2_core_graphics::CGContext::translate_ctm(Some(p.cg), -r.x, -r.y);
        left_out = scene::paint(p, &json);
    });
    println!("drawn in {:.1} ms; left out: {left_out:?}", begun.elapsed().as_secs_f64() * 1e3);
    std::fs::write(&a[5], data)?;
    return Ok(());

    fn load(dir: &str) -> Result<Fonts, Box<dyn std::error::Error>> {
        let font = |n: &str| std::fs::read(format!("{dir}/meslo-lgs-nf-{n}.woff2"));
        Ok(Fonts::load(&font("regular")?, &font("bold")?).ok_or("fonts")?)
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod show {
    use std::{cell::RefCell, error::Error, rc::Rc};

    use mac_app::{draw::{self, Fonts, Rect}, scene};
    use objc2::{define_class, msg_send, rc::Retained, runtime::AnyObject, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::*;
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGImage;
    use objc2_foundation::{NSObjectProtocol, NSTimer};
    use objc2_quartz_core::*;
    use serde_json::Value;

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Rest,
        Hover,
        Press,
    }

    /// The play button: one layer, a picture for each look, moved by Core Animation.
    pub struct Button {
        layer: Retained<CALayer>,
        looks: [CFRetained<CGImage>; 2],
        state: RefCell<State>,
    }

    fn cg(r: Rect) -> CGRect {
        CGRect { origin: CGPoint { x: r.x, y: r.y }, size: CGSize { width: r.w, height: r.h } }
    }

    fn picture(image: &CFRetained<CGImage>) -> &AnyObject {
        // SAFETY: Core Foundation types are objects.
        unsafe { &*(CFRetained::as_ptr(image).as_ptr() as *const AnyObject) }
    }

    impl Button {
        /// `.lg-btn`: up by 2 px under the pointer, 0.955 of its size when pressed,
        /// `transform 0.2s ease`, `background-color 0.2s ease`.
        fn set(&self, to: State) {
            if std::mem::replace(&mut *self.state.borrow_mut(), to) == to {
                return;
            }
            CATransaction::begin();
            CATransaction::setAnimationDuration(0.2);
            let ease = CAMediaTimingFunction::functionWithControlPoints(0.25, 0.1, 0.25, 1.0);
            CATransaction::setAnimationTimingFunction(Some(&ease));
            let t = match to {
                State::Rest => CATransform3D::new_translation(0.0, 0.0, 0.0),
                State::Hover => CATransform3D::new_translation(0.0, -2.0, 0.0),
                State::Press => CATransform3D::new_scale(0.955, 0.955, 1.0),
            };
            self.layer.setTransform(t);
            // SAFETY: a layer takes an image as its contents.
            unsafe { self.layer.setContents(Some(picture(&self.looks[(to != State::Rest) as usize]))) };
            CATransaction::commit();
        }
    }

    define_class!(
        // SAFETY: NSView may be subclassed; nothing is done in drop.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Rc<Button>]
        struct Bar;

        unsafe impl NSObjectProtocol for Bar {}

        impl Bar {
            #[unsafe(method(isFlipped))]
            fn flipped(&self) -> bool {
                true
            }
            #[unsafe(method(mouseEntered:))]
            fn entered(&self, _: &NSEvent) {
                self.ivars().set(State::Hover);
            }
            #[unsafe(method(mouseExited:))]
            fn exited(&self, _: &NSEvent) {
                self.ivars().set(State::Rest);
            }
            #[unsafe(method(mouseDown:))]
            fn down(&self, _: &NSEvent) {
                if *self.ivars().state.borrow() == State::Hover {
                    self.ivars().set(State::Press);
                }
            }
            #[unsafe(method(mouseUp:))]
            fn up(&self, _: &NSEvent) {
                if *self.ivars().state.borrow() == State::Press {
                    self.ivars().set(State::Hover);
                }
            }
        }
    );

    fn layer(area: Rect, image: &CFRetained<CGImage>) -> Retained<CALayer> {
        let l = CALayer::new();
        l.setFrame(cg(area));
        l.setContentsScale(2.0);
        unsafe { l.setContents(Some(picture(image))) };
        l
    }

    /// Our own window as the window server shows it: no permission needed for that.
    fn save(window: &NSWindow, path: &str) {
        extern "C" {
            fn CGWindowListCreateImage(bounds: CGRect, list: u32, window: u32, image: u32) -> *mut CGImage;
        }
        let null = CGRect { origin: CGPoint { x: f64::INFINITY, y: f64::INFINITY }, size: CGSize { width: 0.0, height: 0.0 } };
        let image = unsafe { CGWindowListCreateImage(null, 1 << 3, window.windowNumber() as u32, 1 | 1 << 3) };
        let Some(image) = std::ptr::NonNull::new(image) else { return println!("no picture of the window") };
        let image = unsafe { CFRetained::from_raw(image) };
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
        let data = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new()) };
        if let Some(d) = data {
            let _ = std::fs::write(path, d.to_vec());
        }
    }

    pub fn run(dir: &str, fonts: &str, act: bool) -> Result<(), Box<dyn Error>> {
        let read = |n: &str| std::fs::read(format!("{dir}/{n}"));
        let font = |n: &str| std::fs::read(format!("{fonts}/meslo-lgs-nf-{n}.woff2"));
        let fonts = Fonts::load(&font("regular")?, &font("bold")?).ok_or("fonts")?;
        let rest: Value = serde_json::from_slice(&read("player-rest.json")?)?;
        let hover: Value = serde_json::from_slice(&read("player-hover.json")?)?;
        let area = scene::rect(&rest["rect"]);
        let items = |v: &Value| v["items"].as_array().cloned().unwrap_or_default();
        // The button is its box and the icon after it.
        let at = items(&rest).iter().position(|i| i["id"] == "audioPlayPauseBtn").ok_or("no play button")?;
        let own = at..at + 2;
        let button = scene::rect(&items(&rest)[at]["rect"]);
        let base = draw::image(area, 2.0, &fonts, |p| {
            let mut all = items(&rest);
            all.drain(own.clone());
            scene::paint_items(p, &all);
        }).ok_or("picture")?;
        let look = |v: &Value, dy: f64| draw::image(Rect { y: button.y + dy, ..button }, 2.0, &fonts, |p| {
            scene::paint_items(p, &items(v)[own.clone()]);
        });
        let looks = [look(&rest, 0.0).ok_or("picture")?, look(&hover, -2.0).ok_or("picture")?];

        let mtm = MainThreadMarker::new().ok_or("main thread")?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let frame = CGRect { origin: CGPoint { x: 0.0, y: 200.0 }, size: CGSize { width: area.w, height: area.h } };
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false)
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
        let play = Rc::new(Button { layer: layer(Rect { x: button.x - area.x, y: button.y - area.y, ..button }, &looks[0]), looks, state: RefCell::new(State::Rest) });
        let bar = Bar::alloc(mtm).set_ivars(play.clone());
        let bar: Retained<Bar> = unsafe { msg_send![super(bar), initWithFrame: CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: frame.size }] };
        bar.setWantsLayer(true);
        let root = bar.layer().ok_or("layer")?;
        let whole = Rect { x: 0.0, y: 0.0, w: area.w, h: area.h };
        root.addSublayer(&layer(whole, &draw::png(&read("player-rest-back.png")?).ok_or("background")?));
        root.addSublayer(&layer(whole, &base));
        root.addSublayer(&play.layer);
        let tracking = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(), cg(Rect { x: button.x - area.x, y: button.y - area.y, ..button }),
                NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways, Some(&bar), None,
            )
        };
        bar.addTrackingArea(&tracking);
        window.setContentView(Some(&bar));
        window.orderFrontRegardless();
        if act {
            // State, then its picture 0.1 s into the animation and after it.
            let steps: Vec<(f64, Box<dyn Fn()>)> = {
                let mut v: Vec<(f64, Box<dyn Fn()>)> = Vec::new();
                for (i, (name, s)) in [("rest", State::Rest), ("hover", State::Hover), ("press", State::Press)].into_iter().enumerate() {
                    let t = 1.0 + i as f64;
                    let p = play.clone();
                    v.push((t, Box::new(move || p.set(s))));
                    for (dt, tag) in [(0.1, "-mid"), (0.6, "")] {
                        let (w, path) = (window.clone(), format!("{dir}/window-{name}{tag}.png"));
                        v.push((t + dt, Box::new(move || save(&w, &path))));
                    }
                }
                let p = play.clone();
                v.push((4.0, Box::new(move || p.set(State::Rest))));
                v
            };
            for (t, f) in steps {
                unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(t, false, &block2::RcBlock::new(move |_| f())) };
            }
        }
        println!("pid {}", std::process::id());
        app.run();
        Ok(())
    }
}
