//! The link to the sound (`mac-core`'s service), which runs on threads of its own: settings go
//! there, reports come back as a task of the page. The window gives a player, or none: then the page
//! works without sound.

use std::{cell::RefCell, path::PathBuf, sync::Arc};

use futures_channel::mpsc;
use futures_util::StreamExt;
use js_sys::Float32Array;
use mac_core::{brir::{Brir, Reading, Window}, chain::{latency_of, Options}, deck::Deck, follow::{Event, Report}, scope::Scope, service::Service, sound::Settings, surround::Link};

use super::{live, state::sample_rate};
use crate::js::*;

pub type Tell = Box<dyn Fn(&Report) + Send>;
/// Starts the service. It must not touch an audio device before `Event::Enable`.
pub type Start = Box<dyn Fn(Settings, Arc<Scope>, Tell) -> Service>;
/// The same for the tracks of a deck.
pub type StartTracks = Box<dyn Fn(Deck, Settings, Arc<Scope>, Tell) -> Service>;

/// The same for live surround. The path is for what has to be given back.
pub type StartSurround = Box<dyn Fn(Link, PathBuf, Settings, Arc<Scope>, Tell) -> Service>;

thread_local! {
    static SURROUND: RefCell<Option<StartSurround>> = const { RefCell::new(None) };
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    static TRACKS: RefCell<Option<StartTracks>> = const { RefCell::new(None) };
    /// What the live input, the tracks and Spatial play.
    static SCOPES: [Arc<Scope>; 3] = Default::default();
    /// The room as the service takes it, and the page's channels and settings it was made from. The
    /// same one for the same room: the service prepares another one anew.
    static ROOM: RefCell<Option<(J, f64, Arc<Brir>)>> = const { RefCell::new(None) };
}

pub fn connect(start: Start, tracks: StartTracks, surround: StartSurround) {
    SURROUND.set(Some(surround));
    START.set(Some(start));
    TRACKS.set(Some(tracks));
}

pub fn available() -> bool {
    START.with_borrow(Option::is_some)
}

/// Of the live input, of the tracks and of Spatial.
pub fn scopes() -> [Arc<Scope>; 3] {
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
    crate::spatial::told(event.clone());
    send(event);
}

/// The service, started on first use: until then nothing of it exists.
pub fn begin() {
    if SERVICE.with_borrow(Option::is_some) {
        return;
    }
    let (tell, mut reports) = mpsc::unbounded::<Report>();
    let service = START.with_borrow(|s| s.as_ref().map(|start| start(settings().live, scopes()[0].clone(), to(tell))));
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

/// The service for the tracks of a deck, Spatial's or the others; `None`: this run has none.
pub fn tracks(deck: Deck, spatial: bool) -> Option<(Service, mpsc::UnboundedReceiver<Report>)> {
    let (tell, reports) = mpsc::unbounded();
    let (all, scopes) = (settings(), scopes());
    let (settings, scope) = if spatial { (all.spatial, scopes[2].clone()) } else { (all.tracks, scopes[1].clone()) };
    TRACKS.with_borrow(|t| t.as_ref().map(|start| (start(deck, settings, scope, to(tell)), reports)))
}

/// In the app's folder: what live surround has borrowed, while it has.
pub const BORROWED: &str = "surround.borrowed";

/// The service of live surround; `None`: this run has none.
pub fn surround(link: Link) -> Option<(Service, mpsc::UnboundedReceiver<Report>)> {
    let (tell, reports) = mpsc::unbounded();
    let path = webish::files::folder().join(BORROWED);
    SURROUND.with_borrow(|s| s.as_ref().map(|start| (start(link, path, settings().spatial, scopes()[2].clone(), to(tell)), reports)))
}

/// Before the app ends: the others get their sound back, and this waits for it.
pub fn end() {
    // All at once, so that one stuck service's wait is not added to the next one's.
    mac_core::service::quit_all();
    crate::recorder::end();
    super::player::end();
    crate::spatial::end();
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

pub struct Heard {
    pub live: Settings,
    pub tracks: Settings,
    pub spatial: Settings,
}

/// What is to be heard by the page's state. While the blind test lets one of its variants be heard, the
/// tracks play that. Spatial has the room in its speakers already.
pub fn settings() -> Heard {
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
        background: super::quick::hidden() || !super::quick::focused(),
        limiter: e.bool("limiterEnabled"),
        output: super::settings::output(),
    };
    let volume = Settings { gain_db: e.f64_or("outputGainDb", 0.0), muted: e.bool("muted"), ..live.clone() };
    let spatial = Settings { brir: None, gain_db: volume.gain_db + crate::spatial::preamp_db(), ..volume.clone() };
    let tracks = match super::mushra::audition() {
        Some(a) => Settings { gain_db: volume.gain_db + a.gain_db, ..variant(volume, &a.preset, a.source.as_ref()) },
        None => volume,
    };
    Heard { live, tracks, spatial }
}

/// `s` with another preset, and with another room if one is given.
pub fn variant(s: Settings, preset: &J, source: Option<&super::briq::Source>) -> Settings {
    let room = match source {
        Some(b) => brir(b.channels.clone(), b.fs, b.id.clone()),
        None => s.brir.clone(),
    };
    Settings { preset: preset.value().into(), brir: room, ..s }
}
