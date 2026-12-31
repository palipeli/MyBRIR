//! Controls of the recorder on the Live page. `mac_core::record` does the work on a thread of its own:
//! it gets what comes in before gain and effects, from the live input or the Spatial player, and
//! writes the file as it goes. The window asks where to keep it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_channel::mpsc;
use futures_util::StreamExt;
use mac_core::record::{Recording, Report};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Document, Element, Window};

use crate::app::{live, sound};
use crate::dom::{self, call_method, reflect_get, reflect_set};

const SOURCE_KEY: &str = "mybrirRecordSource";
const FORMAT_KEY: &str = "mybrirRecordFormat";
/// Name of the recording on disk; also there after a crash.
const NAME_KEY: &str = "mybrirRecording";
/// Its file in the app's folder; the next recording replaces it.
const FILE: &str = "recording";

struct Session {
    recording: Recording,
    name: String,
    spatial: bool,
}

struct Recorder {
    window: Window,
    doc: Document,
    button: Element,
    source: Element,
    format: Element,
    save: Element,
    status: Element,
    session: RefCell<Option<Session>>,
    busy: Cell<bool>,
}

thread_local!(static RECORDER: RefCell<Option<Rc<Recorder>>> = const { RefCell::new(None) });

/// Of the Spatial player's own preamp, which its recording gets.
pub fn set_gain(gain: f32) {
    RECORDER.with_borrow(|r| {
        let Some(Ok(session)) = r.as_ref().map(|r| r.session.try_borrow()) else { return };
        if let Some(s) = session.as_ref().filter(|s| s.spatial) {
            s.recording.set_gain(gain);
        }
    });
}

/// Before the app ends: the file is completed.
pub fn end() {
    let session = RECORDER.with_borrow(|r| r.as_ref().and_then(|r| r.session.take()));
    drop(session);
}

fn path() -> std::path::PathBuf {
    webish::files::folder().join(FILE)
}

/// "1:02:03" or "2:03".
fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn status_line(frames: f64, rate: f64, bytes: f64) -> String {
    let seconds = if rate > 0.0 { frames / rate } else { 0.0 };
    format!("{} · {:.1} MB · {} kHz", clock(seconds as u64), bytes / 1e6, rate / 1000.0)
}

/// File extension of a format id such as "flac:24".
fn extension(format: &str) -> &str {
    format.split_once(':').map_or(format, |(codec, _)| codec)
}

fn file_name(format: &str) -> String {
    let d = js_sys::Date::new_0();
    format!(
        "Recording {}-{:02}-{:02} {:02}.{:02}.{:02}.{}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds(),
        extension(format)
    )
}

impl Recorder {
    fn toast(&self, message: &str, kind: &str) {
        let _ = call_method(&dom::window_js(&self.window), "showToast", &[message.into(), kind.into()]);
    }

    fn stored(&self, key: &str) -> Option<String> {
        self.window.local_storage().ok().flatten()?.get_item(key).ok().flatten()
    }

    fn store(&self, key: &str, value: &str) {
        if let Ok(Some(storage)) = self.window.local_storage() {
            let _ = storage.set_item(key, value);
        }
    }

    fn sync(&self) {
        let on = self.session.borrow().is_some();
        self.button.set_text_content(Some(if on { "Stop recording" } else { "Record" }));
        let _ = self.button.set_attribute("aria-pressed", if on { "true" } else { "false" });
        reflect_set(&self.button.clone().into(), "disabled", &self.busy.get().into());
        for select in [&self.format, &self.source] {
            reflect_set(select, "disabled", &(on || self.busy.get()).into());
        }
        let _ = self.save.class_list().toggle_with_force("hidden", on || self.stored(NAME_KEY).is_none());
        // The rail's Live dot; not while saving.
        let recording = on && !self.busy.get();
        let _ = call_method(&dom::window_js(&self.window), "setLiveRecording", &[recording.into()]);
    }

    fn start(self: &Rc<Self>) -> Result<(), String> {
        let format = dom::str_prop(&self.format.clone().into(), "value");
        let spatial = dom::str_prop(&self.source, "value") == "spatial";
        if !spatial && !live::active() {
            return Err("start live input first: it is what gets the sound of other apps".into());
        }
        let [input, _, player] = sound::scopes();
        let (scope, gain) = if spatial { (player, 10f64.powf(crate::spatial::preamp_db() / 20.0) as f32) } else { (input, 1.0) };
        let (tell, mut reports) = mpsc::unbounded();
        std::fs::create_dir_all(webish::files::folder()).map_err(|e| e.to_string())?;
        let recording = Recording::start(scope, &format, path(), gain, move |r| drop(tell.unbounded_send(r)))?;
        self.session.replace(Some(Session { recording, name: file_name(&format), spatial }));
        self.status.set_text_content(Some(if spatial { "Ready: records while the Spatial player plays" } else { "Ready: records while something plays" }));
        let r = self.clone();
        spawn_local(async move {
            while let Some(report) = reports.next().await {
                if report.done {
                    return r.finished(report);
                }
                r.progress(&report);
            }
        });
        Ok(())
    }

    fn progress(&self, report: &Report) {
        if let Some(session) = self.session.borrow().as_ref() {
            self.store(NAME_KEY, &session.name);
        }
        if !self.busy.get() {
            self.status.set_text_content(Some(&line(report)));
        }
    }

    /// The file is complete: offer it.
    fn finished(&self, report: Report) {
        let Some(session) = self.session.take() else { return };
        let recorded = report.frames > 0;
        if recorded {
            self.store(NAME_KEY, &session.name);
            self.status.set_text_content(Some(&format!("{} · {}", session.name, line(&report))));
        } else {
            self.status.set_text_content(Some("Nothing recorded"));
        }
        if let Some(error) = &report.error {
            self.toast(&format!("Recording stopped: {error}"), "error");
        } else if recorded {
            self.toast(&format!("Recorded {}", session.name), "success");
        }
        self.busy.set(false);
        self.sync();
        if recorded {
            self.save_file();
        }
    }

    /// Let the window ask where to keep the recording on disk.
    fn save_file(&self) {
        let Some(name) = self.stored(NAME_KEY) else { return };
        let file = match webish::files::on_disk(&path(), &name, "") {
            Ok(file) => file,
            Err(e) => return self.toast(&format!("The recording cannot be read: {e}"), "error"),
        };
        let urls = reflect_get(&dom::window_js(&self.window), "URL");
        let (Some(url), Ok(link)) = (call_method(&urls, "createObjectURL", &[file]), self.doc.create_element("a")) else { return };
        let _ = link.set_attribute("href", &url.as_string().unwrap_or_default());
        let _ = link.set_attribute("download", &name);
        let _ = call_method(&link.into(), "click", &[]);
        let _ = call_method(&urls, "revokeObjectURL", &[url]);
    }

    fn toggle(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        // Not borrowed while a new one starts.
        let stops = self.session.borrow().as_ref().map(|s| s.recording.stop()).is_some();
        if stops {
            self.busy.set(true);
            self.status.set_text_content(Some("Saving…"));
        } else if let Err(e) = self.start() {
            self.status.set_text_content(Some("Not recording"));
            self.toast(&format!("Recording failed: {e}"), "error");
        }
        self.sync();
    }
}

fn line(r: &Report) -> String {
    status_line(r.frames as f64, r.rate as f64, r.bytes as f64)
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let id = |i: &str| dom::by_id(&doc, i);
    let (Some(button), Some(source), Some(format), Some(save), Some(status)) =
        (id("recToggleBtn"), id("recSourceSelect"), id("recFormatSelect"), id("recSaveBtn"), id("recStatus"))
    else {
        return;
    };
    let recorder = Rc::new(Recorder {
        window: window.clone(),
        doc: doc.clone(),
        button,
        source,
        format,
        save,
        status,
        session: RefCell::new(None),
        busy: Cell::new(false),
    });
    for (select, key) in [(&recorder.format, FORMAT_KEY), (&recorder.source, SOURCE_KEY)] {
        if let Some(saved) = recorder.stored(key) {
            if let Ok(Some(_)) = select.query_selector(&format!("option[value=\"{saved}\"]")) {
                reflect_set(select, "value", &saved.into());
            }
        }
        let (r, s) = (recorder.clone(), select.clone());
        dom::on_simple(select, "change", move || r.store(key, &dom::str_prop(&s, "value")));
    }
    let r = recorder.clone();
    dom::on_simple(&recorder.button.clone().into(), "click", move || r.toggle());
    let r = recorder.clone();
    dom::on_simple(&recorder.save.clone().into(), "click", move || r.save_file());
    recorder.sync();
    RECORDER.set(Some(recorder));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(clock(63), "1:03");
        assert_eq!(clock(3723), "1:02:03");
        assert_eq!(status_line(96_000.0, 48_000.0, 1_440_000.0), "0:02 · 1.4 MB · 48 kHz");
        assert_eq!(status_line(0.0, 0.0, 0.0), "0:00 · 0.0 MB · 0 kHz");
        assert_eq!(extension("flac:24"), "flac");
    }
}
