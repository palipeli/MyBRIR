//! Live surround: what other apps play to BlackHole 16ch, through the room's speakers. The service
//! (`mac_core::surround`) runs on threads of its own; it borrows macOS's sound output while it is on.

use std::cell::{Cell, RefCell};

use futures_util::StreamExt;
use mac_core::{follow::{Event, Report}, service::Service, sound::Settings, surround::Link};
use wasm_bindgen_futures::spawn_local;

use crate::app::{live, sound};

thread_local! {
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    static LINK: Link = Link::default();
    static ON: Cell<bool> = const { Cell::new(false) };
}

pub fn link() -> Link {
    LINK.with(Clone::clone)
}

pub fn on() -> bool {
    ON.get()
}

fn send(event: Event) {
    SERVICE.with_borrow(|s| {
        if let Some(s) = s {
            s.send(event);
        }
    });
}

/// It is to be on: the room is made for it.
pub fn prepare() {
    ON.set(true);
}

/// The room is in the link already. `reported` hears of every change.
pub fn start(reported: impl Fn(Report) + 'static) -> Result<(), String> {
    if SERVICE.with_borrow(Option::is_none) {
        let (service, mut reports) = sound::surround(link()).ok_or("There is no sound engine in this run.")?;
        SERVICE.set(Some(service));
        spawn_local(async move {
            while let Some(r) = reports.next().await {
                reported(r);
            }
        });
    }
    ON.set(true);
    crate::app::engine::apply();
    send(Event::Block(live::block()));
    send(Event::Enable(true));
    Ok(())
}

/// What it does now.
pub fn report() -> Option<Report> {
    SERVICE.with_borrow(|s| s.as_ref().map(Service::report))
}

pub fn stop() {
    ON.set(false);
    send(Event::Enable(false));
}

/// The room or something else in the link is another one.
pub fn look() {
    send(Event::Tick);
}

pub fn apply(s: Settings) {
    send(Event::Settings(Box::new(s)));
}

pub fn system(event: Event) {
    send(event);
}

/// Waits until macOS has its sound output back.
pub fn end() {
    ON.set(false);
    drop(SERVICE.take());
}
