//! What survives a reload: settings (localStorage), and files, undo history and
//! caches (IndexedDB `pubicBriqPersistV1`).

use std::{cell::RefCell, rc::Rc};

use futures_util::lock::Mutex;
use rexie::{ObjectStore, Rexie, TransactionMode};
use wasm_bindgen::JsValue;

use super::{brir, cores, files, state::sample_rate};
use crate::{args, arr, js::*, obj};

const SETTINGS_KEY: &str = "pubic.settings.v1";

thread_local! {
    static DB: RefCell<Option<Rc<Rexie>>> = const { RefCell::new(None) };
    static DB_LOCK: Rc<Mutex<()>> = Rc::default();
}

fn failed(e: rexie::Error) -> JsValue {
    error(&format!("IndexedDB: {e:?}"))
}

async fn open() -> R<Rc<Rexie>> {
    if let Some(db) = DB.with_borrow(Clone::clone) {
        return Ok(db);
    }
    let lock = DB_LOCK.with(Rc::clone);
    let _guard = lock.lock().await;
    if let Some(db) = DB.with_borrow(Clone::clone) {
        return Ok(db);
    }
    let db = Rc::new(
        Rexie::builder(super::vault::DB)
            .version(1)
            .add_object_store(ObjectStore::new("kv"))
            .add_object_store(ObjectStore::new("files"))
            .add_object_store(ObjectStore::new("brirBlobs"))
            .build()
            .await
            .map_err(failed)?,
    );
    DB.set(Some(db.clone()));
    Ok(db)
}

async fn open_tx(store: &str, mode: TransactionMode) -> R<rexie::Transaction> {
    let db = open().await?;
    match db.transaction(&[store], mode) {
        Ok(tx) => Ok(tx),
        Err(_) => {
            DB.set(None);
            open().await?.transaction(&[store], mode).map_err(failed)
        }
    }
}

/// `null` if there is none, or no database.
pub async fn get(store: &str, key: &str) -> J {
    let read = async {
        let tx = open_tx(store, TransactionMode::ReadOnly).await?;
        let value = tx.store(store).map_err(failed)?.get(key.into()).await.map_err(failed)?;
        tx.done().await.map_err(failed)?;
        R::Ok(J(value.unwrap_or(JsValue::NULL)))
    };
    read.await.unwrap_or(NULL)
}

/// Storing null deletes.
pub async fn put(store: &str, key: &str, value: &J) -> R<()> {
    let tx = open_tx(store, TransactionMode::ReadWrite).await?;
    let table = tx.store(store).map_err(failed)?;
    if value.some() {
        table.put(&value.0, Some(&key.into())).await.map_err(failed)?;
    } else {
        table.delete(key.into()).await.map_err(failed)?;
    }
    tx.done().await.map_err(failed)?;
    Ok(())
}

pub async fn keys(store: &str) -> Vec<String> {
    let read = async {
        let tx = open_tx(store, TransactionMode::ReadOnly).await?;
        let keys = tx.store(store).map_err(failed)?.get_all_keys(None, None).await.map_err(failed)?;
        R::Ok(keys.iter().filter_map(|k| k.as_string()).collect())
    };
    read.await.unwrap_or_default()
}

fn put_soon(store: &'static str, key: String, value: J) {
    spawn(async move {
        if let Err(e) = put(store, &key, &value).await {
            warn("Not saved:", &e);
        }
    });
}

fn record(file: &J, name: &str) -> J {
    obj! { "name" => file.get("name").or(name.into()), "type" => file.str("type"), "blob" => file }
}

/// Keep a slot's files for the next visit; none forgets them.
pub fn keep_files(slot: &str, files: &J, meta: J) {
    let value = if files.len() == 0 { NULL } else {
        let list: J = files.iter().map(|f| record(&f, slot)).collect();
        obj! { "files" => list, "meta" => meta, "savedAt" => js_sys::Date::now() }
    };
    put_soon("files", slot.into(), value);
}

/// Keep an uploaded file that is not in a slot.
pub fn keep_upload(key: &str, file: &J) {
    if file.truthy() {
        keep_files(key, &arr![file], NULL);
    }
}

pub fn clear_files() {
    for slot in ["iem", "preset", "brir", "apo"] {
        keep_files(slot, &arr![], NULL);
    }
}

/// Keep the BRIR in the state as if it had been loaded from a file.
pub fn keep_generated() {
    let s = state();
    if !s.bool("brirLoaded") {
        return;
    }
    let Some(bytes) = cores::wav_4ch(&s.get("brirRawChannels"), sample_rate() as u32, true, false) else { return };
    let name = s.get("brirFileName").or("ASH_BRIR.wav".into());
    if let Ok(file) = win().get("File").construct(args![arr![bytes], name, obj! { "type" => "audio/wav" }]) {
        keep_files("brir", &arr![file], NULL);
    }
}

const ROOM_VALUES: &str = "ashSpaceCategorySelect ashSpaceSelect ashListenerTypeSelect \
    ashDirCorrectionSelect ashSpeakerAngleSelect \
    ashFlAzimSelect ashFrAzimSelect ashFlElevSelect ashFrElevSelect ashFlGainInput ashFrGainInput \
    ashRoomTargetSelect ashDriverEarSelect ashLoudnessSelect ashLfExtSelect ashLfXoverSlider \
    ashDirectGainSlider ashSampleRateSelect ashExportBitDepthSelect \
    advGeneralFirLen advSpatialRes advForceSymmetry advDirectPolarity \
    advDfCalib advSuppCutoff advEarlyReflDelay advCalibMethod advCalibFactor \
    advCalibSmoothN advCalibLowHz advCalibHighHz advTailCropDb advMaxOutLen";
const VALUES: &str = "ashSpaceCategorySelect ashSpaceSelect ashListenerTypeSelect \
    ashDirCorrectionSelect ashSpeakerAngleSelect \
    ashFlAzimSelect ashFrAzimSelect ashFlElevSelect ashFrElevSelect ashFlGainInput ashFrGainInput \
    ashRoomTargetSelect ashDriverEarSelect ashLoudnessSelect ashLfExtSelect ashLfXoverSlider \
    ashDirectGainSlider ashSampleRateSelect ashExportBitDepthSelect \
    advGeneralFirLen advSpatialRes advForceSymmetry advDirectPolarity \
    advDfCalib advSuppCutoff advEarlyReflDelay advCalibMethod advCalibFactor \
    advCalibSmoothN advCalibLowHz advCalibHighHz advTailCropDb advMaxOutLen \
    liveCtxSampleRateSelect liveLatencyHintSelect";
const CHECKS: &str = "ashLfAutoCheck ashHpRolloffCheck advLfNoiseSupp advZeroPhaseSupp advZeroPhaseLfExt";
/// Set first and announced, because other choices depend on them.
const LEADING: [&str; 5] = ["ashSpaceCategorySelect", "ashSpaceSelect", "ashListenerTypeSelect", "advSpatialRes", "ashSpeakerAngleSelect"];

thread_local!(static SAVED: RefCell<String> = const { RefCell::new(String::new()) });

fn catalog(kind: &str) -> J {
    win().at("ashState.datasets").get(if kind == "human" { "human" } else { "dummy" })
}

/// Captures room generator controls, listener selection, and BRIR playback/analysis settings for a library profile.
pub fn room_config() -> J {
    let controls = J::object();
    for (names, key, from) in [(ROOM_VALUES, "v", "value"), (CHECKS, "c", "checked")] {
        for name in names.split_whitespace() {
            let el = id(name);
            if el.some() {
                controls.set(name, obj! { key => el.get(from) });
            }
        }
    }
    let kind = id("ashListenerTypeSelect").get("value").or("dummy".into()).text();
    let wanted = value_of("ashDatasetSelect");
    let dataset = catalog(&kind).iter().find(|d| d.str("id") == wanted).unwrap_or(UNDEF);
    let listener = value_of("ashListenerSelect").parse().map_or(UNDEF, |i| dataset.get("listeners").idx(i));
    let or_null = |v: J| v.opt().unwrap_or(NULL);
    let s = state();
    let brir = obj! {
        "loaded" => s.bool("brirLoaded"),
        "timeWindow" => s.str("brirTimeWindow"),
        "channelOrder" => s.str("channelOrder"),
        "sumMode" => s.str("brirSumMode"),
        "norm1k" => s.bool("brirNorm1k"),
        "dwPercent" => s.f64_or("dwPercent", 100.0),
        "provenance" => or_null(s.get("brirProvenance")),
    };
    obj! {
        "v" => 1,
        "controls" => controls,
        "listener" => obj! { "type" => kind, "datasetId" => or_null(dataset.get("id")), "listenerId" => or_null(listener.get("id")) },
        "brir" => brir,
    }
}

/// Silently applies a saved profile's room and BRIR settings without dispatching change events
/// (so automatic ASH room re-synthesis is never triggered and cannot overwrite the profile's BRIR WAV).
pub fn apply_room_config(cfg: &J) {
    super::ash_synth::cancel_auto();
    let controls = cfg.get("controls");
    if controls.truthy() {
        let set = |name: &str, key: &str, to: &str| {
            let (el, saved) = (id(name), controls.get(name));
            if el.some() && saved.some() && saved.has(key) {
                el.set(to, saved.get(key));
            }
        };
        for name in ROOM_VALUES.split_whitespace() {
            set(name, "v", "value");
        }
        for name in CHECKS.split_whitespace() {
            set(name, "c", "checked");
        }
        let space = controls.at("ashSpaceSelect.v").0.as_string();
        let listener = cfg.get("listener");
        let kind = listener.str("type");
        let dataset_id = listener.str("datasetId");
        let listener_id = listener.str("listenerId");
        let _ = super::ash_data::choose(space.as_deref(), &kind, &dataset_id, &listener_id);
        set("ashSpaceCategorySelect", "v", "value");
        let dg = parse_float(&value_of("ashDirectGainSlider"));
        if dg.is_finite() {
            text_of("ashDirectGainVal", &format!("{} dB", signed(dg, 1)));
        }
        if checked("ashLfAutoCheck") {
            super::ash_data::sync_crossover();
        } else {
            let hz = value_of("ashLfXoverSlider");
            if !hz.is_empty() {
                text_of("ashLfXoverVal", &format!("{hz} Hz"));
            }
        }
    }
    let brir = cfg.get("brir");
    if brir.truthy() {
        let s = state();
        let tw = brir.str("timeWindow");
        if !tw.is_empty() {
            s.set("brirTimeWindow", tw.as_str());
            id("brirTimeWindow").set("value", tw.as_str());
            super::settings::mirror("settingsWindow", "brirTimeWindow");
        }
        let co = brir.str("channelOrder");
        if !co.is_empty() {
            s.set("channelOrder", co.as_str());
            id("channelMapSelect").set("value", co.as_str());
        }
        let sm = brir.str("sumMode");
        if !sm.is_empty() {
            s.set("brirSumMode", sm.as_str());
            id("brirSumMode").set("value", sm.as_str());
        }
        if brir.has("norm1k") {
            let norm = brir.bool("norm1k");
            s.set("brirNorm1k", norm);
            id("brirNorm1kToggle").set("checked", norm);
        }
        if brir.has("dwPercent") && brir.f64("dwPercent").is_finite() {
            s.set("dwPercent", brir.f64("dwPercent"));
        }
    }
    super::ash_synth::cancel_auto();
    save_settings();
}

/// Restores saved BRIR provenance metadata after the WAV finishes loading.
pub fn restore_brir_provenance(cfg: &J) {
    let prov = cfg.at("brir.provenance");
    if prov.some() {
        state().set("brirProvenance", prov);
        files::sync_room_slot();
    }
}

/// The settings; `savedAt` last, so that the text before it tells changes.
fn settings() -> J {
    let controls = J::object();
    for (names, key, from) in [(VALUES, "v", "value"), (CHECKS, "c", "checked")] {
        for name in names.split_whitespace() {
            let el = id(name);
            if el.some() {
                controls.set(name, obj! { key => el.get(from) });
            }
        }
    }
    let kind = id("ashListenerTypeSelect").get("value").or("dummy".into()).text();
    let wanted = value_of("ashDatasetSelect");
    let dataset = catalog(&kind).iter().find(|d| d.str("id") == wanted).unwrap_or(UNDEF);
    let listener = value_of("ashListenerSelect").parse().map_or(UNDEF, |i| dataset.get("listeners").idx(i));
    let or_null = |v: J| v.opt().unwrap_or(NULL);
    let view = J::object();
    for key in ["yMin", "yMax", "fMin", "fMax", "graphToolMode"] {
        view.set(key, state().get(key));
    }
    obj! {
        "v" => 1, "controls" => controls,
        "listener" => obj! { "type" => kind, "datasetId" => or_null(dataset.get("id")), "listenerId" => or_null(listener.get("id")) },
        "viewport" => view,
    }
}

pub fn save_settings() {
    let settings = settings();
    let text = settings.json();
    if SAVED.with_borrow(|saved| *saved == text) {
        return;
    }
    SAVED.set(text);
    settings.set("savedAt", js_sys::Date::now());
    win().get("localStorage").call("setItem", args![SETTINGS_KEY, settings.json()]);
}

pub fn read_settings() -> J {
    let text = win().get("localStorage").call("getItem", args![SETTINGS_KEY]).text();
    parse_json(&text).unwrap_or(NULL)
}

pub fn announce(el: &J) {
    if let Ok(event) = win().get("Event").construct(args!["change", obj! { "bubbles" => true }]) {
        el.call("dispatchEvent", args![event]);
    }
}

pub fn apply_settings(s: &J) {
    let controls = s.get("controls");
    if !controls.truthy() {
        return;
    }
    let set = |name: &str, key: &str, to: &str| {
        let (el, saved) = (id(name), controls.get(name));
        let known = el.some() && saved.some() && saved.has(key);
        if known {
            el.set(to, saved.get(key));
        }
        known
    };
    for name in LEADING {
        if set(name, "v", "value") {
            announce(&id(name));
        }
    }
    for name in VALUES.split_whitespace() {
        set(name, "v", "value");
    }
    for name in CHECKS.split_whitespace() {
        set(name, "c", "checked");
    }
    let view = s.get("viewport");
    for key in ["yMin", "yMax", "fMin", "fMax"] {
        if view.f64(key).is_finite() {
            state().set(key, view.f64(key));
        }
    }
    let mode = view.str("graphToolMode");
    if !mode.is_empty() && mode != state().str("graphToolMode") {
        super::graph::set_tool(&mode);
    }
}

pub async fn restore_listener(saved: &J) {
    let kind = saved.str("type");
    if !saved.truthy() || kind == "user_sofa" {
        return;
    }
    for _ in 0..120 {
        if win().at("ashState.catalogLoaded").truthy() {
            break;
        }
        sleep(500).await;
    }
    let same = |list: J, wanted: J| list.iter().position(|v| v.get("id") == wanted);
    let Some(d) = same(catalog(&kind), saved.get("datasetId")) else { return };
    let dataset = catalog(&kind).idx(d);
    let choose = |name: &str, value: String| {
        let el = id(name);
        el.set("value", value);
        announce(&el);
    };
    choose("ashDatasetSelect", dataset.str("id"));
    if let Some(i) = same(dataset.get("listeners"), saved.get("listenerId")) {
        choose("ashListenerSelect", i.to_string());
    }
}

/// The slots' files. The BRIR's is not decoded again if the undo history has the BRIR,
/// which would replace it.
pub async fn restore_slots(brir_known: bool) {
    for slot in ["iem", "preset", "apo", "brir"] {
        if slot == "brir" && brir_known {
            continue;
        }
        let saved = get("files", slot).await;
        let list: J = saved.get("files").iter().filter_map(|f| {
            win().get("File").construct(args![arr![f.get("blob")], f.get("name"), obj! { "type" => f.str("type") }]).ok()
        }).collect();
        if list.len() == 0 {
            continue;
        }
        let channel = saved.at("meta.pasteChannel");
        if slot == "iem" && channel.truthy() {
            if let Ok(text) = list.idx(0).ask("text", &[]).await {
                let _ = files::parse_iem(&text.text(), &channel.text(), &list.idx(0).str("name"));
            }
        } else {
            files::load(slot, list).await;
        }
    }
}

/// The user's own files are not in use any more; those that are kept come back with `restore_uploads`.
pub fn forget_uploads() {
    let ash = win().get("ashState");
    for key in ["loadedRoomIr", "loadedListenerSofa", "userRoomTargetFir", "userSubChs"] {
        ash.set(key, NULL);
    }
    for select in ["ashRoomTargetSelect", "ashLfExtSelect"] {
        let own = id(select).find("option[value=\"user\"]");
        if own.some() {
            own.call("remove", &[]);
        }
    }
    text_of("ashRoomStatusPill", "Not loaded");
    text_of("ashListenerStatusPill", "Not loaded");
    text_of("ashSofaMetaBox", "Ready: pick a listener or upload a .sofa file");
    files::sync_room_slot();
    // What was saved last is no longer what is kept.
    SAVED.set(String::new());
}

async fn upload(key: &str) -> Option<J> {
    get("files", key).await.get("files").idx(0).opt()
}

/// Add the option for the user's own file to a select.
pub fn user_option(select: &str, name: &str) {
    let select = id(select);
    let mut option = select.find("option[value=\"user\"]");
    if !option.some() {
        option = create("option");
        option.set("value", "user");
        select.call("appendChild", args![&option]);
    }
    option.set("textContent", format!("User .npy ({name})"));
}

/// Rows of an uploaded .npy matrix.
pub fn npy_rows(npy: &J) -> Vec<Vec<f64>> {
    let shape = npy.get("shape");
    let values = npy.get("values").f64s();
    let row = shape.idx(shape.len().max(1) - 1).num() as usize;
    if row == 0 { vec![] } else { values.chunks_exact(row).map(<[f64]>::to_vec).collect() }
}

/// The room target filter of a user's .npy (its first row).
pub fn use_room_target(npy: &J, name: &str) {
    if let Some(row) = npy_rows(npy).first() {
        win().get("ashState").set("userRoomTargetFir", js_sys::Float64Array::from(row.as_slice()));
        user_option("ashRoomTargetSelect", name);
    }
}

/// The sub response of a user's .npy: its first two rows, or one for both ears.
pub fn use_sub(npy: &J, name: &str) {
    let rows = npy_rows(npy);
    if let Some(left) = rows.first() {
        let js = |v: &Vec<f64>| js_sys::Float64Array::from(v.as_slice());
        win().get("ashState").set("userSubChs", arr![js(left), js(rows.get(1).unwrap_or(left))]);
        user_option("ashLfExtSelect", name);
    }
}

async fn parse_npy(file: &J) -> R {
    cores::parse_npy(file.get("blob").ask("arrayBuffer", &[]).await?).await
}

pub async fn restore_uploads() -> R<()> {
    if let Some(file) = upload("userRoomTarget").await {
        use_room_target(&parse_npy(&file).await?, &file.str("name"));
    }
    if let Some(file) = upload("userSub").await {
        use_sub(&parse_npy(&file).await?, &file.str("name"));
    }
    let ash = win().get("ashState");
    if read_settings().at("controls.ashListenerTypeSelect.v").text() == "user_sofa" && !ash.bool("loadedListenerSofa") {
        if let Some(file) = upload("userSofa").await {
            // Named only: it is parsed on first use.
            text_of("ashListenerStatusPill", "User SOFA");
            text_of("ashSofaMetaBox", &format!("User SOFA: {}", file.str("name")));
        }
    }
    if let Some(file) = upload("customRoom").await {
        load_room(&file.get("blob"), &file.str("name")).await?;
    }
    Ok(())
}

/// Use an uploaded room (SOFA or WAV).
pub async fn load_room(blob: &J, name: &str) -> R<()> {
    let (room, pill) = if name.to_lowercase().ends_with(".sofa") {
        let sofa = super::ash_data::parse_sofa(blob, name).await?;
        let pill = format!("Custom SOFA ({} pts)", sofa.f64("nMeasurements"));
        (obj! { "name" => name, "fs" => sofa.get("fs"), "rt60" => 0.4, "sofa" => sofa }, pill)
    } else {
        let wav = brir::parse_wav(blob.ask("arrayBuffer", &[]).await?).await?;
        let (fs, frames) = (wav.f64("sampleRate"), wav.f64("numFrames"));
        (obj! { "name" => name, "fs" => fs, "rt60" => frames / fs, "channels" => wav.get("fourCh") }, format!("Custom WAV ({frames} smp)"))
    };
    win().get("ashState").set("loadedRoomIr", room);
    text_of("ashRoomStatusPill", &pill);
    files::sync_room_slot();
    Ok(())
}

pub fn init() {
    expose_async("persistIdbGet", |[store, key, ..]| async move { Ok(get(&store.text(), &key.text()).await.into()) });
    expose_async("persistIdbPut", |[store, key, value, ..]| async move {
        put(&store.text(), &key.text(), &value).await?;
        DONE
    });
    expose_async("persistIdbKeys", |[store, ..]| async move {
        Ok(keys(&store.text()).await.into_iter().map(J::from).collect::<J>().into())
    });
    expose("persistUploadedBlob", |[key, file, ..]| {
        keep_upload(&key.text(), &file);
        DONE
    });
    expose("persistGeneratedBrir", |_| {
        keep_generated();
        DONE
    });
    expose("saveSettingsNow", |_| {
        save_settings();
        DONE
    });
}
