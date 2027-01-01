//! The recorder. `mac_core::record` does the work on a thread of its own: it gets what comes in before gain and effects, from the
//! capture or from the Spatial player, and writes the file as it goes. Here are its button, the last recording with its picture, which
//! can be played, and the window's question where to keep it. What goes by above it: `wave.rs`.

use std::{cell::{Cell, RefCell}, path::PathBuf, sync::Arc};

use futures_channel::mpsc;
use futures_util::StreamExt;
use mac_core::{deck::Deck, follow::Event, record::{Overview, Recording, Report}, service::Service};

use super::{live, sound, wave};
use crate::{args, js::*};

const SOURCE_KEY: &str = "mybrirRecordSource";
const FORMAT_KEY: &str = "mybrirRecordFormat";
/// Name of the last recording, and what is known of it; also there after a crash.
const NAME_KEY: &str = "mybrirRecording";
const ABOUT_KEY: &str = "mybrirRecordingAbout";
/// Its file in the app's folder, and its picture's; the next recording replaces them.
const FILE: &str = "recording";
const PICTURE: &str = "recording.levels";

struct Session {
    recording: Recording,
    name: String,
    spatial: bool,
    seconds: f64,
    /// When that was so, in our time.
    at: f64,
}

/// Plays the last recording, as it is.
struct Player {
    deck: Deck,
    service: Service,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static PLAYER: RefCell<Option<Player>> = const { RefCell::new(None) };
    /// It is being completed.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// Ends the looks at the player.
    static TURN: Cell<u32> = const { Cell::new(0) };
    /// How far the recording is, for the next second's look at the page.
    static ABOUT: RefCell<String> = const { RefCell::new(String::new()) };
}

fn path(name: &str) -> PathBuf {
    webish::files::folder().join(name)
}

fn stored(key: &str) -> Option<String> {
    win().get("localStorage").call("getItem", args![key]).0.as_string()
}

fn store(key: &str, value: &str) {
    win().get("localStorage").call("setItem", args![key, value]);
}

/// "1:02:03" or "2:03".
pub fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

fn about(r: &Report) -> String {
    let seconds = if r.rate > 0 { r.frames / u64::from(r.rate) } else { 0 };
    format!("{} · {:.1} MB · {} kHz", clock(seconds), r.bytes as f64 / 1e6, f64::from(r.rate) / 1000.0)
}

/// File extension of a format id such as "flac:24".
fn extension(format: &str) -> &str {
    format.split_once(':').map_or(format, |(codec, _)| codec)
}

fn file_name(format: &str) -> String {
    let d = js_sys::Date::new_0();
    format!("Recording {}-{:02}-{:02} {:02}.{:02}.{:02}.{}", d.get_full_year(), d.get_month() + 1, d.get_date(), d.get_hours(), d.get_minutes(), d.get_seconds(), extension(format))
}

/// Megabytes of a minute. Without loss it depends on the music: FLAC takes about 60% of the samples.
fn a_minute(format: &str, rate: f64) -> f64 {
    let (codec, n) = format.split_once(':').unwrap_or((format, "0"));
    let n: f64 = n.parse().unwrap_or(0.0);
    let kbps = match codec {
        "wav" => rate * 2.0 * n / 1000.0,
        "flac" => rate * 2.0 * n / 1000.0 * 0.6,
        // By quality: 160 and 256 kbps.
        "ogg" => 32.0 * n,
        _ => n,
    };
    kbps * 60.0 / 8000.0
}

/// Of the Spatial player's own preamp, which its recording gets.
pub fn set_gain(gain: f32) {
    SESSION.with_borrow(|s| {
        if let Some(s) = s.as_ref().filter(|s| s.spatial) {
            s.recording.set_gain(gain);
        }
    });
}

/// Before the app ends: the file is completed, and there at the next start.
pub fn end() {
    if let Some(s) = SESSION.take().filter(|s| s.seconds > 0.0) {
        let _ = std::fs::write(path(PICTURE), s.recording.overview().to_bytes());
    }
    drop(PLAYER.take());
}

/// Seconds of the recording that runs, between the reports that come once a second.
pub fn seconds(at: f64, sounding: bool) -> Option<f64> {
    SESSION.with_borrow(|s| s.as_ref().map(|s| s.seconds + if sounding && s.seconds > 0.0 { ((at - s.at) / 1000.0).clamp(0.0, 1.5) } else { 0.0 }))
}

fn spatial() -> bool {
    value_of("recSourceSelect") == "spatial"
}

fn sync() {
    let (on, busy) = (SESSION.with_borrow(Option::is_some), BUSY.get());
    let button = id("recToggleBtn");
    let says = if on { "Stop recording" } else { "Record" };
    for (k, v) in [("aria-pressed", if on { "true" } else { "false" }), ("aria-label", says), ("title", says)] {
        button.call("setAttribute", args![k, v]);
    }
    button.set("disabled", busy);
    for select in ["recFormatSelect", "recSourceSelect"] {
        id(select).set("disabled", on || busy);
    }
    id("recTake").set("hidden", on || busy || stored(NAME_KEY).is_none());
    text_of("recTitle", if busy { "Saving…" } else if on { "Recording" } else { "Ready to record" });
    let rate = Some(f64::from(sound::scopes()[if spatial() { 2 } else { 0 }].rate())).filter(|r| *r > 0.0).unwrap_or(48000.0);
    let size = a_minute(&value_of("recFormatSelect"), rate);
    text_of("recSize", &format!("{} MB a minute", fix(size, if size < 10.0 { 1 } else { 0 })));
    // The rail's dot; not while saving.
    live::set_recording(on && !busy);
}

/// What the line beside the button says while nothing is recorded.
pub fn hint() {
    if SESSION.with_borrow(Option::is_none) && !BUSY.get() {
        text_of("recStatus", match (spatial(), live::active()) {
            (true, _) => "Binaural sound before volume, EQ and effects",
            (false, true) => "What other apps play, before gain and effects",
            (false, false) => "Start the capture first: it is what gets the sound",
        });
    }
}

fn start() -> Result<(), String> {
    let (format, spatial) = (value_of("recFormatSelect"), spatial());
    if !spatial && !live::active() {
        return Err("start the capture first: it is what gets the sound of other apps".into());
    }
    stop_playing();
    let [input, _, player] = sound::scopes();
    let (scope, gain) = if spatial { (player, 10f64.powf(crate::spatial::preamp_db() / 20.0) as f32) } else { (input, 1.0) };
    std::fs::create_dir_all(webish::files::folder()).map_err(|e| e.to_string())?;
    // The old one may still be read: by the player, or while it is saved. It goes when they are done; the same file made shorter would end the app.
    for old in [FILE, PICTURE] {
        match std::fs::remove_file(path(old)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("the last recording cannot be replaced: {e}")),
            _ => {}
        }
    }
    for key in [NAME_KEY, ABOUT_KEY] {
        win().get("localStorage").call("removeItem", args![key]);
    }
    let (tell, mut reports) = mpsc::unbounded();
    let recording = Recording::start(scope, &format, path(FILE), gain, move |r| drop(tell.unbounded_send(r)))?;
    SESSION.set(Some(Session { recording, name: file_name(&format), spatial, seconds: 0.0, at: now() }));
    wave::records(true);
    ABOUT.take();
    text_of("recStatus", if spatial { "Begins when the Spatial player plays" } else { "Begins when something plays" });
    spawn(async move {
        while let Some(r) = reports.next().await {
            if r.done {
                return finished(r);
            }
            progress(&r);
        }
    });
    Ok(())
}

fn progress(r: &Report) {
    SESSION.with_borrow_mut(|s| {
        if let Some(s) = s {
            (s.seconds, s.at) = (r.frames as f64 / f64::from(r.rate.max(1)), now());
            // If the app should end now, it is found again.
            store(NAME_KEY, &s.name);
        }
    });
    ABOUT.set(about(r));
}

/// Once a second while the page is seen, together with its other figures: so the page is drawn once for all of them.
pub fn refresh() {
    let text = ABOUT.take();
    if !text.is_empty() && !BUSY.get() && SESSION.with_borrow(Option::is_some) {
        text_of("recStatus", &text);
    }
}

/// The file is complete: show it, and ask where to keep it.
fn finished(r: Report) {
    let Some(s) = SESSION.take() else { return };
    wave::records(false);
    let recorded = r.frames > 0;
    if recorded {
        store(NAME_KEY, &s.name);
        store(ABOUT_KEY, &about(&r));
        let overview = s.recording.overview();
        if let Err(e) = std::fs::write(path(PICTURE), overview.to_bytes()) {
            toast(&format!("The recording's picture cannot be kept: {e}"), "warn");
        }
    }
    if let Some(e) = &r.error {
        toast(&format!("Recording stopped: {e}"), "error");
    } else if !recorded {
        toast("Nothing was played, so nothing is recorded.", "info");
    }
    BUSY.set(false);
    sync();
    show_take();
    hint();
    if recorded {
        save_file();
    }
}

fn read_picture() -> Overview {
    // Without one the line is empty; the sound is what counts.
    std::fs::read(path(PICTURE)).map(|b| Overview::from_bytes(&b)).unwrap_or_default()
}

/// The last recording, as far as there is one.
fn show_take() {
    let Some(name) = stored(NAME_KEY) else { return };
    let overview = read_picture();
    // Not known if the app ended meanwhile.
    let about = stored(ABOUT_KEY).unwrap_or_else(|| "Complete as far as it went".into());
    text_of("recTakeName", &name);
    let peak = overview.peak();
    text_of("recTakeAbout", &if peak > 0.0 { format!("{about} · peak {} dB", fix(20.0 * f64::from(peak).log10(), 1)) } else { about });
    // macOS has no decoder for Ogg.
    let plays = ![".ogg", ".opus"].iter().any(|e| name.ends_with(e));
    let button = id("recPlayBtn");
    button.set("disabled", !plays);
    button.call("setAttribute", args!["title", if plays { "Play the recording as it is, without effects" } else { "macOS cannot play Ogg files. Save it, and use another player" }]);
    wave::take(overview);
}

/// Lets the window ask where to keep it.
fn save_file() {
    let Some(name) = stored(NAME_KEY) else { return };
    let file = match webish::files::on_disk(&path(FILE), &name, "") {
        Ok(f) => J(f),
        Err(e) => return toast(&format!("The recording cannot be read: {e}"), "error"),
    };
    let urls = win().get("URL");
    let (url, link) = (urls.call("createObjectURL", args![&file]), create("a"));
    link.set("href", url.text());
    link.set("download", name);
    link.call("click", &[]);
    urls.call("revokeObjectURL", args![&url]);
}

fn toggle() {
    if BUSY.get() {
        return;
    }
    if SESSION.with_borrow(|s| s.as_ref().map(|s| s.recording.stop())).is_some() {
        BUSY.set(true);
    } else if let Err(e) = start() {
        hint();
        toast(&format!("Recording failed: {e}"), "error");
    }
    sync();
}

// --- The last recording, played ---

fn show_playing(on: bool) {
    id("recPlayBtn").call("setAttribute", args!["aria-pressed", if on { "true" } else { "false" }]);
}

/// The line on its picture.
fn show_head() {
    wave::head(PLAYER.with_borrow(|p| p.as_ref().and_then(|p| {
        let length = p.deck.length();
        (length > 0.0 && !p.deck.ended()).then(|| (p.deck.at() / length, if p.deck.playing() { 1.0 / length } else { 0.0 }))
    })));
}

fn stop_playing() {
    TURN.set(TURN.get() + 1);
    if let Some(p) = PLAYER.take() {
        p.deck.pause();
        p.deck.unload();
        p.service.send(Event::Enable(false));
    }
    show_playing(false);
    wave::head(None);
}

fn play() -> Result<(), String> {
    if PLAYER.with_borrow(Option::is_none) {
        let name = stored(NAME_KEY).ok_or("there is no recording")?;
        let file = webish::files::on_disk(&path(FILE), &name, "").map_err(|e| e.to_string())?;
        let bytes = webish::files::shared(&file).ok_or("it cannot be read")?;
        let deck = Deck::new();
        deck.load(bytes, &name)?;
        let (service, mut reports) = sound::take(deck.clone()).ok_or("there is no sound engine in this run")?;
        service.send(Event::Enable(true));
        PLAYER.set(Some(Player { deck, service }));
        spawn(async move {
            while let Some(r) = reports.next().await {
                if let mac_core::follow::Status::Error(e) = r.status {
                    super::toast::show(&format!("Playback: {e}"), "error", Some("playerErrorToast"));
                }
            }
        });
    }
    PLAYER.with_borrow(|p| {
        if let Some(p) = p {
            if p.deck.ended() {
                p.deck.seek(0.0);
            }
            p.deck.play();
            p.service.send(Event::Playing);
        }
    });
    show_playing(true);
    let turn = TURN.get() + 1;
    TURN.set(turn);
    show_head();
    spawn(async move {
        for look in 1.. {
            sleep(250).await;
            if TURN.get() != turn {
                return;
            }
            let (ended, failed) = PLAYER.with_borrow(|p| p.as_ref().map_or((true, None), |p| (p.deck.ended(), p.deck.error())));
            if let Some(e) = failed {
                toast(&format!("Playback: {e}"), "error");
            }
            if ended {
                // The file is let go, and the output with it.
                return stop_playing();
            }
            // The line goes by itself; now and then it is put right.
            if look % 8 == 1 {
                show_head();
            }
        }
    });
    Ok(())
}

fn pause() {
    TURN.set(TURN.get() + 1);
    PLAYER.with_borrow(|p| {
        if let Some(p) = p {
            p.deck.pause();
        }
    });
    show_playing(false);
    show_head();
}

fn playing() -> bool {
    PLAYER.with_borrow(|p| p.as_ref().is_some_and(|p| p.deck.playing()))
}

/// What the system tells: sleep, waking.
pub fn system(event: Event) {
    PLAYER.with_borrow(|p| {
        if let Some(p) = p {
            p.service.send(event);
        }
    });
}

fn from(share: f64) {
    if id("recPlayBtn").bool("disabled") {
        return;
    }
    let done = if playing() { Ok(()) } else { play() };
    if let Err(e) = done {
        return toast(&format!("The recording cannot be played: {e}"), "error");
    }
    PLAYER.with_borrow(|p| {
        if let Some(p) = p {
            p.deck.seek(share.clamp(0.0, 1.0) * p.deck.length());
        }
    });
    show_head();
}

pub fn init() {
    if !id("recToggleBtn").some() {
        return;
    }
    for (name, key) in [("recFormatSelect", FORMAT_KEY), ("recSourceSelect", SOURCE_KEY)] {
        let select = id(name);
        if let Some(saved) = stored(key).filter(|s| select.find(&format!("option[value=\"{s}\"]")).some()) {
            select.set("value", saved);
        }
        select.on("change", move |_| {
            store(key, &value_of(name));
            wave::source(if spatial() { 2 } else { 0 });
            sync();
            hint();
        });
    }
    wave::source(if spatial() { 2 } else { 0 });
    id("recToggleBtn").on("click", |_| toggle());
    id("recSaveBtn").on("click", |_| save_file());
    id("recPlayBtn").on("click", |_| {
        if playing() {
            return pause();
        }
        if let Err(e) = play() {
            toast(&format!("The recording cannot be played: {e}"), "error");
        }
    });
    id("recTakeWave").on("click", |e| {
        let r = id("recTakeWave").call("getBoundingClientRect", &[]);
        from((e.f64("clientX") - r.f64("left")) / r.f64("width").max(1.0));
    });
    if stored(NAME_KEY).is_some() && !path(FILE).exists() {
        for key in [NAME_KEY, ABOUT_KEY] {
            win().get("localStorage").call("removeItem", args![key]);
        }
    }
    show_take();
    sync();
    hint();
}

/// The Capture page is seen: what was hidden has a size now.
pub fn seen() {
    sync();
    hint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!((clock(63), clock(3723)), ("1:03".into(), "1:02:03".into()));
        let r = Report { frames: 96_000, rate: 48_000, bytes: 1_440_000, ..Default::default() };
        assert_eq!(about(&r), "0:02 · 1.4 MB · 48 kHz");
        assert_eq!(about(&Report::default()), "0:00 · 0.0 MB · 0 kHz");
        assert_eq!(extension("flac:24"), "flac");
    }

    /// Against what the encoders really write, as far as that does not depend on the music.
    #[test]
    fn a_minute_has_its_size() {
        assert!((a_minute("wav:16", 48000.0) - 11.52).abs() < 1e-9 && (a_minute("mp3:320", 48000.0) - 2.4).abs() < 1e-9);
        assert!((a_minute("flac:24", 48000.0) - 10.368).abs() < 1e-9 && (a_minute("ogg:8", 44100.0) - 1.92).abs() < 1e-9);
    }
}
