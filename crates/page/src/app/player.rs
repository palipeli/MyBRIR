//! The page's `<audio>` element in front of `mac-core`'s deck: the element keeps the names the page
//! reads (`paused`, `ended`, `currentTime`, `duration`) and sends its events; the deck plays.

use std::{cell::{Cell, RefCell}, sync::Arc};

use futures_util::StreamExt;
use mac_core::{deck::Deck, follow::{Event, Report, Status}, service::Service, sound::Settings};

use super::{briq, engine::{self, audio_el}, live, sound};
use crate::{args, js::*};

thread_local! {
    static DECK: RefCell<Option<Deck>> = const { RefCell::new(None) };
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    /// Counts what ends the reporting of the place.
    static TURN: Cell<u32> = const { Cell::new(0) };
}

/// Made with the first track that is loaded.
fn deck() -> Deck {
    DECK.with_borrow_mut(|d| d.get_or_insert_with(Deck::new).clone())
}

fn known() -> Option<Deck> {
    DECK.with_borrow(Clone::clone)
}

fn tell(event: &str) {
    let e = webish::dom::event(event, false);
    audio_el().call("dispatchEvent", args![e]);
}

fn send(event: Event) {
    SERVICE.with_borrow(|s| {
        if let Some(s) = s {
            s.send(event);
        }
    });
}

fn bytes_of(v: &J) -> Vec<u8> {
    js_sys::Uint8Array::new(&v.0).to_vec()
}

pub async fn load(file: &J, name: &str) -> R<()> {
    let held = match webish::files::shared(&file.0) {
        Some(held) => held,
        None => Arc::new(bytes_of(&file.ask("arrayBuffer", &[]).await?)),
    };
    TURN.set(TURN.get() + 1);
    let seconds = deck().load(held, name).map_err(|e| error(&format!("{name}: {e}")))?;
    let el = audio_el();
    for (k, v) in [("paused", true), ("ended", false)] {
        el.set(k, v);
    }
    el.set("src", name);
    el.set("currentTime", 0.0);
    el.set("duration", seconds);
    tell("loadedmetadata");
    Ok(())
}

pub fn unload() {
    let el = audio_el();
    if el.str("src").is_empty() {
        return;
    }
    TURN.set(TURN.get() + 1);
    if let Some(d) = known() {
        d.unload();
    }
    let played = !el.bool("paused");
    el.set("src", "");
    el.set("paused", true);
    el.set("currentTime", 0.0);
    el.set("duration", f64::NAN);
    if played {
        tell("pause");
    }
}

pub fn seek(seconds: f64) {
    if let Some(d) = known() {
        d.seek(seconds);
        audio_el().set("currentTime", d.at());
        audio_el().set("ended", false);
        tell("timeupdate");
    }
}

pub fn repeat(on: bool) {
    deck().repeat(on);
}

fn play() -> R<()> {
    if audio_el().str("src").is_empty() {
        return Err(error("no track is loaded"));
    }
    let deck = deck();
    if SERVICE.with_borrow(Option::is_none) {
        let Some((service, mut reports)) = sound::tracks(deck.clone(), false) else { return Err(error("there is no sound engine in this run")) };
        SERVICE.set(Some(service));
        spawn(async move {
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
    let el = audio_el();
    el.set("paused", false);
    el.set("ended", false);
    tell("play");
    let turn = TURN.get() + 1;
    TURN.set(turn);
    spawn(async move {
        while TURN.get() == turn {
            sleep(250).await;
            if TURN.get() != turn {
                return;
            }
            let el = audio_el();
            el.set("currentTime", deck.at());
            if let Some(e) = deck.error() {
                super::toast::show(&format!("Playback: {e}"), "error", Some("playerErrorToast"));
            }
            if deck.ended() {
                el.set("paused", true);
                el.set("ended", true);
                tell("timeupdate");
                tell("pause");
                tell("ended");
                return;
            }
            if !crate::app::quick::hidden() {
                tell("timeupdate");
            }
        }
    });
    Ok(())
}

fn pause() {
    let el = audio_el();
    if el.bool("paused") {
        return;
    }
    TURN.set(TURN.get() + 1);
    if let Some(d) = known() {
        d.pause();
        el.set("currentTime", d.at());
    }
    el.set("paused", true);
    tell("timeupdate");
    tell("pause");
}

fn reported(r: Report) {
    if let Status::Error(e) = &r.status {
        super::toast::show(&format!("Playback: {e}"), "error", Some("playerErrorToast"));
    }
    if r.status == Status::Idle && audio_el().bool("paused") {
        // The device has been given back; nothing looks for one until the next track plays.
        send(Event::Enable(false));
    }
    if !live::sounding() {
        engine::plays(&r);
        super::capture::show_latency();
    }
}

/// New settings, while there is something they are for.
pub fn apply(s: Settings) {
    send(Event::Settings(Box::new(s)));
}

/// What the system tells: sleep, waking.
pub fn system(event: Event) {
    send(event);
}

pub fn end() {
    if let Some(d) = known() {
        d.pause();
    }
    drop(SERVICE.take());
}

/// A file's bytes as an AudioBuffer, at the rate of the output.
pub fn decoded(bytes: &J) -> R {
    use mac_audio::decode::Decoder;
    let rate = engine::ctx().map_or(48000.0, |c| c.f64("sampleRate"));
    let fail = |e: mac_audio::hal::Error| error(&e.to_string());
    let mut d = Decoder::open(Arc::new(bytes_of(bytes)), "", rate).map_err(fail)?;
    let (mut left, mut right, mut part) = (Vec::new(), Vec::new(), vec![0f32; 2 * 16384]);
    loop {
        let n = d.read(&mut part).map_err(fail)?;
        if n == 0 {
            break;
        }
        for x in part[..2 * n].chunks_exact(2) {
            left.push(x[0]);
            right.push(x[1]);
        }
    }
    Ok(briq::buffer(if d.channels > 1 { vec![left, right] } else { vec![left] }, rate))
}

pub fn init() {
    let el = audio_el();
    el.set("src", "");
    el.set("play", function(|_| {
        play()?;
        DONE
    }));
    el.set("pause", function(|_| {
        pause();
        DONE
    }));
}
