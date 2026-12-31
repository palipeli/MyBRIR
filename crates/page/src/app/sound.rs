//! The link to the sound (`mac-core`'s service), which runs on threads of its own: settings go
//! there, reports come back as a task of the page. The window gives a player, or none: then the page
//! works without sound.

use std::{cell::RefCell, sync::Arc};

use futures_channel::mpsc;
use futures_util::StreamExt;
use js_sys::Float32Array;
use mac_core::{brir::{Brir, Reading, Window}, chain::{latency_of, Options}, deck::Deck, follow::{Event, Report}, scope::Scope, service::Service, sound::Settings};

use super::{live, state::sample_rate};
use crate::js::*;

pub type Tell = Box<dyn Fn(&Report) + Send>;
/// Starts the service. It must not touch an audio device before `Event::Enable`.
pub type Start = Box<dyn Fn(Settings, Arc<Scope>, Tell) -> Service>;
/// The same for the tracks of a deck.
pub type StartTracks = Box<dyn Fn(Deck, Settings, Arc<Scope>, Tell) -> Service>;

thread_local! {
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    static TRACKS: RefCell<Option<StartTracks>> = const { RefCell::new(None) };
    /// What the live input and the tracks play.
    static SCOPES: [Arc<Scope>; 2] = Default::default();
    /// The room as the service takes it, and the page's channels and settings it was made from. The
    /// same one for the same room: the service prepares another one anew.
    static ROOM: RefCell<Option<(J, f64, Arc<Brir>)>> = const { RefCell::new(None) };
}

pub fn connect(start: Start, tracks: StartTracks) {
    START.set(Some(start));
    TRACKS.set(Some(tracks));
}

pub fn available() -> bool {
    START.with_borrow(Option::is_some)
}

/// Of the live input, and of the tracks.
pub fn scopes() -> [Arc<Scope>; 2] {
    SCOPES.with(Clone::clone)
}

/// The last samples of a side, of all that plays.
pub fn last(side: usize, to: &mut [f32]) {
    to.fill(0.0);
    SCOPES.with(|s| s.iter().for_each(|s| s.add_last(side, to)));
}

/// To the running service, if there is one.
pub fn send(event: Event) {
    SERVICE.with_borrow(|s| {
        if let Some(s) = s {
            s.send(event);
        }
    });
}

/// What the system tells, to all that plays.
pub fn system(event: Event) {
    super::player::system(event.clone());
    send(event);
}

/// The service, started on first use: until then nothing of it exists.
pub fn begin() {
    if SERVICE.with_borrow(Option::is_some) {
        return;
    }
    let (tell, mut reports) = mpsc::unbounded::<Report>();
    let service = START.with_borrow(|s| s.as_ref().map(|start| start(settings().0, scopes()[0].clone(), to(tell))));
    SERVICE.set(service);
    spawn(async move {
        while let Some(r) = reports.next().await {
            live::reported(r);
        }
    });
}

fn to(tell: mpsc::UnboundedSender<Report>) -> Tell {
    Box::new(move |r| {
        // Fails only when the page is gone.
        let _ = tell.unbounded_send(r.clone());
    })
}

/// The service for the tracks of a deck; `None`: this run has none.
pub fn tracks(deck: Deck) -> Option<(Service, mpsc::UnboundedReceiver<Report>)> {
    let (tell, reports) = mpsc::unbounded();
    TRACKS.with_borrow(|t| t.as_ref().map(|start| (start(deck, settings().1, scopes()[1].clone(), to(tell)), reports)))
}

/// Before the app ends: the others get their sound back, and this waits for it.
pub fn end() {
    super::player::end();
    drop(SERVICE.take());
}

fn room() -> Option<Arc<Brir>> {
    let s = state();
    let raw = s.get("brirRawChannels");
    if !s.bool("brirLoaded") || !raw.truthy() {
        ROOM.set(None);
        return None;
    }
    brir(raw, sample_rate(), s.str("brirFileName"))
}

fn brir(raw: J, rate: f64, name: String) -> Option<Arc<Brir>> {
    let known = ROOM.with_borrow(|r| r.as_ref().filter(|r| js_sys::Object::is(&r.0.0, &raw.0) && r.1 == rate).map(|r| r.2.clone()));
    if known.is_some() {
        return known;
    }
    let channels: Vec<Vec<f32>> = raw.iter().filter_map(|c| c.to::<Float32Array>()).take(4).map(|c| c.to_vec()).collect();
    // The page loads nothing else.
    let channels: [Vec<f32>; 4] = channels.try_into().ok()?;
    let room = Arc::new(Brir { name, rate, channels, count: 4 });
    ROOM.set(Some((raw, rate, room.clone())));
    Some(room)
}

/// What is to be heard by the page's state: of the live input, and of the tracks. While the blind test
/// lets one of its variants be heard, the tracks play that.
pub fn settings() -> (Settings, Settings) {
    let (s, e) = (state(), engine());
    let (gain_db, muted) = live::gain();
    let live = Settings {
        preset: s.get("preset").value().into(),
        apo: s.get("apoOverlay").value().into(),
        brir: room(),
        reading: Reading { left_first: s.str("channelOrder") == "LL_LR_RL_RR", window: Window::of(&s.str("brirTimeWindow")) },
        options: Options { latency: latency_of(&live::prefs().get("irLatency").value()), wet_percent: s.f64_or("dwPercent", 100.0) },
        on: e.bool("dspActive"),
        gain_db,
        muted,
        limiter: e.bool("limiterEnabled"),
    };
    let volume = Settings { gain_db: e.f64_or("outputGainDb", 0.0), muted: e.bool("muted"), ..live.clone() };
    let tracks = match super::mushra::audition() {
        Some(a) => Settings { gain_db: volume.gain_db + a.gain_db, ..variant(volume, &a.preset, a.source.as_ref()) },
        None => volume,
    };
    (live, tracks)
}

/// `s` with another preset, and with another room if one is given.
pub fn variant(s: Settings, preset: &J, source: Option<&super::briq::Source>) -> Settings {
    let room = match source {
        Some(b) => brir(b.channels.clone(), b.fs, b.id.clone()),
        None => s.brir.clone(),
    };
    Settings { preset: preset.value().into(), brir: room, ..s }
}
