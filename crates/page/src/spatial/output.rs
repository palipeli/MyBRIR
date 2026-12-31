//! What Spatial plays with: a deck of its own, through the EQ and to the same output as all else.
//! Its tracks are `mac_core::joc`'s, which have the room in them.

use std::cell::RefCell;

use futures_util::StreamExt;
use mac_core::{deck::Deck, follow::{Event, Report, Status}, service::Service, sound::Settings};
use wasm_bindgen_futures::spawn_local;

use crate::app::{engine, live, sound, toast};

thread_local! {
    static DECK: RefCell<Option<Deck>> = const { RefCell::new(None) };
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
}

/// Made with the first track.
pub fn deck() -> Deck {
    DECK.with_borrow_mut(|d| d.get_or_insert_with(Deck::new).clone())
}

pub fn known() -> Option<Deck> {
    DECK.with_borrow(Clone::clone)
}

fn send(event: Event) {
    SERVICE.with_borrow(|s| {
        if let Some(s) = s {
            s.send(event);
        }
    });
}

/// Let the deck be heard.
pub fn play() -> Result<(), String> {
    let deck = deck();
    if SERVICE.with_borrow(Option::is_none) {
        let (service, mut reports) = sound::tracks(deck.clone(), true).ok_or("There is no sound engine in this run.")?;
        SERVICE.set(Some(service));
        spawn_local(async move {
            while let Some(r) = reports.next().await {
                reported(r);
            }
        });
    }
    engine::apply();
    send(Event::Block(live::block()));
    send(Event::Enable(true));
    deck.play();
    send(Event::Playing);
    Ok(())
}

fn reported(r: Report) {
    if let Status::Error(e) = &r.status {
        toast::show(&format!("Spatial: {e}"), "error", Some("spatialErrorToast"));
    }
    if r.status == Status::Idle && !known().is_some_and(|d| d.playing()) {
        // The device has been given back.
        send(Event::Enable(false));
    }
    if !live::sounding() {
        engine::plays(&r);
        live::show_latency();
    }
}

/// New settings, while there is something they are for.
pub fn apply(s: Settings) {
    super::system::apply(s.clone());
    send(Event::Settings(Box::new(s)));
}

pub fn system(event: Event) {
    super::system::system(event.clone());
    send(event);
}

pub fn end() {
    super::system::end();
    if let Some(d) = known() {
        d.pause();
    }
    drop(SERVICE.take());
}
