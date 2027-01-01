//! Files, and what survives the end of the app: settings (`localStorage`) and tables of values
//! (IndexedDB in the browser). Kept in a folder; without one, in memory only.

use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};

use crate::{dom, object::{self, method}, promise, value::{bytes, error, Bytes, Data, Host, Kind, Ty}, JsValue};

thread_local! {
    static FOLDER: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static SETTINGS: RefCell<Option<BTreeMap<String, String>>> = const { RefCell::new(None) };
    static TABLES: RefCell<BTreeMap<String, JsValue>> = const { RefCell::new(BTreeMap::new()) };
}

/// Where everything is kept from now on.
pub fn keep_in(folder: PathBuf) {
    FOLDER.set(Some(folder));
    SETTINGS.set(None);
}

/// Where larger things of the app's own can be written: its folder, or a temporary one.
pub fn folder() -> PathBuf {
    FOLDER.with_borrow(|f| f.clone()).unwrap_or_else(std::env::temp_dir)
}

/// The app's folder, if there is one: only then anything can be stored for good.
pub fn kept() -> Option<PathBuf> {
    FOLDER.with_borrow(Clone::clone)
}

/// Whether a table has something under this key, without reading it.
pub fn has(db: &str, name: &str, key: &str) -> bool {
    match table(db, name) {
        Some(t) => t.join(file_name(key)).is_file(),
        None => TABLES.with_borrow(|t| t.contains_key(&format!("{db}/{name}/{key}"))),
    }
}

/// Files and bytes of a table on the disk.
pub fn size(db: &str, name: &str) -> (usize, u64) {
    let files = table(db, name).and_then(|t| std::fs::read_dir(t).ok()).into_iter().flatten().flatten();
    files.filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).fold((0, 0), |(n, all), m| (n + 1, all + m.len()))
}

/// Where a value of a table is kept, or would be.
pub fn path_of(db: &str, name: &str, key: &str) -> Option<PathBuf> {
    table(db, name).map(|t| t.join(file_name(key)))
}

/// Several settings at once: all of them are kept, or none. `None` removes one.
pub fn change_settings(changes: impl IntoIterator<Item = (String, Option<String>)>) -> Result<(), JsValue> {
    let before = settings(|s| s.clone());
    settings(|s| for (key, value) in changes {
        match value {
            Some(v) => s.insert(key, v),
            None => s.remove(&key),
        };
    });
    save_settings().inspect_err(|_| settings(|s| *s = before))
}

/// A file as it is now, whatever happens to it later. A large one is not held in memory: macOS clones it, which takes neither
/// time nor space, and the clone is mapped.
pub fn taken(path: &std::path::Path, name: &str, kind: &str) -> std::io::Result<JsValue> {
    if std::fs::metadata(path)?.len() < LARGE as u64 {
        return Ok(file(name, kind, std::fs::read(path)?));
    }
    let copy = nameless();
    let made = std::fs::copy(path, &copy).and_then(|_| on_disk(&copy, name, kind));
    let _ = std::fs::remove_file(&copy);
    made
}

/// A file on the disk, not read into memory. It must not be changed while this is used.
pub fn on_disk(path: &std::path::Path, name: &str, kind: &str) -> std::io::Result<JsValue> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(self::file(name, kind, Vec::new()));
    }
    // SAFETY: as asked for above.
    Ok(of_shared(name, kind, Arc::new(unsafe { memmap2::Mmap::map(&file)? })))
}

/// Either the old or the new content is there, never a part.
fn write(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let new = path.with_extension("new");
    std::fs::write(&new, bytes)?;
    std::fs::rename(new, path)
}

fn settings<T>(f: impl FnOnce(&mut BTreeMap<String, String>) -> T) -> T {
    SETTINGS.with_borrow_mut(|s| {
        f(s.get_or_insert_with(|| {
            let path = FOLDER.with_borrow(|f| f.as_ref().map(|f| f.join("settings.json")));
            path.and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
        }))
    })
}

fn save_settings() -> Result<(), JsValue> {
    let Some(path) = FOLDER.with_borrow(|f| f.as_ref().map(|f| f.join("settings.json"))) else { return Ok(()) };
    let text = settings(|s| serde_json::to_vec(s)).map_err(|e| error(&e.to_string()))?;
    write(&path, &text).map_err(|e| error(&format!("settings: {e}")))
}

pub fn local_storage() -> JsValue {
    let o = JsValue::new(Kind::Plain);
    o.set("getItem", method(|_, a| Ok(settings(|s| s.get(&a[0].text()).cloned()).map_or(JsValue::Null, Into::into))));
    o.set("setItem", method(|_, a| {
        settings(|s| s.insert(a[0].text(), a[1].text()));
        save_settings().map(|_| JsValue::Undefined)
    }));
    o.set("removeItem", method(|_, a| {
        if settings(|s| s.remove(&a[0].text())).is_some() {
            save_settings()?;
        }
        Ok(JsValue::Undefined)
    }));
    o
}

// ---------------- values as bytes ----------------

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u64).to_le_bytes());
    out.extend(b);
}

pub fn pack(v: &JsValue, out: &mut Vec<u8>) {
    match v {
        JsValue::Undefined => out.push(0),
        JsValue::Null => out.push(1),
        JsValue::Bool(b) => out.extend([2, *b as u8]),
        JsValue::Num(x) => {
            out.push(3);
            out.extend(x.to_le_bytes());
        }
        JsValue::Str(s) => {
            out.push(4);
            put_bytes(out, s.as_bytes());
        }
        JsValue::Obj(o) => match &o.kind {
            Kind::Array(a) => {
                out.push(5);
                out.extend((a.borrow().len() as u64).to_le_bytes());
                a.borrow().iter().for_each(|x| pack(x, out));
            }
            Kind::Buffer(b) => {
                out.push(7);
                put_bytes(out, &b.borrow());
            }
            Kind::Typed { ty, bytes, at, len } => {
                out.extend([8, *ty as u8]);
                put_bytes(out, &bytes.borrow()[*at..at + len * ty.size()]);
            }
            Kind::Host(_) if v.host_ref::<File>().is_some() => {
                let f = v.host_ref::<File>().unwrap();
                out.push(9);
                for t in [&f.name, &f.kind] {
                    put_bytes(out, t.as_bytes());
                }
                put_bytes(out, f.bytes());
            }
            Kind::Date(t) => {
                out.push(3);
                out.extend(t.get().to_le_bytes());
            }
            Kind::Function(_) => out.push(0),
            _ => {
                out.push(6);
                let keys = object::keys(v);
                out.extend((keys.len() as u64).to_le_bytes());
                for k in keys {
                    put_bytes(out, k.as_bytes());
                    pack(&v.get(&k), out);
                }
            }
        },
    }
}

/// Whether these are the bytes of exactly one value, for a file that somebody else has made. Nothing of it is read into memory, and
/// values within values end at a depth that `unpack` can take.
pub fn whole(mut b: &[u8]) -> bool {
    fn part<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (n, rest) = b.split_at_checked(8)?;
        let (x, rest) = rest.split_at_checked(usize::try_from(u64::from_le_bytes(n.try_into().ok()?)).ok()?)?;
        *b = rest;
        Some(x)
    }
    fn value(b: &mut &[u8], depth: usize) -> Option<()> {
        let (kind, rest) = b.split_first()?;
        *b = rest;
        let skip = |b: &mut &[u8], n: usize| b.split_at_checked(n).map(|(_, rest)| *b = rest);
        let count = |b: &mut &[u8]| {
            let (n, rest) = b.split_at_checked(8)?;
            *b = rest;
            Some(u64::from_le_bytes(n.try_into().ok()?))
        };
        match kind {
            0 | 1 => Some(()),
            2 => skip(b, 1),
            3 => skip(b, 8),
            4 => std::str::from_utf8(part(b)?).ok().map(drop),
            5 | 6 if depth == 0 => None,
            5 => (0..count(b)?).try_for_each(|_| value(b, depth - 1)),
            6 => (0..count(b)?).try_for_each(|_| {
                std::str::from_utf8(part(b)?).ok()?;
                value(b, depth - 1)
            }),
            7 => part(b).map(drop),
            8 => {
                let (ty, rest) = b.split_first()?;
                *b = rest;
                let size = [1, 1, 2, 2, 4, 4, 4, 8].get(*ty as usize)?;
                (part(b)?.len() % size == 0).then_some(())
            }
            9 => {
                std::str::from_utf8(part(b)?).ok()?;
                std::str::from_utf8(part(b)?).ok()?;
                part(b).map(drop)
            }
            _ => None,
        }
    }
    value(&mut b, 48).is_some() && b.is_empty()
}

/// Of a value that is read: large ones stay where they are in their file.
fn memory(b: &[u8], from: Option<&Arc<memmap2::Mmap>>) -> Bytes {
    match from.filter(|_| b.len() >= ASIDE) {
        Some(m) => {
            let at = b.as_ptr() as usize - m.as_ptr() as usize;
            Rc::new(RefCell::new(Data::Shared(Arc::new(Part(m.clone(), at..at + b.len())))))
        }
        None => bytes(b.to_vec()),
    }
}

/// `from`: the mapped file that all of `b` lies in. Large files and arrays within it stay there.
pub fn unpack(b: &mut &[u8], from: Option<&Arc<memmap2::Mmap>>) -> Option<JsValue> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (x, rest) = b.split_at_checked(n)?;
        *b = rest;
        Some(x)
    }
    fn size(b: &mut &[u8]) -> Option<usize> {
        Some(u64::from_le_bytes(take(b, 8)?.try_into().ok()?) as usize)
    }
    fn part<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
        let n = size(b)?;
        take(b, n)
    }
    fn text(b: &mut &[u8]) -> Option<String> {
        String::from_utf8(part(b)?.to_vec()).ok()
    }
    Some(match take(b, 1)?[0] {
        0 => JsValue::Undefined,
        1 => JsValue::Null,
        2 => (take(b, 1)?[0] != 0).into(),
        3 => f64::from_le_bytes(take(b, 8)?.try_into().ok()?).into(),
        4 => text(b)?.into(),
        5 => {
            let n = size(b)?;
            JsValue::array((0..n).map(|_| unpack(b, from)).collect::<Option<_>>()?)
        }
        6 => {
            let o = JsValue::new(Kind::Plain);
            for _ in 0..size(b)? {
                let k = text(b)?;
                o.set(&k, unpack(b, from)?);
            }
            o
        }
        7 => {
            let n = part(b)?;
            JsValue::new(Kind::Buffer(memory(n, from)))
        }
        8 => {
            const ALL: [Ty; 8] = [Ty::U8, Ty::I8, Ty::U16, Ty::I16, Ty::U32, Ty::I32, Ty::F32, Ty::F64];
            let ty = *ALL.get(take(b, 1)?[0] as usize)?;
            let bytes = part(b)?;
            JsValue::new(Kind::Typed { ty, len: bytes.len() / ty.size(), bytes: memory(bytes, from), at: 0 })
        }
        9 => {
            let (name, kind) = (text(b)?, text(b)?);
            let bytes = part(b)?;
            match from.filter(|_| bytes.len() >= ASIDE) {
                Some(m) => {
                    let at = bytes.as_ptr() as usize - m.as_ptr() as usize;
                    of_shared(&name, &kind, Arc::new(Part(m.clone(), at..at + bytes.len())))
                }
                None => file(&name, &kind, bytes.to_vec()),
            }
        }
        _ => return None,
    })
}

// ---------------- tables ----------------

/// A key can hold anything, a file name cannot.
fn file_name(key: &str) -> String {
    key.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02x}") }).collect()
}
/// `%20` and the like.
pub fn unescaped(name: &str) -> String {
    let (b, mut out, mut i) = (name.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        match (b[i] == b'%').then(|| name.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten() {
            Some(x) => {
                out.push(x);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into()
}

fn table(db: &str, name: &str) -> Option<PathBuf> {
    FOLDER.with_borrow(|f| f.as_ref().map(|f| f.join(file_name(db)).join(file_name(name))))
}

pub fn get(db: &str, name: &str, key: &str) -> Option<JsValue> {
    match table(db, name) {
        Some(t) => {
            let file = std::fs::File::open(t.join(file_name(key))).ok()?;
            // SAFETY: `write` never changes a file, it puts a new one in its place.
            let map = Arc::new(unsafe { memmap2::Mmap::map(&file).ok()? });
            unpack(&mut &map[..], Some(&map))
        }
        None => TABLES.with_borrow(|t| t.get(&format!("{db}/{name}/{key}")).cloned()),
    }
}

pub fn put(db: &str, name: &str, key: &str, v: &JsValue) -> Result<(), JsValue> {
    // As in the browser, a copy is kept, not the thing itself.
    let mut bytes = Vec::new();
    pack(v, &mut bytes);
    match table(db, name) {
        Some(t) => write(&t.join(file_name(key)), &bytes).map_err(|e| error(&format!("{key}: {e}"))),
        None => {
            let copy = unpack(&mut bytes.as_slice(), None).unwrap_or_default();
            TABLES.with_borrow_mut(|t| t.insert(format!("{db}/{name}/{key}"), copy));
            Ok(())
        }
    }
}

pub fn delete(db: &str, name: &str, key: &str) {
    match table(db, name) {
        Some(t) => {
            let _ = std::fs::remove_file(t.join(file_name(key)));
        }
        None => {
            TABLES.with_borrow_mut(|t| t.remove(&format!("{db}/{name}/{key}")));
        }
    }
}

pub fn keys(db: &str, name: &str) -> Vec<String> {
    let mut keys: Vec<String> = match table(db, name) {
        Some(t) => std::fs::read_dir(t).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| !n.ends_with(".new")).map(|n| unescaped(&n)).collect(),
        None => TABLES.with_borrow(|t| t.keys().filter_map(|k| k.strip_prefix(&format!("{db}/{name}/")).map(Into::into)).collect()),
    };
    keys.sort();
    keys
}

// ---------------- Blob and File ----------------

/// Bytes that never change, in memory or mapped from a file.
pub type Shared = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// From this size on, a file is not held in memory: macOS can take a mapped one back at any time.
const LARGE: usize = 1 << 20;

/// The same for arrays of numbers: rooms, tables.
const ASIDE: usize = 1 << 16;

/// Bytes that never change, out of our memory: in a file without a name. Without room on the disk they stay in it.
pub fn aside(bytes: &[u8]) -> Shared {
    set_aside(bytes).unwrap_or_else(|_| Arc::new(bytes.to_vec()))
}

/// A part of something shared.
struct Part(Arc<memmap2::Mmap>, std::ops::Range<usize>);

impl AsRef<[u8]> for Part {
    fn as_ref(&self) -> &[u8] {
        &self.0[self.1.clone()]
    }
}

/// A new name among the temporary files, for one that loses it at once.
fn nameless() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("mybrir-file-{}-{n}", std::process::id()))
}

/// The bytes in a file without a name, mapped; it is gone with the last use, also after a crash.
fn set_aside(bytes: &[u8]) -> std::io::Result<Shared> {
    use std::io::Write;
    let path = nameless();
    let mut file = std::fs::File::options().read(true).write(true).create_new(true).open(&path)?;
    std::fs::remove_file(&path)?;
    file.write_all(bytes)?;
    // SAFETY: nobody else can open the file any more, and it is never written to again.
    Ok(Arc::new(unsafe { memmap2::Mmap::map(&file)? }))
}

pub struct File {
    pub name: String,
    pub kind: String,
    data: Shared,
}

impl File {
    pub fn bytes(&self) -> &[u8] {
        (*self.data).as_ref()
    }

    /// The same bytes for another thread, not copied.
    pub fn shared(&self) -> Shared {
        self.data.clone()
    }

    /// As an array's memory, not copied.
    fn buffer(&self) -> Bytes {
        Rc::new(RefCell::new(Data::Shared(self.data.clone())))
    }
}

/// Of a `Blob` or `File`.
pub fn shared(v: &JsValue) -> Option<Shared> {
    v.host_ref::<File>().map(File::shared)
}

impl Host for File {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        fn of(t: &JsValue, f: impl Fn(&File) -> JsValue) -> Result<JsValue, JsValue> {
            t.host_ref::<File>().map(|x| promise::resolved(f(x))).ok_or_else(|| error("not a file"))
        }
        Some(match key {
            "name" => self.name.as_str().into(),
            "type" => self.kind.as_str().into(),
            "size" => self.bytes().len().into(),
            "lastModified" => 0.into(),
            "arrayBuffer" => method(|t, _| of(t, |f| JsValue::new(Kind::Buffer(f.buffer())))),
            "text" => method(|t, _| of(t, |f| String::from_utf8_lossy(f.bytes()).as_ref().into())),
            "slice" => method(|t, a| {
                let f = t.host_ref::<File>().ok_or_else(|| error("not a file"))?;
                let b = f.bytes();
                let at = |i: usize, d: usize| a.get(i).map_or(d, |v| (v.number() as usize).min(b.len()));
                let (i, j) = (at(0, 0), at(1, b.len()));
                Ok(file("", &f.kind, b[i.min(j)..j].to_vec()))
            }),
            _ => return None,
        })
    }
    fn classes(&self) -> &[&'static str] {
        if self.name.is_empty() { &["Blob"] } else { &["File", "Blob"] }
    }
}

pub fn file(name: &str, kind: &str, bytes: Vec<u8>) -> JsValue {
    // Without room on the disk it stays in memory.
    let data = if bytes.len() < LARGE { None } else { set_aside(&bytes).ok() };
    of_shared(name, kind, data.unwrap_or_else(|| Arc::new(bytes)))
}

fn of_shared(name: &str, kind: &str, data: Shared) -> JsValue {
    JsValue::host(File { name: name.into(), kind: kind.into(), data })
}

fn joined(parts: &JsValue) -> Vec<u8> {
    object::items(parts).iter().fold(Vec::new(), |mut out, p| {
        match p.kind() {
            Some(Kind::Buffer(b)) => out.extend_from_slice(&b.borrow()),
            Some(Kind::Typed { ty, bytes, at, len }) => out.extend_from_slice(&bytes.borrow()[*at..at + len * ty.size()]),
            _ => match p.host_ref::<File>() {
                Some(f) => out.extend_from_slice(f.bytes()),
                None => out.extend_from_slice(p.text().as_bytes()),
            },
        }
        out
    })
}

fn kind_of(how: &JsValue) -> String {
    how.get("type").as_string().unwrap_or_default()
}

pub fn blob(parts: &JsValue, how: &JsValue) -> JsValue {
    file("", &kind_of(how), joined(parts))
}

pub(crate) fn install(window: &JsValue) {
    window.set("localStorage", local_storage());
    let arg = |a: &[JsValue], i: usize| a.get(i).cloned().unwrap_or_default();
    window.set("Blob", method(move |_, a| Ok(blob(&arg(a, 0), &arg(a, 1)))));
    window.set("File", method(move |_, a| Ok(file(&arg(a, 1).text(), &kind_of(&arg(a, 2)), joined(&arg(a, 0))))));
    // An address for a file lasts until it is revoked.
    let url = JsValue::new(Kind::Plain);
    let made: Rc<RefCell<(u32, BTreeMap<String, JsValue>)>> = Rc::default();
    let m = made.clone();
    url.set("createObjectURL", method(move |_, a| {
        let mut m = m.borrow_mut();
        m.0 += 1;
        let name = format!("blob:app/{}", m.0);
        m.1.insert(name.clone(), arg(a, 0));
        Ok(name.into())
    }));
    let m = made.clone();
    url.set("revokeObjectURL", method(move |_, a| {
        m.borrow_mut().1.remove(&arg(a, 0).text());
        Ok(JsValue::Undefined)
    }));
    window.set("URL", url);
    window.set(" blobs", method(move |_, a| Ok(made.borrow().1.get(&arg(a, 0).text()).cloned().unwrap_or_default())));
    let _ = dom::document();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_values_are_taken_from_strangers() {
        let v = JsValue::new(Kind::Plain);
        v.set("name", "a");
        v.set("list", JsValue::array(vec![1.0.into(), JsValue::Null, true.into(), file("f", "audio/wav", vec![1, 2, 3])]));
        v.set("data", JsValue::new(Kind::Typed { ty: Ty::F32, bytes: bytes(vec![0; 8]), at: 0, len: 2 }));
        let mut b = Vec::new();
        pack(&v, &mut b);
        assert!(whole(&b) && unpack(&mut b.as_slice(), None).is_some());
        for n in 0..b.len() {
            assert!(!whole(&b[..n]), "{n} of {} bytes", b.len());
        }
        assert!(!whole(&[&b[..], &[0]].concat()));
        // A length beyond all memory, a kind that does not exist, and lists in lists without end.
        assert!(!whole(&[4, 255, 255, 255, 255, 255, 255, 255, 255]) && !whole(&[10]));
        assert!(!whole(&[5, 255, 255, 255, 255, 255, 255, 255, 255]));
        assert!(!whole(&[5, 1, 0, 0, 0, 0, 0, 0, 0].repeat(100_000)));
    }

    #[test]
    fn settings_change_together() {
        let dir = std::env::temp_dir().join(format!("mybrir-settings-{}", std::process::id()));
        keep_in(dir.clone());
        change_settings([("a".into(), Some("1".into())), ("b".into(), Some("2".into()))]).unwrap();
        change_settings([("a".into(), None), ("c".into(), Some("3".into()))]).unwrap();
        keep_in(dir.clone());
        assert_eq!(settings(|s| s.clone()), BTreeMap::from([("b".into(), "2".into()), ("c".into(), "3".into())]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
