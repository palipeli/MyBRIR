//! What macOS tells the app apart from input: the window seen or not, sleep, the end.

use std::ptr::NonNull;

use block2::RcBlock;
use mac_core::follow::Event;
use objc2::{rc::Retained, runtime::{AnyObject, NSObjectProtocol, ProtocolObject}};
use objc2_app_kit::*;
use objc2_foundation::*;
use webish::dom;

use crate::window::PageView;

extern "C" {
    fn _exit(status: i32) -> !;
}

type Observer = (Retained<NSNotificationCenter>, Retained<ProtocolObject<dyn NSObjectProtocol>>);

/// Held as long as the app runs.
pub struct Observers {
    notices: Vec<Observer>,
    memory: Option<dispatch2::DispatchRetained<dispatch2::DispatchSource>>,
}

impl Drop for Observers {
    fn drop(&mut self) {
        if let Some(source) = self.memory.take() {
            source.cancel();
        }
        for (center, o) in &self.notices {
            // SAFETY: the observers these centers gave us.
            unsafe { center.removeObserver(o.as_ref()) };
        }
    }
}

/// The page draws and measures only while it is seen, and less often while another window is in front.
pub fn seen(view: &PageView, visible: bool, front: bool) {
    {
        let mut doc = view.state().doc.borrow_mut();
        dom::enter(&mut doc, || {
            let d = dom::document();
            d.set("unfocused", !front);
            if d.get("hidden").is_truthy() == visible {
                d.set("hidden", !visible);
                dom::send(&d, &dom::event("visibilitychange", false));
            }
            page::seen_changed();
        });
    }
    view.run();
    // The effects are folded, and what the meters needed is not needed any more.
    crate::window::covered(view, !visible);
    if !visible {
        crate::window::give_back_in(6);
    }
}

/// The window's buttons stay in the page's top row.
pub fn keep_buttons(window: &Retained<NSWindow>, view: &Retained<PageView>) -> Observers {
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: constants of the framework.
    let names = unsafe { [NSWindowDidResizeNotification, NSWindowDidEndLiveResizeNotification, NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification, NSWindowDidBecomeKeyNotification, NSWindowDidResignKeyNotification] };
    let on = |name: &NSNotificationName, of: &AnyObject| {
        let view = view.clone();
        let block = RcBlock::new(move |_: NonNull<NSNotification>| view.place_buttons());
        // SAFETY: AppKit posts these on the main thread; only those of this object are asked for.
        let o = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), Some(of), None, &block) };
        (center.clone(), o)
    };
    let mut all: Vec<Observer> = names.into_iter().map(|name| on(name, window)).collect();
    // AppKit puts them back when it likes, as with another theme: then they are moved again at once.
    let close = window.standardWindowButton(NSWindowButton::CloseButton);
    // SAFETY: only looks up the view that holds the title bar, as in `place_buttons`.
    let holder = close.as_ref().and_then(|b| unsafe { b.superview()?.superview() });
    let views = close.map(|b| Retained::into_super(Retained::into_super(b))).into_iter().chain(holder);
    for v in views {
        v.setPostsFrameChangedNotifications(true);
        // SAFETY: a constant of the framework.
        all.push(on(unsafe { NSViewFrameDidChangeNotification }, &v));
    }
    motion(view);
    Observers { notices: all, memory: None }
}

/// As "Reduce motion" is set in macOS.
fn motion(view: &PageView) {
    let still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    dom::enter(&mut view.state().doc.borrow_mut(), || webish::globals::set_still(still));
    view.run();
}

pub fn observe(window: &Retained<NSWindow>, view: &Retained<PageView>) -> Observers {
    let mut all = Vec::new();
    let mut on = |center: Retained<NSNotificationCenter>, name: &NSNotificationName, f: Box<dyn Fn()>| {
        let block = RcBlock::new(move |_: NonNull<NSNotification>| f());
        // SAFETY: the blocks run on the main thread, on which AppKit posts all of these.
        let o = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) };
        all.push((center, o));
    };
    let center = NSNotificationCenter::defaultCenter;
    let workspace = || NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: constants of the framework.
    unsafe {
        for name in [NSWindowDidChangeOcclusionStateNotification, NSWindowDidBecomeKeyNotification, NSWindowDidResignKeyNotification] {
            let (window, view) = (window.clone(), view.clone());
            on(center(), name, Box::new(move || seen(&view, window.occlusionState().contains(NSWindowOcclusionState::Visible), window.isKeyWindow())));
        }
        // The notices of occlusion do not come for a window that was behind others already.
        for name in [NSWindowWillCloseNotification, NSApplicationDidHideNotification] {
            let view = view.clone();
            on(center(), name, Box::new(move || crate::window::put_away_later(&view)));
        }
        {
            let view = view.clone();
            on(center(), NSApplicationWillUnhideNotification, Box::new(move || view.bring_back()));
        }
        // Without this the others stay muted until the guard has restarted the output.
        on(center(), NSApplicationWillTerminateNotification, Box::new(|| {
            ::page::end();
            if mac_core::service::left_behind() {
                // Core Audio does not answer, and its own clean-up at the exit would wait for it. Settings are saved already.
                _exit(0);
            }
        }));
        {
            let view = view.clone();
            on(workspace(), NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification, Box::new(move || motion(&view)));
        }
        on(workspace(), NSWorkspaceWillSleepNotification, Box::new(|| ::page::system(Event::Sleep)));
        on(workspace(), NSWorkspaceDidWakeNotification, Box::new(|| ::page::system(Event::Restarted)));
    }
    let memory = {
        use dispatch2::{_dispatch_source_type_memorypressure, dispatch_source_memorypressure_flags_t, DispatchObject, DispatchQueue, DispatchSource};
        let mask = (dispatch_source_memorypressure_flags_t::DISPATCH_MEMORYPRESSURE_WARN.0
            | dispatch_source_memorypressure_flags_t::DISPATCH_MEMORYPRESSURE_CRITICAL.0) as usize;
        // SAFETY: static dispatch source type; main queue posts callbacks on the main thread.
        let source = unsafe { DispatchSource::new(std::ptr::addr_of!(_dispatch_source_type_memorypressure).cast_mut(), 0, mask, Some(DispatchQueue::main())) };
        let view = objc2::rc::Weak::from(&**view);
        let handler = RcBlock::new(move || {
            if let Some(v) = view.load() {
                crate::window::pressure_relief(&v);
            }
        });
        // SAFETY: GCD copies the block in `dispatch_source_set_event_handler`.
        unsafe { source.set_event_handler_with_block(std::ptr::addr_of!(*handler).cast_mut().cast()) };
        source.resume();
        Some(source)
    };
    Observers { notices: all, memory }
}
