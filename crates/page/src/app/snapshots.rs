//! Settings, "Backup": snapshots of the whole configuration in the app, and backup files. What they consist of is in `vault.rs`;
//! here it is taken from the page, brought back into the page that runs, and shown.

use std::{cell::{Cell, RefCell}, collections::BTreeMap, path::PathBuf};

use futures_channel::oneshot;
use webish::{dom::{self, Wish}, files as kept};

use super::{ash_data, ash_synth, brir, engine, files, live, persist, settings, undo, vault::{self, Backup, Listed, Manifest, Snapshot, Store, Summary}};
use crate::{args, arr, html::escape, js::*, obj};

/// Of the snapshots that the app makes before it brings back another state.
const AUTOMATIC: usize = 3;
/// Selects that keep their choice by themselves.
const CHOICES: [(&str, &str); 3] = [("mybrirSpectrumDetail", "spectrumDetailSelect"), ("mybrirRecordSource", "recSourceSelect"), ("mybrirRecordFormat", "recFormatSelect")];

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// What the selects show if nothing was chosen.
    static FIRST: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

type Res<T> = Result<T, String>;

fn told(e: wasm_bindgen::JsValue) -> String {
    message(&e)
}

fn store() -> Res<Store> {
    Store::open(&kept::kept().ok_or("this copy of the app keeps nothing")?)
}

/// Off the page's thread: files are read and summed up there.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new().name("backup".into()).spawn(move || {
        let _ = tx.send(work());
    }).map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "the work on the files ended early".to_string())?
}

fn version() -> String {
    doc().find(".rail-logo").at("dataset.name").text().replace("MyBRIR ", "")
}

/// Local time: year, month, day, hour, minute.
fn clock(ms: f64) -> [u32; 5] {
    let d = js_sys::Date::new(&ms.into());
    [d.get_full_year(), d.get_month() + 1, d.get_date(), d.get_hours(), d.get_minutes()]
}

fn date(ms: f64) -> String {
    let [y, m, d, h, min] = clock(ms);
    format!("{y}-{m:02}-{d:02} {h:02}:{min:02}")
}

fn setting(key: &str) -> Option<String> {
    win().get("localStorage").call("getItem", args![key]).0.as_string()
}

/// The text of what a select has chosen.
fn chosen(select: &str) -> String {
    let el = id(select);
    let value = el.str("value");
    el.get("options").iter().find(|o| o.str("value") == value).map_or(String::new(), |o| o.str("textContent").trim().into())
}

fn summary() -> Summary {
    let s = state();
    Summary {
        room: ash_data::own_room().map_or_else(|| chosen("ashSpaceSelect"), |r| r.str("name")),
        listener: if value_of("ashListenerTypeSelect") == "user_sofa" { "User SOFA".into() } else { chosen("ashListenerSelect") },
        brir: if s.bool("brirLoaded") { s.str("brirFileName") } else { String::new() },
        effects: s.at("preset.pipeline").iter().filter(|s| s.str("name") != "Section").count() as u32,
    }
}

/// Everything as it is now, into the store. Not in its list yet.
async fn take(store: &Store, name: &str, auto: bool) -> Res<Snapshot> {
    let current = undo::current().await.map_err(told)?;
    let blob = current.get("brirBlobId").0.as_string();
    // Without the steps of undo: they are the way here, not the state.
    let history = obj! { "undo" => arr![], "redo" => arr![], "current" => current, "savedAt" => 0 };
    let mut bytes = Vec::new();
    kept::pack(&history.0, &mut bytes);
    let mut from: Vec<(&str, String, PathBuf)> = vault::VALUES.iter().filter(|v| v.1 != vault::HISTORY)
        .map(|(t, k)| (*t, k.to_string())).chain(blob.map(|b| (vault::BLOBS, b)))
        .filter_map(|(t, k)| kept::path_of(vault::DB, t, &k).filter(|p| p.exists()).map(|p| (t, k, p))).collect();
    // Now, in one go: what the page writes from here on is not in it.
    let mut taken = Vec::new();
    for (n, (table, key, path)) in from.drain(..).enumerate() {
        taken.push((table, key, store.clone_in(&path, n)?));
    }
    let mut keys = BTreeMap::new();
    for key in vault::SETTINGS {
        if let Some(text) = setting(key) {
            keys.insert(key.to_string(), if key == vault::LIVE { live_input(&text, None) } else { text });
        }
    }
    let made = js_sys::Date::now();
    let mut s = Snapshot {
        version: vault::VERSION, id: format!("{made:.0}-{:.0}", js_sys::Math::random() * 1e6), name: name.into(), made, app: version(), auto,
        summary: summary(), settings: keys, files: Vec::new(),
    };
    let store = store.clone();
    aside(move || {
        s.files.push(store.add_bytes(&bytes, "kv", vault::HISTORY)?);
        for (table, key, path) in taken {
            s.files.push(store.add(&path, table, &key)?);
        }
        s.check().map(|_| s)
    }).await
}

/// The entry of live input with whether it runs, or without.
fn live_input(text: &str, runs: Option<bool>) -> String {
    let prefs = parse_json(text).ok().filter(J::truthy).unwrap_or_else(J::object);
    match runs {
        Some(on) => prefs.set("liveWasActive", on),
        None => prefs.delete("liveWasActive"),
    }
    prefs.json()
}

/// What would make the page or the sound stumble, in a state that comes from a file.
fn sound_state(store: &Store, s: &Snapshot) -> Res<()> {
    let read = |part: &vault::Part| kept::on_disk(&store.file(&part.hash), "", "").ok().and_then(|f| kept::shared(&f));
    let part = s.part("kv", vault::HISTORY).ok_or("the effects are missing in it")?;
    let bytes = read(part).ok_or("the effects cannot be read")?;
    let history = kept::unpack(&mut (*bytes).as_ref(), None).map(J).ok_or("the effects are damaged")?;
    let now = history.get("current");
    let preset = now.at("j.preset");
    if !now.get("j").truthy() || preset.truthy() && app_core::parsers::preset_load_transform(&preset.value()).is_err() {
        return Err("the effects are damaged".into());
    }
    let Some(blob) = now.get("brirBlobId").0.as_string() else { return Ok(()) };
    let lengths: Vec<f64> = now.get("chLens").iter().map(|n| n.number()).collect();
    let part = s.part(vault::BLOBS, &blob).ok_or("the BRIR is missing in it")?;
    let bytes = read(part).ok_or("the BRIR cannot be read")?;
    // One buffer of samples: its kind, its length, then the channels one after the other.
    let samples = (*bytes).as_ref().get(9..).unwrap_or_default();
    let same = lengths.len() >= 2 && lengths.len() <= 64 && lengths.iter().all(|&n| n == lengths[0] && n >= 1.0 && n.fract() == 0.0);
    if !same || (*bytes).as_ref().first() != Some(&7) || lengths.iter().sum::<f64>() * 4.0 != samples.len() as f64 {
        return Err("the BRIR is damaged".into());
    }
    if samples.chunks_exact(4).any(|b| !f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_finite()) {
        return Err("the BRIR has samples that are no numbers".into());
    }
    Ok(())
}

/// The page and its sound become `s`; what was there before is a snapshot of its own.
async fn bring_back(store: &Store, s: &Snapshot) -> Res<()> {
    // A generation or the blind test has settings of its own meanwhile.
    if undo::paused() {
        return Err("a room is being generated, or a blind test is running. Please try again after that".into());
    }
    // The other things that come from a file are looked at where they are used.
    sound_state(store, s)?;
    let before = take(store, "Before restore", true).await?;
    store.save(&before)?;
    let mut wanted: BTreeMap<String, Option<String>> = vault::SETTINGS.iter().map(|k| (k.to_string(), s.settings.get(*k).cloned())).collect();
    // Live input goes on, or not, as it does now.
    let runs = live::prefs().bool("liveWasActive");
    wanted.insert(vault::LIVE.into(), Some(live_input(s.settings.get(vault::LIVE).map_or("{}", |t| t), Some(runs))));
    let (st, snap) = (store.clone(), s.clone());
    aside(move || st.stage(&snap, wanted)).await?;
    if undo::paused() {
        return Err("a room is being generated. Please try again after that".into());
    }
    // From here to the end of `reload`'s first turn nothing else runs in the page.
    let hold = undo::Held::new();
    let exchanged = store.exchange();
    reload().await;
    drop(hold);
    exchanged.map_err(|e| format!("not everything could be put in its place: {e}. The rest follows at the next start of the app"))?;
    let st = store.clone();
    aside(move || st.keep_automatic(AUTOMATIC).and_then(|_| st.tidy())).await
}

/// Reads again what is read at the start, in the same order.
async fn reload() {
    ash_synth::cancel_auto();
    ash_synth::forget();
    brir::unload();
    undo::clear();
    persist::forget_uploads();
    settings::read_again();
    super::auto_eq::read_again();
    live::read_again();
    for (i, (key, select)) in CHOICES.into_iter().enumerate() {
        id(select).set("value", setting(key).unwrap_or_else(|| FIRST.with_borrow(|f| f[i].clone())));
        persist::announce(&id(select));
    }
    undo::restore().await;
    files::refresh_all();
    undo::keep();
    engine::schedule();
}

// ---- what the buttons do ----

/// One at a time; meanwhile the buttons are off and `what` is shown.
fn run(what: &str, work: impl std::future::Future<Output = Res<Option<String>>> + 'static) {
    if BUSY.replace(true) {
        return;
    }
    busy(Some(what));
    spawn(async move {
        let done = work.await;
        BUSY.set(false);
        busy(None);
        show();
        match done {
            Ok(Some(text)) => toast(&text, "success"),
            Ok(None) => {}
            Err(e) => {
                toast(&format!("Not done: {e}."), "error");
                text_of("backupStatus", &format!("Not done: {e}."));
            }
        }
    });
}

fn busy(what: Option<&str>) {
    text_of("backupStatus", what.unwrap_or_default());
    for b in doc().all("#settingsBackup button, #settingsBackup input") {
        b.set("disabled", what.is_some());
    }
    id("backupRestoreLabel").class("off", what.is_some());
}

fn create() {
    let name = value_of("snapshotName").trim().chars().take(120).collect::<String>();
    run("Making a snapshot…", async move {
        let store = store()?;
        let name = if name.is_empty() { format!("Snapshot of {}", date(js_sys::Date::now())) } else { name };
        let s = take(&store, &name, false).await?;
        store.save(&s)?;
        id("snapshotName").set("value", "");
        Ok(Some(format!("Snapshot made: {name}")))
    });
}

fn find(store: &Store, which: &str) -> Res<Snapshot> {
    store.list().0.into_iter().find(|s| s.id == which).ok_or("this snapshot is not there any more".into())
}

fn restore(which: String) {
    run("Restoring…", async move {
        let store = store()?;
        let s = find(&store, &which)?;
        bring_back(&store, &s).await?;
        Ok(Some(format!("Restored: {}. What was there before is in the list, as “Before restore”.", s.name)))
    });
}

fn rename(which: String) {
    run("", async move {
        let store = store()?;
        let mut s = find(&store, &which)?;
        let Some(name) = win().ask("prompt", args!["Name of the snapshot", s.name.as_str()]).await.map_err(told)?.0.as_string() else { return Ok(None) };
        let name: String = name.trim().chars().take(120).collect();
        if !name.is_empty() && name != s.name {
            s.name = name;
            // One with a name of its own is the user's now, and stays.
            s.auto = false;
            store.save(&s)?;
        }
        Ok(None)
    });
}

fn delete(which: String) {
    run("", async move {
        let store = store()?;
        let s = find(&store, &which)?;
        if !win().ask("confirm", args![format!("Delete the snapshot “{}” of {}? This cannot be undone.", s.name, date(s.made))]).await.map_err(told)?.truthy() {
            return Ok(None);
        }
        aside(move || store.remove(&which)).await?;
        Ok(Some(format!("Deleted the snapshot {}", s.name)))
    });
}

fn back_up() {
    let (all, presets) = (checked("backupSnapshots"), checked("backupPresets"));
    run("Making the backup…", async move {
        let store = store()?;
        let mut m = Manifest::new(&version(), js_sys::Date::now(), take(&store, "Backup", false).await?);
        m.datasets = ash_data::downloaded();
        let library = kept::path_of(vault::DB, "kv", vault::LIBRARY).filter(|p| presets && p.exists());
        let folder = kept::folder();
        let to = folder.join("backup.new");
        let (st, made) = (store.clone(), to.clone());
        aside(move || {
            if all {
                let (good, bad) = st.list();
                if let Some(e) = bad.first() {
                    return Err(format!("{e}. Delete it, or make the backup without snapshots"));
                }
                m.snapshots = good;
            }
            if let Some(path) = library {
                m.presets = Some(st.add(&st.clone_in(&path, 0)?, "kv", vault::LIBRARY)?);
            }
            vault::write_backup(&st, &m, &made).and_then(|_| st.tidy()).inspect_err(|_| {
                let _ = std::fs::remove_file(&made);
            })
        }).await?;
        let [y, m, d, ..] = clock(js_sys::Date::now());
        let name = format!("MyBRIR {y}-{m:02}-{d:02}.mybrirbackup");
        // Mapped: it is gone from the disk with its last use.
        let file = kept::on_disk(&to, &name, "application/x-tar").map_err(|e| e.to_string());
        let _ = std::fs::remove_file(&to);
        dom::wish(Wish::Save(name, file?));
        Ok(None)
    });
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// How many presets are in the store's file of them.
fn presets(store: &Store, m: &Manifest) -> Res<Option<J>> {
    let Some(p) = &m.presets else { return Ok(None) };
    let file = kept::on_disk(&store.file(&p.hash), "", "").ok().and_then(|f| kept::shared(&f)).ok_or("its presets cannot be read")?;
    let record = kept::unpack(&mut (*file).as_ref(), None).map(J).ok_or("its presets are damaged")?;
    for e in record.get("entries").iter() {
        if e.str("id").is_empty() || app_core::parsers::preset_load_transform(&e.get("preset").value()).is_err() {
            return Err("its presets are damaged".into());
        }
    }
    Ok(Some(record))
}

fn restore_file(file: J) {
    run("Checking the file…", async move {
        let store = store()?;
        let bytes = kept::shared(&file.0).ok_or("the file cannot be read")?;
        let (st, b) = (store.clone(), bytes.clone());
        let name = file.str("name");
        let backup = aside(move || {
            // Checked as a whole before the first thing is written, and then only into the store.
            let backup = Backup::read((*b).as_ref())?;
            backup.take_in((*b).as_ref(), &st)?;
            Ok(backup)
        }).await.map_err(|e| format!("{name} was not used, {e}"))?;
        let m = &backup.manifest;
        let result = async {
            sound_state(&store, &m.current)?;
            for s in &m.snapshots {
                sound_state(&store, s)?;
            }
            let library = presets(&store, m)?;
            let mut with = Vec::new();
            if !m.snapshots.is_empty() {
                with.push(count(m.snapshots.len(), "snapshot"));
            }
            if let Some(l) = &library {
                with.push(count(l.get("entries").len(), "preset"));
            }
            let extra = if with.is_empty() { String::new() } else { format!(" Its {} are added to yours.", with.join(" and ")) };
            let question = format!("Restore the backup of {}, made with MyBRIR {}? It has {}. {}.{extra} What is there now is kept as the snapshot “Before restore”.", date(m.made), m.app, count(m.current.summary.effects as usize, "effect"), describe(&m.current.summary));
            if !win().ask("confirm", args![question]).await.map_err(told)?.truthy() {
                return Ok(None);
            }
            text_of("backupStatus", "Restoring…");
            let mine = store.list().0;
            for s in m.snapshots.iter().filter(|s| !mine.iter().any(|o| o.id == s.id)) {
                store.save(s)?;
            }
            bring_back(&store, &m.current).await?;
            if let Some(l) = library {
                win().ask("mergePresetLibrary", args![l]).await.map_err(told)?;
            }
            let missing = m.datasets.iter().filter(|d| !ash_data::downloaded().contains(d)).count();
            let later = if missing > 0 { format!(" {} of its downloads are not on this Mac; they are loaded when needed.", missing) } else { String::new() };
            Ok(Some(format!("Restored the backup of {}.{later}", date(m.made))))
        }.await;
        let st = store.clone();
        aside(move || st.tidy()).await?;
        result
    });
}

// ---- the list ----

fn describe(s: &Summary) -> String {
    // The room's name without its reverberation time.
    let room = s.room.split(" (RT60").next().unwrap_or_default();
    [("Room", room), ("Listener", &s.listener), ("BRIR", &s.brir)].iter().filter(|p| !p.1.is_empty()).map(|(what, text)| format!("{what}: {text}")).collect::<Vec<_>>().join(" · ")
}

fn row(s: &Snapshot) -> String {
    let button = |act: &str, name: &str, title: &str| format!(r#"<button type="button" class="lg-btn" data-snap="{act}" data-id="{}" title="{title}">{name}</button>"#, s.id);
    let (name, about) = (escape(&s.name), escape(&describe(&s.summary)));
    format!(
        r#"<div class="snap"><div class="snap-text"><b title="{name}">{name}</b><span>{}{} · {}</span><span title="{about}">{about}</span></div>{}{}{}</div>"#,
        date(s.made), if s.auto { " · made by the app" } else { "" }, count(s.summary.effects as usize, "effect"),
        button("restore", "Restore", "The whole app goes back to it. What is there now is kept as a snapshot"),
        button("rename", "Rename", "Give it another name"), button("delete", "Delete", "Asks first"),
    )
}

/// The list is read from the disk each time: there is nothing of it in memory while nobody sees it.
pub fn show() {
    let (list, bad): Listed = store().map_or_else(|_| (Vec::new(), Vec::new()), |s| s.list());
    let mut html: String = list.iter().map(row).collect();
    for e in bad {
        html += &format!(r#"<p class="snap-bad">{}</p>"#, escape(&e));
    }
    if html.is_empty() {
        html = r#"<p class="snap-none">No snapshots yet.</p>"#.into();
    }
    id("snapshotList").set("innerHTML", html);
}

pub fn hide() {
    let list = id("snapshotList");
    if !list.str("textContent").is_empty() {
        list.set("textContent", "");
    }
    let status = id("backupStatus");
    if !status.str("textContent").is_empty() {
        status.set("textContent", "");
    }
}

pub fn init() {
    FIRST.set(CHOICES.iter().map(|c| value_of(c.1)).collect());
    id("snapshotCreate").on("click", |_| create());
    id("snapshotName").on("keydown", |e| if e.str("key") == "Enter" {
        create();
    });
    id("backupSave").on("click", |_| back_up());
    files::file_input("backupFile", |files| restore_file(files.idx(0)));
    id("snapshotList").on("click", |e| {
        let b = e.get("target").call("closest", args!["[data-snap]"]);
        let which = b.at("dataset.id").text();
        match b.at("dataset.snap").text().as_str() {
            "restore" => restore(which),
            "rename" => rename(which),
            "delete" => delete(which),
            _ => {}
        }
    });
}

/// Before anything is read: a state that was being brought back when the app ended.
pub fn finish() {
    let Some(folder) = kept::kept() else { return };
    if let Err(e) = vault::finish(&folder) {
        after(1500, move || toast(&format!("A state that was being restored could not be put in its place: {e}."), "error"));
    }
}
