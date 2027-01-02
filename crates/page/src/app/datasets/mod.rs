//! ASH-Toolset's rooms and ready-made heads, and listeners from SOFA files, stored on this Mac: consent, download of all or
//! of a part, what is there, updates. In the app's folder, `datasets/`:
//!
//! - `ash/SUM`: files of ASH-Toolset, named by git's sum of their content, so versions share what is the same in them
//! - `sofa/HOST/PATH`: SOFA files, by their address
//! - `versions/COMMIT`: lists of files of newer versions (the app's own is built in)
//!
//! Nothing here is removed by itself. What is not here is loaded when it is needed, as before, into a small cache.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use webish::net::{self, Part, Request};

use super::ash_data as data;
use crate::{args, js::*};

mod bulk;
mod lists;
mod sha1;

use bulk::{Bulk, Item, State};
use lists::{Kind, List, KINDS};

const SAVED: &str = "mybrirData";
const RAW: &str = "https://raw.githubusercontent.com/ShanonPearce/ASH-Toolset/";
const API: &str = "https://api.github.com/repos/ShanonPearce/ASH-Toolset/";
/// Marks a group of SOFA files; the dataset's name follows.
const SOFA: &str = "sofa:";
const UPDATE: &str = "update";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// When the question was shown and answered, whatever the answer was.
    asked: f64,
    /// What was agreed to, and when.
    agreed: BTreeMap<String, f64>,
    /// The version in use; empty for the app's own.
    commit: String,
}

#[derive(Default)]
struct Open {
    /// The page in the settings is shown.
    shown: bool,
    /// Groups the question is about.
    asks: Vec<String>,
    /// A newer version, looked at but not taken over yet.
    newer: Option<Rc<List>>,
    /// What an ended download has to say, by group.
    notes: HashMap<String, String>,
    credits: Option<String>,
    sofas: Option<Rc<Sofas>>,
}

thread_local! {
    static LIST: RefCell<Option<Rc<List>>> = const { RefCell::new(None) };
    static OPEN: RefCell<Open> = RefCell::default();
    static GITHUB: RefCell<Option<Bulk>> = const { RefCell::new(None) };
    static SOFAS: RefCell<Option<Bulk>> = const { RefCell::new(None) };
    static TICKING: Cell<bool> = const { Cell::new(false) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

fn saved() -> Saved {
    let text = win().get("localStorage").call("getItem", args![SAVED]).0.as_string();
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(f: impl FnOnce(&mut Saved)) {
    let mut s = saved();
    f(&mut s);
    if let Ok(text) = serde_json::to_string(&s) {
        win().get("localStorage").call("setItem", args![SAVED, text]);
    }
}

fn root() -> Option<PathBuf> {
    webish::files::kept().map(|f| f.join("datasets"))
}

/// "606.0 MB"
pub fn size(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e9 => format!("{:.2} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.1} MB", b / 1e6),
        b => format!("{:.0} kB", (b / 1e3).ceil()),
    }
}

fn files(n: usize) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

// --- What is used in place of a download ---

/// The files of the version in use.
fn list() -> Rc<List> {
    if let Some(l) = LIST.with_borrow(Clone::clone) {
        return l;
    }
    let commit = saved().commit;
    let ours = commit.is_empty() || commit == data::COMMIT;
    let list = if ours { Some(List::ours()) } else {
        let text = lists::is_sum(&commit).then(|| root()).flatten().and_then(|r| std::fs::read_to_string(r.join("versions").join(&commit)).ok());
        text.and_then(List::read)
    };
    let list = Rc::new(list.unwrap_or_else(|| {
        // Settings from another Mac, or a folder that was emptied.
        save(|s| s.commit.clear());
        toast(&format!("The list of files of dataset version {} is missing: the app's own version is used. Settings, Data looks for updates.", commit.get(..7).unwrap_or(&commit)), "error");
        List::ours()
    }));
    LIST.set(Some(list.clone()));
    list
}

/// The commit of ASH-Toolset in use.
pub fn commit() -> String {
    list().commit().to_string()
}

pub fn is_ours() -> bool {
    commit() == data::COMMIT
}

fn ash_file(sum: &str) -> Option<PathBuf> {
    Some(root()?.join("ash").join(sum))
}

/// Where the SOFA file of an address belongs.
fn sofa_file(url: &str) -> Option<PathBuf> {
    let place = webish::files::unescaped(url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?);
    let mut parts = place.split('/');
    // The address comes from a table that is downloaded: it must not lead out of the folder.
    let good = place.contains('/') && parts.all(|p| !p.is_empty() && !p.starts_with('.')) && !place.contains(['\0', '?', '#']);
    good.then(|| Some(root()?.join("sofa").join(&place))).flatten()
}

fn place(url: &str) -> Option<PathBuf> {
    match url.strip_prefix(RAW) {
        Some(rest) => {
            let (commit, path) = rest.split_once('/')?;
            let list = list();
            let e = list.find(&webish::files::unescaped(path)).filter(|_| commit == list.commit())?.sum.to_string();
            ash_file(&e)
        }
        None => sofa_file(url),
    }
    .filter(|p| p.is_file())
}

/// Whether the file of this address is stored here.
pub fn have(url: &str) -> bool {
    place(url).is_some()
}

/// The stored file of an address, mapped, not read.
pub fn stored(url: &str) -> R<Option<J>> {
    let Some(p) = place(url) else { return Ok(None) };
    webish::files::on_disk(&p, "", "").map(|f| Some(J(f))).map_err(|e| error(&format!("{}: {e}", p.display())))
}

// --- Groups: rooms, heads, tables, a SOFA dataset, an update ---

fn key_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Rooms => "rooms",
        Kind::Heads => "heads",
        Kind::Tables => "tables",
    }
}

fn kind(key: &str) -> Option<Kind> {
    KINDS.into_iter().find(|k| key_of(*k) == key)
}

fn title(key: &str) -> String {
    match (kind(key), key.strip_prefix(SOFA)) {
        (Some(Kind::Rooms), _) => "Rooms".into(),
        (Some(Kind::Heads), _) => "Ready-made heads".into(),
        (Some(Kind::Tables), _) => "Shared tables".into(),
        (_, Some(name)) => name.into(),
        _ => "Update".into(),
    }
}

/// A dataset's name, and its listeners' names and addresses.
type Sofas = Vec<(String, Vec<(String, String)>)>;

/// Datasets with SOFA files, in the catalog's order. Kept only while the page in the settings is seen.
fn sofas() -> Rc<Sofas> {
    if let Some(all) = OPEN.with_borrow(|o| o.sofas.clone()) {
        return all;
    }
    let all = Rc::new(read_sofas());
    OPEN.with_borrow_mut(|o| if o.shown { o.sofas = Some(all.clone()) });
    all
}

fn read_sofas() -> Sofas {
    let mut all = Sofas::new();
    for set in [false, true].into_iter().flat_map(|human| data::listeners(human).iter().collect::<Vec<_>>()) {
        let name = set.str("id");
        for l in set.get("listeners").iter() {
            let url = l.str("url");
            if url.is_empty() || sofa_file_name(&url).is_none() {
                continue;
            }
            let i = all.iter().position(|a| a.0 == name).unwrap_or_else(|| {
                all.push((name.clone(), Vec::new()));
                all.len() - 1
            });
            if !all[i].1.iter().any(|(_, u)| *u == url) {
                all[i].1.push((l.str("name"), url));
            }
        }
    }
    all
}

/// Ready-made listeners have addresses of ASH-Toolset itself: they are no SOFA files.
fn sofa_file_name(url: &str) -> Option<&str> {
    url.rsplit('/').next().filter(|n| n.to_lowercase().ends_with(".sofa"))
}

fn items(key: &str) -> Vec<Item> {
    if let Some(name) = key.strip_prefix(SOFA) {
        let sofas = sofas();
        let set = sofas.iter().find(|s| s.0 == name).into_iter().flat_map(|s| &s.1);
        return set.filter_map(|(name, url)| Some(Item { name: name.clone(), to: sofa_file(url)?, url: js_sys::encode_uri(url).into(), size: None, sum: None })).collect();
    }
    let list = list();
    let of = |e: lists::Entry, commit: &str| Some(Item {
        name: e.path.rsplit('/').next().unwrap_or(e.path).into(),
        url: js_sys::encode_uri(&format!("{RAW}{commit}/{}", e.path)).into(),
        to: ash_file(e.sum)?,
        size: Some(e.size),
        sum: Some(e.sum.into()),
    });
    if key == UPDATE {
        let Some(newer) = OPEN.with_borrow(|o| o.newer.clone()) else { return Vec::new() };
        return wanted(&list, &newer).into_iter().filter_map(|e| of(e, newer.commit())).collect();
    }
    list.files().filter(|e| Some(e.kind) == kind(key)).filter_map(|e| of(e, list.commit())).collect()
}

/// Of a newer version: what is another file now where the old one is stored, and what is new of a kind that was stored whole.
fn wanted<'a>(old: &List, newer: &'a List) -> Vec<lists::Entry<'a>> {
    let there = |sum: &str| ash_file(sum).is_some_and(|p| p.is_file());
    let whole: Vec<Kind> = KINDS.into_iter().filter(|k| old.files().filter(|e| e.kind == *k).all(|e| there(e.sum))).collect();
    let mut all = old.changed(newer);
    all.retain(|n| match old.find(n.path) {
        Some(o) => there(o.sum),
        None => whole.contains(&n.kind),
    });
    // The catalog itself is always taken over with it.
    all.extend(newer.files().filter(|e| e.kind == Kind::Tables && e.path.ends_with(".csv")).filter(|e| !there(e.sum)));
    let mut seen = std::collections::HashSet::new();
    all.retain(|e| seen.insert(e.sum));
    all
}

/// Files and bytes that are there, of how many files and bytes (these only if known).
struct Have {
    files: usize,
    bytes: u64,
    all: usize,
    all_bytes: Option<u64>,
}

fn look(key: &str) -> Have {
    let items = items(key);
    let mut h = Have { files: 0, bytes: 0, all: items.len(), all_bytes: Some(0) };
    for i in items {
        h.all_bytes = h.all_bytes.zip(i.size).map(|(a, b)| a + b);
        if let Ok(m) = i.to.metadata() {
            h.files += 1;
            h.bytes += m.len();
        }
    }
    h
}

fn bulk(key: &str) -> Option<Bulk> {
    let (slot, lanes) = if key.starts_with(SOFA) { (&SOFAS, 2) } else { (&GITHUB, 4) };
    slot.with_borrow_mut(|b| {
        if b.is_none() {
            *b = Some(Bulk::new(net::loader()?, lanes, Duration::from_secs(2)));
        }
        b.clone()
    })
}

fn state(key: &str) -> Option<State> {
    let slot = if key.starts_with(SOFA) { &SOFAS } else { &GITHUB };
    slot.with_borrow(|b| b.as_ref()?.state(key))
}

fn running(key: &str) -> bool {
    state(key).is_some_and(|s| !s.over)
}

fn note(key: &str, text: Option<String>) {
    OPEN.with_borrow_mut(|o| match text {
        Some(t) => o.notes.insert(key.into(), t),
        None => o.notes.remove(key),
    });
}

/// Begins the download, or goes on with it. Rooms and heads are of no use without the tables.
fn start(key: &str) {
    if root().is_none() {
        return note(key, Some("This copy of the app stores nothing".into()));
    }
    if matches!(kind(key), Some(Kind::Rooms | Kind::Heads)) {
        start("tables");
    }
    let items = items(key);
    let result = bulk(key).ok_or_else(|| "There is no network here".to_string()).and_then(|b| b.add(key, items));
    note(key, result.err());
    tick();
}

/// Follows the downloads for as long as there are any.
fn tick() {
    show();
    if !TICKING.replace(true) {
        next_tick();
    }
}

fn next_tick() {
    let shown = OPEN.with_borrow(|o| o.shown);
    after(if shown { 300 } else { 1000 }, || {
        let slots = [&GITHUB, &SOFAS];
        let keys: Vec<String> = slots.iter().flat_map(|s| s.with_borrow(|b| b.as_ref().map(Bulk::groups).unwrap_or_default())).collect();
        for key in keys {
            if let Some(s) = state(&key).filter(|s| s.over) {
                ended(&key, &s);
                bulk(&key).inspect(|b| b.forget(&key));
            }
        }
        show();
        if slots.iter().any(|s| s.with_borrow(|b| b.as_ref().is_some_and(Bulk::busy))) {
            next_tick();
        } else {
            TICKING.set(false);
        }
    });
}

fn ended(key: &str, s: &State) {
    let what = title(key);
    let failed = s.failed.len();
    LOOKED.with_borrow_mut(|l| l.remove(key));
    let text = if let Some(why) = &s.stopped {
        format!("Stopped at {why}")
    } else if failed > 0 {
        let more = if failed > 3 { format!("; and {} more", failed - 3) } else { String::new() };
        format!("{} not loaded: {}{more}", files(failed), s.failed[..failed.min(3)].join("; "))
    } else {
        note(key, None);
        if s.cancelled {
            return;
        }
        if key == UPDATE {
            return take_over();
        }
        if kind(key) != Some(Kind::Tables) {
            toast(&format!("{what}: {} stored.", files(s.files)), "success");
        }
        return;
    };
    toast(&format!("{what}: {text}"), "error");
    note(key, Some(text));
}

// --- The question ---

/// Asked once, when a download is about to be made or the Room drawer is opened for the first time.
pub fn offer() {
    if root().is_none() || net::loader().is_none() || saved().asked > 0.0 || !id("dataAsk").truthy() {
        return;
    }
    ask(vec!["rooms".into(), "heads".into()]);
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

fn credits_html(key: &str) -> String {
    let c = lists::credits();
    let link = |l: &str| if l.starts_with("http") { format!(r#" <a href="{0}">{0}</a>"#, escape(l)) } else { String::new() };
    let one = |parts: &[&str]| parts.iter().filter(|p| !p.is_empty() && **p != "N/A").map(|p| escape(p)).collect::<Vec<_>>().join("<br>");
    let mut html = String::new();
    if key == "rooms" {
        html += "<p>ASH-Toolset's table names the source of each room, but no licence of its own.</p>";
    }
    match key.strip_prefix(SOFA) {
        Some(name) => for (who, licence) in c.listeners.get(name).into_iter().flatten() {
            html += &format!("<p>{}</p>", one(&[who, licence]));
        },
        None if key == "rooms" => for (source, who, l, rooms) in &c.rooms {
            html += &format!("<p><b>{}</b><br>{}{}</p>", rooms.join(", "), one(&[source, who]), link(l));
        },
        None => for (name, list) in ["AXD (KEMAR)", "B&K-4128", "MIT-KEMAR", "MMHR", "PKU-IOA", "SADIE", "SCUT", "THK", "TU-BERLIN"].iter().filter_map(|n| Some((n, c.listeners.get(*n)?))) {
            for (who, licence) in list {
                html += &format!("<p><b>{}</b><br>{}</p>", escape(name), one(&[who, licence]));
            }
        },
    }
    if html.is_empty() { "<p>The tables name no source.</p>".into() } else { html }
}

fn ask(keys: Vec<String>) {
    let sofa = keys.iter().find_map(|k| k.strip_prefix(SOFA)).map(String::from);
    id("dataAskAsh").set("hidden", sofa.is_some());
    id("dataAskSofa").set("hidden", sofa.is_none());
    match &sofa {
        Some(name) => {
            let key = format!("{SOFA}{name}");
            text_of("dataAskTitle", &format!("Download the listeners of {name}?"));
            text_of("dataAskSofaWhat", &format!("{} from sofacoustics.org, a few MB to 40 MB each. They are made by others and have a licence of their own:", files(items(&key).len())));
            id("dataAskCredits").set("innerHTML", credits_html(&key));
        }
        None => {
            text_of("dataAskTitle", "Download ASH-Toolset's data?");
            for key in ["rooms", "heads"] {
                let h = look(key);
                let (box_, text) = if key == "rooms" { ("dataAskRooms", "dataAskRoomsSize") } else { ("dataAskHeads", "dataAskHeadsSize") };
                id(box_).set("checked", keys.iter().any(|k| k == key));
                text_of(text, &format!("{} · {}", files(h.all), size(h.all_bytes.unwrap_or(0))));
            }
            let tables = look("tables");
            text_of("dataAskTables", &format!("The shared tables that every room needs ({}) come with either.", size(tables.all_bytes.unwrap_or(0))));
            id("dataAskCredits").set("innerHTML", format!("<p><b>Rooms</b></p>{}<p><b>Heads</b></p>{}", credits_html("rooms"), credits_html("heads")));
        }
    }
    id("dataAskCredits").set("hidden", sofa.is_none());
    id("dataAskShow").set("hidden", sofa.is_some());
    id("dataAskShow").call("setAttribute", args!["aria-expanded", "false"]);
    id("dataAskShow").set("textContent", "Show licences and credits");
    choice();
    OPEN.with_borrow_mut(|o| o.asks = keys);
    id("dataAsk").class("hidden", false);
}

/// Without a choice there is nothing to agree to.
fn choice() {
    let sofa = !id("dataAskSofa").bool("hidden");
    id("dataAskYes").set("disabled", !sofa && !checked("dataAskRooms") && !checked("dataAskHeads"));
}

fn answered(yes: bool) {
    let asked = OPEN.with_borrow_mut(|o| std::mem::take(&mut o.asks));
    id("dataAsk").class("hidden", true);
    id("dataAskCredits").set("innerHTML", "");
    if asked.is_empty() {
        return;
    }
    let keys: Vec<String> = match asked.iter().any(|k| k.starts_with(SOFA)) {
        true => asked,
        false => [("rooms", "dataAskRooms"), ("heads", "dataAskHeads")].into_iter().filter(|(_, b)| checked(b)).map(|(k, _)| k.into()).collect(),
    };
    let time = js_sys::Date::now();
    save(|s| {
        s.asked = time;
        if yes {
            s.agreed.extend(keys.iter().map(|k| (k.clone(), time)));
        }
    });
    if yes {
        keys.iter().for_each(|k| start(k));
    }
    show();
}

// --- Updates ---

/// An answer of GitHub, whole.
async fn get(url: String, accept: &str) -> Result<Vec<u8>, String> {
    let load = net::loader().ok_or("There is no network here")?;
    let mut parts = load(&Request { accept: Some(accept.into()), ..Request::plain(&url) });
    let mut all = Vec::new();
    let mut status = 0;
    while let Some(p) = parts.next().await {
        match p {
            Part::Head { status: s, .. } => status = s,
            Part::Bytes(b) => all.extend(b),
            Part::Failed(e) => return Err(e),
        }
    }
    match status {
        200 => Ok(all),
        403 | 429 => Err(format!("GitHub takes no more questions for now (HTTP {status}); try again in an hour")),
        0 => Err("no answer".into()),
        _ => Err(format!("HTTP {status}")),
    }
}

async fn newest() -> Result<List, String> {
    let commit = get(format!("{API}commits/main"), "application/vnd.github.sha").await?;
    let commit = String::from_utf8_lossy(&commit).trim().to_string();
    if !lists::is_sum(&commit) {
        return Err("GitHub's answer is no commit".into());
    }
    if commit == list().commit() {
        return List::read(list().text().into()).ok_or_else(|| "the list of files is damaged".into());
    }
    List::of_tree(&commit, &get(format!("{API}git/trees/{commit}:data/interim?recursive=1"), "application/vnd.github+json").await?)
}

fn check_updates() {
    if CHECKING.replace(true) {
        return;
    }
    note("version", Some("Looking for a newer version…".into()));
    show();
    spawn(async {
        let found = newest().await;
        CHECKING.set(false);
        let text = match found {
            Err(e) => format!("Not checked: {e}"),
            Ok(newer) => {
                let list = list();
                if list.changed(&newer).is_empty() {
                    OPEN.with_borrow_mut(|o| o.newer = None);
                    "The files here are the newest.".into()
                } else {
                    let (all, get) = (list.changed(&newer).len(), wanted(&list, &newer));
                    let bytes = get.iter().map(|e| e.size).sum();
                    let text = format!("Update: {} changed or new since this version, {} to download ({}).", files(all), files(get.len()), size(bytes));
                    OPEN.with_borrow_mut(|o| o.newer = Some(Rc::new(newer)));
                    text
                }
            }
        };
        note("version", Some(text));
        show();
    });
}

/// All files of the update are there: it is used from now on.
fn take_over() {
    let Some(newer) = OPEN.with_borrow_mut(|o| o.newer.take()) else { return };
    let to = root().map(|r| r.join("versions"));
    let kept = to.ok_or_else(|| "no folder".to_string()).and_then(|to| {
        std::fs::create_dir_all(&to).and_then(|_| std::fs::write(to.join(newer.commit()), newer.text())).map_err(|e| e.to_string())
    });
    match kept {
        Ok(()) => use_version(newer.commit()),
        Err(e) => {
            toast(&format!("Update not taken over: {e}"), "error");
            note("version", Some(format!("Not taken over: {e}")));
            OPEN.with_borrow_mut(|o| o.newer = Some(newer));
        }
    }
}

fn use_version(commit: &str) {
    save(|s| s.commit = if commit == data::COMMIT { String::new() } else { commit.into() });
    LIST.set(None);
    LOOKED.with_borrow_mut(HashMap::clear);
    OPEN.with_borrow_mut(|o| o.sofas = None);
    note("version", None);
    data::version_changed();
    toast(&format!("Datasets of version {} are used now.", &self::commit()[..7]), "success");
}

// --- The page in the settings ---

fn button(act: &str, text: &str) -> String {
    format!(r#"<button type="button" class="lg-btn px-2.5 py-1.5 text-xs font-semibold" data-act="{act}">{text}</button>"#)
}

fn row(key: &str) -> String {
    format!(
        r#"<div class="data-row" data-group="{0}"><div class="data-what"><b>{1}</b><span class="data-info"></span></div><span class="data-state"></span><div class="data-acts">{2}{3}{4}{5}</div><div class="data-bar" hidden><i></i></div><p class="data-note" hidden></p><div class="data-credits" hidden></div></div>"#,
        escape(key), escape(&title(key)), if key == "tables" { String::new() } else { button("credits", "Credits") }, button("cancel", "Cancel"), button("get", "Download"), button("remove", "Remove"),
    )
}

/// The page is opened or left; its rows are only there while it is seen.
pub fn shown(on: bool) {
    let was = OPEN.with_borrow(|o| o.shown);
    if !on && !was {
        return;
    }
    OPEN.with_borrow_mut(|o| {
        o.shown = on;
        o.credits = None;
        o.sofas = None;
    });
    let (ash, sofa) = (id("dataAsh"), id("dataSofa"));
    if !on {
        ash.set("innerHTML", "");
        sofa.set("innerHTML", "");
        return;
    }
    if ash.str("innerHTML").is_empty() {
        ash.set("innerHTML", KINDS.iter().map(|k| row(key_of(*k))).collect::<String>());
        sofa.set("innerHTML", sofas().iter().map(|s| row(&format!("{SOFA}{}", s.0))).collect::<String>());
    }
    LOOKED.with_borrow_mut(HashMap::clear);
    show();
}

thread_local! {
    /// What a group has on the disk, until something changes there.
    static LOOKED: RefCell<HashMap<String, Rc<Have>>> = RefCell::default();
}

fn set(el: &J, text: &str) {
    if el.str("textContent") != text {
        el.set("textContent", text);
    }
}

fn hide(el: &J, on: bool) {
    if el.bool("hidden") != on {
        el.set("hidden", on);
    }
}

/// How a group is called, one word where one is enough.
fn word(h: &Have, updated: bool) -> (&'static str, String) {
    if updated {
        ("update", "update".into())
    } else if h.files == 0 {
        ("missing", "missing".into())
    } else if h.files == h.all {
        ("stored", "stored".into())
    } else {
        ("part", format!("{} of {} stored", h.files, h.all))
    }
}

fn show() {
    if !OPEN.with_borrow(|o| o.shown) {
        return;
    }
    let newer = OPEN.with_borrow(|o| o.newer.clone());
    let changed: Vec<Kind> = newer.as_ref().map(|n| wanted(&list(), n).iter().map(|e| e.kind).collect()).unwrap_or_default();
    for el in id("settingsData").all(".data-row") {
        let key = el.at("dataset.group").text();
        let state = state(&key).filter(|s| !s.over);
        let known = LOOKED.with_borrow(|l| l.get(&key).cloned());
        let h = known.filter(|_| state.is_none()).unwrap_or_else(|| {
            // While it is being filled, the figures of the download are shown.
            if state.is_some() {
                LOOKED.with_borrow_mut(|l| l.remove(&key));
                return Rc::new(Have { files: 0, bytes: 0, all: 0, all_bytes: None });
            }
            let h = Rc::new(look(&key));
            LOOKED.with_borrow_mut(|l| l.insert(key.clone(), h.clone()));
            h
        });
        draw_row(&el, &key, &h, state.as_ref(), kind(&key).is_some_and(|k| changed.contains(&k)));
    }
    draw_version(newer.as_deref());
}

fn draw_row(el: &J, key: &str, h: &Have, state: Option<&State>, updated: bool) {
    let (is, text) = match state {
        Some(s) => ("busy", format!("{} of {}", s.files, s.all_files)),
        None => word(h, updated),
    };
    let badge = el.find(".data-state");
    if badge.at("dataset.is").text() != is {
        badge.call("setAttribute", args!["data-is", is]);
    }
    set(&badge, &text);
    let info = match (state, h.all_bytes) {
        (Some(s), _) if s.open == 0 => format!("{} of {}", size(s.bytes), size(s.all_bytes)),
        (Some(s), _) => {
            // The rest is as large as those whose size is known.
            let known = s.all_files - s.open;
            if known == 0 { "connecting".into() } else { format!("{} of about {}", size(s.bytes), size(s.all_bytes / known as u64 * s.all_files as u64)) }
        }
        (None, Some(all)) if h.files > 0 && h.files < h.all => format!("{} · {} of {}", files(h.all), size(h.bytes), size(all)),
        (None, Some(all)) => format!("{} · {}", files(h.all), size(all)),
        (None, None) if h.files > 0 => format!("{} · {} here", files(h.all), size(h.bytes)),
        (None, None) => files(h.all),
    };
    set(&el.find(".data-info"), &info);
    let act = |name: &str| el.find(&format!("[data-act=\"{name}\"]"));
    hide(&act("cancel"), state.is_none());
    hide(&act("get"), state.is_some() || h.files == h.all);
    let failed_note = OPEN.with_borrow(|o| o.notes.contains_key(key));
    set(&act("get"), if failed_note { "Retry failed" } else if h.files > 0 { "Resume" } else { "Download" });
    hide(&act("remove"), state.is_some() || h.files == 0);
    let bar = el.find(".data-bar");
    hide(&bar, state.is_none());
    if let Some(s) = state {
        let share = if s.open == 0 && s.all_bytes > 0 { s.bytes as f64 / s.all_bytes as f64 } else { s.files as f64 / s.all_files.max(1) as f64 };
        bar.find("i").get("style").set("width", format!("{:.1}%", 100.0 * share.min(1.0)));
    }
    let note = el.find(".data-note");
    let failed = state.filter(|s| !s.failed.is_empty()).map(|s| format!("{} not loaded so far: {}", files(s.failed.len()), s.failed[0]));
    let text = state.and_then(|s| s.waiting.clone()).or(failed).or_else(|| OPEN.with_borrow(|o| o.notes.get(key).cloned())).unwrap_or_default();
    hide(&note, text.is_empty());
    set(&note, &text);
}

fn draw_version(newer: Option<&List>) {
    let commit = commit();
    text_of("dataVersion", &if is_ours() { format!("{} · the app's own", &commit[..7]) } else { format!("{} · newer than the app", &commit[..7]) });
    let update = state(UPDATE).filter(|s| !s.over);
    let text = match &update {
        Some(s) => s.waiting.clone().unwrap_or_else(|| format!("Downloading the update: {} of {}, {} of {}", s.files, files(s.all_files), size(s.bytes), size(s.all_bytes))),
        None => OPEN.with_borrow(|o| o.notes.get(UPDATE).or(o.notes.get("version")).cloned()).unwrap_or_default(),
    };
    text_of("dataVersionNote", &text);
    hide(&id("dataVersionNote"), text.is_empty());
    hide(&id("dataUpdate"), newer.is_none() || update.is_some());
    hide(&id("dataUpdateCancel"), update.is_none());
    hide(&id("dataBack"), is_ours() || update.is_some());
    id("dataCheck").set("disabled", CHECKING.get() || update.is_some());
    let agreed = saved().agreed;
    let text: Vec<String> = agreed.iter().map(|(k, t)| format!("{} ({})", title(k), day_of(*t))).collect();
    text_of("dataAgreed", &if text.is_empty() { "You have not agreed to a download yet. Rooms and listeners are loaded one by one when they are chosen.".into() } else { format!("You agreed to: {}.", text.join(", ")) });
    let (n, bytes) = data::cache_size();
    text_of("dataCache", &if n == 0 { "nothing".into() } else { format!("{} · {}", files(n), size(bytes)) });
    hide(&id("dataCacheClear"), n == 0);
}

/// "2027-01-01", by this Mac's clock.
fn day_of(ms: f64) -> String {
    // SAFETY: plain numbers, and room for the answer.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&((ms / 1000.0) as libc::time_t), &mut t);
        t
    };
    format!("{:04}-{:02}-{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday)
}

async fn sure(text: String) -> bool {
    win().ask("confirm", args![text]).await.is_ok_and(|a| a.truthy())
}

fn remove(key: String) {
    spawn(async move {
        let h = look(&key);
        let again = "They are loaded again when they are needed.";
        if !sure(format!("Remove {} of “{}” ({})? {again}", files(h.files), title(&key), size(h.bytes))).await || running(&key) {
            return;
        }
        let targets: Vec<(String, PathBuf)> = items(&key).into_iter().map(|i| (i.name, i.to)).collect();
        let (tx, rx) = futures_channel::oneshot::channel();
        std::thread::spawn(move || {
            let mut failed = None;
            for (name, to) in targets {
                for p in [to.clone(), bulk::beside(&to, "part"), bulk::beside(&to, "tag")] {
                    if let Err(e) = std::fs::remove_file(&p) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            failed = Some(format!("{name}: {e}"));
                        }
                    }
                }
            }
            let _ = tx.send(failed);
        });
        let failed = rx.await.ok().flatten();
        if let Some(e) = &failed {
            toast(&format!("Not removed: {e}"), "error");
        }
        note(&key, failed);
        LOOKED.with_borrow_mut(|l| l.remove(&key));
        show();
    });
}

fn pressed(row: &J, act: &str) {
    let key = row.at("dataset.group").text();
    match act {
        "get" => {
            // Tables are asked for with what needs them.
            let agreed = saved().agreed;
            let yes = agreed.contains_key(&key) || key == "tables" && (agreed.contains_key("rooms") || agreed.contains_key("heads"));
            if yes { start(&key) } else { ask(vec![if key == "tables" { "rooms".into() } else { key }]) }
        }
        "cancel" => {
            bulk(&key).inspect(|b| b.cancel(&key));
            tick();
        }
        "remove" => remove(key),
        "credits" => {
            let open = OPEN.with_borrow_mut(|o| {
                let open = o.credits.as_deref() != Some(&key);
                o.credits = open.then(|| key.clone());
                open
            });
            for el in id("settingsData").all(".data-credits") {
                if !el.bool("hidden") {
                    el.set("innerHTML", "");
                    el.set("hidden", true);
                }
            }
            if open {
                let el = row.find(".data-credits");
                el.set("innerHTML", credits_html(&key));
                el.set("hidden", false);
            }
        }
        _ => {}
    }
}

pub fn init() {
    id("settingsData").on("click", |e| {
        let b = e.get("target").call("closest", args!["[data-act]"]);
        let row = e.get("target").call("closest", args![".data-row"]);
        if b.truthy() && row.truthy() {
            pressed(&row, &b.at("dataset.act").text());
        }
    });
    id("dataCheck").on("click", |_| check_updates());
    id("dataUpdate").on("click", |_| spawn(async {
        let Some(newer) = OPEN.with_borrow(|o| o.newer.clone()) else { return };
        let get = items(UPDATE);
        let bytes: u64 = get.iter().filter_map(|i| i.size).sum();
        if sure(format!("Download {} ({}) and use version {} of the datasets? Rooms made with it can sound different. You can go back at any time.", files(get.len()), size(bytes), &newer.commit()[..7])).await {
            start(UPDATE);
        }
    }));
    id("dataUpdateCancel").on("click", |_| {
        bulk(UPDATE).inspect(|b| b.cancel(UPDATE));
        tick();
    });
    id("dataBack").on("click", |_| spawn(async {
        if sure("Go back to the version of the datasets that this app was tested with? The newer files stay stored.".into()).await {
            use_version(data::COMMIT);
            show();
        }
    }));
    id("dataCacheClear").on("click", |_| spawn(async {
        if sure("Remove what was loaded for single rooms and listeners? It is loaded again when it is needed.".into()).await {
            data::clear_cache();
            show();
        }
    }));
    id("dataAskYes").on("click", |_| answered(true));
    id("dataAskNo").on("click", |_| answered(false));
    id("dataAskAsh").on("change", |_| choice());
    id("dataAskShow").on("click", |_| {
        let open = id("dataAskCredits").bool("hidden");
        id("dataAskCredits").set("hidden", !open);
        id("dataAskShow").call("setAttribute", args!["aria-expanded", if open { "true" } else { "false" }]);
        id("dataAskShow").set("textContent", if open { "Hide licences and credits" } else { "Show licences and credits" });
    });
    // Before the settings below it hear of the key.
    doc().on_capture("keydown", |e| if e.str("key") == "Escape" && !id("dataAsk").get("classList").call("contains", args!["hidden"]).truthy() {
        e.call("stopImmediatePropagation", &[]);
        answered(false);
    });
    for b in doc().all("[data-drawer=\"room\"]") {
        b.on("click", |_| offer());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short() {
        assert_eq!([size(605_967_360), size(1_500_000_000), size(100)], ["606.0 MB", "1.50 GB", "1 kB"]);
    }

    #[test]
    fn one_word_for_each_state() {
        let h = |files, all| Have { files, bytes: 0, all, all_bytes: None };
        assert_eq!([word(&h(0, 3), false).1, word(&h(3, 3), false).1, word(&h(1, 3), false).1, word(&h(3, 3), true).1], ["missing", "stored", "1 of 3 stored", "update"]);
    }
}
