//! Snapshots and backup files, as far as they are only files: what a configuration consists of, a store in which each content
//! lies once under its SHA-256, a tar file for the outside, and the exchange of everything at once. The page's part is in
//! `snapshots.rs`. Nothing here needs the page, so it can work on a thread of its own.
//!
//! In the app's folder: `snapshots/list/ID.json`, `snapshots/files/HASH`, and while a state is brought back `snapshots/ready`.

use std::{collections::{BTreeMap, BTreeSet, HashMap}, fs, io::{self, Read, Write}, ops::Range, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use webish::files;

pub const DB: &str = "pubicBriqPersistV1";
/// Of snapshots and backup files. A newer one is refused.
pub const VERSION: u32 = 1;
const FORMAT: &str = "mybrir-backup";
pub const HISTORY: &str = "historyV1";
pub const LIBRARY: &str = "presetLibraryV1";
/// Whether live input ran: that is no choice to bring back.
pub const LIVE: &str = "pubic.live.v1";

/// What belongs to a configuration. Not in it: where one is in the app (page, drawers), the tracks of the players, which are
/// media, downloads, and what can be computed again. A new setting has to be named here, and read again in `snapshots::reload`.
pub const SETTINGS: [&str; 7] = ["pubic.settings.v1", LIVE, "mybrirLook", "mybrirOutput", "mybrirSpectrumDetail", "mybrirRecordSource", "mybrirRecordFormat"];
pub const VALUES: [(&str, &str); 12] = [
    ("kv", HISTORY), ("kv", "spatialBrirV2"),
    ("files", "iem"), ("files", "preset"), ("files", "brir"), ("files", "apo"),
    ("files", "userSofa"), ("files", "customRoom"), ("files", "userRoomTarget"), ("files", "userSub"),
    ("files", "background:light"), ("files", "background:dark"),
];
/// The samples of BRIRs, under names made by `undo.rs`.
pub const BLOBS: &str = "brirBlobs";

const MIB: u64 = 1 << 20;

/// The most a file may have; 0: it does not belong here. Names from outside get no further than this.
fn limit(table: &str, key: &str) -> u64 {
    match (table, key) {
        ("kv", HISTORY) => 64 * MIB,
        ("kv", LIBRARY) => 1024 * MIB,
        (BLOBS, id) if id.len() <= 64 && id.starts_with('b') && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => 256 * MIB,
        _ if VALUES.contains(&(table, key)) => 1024 * MIB,
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub table: String,
    pub key: String,
    pub hash: String,
    pub size: u64,
}

/// What the list says about a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Summary {
    pub room: String,
    pub listener: String,
    pub brir: String,
    pub effects: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub id: String,
    pub name: String,
    /// Milliseconds since 1970.
    pub made: f64,
    /// The app's version.
    pub app: String,
    /// Made by the app before it brought back another one.
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub summary: Summary,
    pub settings: BTreeMap<String, String>,
    pub files: Vec<Part>,
}

/// The first file in a backup.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub app: String,
    pub made: f64,
    pub current: Snapshot,
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    #[serde(default)]
    pub presets: Option<Part>,
    /// Which downloads were there. They are not in the file.
    #[serde(default)]
    pub datasets: Vec<String>,
}

type Res<T> = Result<T, String>;

fn at<T>(path: &Path, r: io::Result<T>) -> Res<T> {
    r.map_err(|e| format!("{}: {e}", path.file_name().unwrap_or_default().to_string_lossy()))
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The version alone first: a newer format may have other fields.
fn known_version(json: &serde_json::Value) -> Res<()> {
    match json["version"].as_u64() {
        Some(v) if v == VERSION as u64 => Ok(()),
        Some(v) if v > VERSION as u64 => Err(format!("it was made by a newer version of MyBRIR (format {v}, this app knows {VERSION})")),
        _ => Err("it has no known version".into()),
    }
}

impl Part {
    fn check(&self) -> Res<()> {
        let most = limit(&self.table, &self.key);
        if most == 0 {
            return Err(format!("it holds something that does not belong there: {:.40}/{:.80}", self.table, self.key));
        }
        if !is_hash(&self.hash) || self.size > most {
            return Err(format!("the entry for {} is damaged", self.key));
        }
        Ok(())
    }
}

impl Snapshot {
    /// All names, sizes and settings, as if a stranger had written them.
    pub fn check(&self) -> Res<()> {
        if self.version != VERSION {
            return Err("it has no known version".into());
        }
        if !is_id(&self.id) || self.name.chars().count() > 200 || !self.made.is_finite() {
            return Err("its name or date is damaged".into());
        }
        if let Some((key, _)) = self.settings.iter().find(|(k, v)| !SETTINGS.contains(&k.as_str()) || v.len() as u64 > MIB) {
            return Err(format!("it holds a setting that does not belong there: {key:.80}"));
        }
        let mut seen = BTreeSet::new();
        for p in &self.files {
            p.check()?;
            if p.key == LIBRARY || !seen.insert((p.table.as_str(), p.key.as_str())) {
                return Err(format!("{} does not belong there, or not twice", p.key));
            }
        }
        if !seen.contains(&("kv", HISTORY)) {
            return Err("the effects are missing in it".into());
        }
        Ok(())
    }

    /// As it was in a folder, or in a file of its own.
    pub fn read(text: &[u8]) -> Res<Snapshot> {
        let json: serde_json::Value = serde_json::from_slice(text).map_err(|_| "its list is damaged".to_string())?;
        known_version(&json)?;
        let s: Snapshot = serde_json::from_value(json).map_err(|e| format!("its list is damaged ({e})"))?;
        s.check().map(|_| s)
    }

    pub fn part(&self, table: &str, key: &str) -> Option<&Part> {
        self.files.iter().find(|p| p.table == table && p.key == key)
    }
}

fn hash_of(path: &Path) -> io::Result<(String, u64)> {
    let (mut file, mut sum, mut size) = (fs::File::open(path)?, Sha256::new(), 0);
    let mut piece = vec![0; 1 << 16];
    loop {
        match file.read(&mut piece)? {
            0 => return Ok((hex(sum), size)),
            n => {
                sum.update(&piece[..n]);
                size += n as u64;
            }
        }
    }
}

fn hex(sum: Sha256) -> String {
    sum.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Either the old or the new content is there.
fn write(path: &Path, bytes: &[u8]) -> Res<()> {
    let new = path.with_extension("new");
    at(path, fs::write(&new, bytes).and_then(|_| fs::rename(&new, path)))
}

fn mapped(path: &Path) -> Res<memmap2::Mmap> {
    // SAFETY: files in the store are never changed, only made and removed.
    at(path, fs::File::open(path).and_then(|f| unsafe { memmap2::Mmap::map(&f) }))
}

/// The folder `snapshots`.
#[derive(Clone)]
pub struct Store(PathBuf);

/// What came out of it, and what is wrong with the rest.
pub type Listed = (Vec<Snapshot>, Vec<String>);

impl Store {
    pub fn open(folder: &Path) -> Res<Store> {
        let s = Store(folder.join("snapshots"));
        for d in ["list", "files"] {
            at(&s.0, fs::create_dir_all(s.0.join(d)))?;
        }
        Ok(s)
    }

    pub fn file(&self, hash: &str) -> PathBuf {
        self.0.join("files").join(hash)
    }

    /// The file as it is now. macOS clones it: no time, no space. `add` gives it its name.
    pub fn clone_in(&self, from: &Path, n: usize) -> Res<PathBuf> {
        let to = self.0.join("files").join(format!("taken-{n}"));
        at(from, fs::copy(from, &to))?;
        Ok(to)
    }

    pub fn add(&self, taken: &Path, table: &str, key: &str) -> Res<Part> {
        let (hash, size) = at(taken, hash_of(taken))?;
        let to = self.file(&hash);
        // One that is there already, too: it may have been damaged since.
        at(&to, fs::rename(taken, &to))?;
        let part = Part { table: table.into(), key: key.into(), hash, size };
        part.check().map(|_| part)
    }

    pub fn add_bytes(&self, bytes: &[u8], table: &str, key: &str) -> Res<Part> {
        let path = self.0.join("files/made");
        at(&path, fs::write(&path, bytes))?;
        self.add(&path, table, key)
    }

    pub fn save(&self, s: &Snapshot) -> Res<()> {
        s.check()?;
        write(&self.0.join("list").join(format!("{}.json", s.id)), &serde_json::to_vec(s).map_err(|e| e.to_string())?)
    }

    /// Newest first.
    pub fn list(&self) -> Listed {
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for e in fs::read_dir(self.0.join("list")).into_iter().flatten().flatten() {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            match at(&path, fs::read(&path)).and_then(|t| Snapshot::read(&t)) {
                Ok(s) if s.id == name => good.push(s),
                Ok(_) => bad.push(format!("Snapshot {name}: its name is another one inside")),
                Err(e) => bad.push(format!("Snapshot {name}: {e}")),
            }
        }
        good.sort_by(|a: &Snapshot, b| b.made.total_cmp(&a.made));
        (good, bad)
    }

    pub fn remove(&self, id: &str) -> Res<()> {
        if !is_id(id) {
            return Err("there is no such snapshot".into());
        }
        let path = self.0.join("list").join(format!("{id}.json"));
        at(&path, fs::remove_file(&path))?;
        self.tidy()
    }

    /// Only the newest of those that the app has made.
    pub fn keep_automatic(&self, most: usize) -> Res<()> {
        self.list().0.iter().filter(|s| s.auto).skip(most).try_for_each(|s| self.remove(&s.id))
    }

    /// Contents that no snapshot has any more go. While one cannot be read, nothing does: it may be readable again.
    pub fn tidy(&self) -> Res<()> {
        let (good, bad) = self.list();
        if !bad.is_empty() {
            return Ok(());
        }
        let used: BTreeSet<&str> = good.iter().flat_map(|s| &s.files).map(|p| p.hash.as_str()).collect();
        let dir = self.0.join("files");
        for e in at(&dir, fs::read_dir(&dir))?.flatten() {
            if !e.file_name().to_str().is_some_and(|n| used.contains(n)) {
                at(&e.path(), fs::remove_file(e.path()))?;
            }
        }
        Ok(())
    }

    /// Whether everything of it is there, and as it was.
    pub fn verify(&self, s: &Snapshot) -> Res<()> {
        s.check()?;
        for p in &s.files {
            let path = self.file(&p.hash);
            let found = hash_of(&path).map_err(|e| format!("{} of this snapshot cannot be read: {e}", p.key))?;
            if found != (p.hash.clone(), p.size) || !files::whole(&mapped(&path)?) {
                return Err(format!("{} of this snapshot is damaged", p.key));
            }
        }
        Ok(())
    }

    // ---- bringing back ----

    /// First half: all that will be there lies ready, on the same disk. Nothing in use is touched.
    pub fn stage(&self, s: &Snapshot, settings: BTreeMap<String, Option<String>>) -> Res<()> {
        self.verify(s)?;
        let dir = self.0.join("staged");
        if dir.exists() {
            at(&dir, fs::remove_dir_all(&dir))?;
        }
        at(&dir, fs::create_dir(&dir))?;
        for (i, p) in s.files.iter().enumerate() {
            at(&dir, fs::copy(self.file(&p.hash), dir.join(i.to_string())))?;
        }
        let gone = VALUES.iter().filter(|(t, k)| s.part(t, k).is_none()).map(|(t, k)| (t.to_string(), k.to_string())).collect();
        let plan = Plan { files: s.files.iter().map(|p| (p.table.clone(), p.key.clone())).collect(), gone, settings };
        write(&dir.join("plan.json"), &serde_json::to_vec(&plan).map_err(|e| e.to_string())?)
    }

    /// Second half. From the renaming on it is decided: if the app ends before all is in its place, `finish` does the rest
    /// at the next start.
    pub fn exchange(&self) -> Res<()> {
        let ready = self.0.join("ready");
        at(&ready, fs::rename(self.0.join("staged"), &ready))?;
        self.finish()
    }

    fn finish(&self) -> Res<()> {
        let ready = self.0.join("ready");
        if !ready.exists() {
            return Ok(());
        }
        let text = at(&ready, fs::read(ready.join("plan.json")))?;
        let plan: Plan = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        let place = |table: &str, key: &str| if limit(table, key) > 0 { files::path_of(DB, table, key).ok_or("there is no folder to keep it in".to_string()) } else { Err(format!("{key} does not belong there")) };
        for (i, (table, key)) in plan.files.iter().enumerate() {
            let (from, to) = (ready.join(i.to_string()), place(table, key)?);
            if let Some(dir) = to.parent() {
                at(dir, fs::create_dir_all(dir))?;
            }
            // One that is not there any more is in its place already.
            if from.exists() {
                at(&to, fs::rename(&from, &to))?;
            }
        }
        for (table, key) in &plan.gone {
            let path = place(table, key)?;
            match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return at(&path, Err(e)),
                _ => {}
            }
        }
        files::change_settings(plan.settings).map_err(|e| e.text())?;
        at(&ready, fs::remove_dir_all(&ready))
    }
}

/// Before anything is read at the start: a state that was being brought back when the app ended.
pub fn finish(folder: &Path) -> Res<()> {
    Store(folder.join("snapshots")).finish()
}

#[derive(Serialize, Deserialize)]
struct Plan {
    /// Table and key; the file is named by its number.
    files: Vec<(String, String)>,
    gone: Vec<(String, String)>,
    settings: BTreeMap<String, Option<String>>,
}

// ---------------- the file ----------------

const BLOCK: usize = 512;

/// A plain tar file, which any other program can open: `manifest.json`, then `files/HASH`.
fn header(name: &str, size: u64) -> Res<[u8; BLOCK]> {
    if size >= 1 << 33 {
        return Err("a file of 8 GB or more does not fit into a backup".into());
    }
    let mut h = [0u8; BLOCK];
    let mut put = |at: usize, text: &str| h[at..at + text.len()].copy_from_slice(text.as_bytes());
    put(0, name);
    put(100, "0000644\0");
    put(108, "0000000\0");
    put(116, "0000000\0");
    put(124, &format!("{size:011o}\0"));
    put(136, "00000000000\0");
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\x0000");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(h)
}

fn pad(size: u64) -> usize {
    (BLOCK - size as usize % BLOCK) % BLOCK
}

/// Writes a backup of what is in the store; `library` is the store's file of the presets, if they are wanted.
pub fn write_backup(store: &Store, m: &Manifest, to: &Path) -> Res<()> {
    let text = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
    let mut out = io::BufWriter::new(at(to, fs::File::create(to))?);
    let mut put = |bytes: &[u8]| at(to, out.write_all(bytes));
    put(&header("manifest.json", text.len() as u64)?)?;
    put(&text)?;
    put(&[0; BLOCK][..pad(text.len() as u64)])?;
    let mut done = BTreeSet::new();
    for p in parts(m) {
        if !done.insert(&p.hash) {
            continue;
        }
        let mut sum = Sha256::new();
        put(&header(&format!("files/{}", p.hash), p.size)?)?;
        let path = store.file(&p.hash);
        let mut left = p.size;
        let mut file = at(&path, fs::File::open(&path))?;
        let mut piece = vec![0; 1 << 16];
        while left > 0 {
            let n = at(&path, file.read(&mut piece))?.min(left as usize);
            if n == 0 {
                return Err(format!("{} is shorter than it was", p.key));
            }
            sum.update(&piece[..n]);
            put(&piece[..n])?;
            left -= n as u64;
        }
        if hex(sum) != p.hash {
            return Err(format!("{} is damaged", p.key));
        }
        put(&[0; BLOCK][..pad(p.size)])?;
    }
    put(&[0; 2 * BLOCK])?;
    at(to, out.flush())
}

fn parts(m: &Manifest) -> impl Iterator<Item = &Part> {
    m.snapshots.iter().chain([&m.current]).flat_map(|s| &s.files).chain(&m.presets)
}

impl Manifest {
    pub fn new(app: &str, made: f64, current: Snapshot) -> Manifest {
        Manifest { format: FORMAT.into(), version: VERSION, app: app.into(), made, current, snapshots: Vec::new(), presets: None, datasets: Vec::new() }
    }
}

/// A backup that has been checked: nothing in it is taken on trust.
pub struct Backup {
    pub manifest: Manifest,
    /// Where each content lies in the file.
    places: HashMap<String, Range<usize>>,
}

impl Backup {
    pub fn read(b: &[u8]) -> Res<Backup> {
        let cut = || "it ends too early".to_string();
        let (mut places, mut manifest, mut i) = (HashMap::new(), None, 0);
        loop {
            let h = b.get(i..i + BLOCK).ok_or_else(cut)?;
            i += BLOCK;
            if h.iter().all(|&b| b == 0) {
                break;
            }
            let number = |r: Range<usize>| std::str::from_utf8(&h[r]).ok().and_then(|s| u64::from_str_radix(s.trim_matches(['\0', ' ']), 8).ok());
            let sum: u64 = h.iter().enumerate().map(|(n, &b)| if (148..156).contains(&n) { 32 } else { b as u64 }).sum();
            if &h[257..262] != b"ustar" || number(148..156) != Some(sum) {
                return Err(if i == BLOCK { "it is no backup of MyBRIR".into() } else { "it is damaged".into() });
            }
            let name = std::str::from_utf8(&h[..100]).unwrap_or("?").trim_end_matches('\0');
            // A plain file, and no first part of a longer name.
            if h[156] != b'0' || h[345] != 0 {
                return Err(format!("it holds something that does not belong there: {name:?}"));
            }
            let size = number(124..136).and_then(|n| usize::try_from(n).ok()).ok_or("it is damaged")?;
            let range = i..i.checked_add(size).filter(|&e| e <= b.len()).ok_or_else(cut)?;
            i = range.end + pad(size as u64);
            match (&manifest, name.strip_prefix("files/")) {
                (None, _) if name == "manifest.json" && size as u64 <= 32 * MIB => manifest = Some(&b[range]),
                (Some(_), Some(hash)) if is_hash(hash) && places.insert(hash.to_string(), range).is_none() => {}
                _ => return Err(format!("it holds something that does not belong there: {name:?}")),
            }
        }
        let json: serde_json::Value = serde_json::from_slice(manifest.ok_or("it is no backup of MyBRIR")?).map_err(|_| "its list is damaged".to_string())?;
        if json["format"] != FORMAT {
            return Err("it is no backup of MyBRIR".into());
        }
        known_version(&json)?;
        let manifest: Manifest = serde_json::from_value(json).map_err(|e| format!("its list is damaged ({e})"))?;
        for s in manifest.snapshots.iter().chain([&manifest.current]) {
            s.check().map_err(|e| format!("{:.80}: {e}", s.name))?;
        }
        if let Some(p) = &manifest.presets {
            p.check()?;
            if (p.table.as_str(), p.key.as_str()) != ("kv", LIBRARY) {
                return Err("its presets are damaged".into());
            }
        }
        let mut known = BTreeSet::new();
        for p in parts(&manifest) {
            let bytes = places.get(&p.hash).map(|r| &b[r.clone()]).ok_or_else(|| format!("{} is missing in it", p.key))?;
            if bytes.len() as u64 != p.size {
                return Err(format!("{} has another size than it should", p.key));
            }
            if known.insert(&p.hash) && (hex(Sha256::new_with_prefix(bytes)) != p.hash || !files::whole(bytes)) {
                return Err(format!("{} is damaged", p.key));
            }
        }
        if known.len() != places.len() {
            return Err("it holds more than its list says".into());
        }
        Ok(Backup { places, manifest })
    }

    /// Its contents into the store. What no snapshot uses in the end goes with the next `tidy`.
    pub fn take_in(&self, b: &[u8], store: &Store) -> Res<()> {
        for (hash, place) in &self.places {
            let to = store.file(hash);
            // One that is there may have been damaged since.
            if hash_of(&to).is_ok_and(|(h, _)| h == *hash) {
                continue;
            }
            write(&to, &b[place.clone()])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webish::{files::pack, value::Kind, JsValue};

    /// A folder of the test's own, which `webish` keeps everything in on this thread.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mybrir-vault-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        files::keep_in(dir.clone());
        dir
    }

    fn value(text: &str) -> JsValue {
        let v = JsValue::new(Kind::Plain);
        v.set("text", text);
        v
    }

    fn put(table: &str, key: &str, text: &str) {
        files::put(DB, table, key, &value(text)).unwrap();
    }

    fn there(table: &str, key: &str) -> Option<String> {
        files::get(DB, table, key).map(|v| v.get("text").text())
    }

    /// Of all that is in the tables now.
    fn snapshot(store: &Store, id: &str, made: f64, auto: bool) -> Snapshot {
        let mut files = Vec::new();
        let blobs = files::keys(DB, BLOBS);
        for (t, k) in VALUES.into_iter().chain(blobs.iter().map(|b| (BLOBS, b.as_str()))) {
            let from = files::path_of(DB, t, k).unwrap();
            if from.exists() {
                files.push(store.add(&store.clone_in(&from, files.len()).unwrap(), t, k).unwrap());
            }
        }
        let settings = [("mybrirLook".to_string(), format!("{{\"of\":\"{id}\"}}"))].into();
        let s = Snapshot { version: VERSION, id: id.into(), name: format!("Snapshot {id}"), made, app: "test".into(), auto, summary: Summary::default(), settings, files };
        store.save(&s).unwrap();
        s
    }

    fn wanted(s: &Snapshot) -> BTreeMap<String, Option<String>> {
        SETTINGS.iter().map(|k| (k.to_string(), s.settings.get(*k).cloned())).collect()
    }

    fn setting(key: &str) -> Option<String> {
        files::local_storage().call("getItem", &[key.into()]).unwrap().as_string()
    }

    #[test]
    fn a_state_comes_back_and_contents_are_kept_once() {
        let dir = folder("back");
        let store = Store::open(&dir).unwrap();
        put("kv", HISTORY, "first");
        put("files", "brir", "room");
        put(BLOBS, "b1_1", "samples");
        let one = snapshot(&store, "one", 1.0, false);
        put("kv", HISTORY, "second");
        put("files", "iem", "headphones");
        let two = snapshot(&store, "two", 2.0, false);
        // Five contents and not seven: `brir` and the samples are the same in both.
        assert_eq!(fs::read_dir(dir.join("snapshots/files")).unwrap().count(), 5);
        assert_eq!(store.list().0.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["two", "one"]);
        store.stage(&one, wanted(&one)).unwrap();
        // Up to here nothing in use has changed.
        assert_eq!((there("kv", HISTORY).unwrap().as_str(), there("files", "iem").is_some()), ("second", true));
        store.exchange().unwrap();
        assert_eq!((there("kv", HISTORY).unwrap().as_str(), there("files", "brir").unwrap().as_str(), there("files", "iem")), ("first", "room", None));
        assert_eq!(setting("mybrirLook").unwrap(), "{\"of\":\"one\"}");
        // And the other way.
        store.stage(&two, wanted(&two)).unwrap();
        store.exchange().unwrap();
        assert_eq!((there("kv", HISTORY).unwrap().as_str(), there("files", "iem").unwrap().as_str()), ("second", "headphones"));
        store.remove("two").unwrap();
        assert!(store.verify(&one).is_ok() && store.verify(&two).is_err());
        store.remove("one").unwrap();
        assert_eq!(fs::read_dir(dir.join("snapshots/files")).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_exchange_that_was_interrupted_is_finished_at_the_next_start() {
        let dir = folder("half");
        let store = Store::open(&dir).unwrap();
        put("kv", HISTORY, "old");
        put("files", "apo", "old");
        let old = snapshot(&store, "old", 1.0, false);
        put("kv", HISTORY, "new");
        put("files", "apo", "new");
        put("files", "iem", "new");
        // Staged only: the app ended before it was decided.
        store.stage(&old, wanted(&old)).unwrap();
        finish(&dir).unwrap();
        assert_eq!(there("kv", HISTORY).unwrap(), "new");
        // Decided, and one file is in its place already.
        let ready = dir.join("snapshots/ready");
        fs::rename(dir.join("snapshots/staged"), &ready).unwrap();
        fs::rename(ready.join("0"), files::path_of(DB, "kv", HISTORY).unwrap()).unwrap();
        finish(&dir).unwrap();
        assert_eq!((there("kv", HISTORY).unwrap().as_str(), there("files", "apo").unwrap().as_str(), there("files", "iem")), ("old", "old", None));
        assert!(!ready.exists() && finish(&dir).is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    /// How fast files are summed up: `cargo test --profile quick -p page -- --ignored --nocapture speed`.
    #[test]
    #[ignore = "a measurement"]
    fn speed() {
        let dir = folder("speed");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("large"), vec![7; 256 << 20]).unwrap();
        let begun = std::time::Instant::now();
        hash_of(&dir.join("large")).unwrap();
        println!("{:.0} MB a second", 268.4 / begun.elapsed().as_secs_f64());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn three_automatic_ones_stay() {
        let dir = folder("auto");
        let store = Store::open(&dir).unwrap();
        put("kv", HISTORY, "x");
        for i in 0..5 {
            snapshot(&store, &format!("auto-{i}"), i as f64, true);
        }
        snapshot(&store, "mine", -1.0, false);
        store.keep_automatic(3).unwrap();
        assert_eq!(store.list().0.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["auto-4", "auto-3", "auto-2", "mine"]);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A backup of two snapshots, as bytes.
    fn backup(store: &Store) -> (Manifest, Vec<u8>) {
        put("kv", HISTORY, "first");
        put("files", "background:dark", &"picture".repeat(1000));
        let one = snapshot(store, "one", 1.0, false);
        put("kv", HISTORY, "second");
        put(BLOBS, "b12_3", "samples");
        let mut m = Manifest::new("0.3.0", 5.0, snapshot(store, "two", 2.0, false));
        m.snapshots = vec![one];
        m.datasets = vec!["a room".into()];
        let to = store.0.join("out");
        write_backup(store, &m, &to).unwrap();
        (m, fs::read(to).unwrap())
    }

    #[test]
    fn a_backup_goes_to_another_mac() {
        let dir = folder("from");
        let (m, bytes) = backup(&Store::open(&dir).unwrap());
        let there_dir = folder("to");
        let store = Store::open(&there_dir).unwrap();
        let b = Backup::read(&bytes).unwrap();
        assert_eq!(b.manifest, m);
        b.take_in(&bytes, &store).unwrap();
        store.stage(&m.current, wanted(&m.current)).unwrap();
        store.exchange().unwrap();
        assert_eq!((there("kv", HISTORY).unwrap().as_str(), there(BLOBS, "b12_3").unwrap().as_str()), ("second", "samples"));
        store.save(&m.snapshots[0]).unwrap();
        store.tidy().unwrap();
        store.verify(&store.list().0[0]).unwrap();
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(there_dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let dir = folder("damaged");
        let (_, bytes) = backup(&Store::open(&dir).unwrap());
        assert!(Backup::read(&bytes).is_ok());
        for n in [0, 100, BLOCK, 5000, bytes.len() - 3 * BLOCK, bytes.len() - 2 * BLOCK] {
            assert!(Backup::read(&bytes[..n]).is_err(), "cut at {n}");
        }
        // One bit anywhere but in the padding: found.
        for i in (0..bytes.len() - 2 * BLOCK).step_by(97).filter(|&i| bytes[i] != 0) {
            let mut b = bytes.clone();
            b[i] ^= 1;
            assert!(Backup::read(&b).is_err_and(|e| !e.is_empty()) || same_but_words(&bytes, &b), "byte {i}");
        }
        assert!(Backup::read(b"PK\x03\x04").is_err() && Backup::read(&[b'x'; 2000]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A changed letter in a name of the list, or a digit of a date: the list has no sum of its own.
    fn same_but_words(a: &[u8], b: &[u8]) -> bool {
        let of = |x: &[u8]| Backup::read(x).unwrap().manifest;
        let (a, b) = (of(a), of(b));
        parts(&a).map(|p| &p.hash).eq(parts(&b).map(|p| &p.hash))
    }

    /// The same backup with another list.
    fn with_list(store: &Store, m: &Manifest, change: impl Fn(&mut serde_json::Value)) -> Vec<u8> {
        let mut json = serde_json::to_value(m).unwrap();
        change(&mut json);
        let text = serde_json::to_vec(&json).unwrap();
        let mut out = header("manifest.json", text.len() as u64).unwrap().to_vec();
        out.extend(&text);
        out.resize(out.len() + pad(text.len() as u64), 0);
        let whole = fs::read(store.0.join("out")).unwrap();
        let first = usize::from_str_radix(std::str::from_utf8(&whole[124..135]).unwrap(), 8).unwrap();
        out.extend(&whole[BLOCK + first + pad(first as u64)..]);
        out
    }

    #[test]
    fn a_file_from_a_stranger_gets_nowhere() {
        let dir = folder("stranger");
        let store = Store::open(&dir).unwrap();
        let (m, bytes) = backup(&store);
        let error = |change: &dyn Fn(&mut serde_json::Value)| Backup::read(&with_list(&store, &m, change)).err().unwrap_or_default();
        assert_eq!(error(&|_| {}), "");
        assert!(error(&|j| j["version"] = 2.into()).contains("newer version"));
        assert!(error(&|j| j["current"]["version"] = 0.into()).contains("version"));
        assert!(error(&|j| j["format"] = "other".into()).contains("no backup"));
        // Places outside of the tables, by table, by key, by a blob's name.
        for (table, key) in [("..", "x"), ("kv", "../../settings.json"), ("files", ".."), (BLOBS, "b/../../x"), (BLOBS, ".."), ("kv", "other"), ("kv", LIBRARY)] {
            let e = error(&|j| {
                j["current"]["files"][1]["table"] = table.into();
                j["current"]["files"][1]["key"] = key.into();
            });
            assert!(e.contains("not belong"), "{table}/{key}: {e}");
        }
        for id in ["../x", "", "a/b", ".."] {
            assert!(!error(&|j| j["snapshots"][0]["id"] = id.into()).is_empty(), "{id}");
        }
        assert!(error(&|j| j["current"]["settings"]["other"] = "x".into()).contains("not belong"));
        assert!(error(&|j| j["current"]["files"][0]["size"] = 3.into()).contains("size"));
        assert!(error(&|j| j["current"]["files"][0]["hash"] = "../../../../x".into()).contains("damaged"));
        assert!(error(&|j| j["snapshots"] = serde_json::json!([])).contains("more than"));
        assert!(error(&|j| j["current"]["files"] = serde_json::json!([])).contains("missing"));
        // Another name in the archive itself, a link, and a second list.
        let renamed = |name: &str, kind: u8| {
            let mut b = bytes.clone();
            let first = usize::from_str_radix(std::str::from_utf8(&b[124..135]).unwrap(), 8).unwrap();
            let i = BLOCK + first + pad(first as u64);
            let mut h = header(name, u64::from_str_radix(std::str::from_utf8(&b[i + 124..i + 135]).unwrap(), 8).unwrap()).unwrap();
            h[156] = kind;
            h[148..156].fill(b' ');
            let sum: u32 = h.iter().map(|&b| b as u32).sum();
            h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            b[i..i + BLOCK].copy_from_slice(&h);
            b
        };
        for (name, kind) in [("../../evil", b'0'), ("/tmp/evil", b'0'), ("files/../evil", b'0'), ("manifest.json", b'0'), (&*format!("files/{}", "a".repeat(64)), b'2')] {
            assert!(Backup::read(&renamed(name, kind)).err().unwrap().contains("not belong"), "{name}");
        }
        // Right sums do not make a value of something else.
        let odd = store.0.join("odd");
        fs::write(&odd, b"not a value").unwrap();
        let part = store.add(&odd, "kv", HISTORY).unwrap();
        let mut current = m.current.clone();
        current.files[0] = part;
        let to = store.0.join("out2");
        write_backup(&store, &Manifest::new("x", 0.0, current), &to).unwrap();
        assert!(Backup::read(&fs::read(to).unwrap()).err().unwrap().contains("damaged"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_snapshot_changes_nothing() {
        let dir = folder("rotten");
        let store = Store::open(&dir).unwrap();
        put("kv", HISTORY, "good");
        let s = snapshot(&store, "s", 1.0, false);
        put("kv", HISTORY, "now");
        fs::write(store.file(&s.files[0].hash), b"other").unwrap();
        assert!(store.stage(&s, wanted(&s)).unwrap_err().contains("damaged"));
        assert_eq!(there("kv", HISTORY).unwrap(), "now");
        // A list that cannot be read is told, and nothing is thrown away then.
        fs::write(dir.join("snapshots/list/odd.json"), b"{").unwrap();
        store.tidy().unwrap();
        assert!(store.list().1.len() == 1 && store.file(&s.files[0].hash).exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
