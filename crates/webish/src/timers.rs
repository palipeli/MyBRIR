//! What `gloo_timers` and `gloo_events` offer.

use std::{future::Future, pin::Pin, task::{Context, Poll}, time::Duration};

use crate::{promise::{self, JsFuture}, JsValue};

/// Runs `f` once, unless it is dropped before.
pub struct Timeout(Option<i32>);
impl Timeout {
    pub fn new(ms: u32, f: impl FnOnce() + 'static) -> Timeout {
        Timeout(Some(promise::later(Duration::from_millis(ms as u64), f)))
    }
    pub fn forget(mut self) {
        self.0 = None;
    }
    pub fn cancel(self) {}
}
impl Drop for Timeout {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            promise::cancel(id);
        }
    }
}

pub struct Interval(Option<i32>);
impl Interval {
    pub fn new(ms: u32, f: impl FnMut() + 'static) -> Interval {
        Interval(Some(promise::every(Duration::from_millis(ms as u64), f)))
    }
    pub fn forget(mut self) {
        self.0 = None;
    }
    pub fn cancel(self) {}
}
impl Drop for Interval {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            promise::cancel(id);
        }
    }
}

pub struct TimeoutFuture(JsFuture, #[allow(dead_code)] Timeout);
impl TimeoutFuture {
    pub fn new(ms: u32) -> TimeoutFuture {
        let p = promise::new();
        let q = p.clone();
        TimeoutFuture(p.into(), Timeout::new(ms, move || promise::settle(&q, Ok(JsValue::Undefined))))
    }
}
impl Future for TimeoutFuture {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<()> {
        Pin::new(&mut self.0).poll(cx).map(|_| ())
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum EventListenerPhase {
    Bubble,
    Capture,
}
#[derive(Clone, Copy)]
pub struct EventListenerOptions {
    pub phase: EventListenerPhase,
    pub passive: bool,
}
impl Default for EventListenerOptions {
    fn default() -> Self {
        EventListenerOptions { phase: EventListenerPhase::Bubble, passive: true }
    }
}
impl EventListenerOptions {
    pub fn enable_prevent_default() -> Self {
        EventListenerOptions { passive: false, ..Default::default() }
    }
}

/// Listens until it is dropped.
pub struct EventListener {
    to: JsValue,
    args: Option<[JsValue; 3]>,
}
impl EventListener {
    fn start(to: &JsValue, kind: &str, capture: bool, f: JsValue) -> EventListener {
        let args = [kind.into(), f, capture.into()];
        let _ = to.call("addEventListener", &args);
        EventListener { to: to.clone(), args: Some(args) }
    }
    pub fn new(to: &crate::web::EventTarget, kind: &'static str, f: impl FnMut(&crate::web::Event) + 'static) -> EventListener {
        EventListener::new_with_options(to, kind, EventListenerOptions::default(), f)
    }
    pub fn new_with_options(to: &crate::web::EventTarget, kind: &'static str, how: EventListenerOptions, f: impl FnMut(&crate::web::Event) + 'static) -> EventListener {
        let f = std::cell::RefCell::new(f);
        let call = JsValue::function(move |_, a| {
            // An event sent from its own listener is not answered again.
            if let Ok(mut f) = f.try_borrow_mut() {
                f(crate::bindgen::JsCast::unchecked_ref(&a[0]));
            }
            Ok(JsValue::Undefined)
        });
        EventListener::start(to.as_ref(), kind, how.phase == EventListenerPhase::Capture, call)
    }
    pub fn once(to: &crate::web::EventTarget, kind: &'static str, f: impl FnOnce(&crate::web::Event) + 'static) -> EventListener {
        let f = std::cell::RefCell::new(Some(f));
        let call = JsValue::function(move |_, a| {
            let f = f.borrow_mut().take();
            if let Some(f) = f {
                f(crate::bindgen::JsCast::unchecked_ref(&a[0]));
            }
            Ok(JsValue::Undefined)
        });
        EventListener::start(to.as_ref(), kind, false, call)
    }
    pub fn forget(mut self) {
        self.args = None;
    }
}
impl Drop for EventListener {
    fn drop(&mut self) {
        if let Some(args) = self.args.take() {
            let _ = self.to.call("removeEventListener", &args);
        }
    }
}
