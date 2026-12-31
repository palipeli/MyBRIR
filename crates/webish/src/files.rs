//! Files, and what survives the end of the app: settings (`localStorage`) and tables of values
//! (IndexedDB in the browser). Kept in a folder; without one, in memory only.

use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc};

use crate::{dom, object::{self, method}, promise, value::{error, Bytes, Host, Kind, Ty}, JsValue};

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
                put_bytes(out, &f.bytes.borrow());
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

pub fn unpack(b: &mut &[u8]) -> Option<JsValue> {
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
            JsValue::array((0..n).map(|_| unpack(b)).collect::<Option<_>>()?)
        }
        6 => {
            let o = JsValue::new(Kind::Plain);
            for _ in 0..size(b)? {
                let k = text(b)?;
                o.set(&k, unpack(b)?);
            }
            o
        }
        7 => JsValue::new(Kind::Buffer(Rc::new(part(b)?.to_vec().into()))),
        8 => {
            const ALL: [Ty; 8] = [Ty::U8, Ty::I8, Ty::U16, Ty::I16, Ty::U32, Ty::I32, Ty::F32, Ty::F64];
            let ty = *ALL.get(take(b, 1)?[0] as usize)?;
            let bytes = part(b)?.to_vec();
            JsValue::new(Kind::Typed { ty, len: bytes.len() / ty.size(), bytes: Rc::new(bytes.into()), at: 0 })
        }
        9 => {
            let (name, kind) = (text(b)?, text(b)?);
            file(&name, &kind, part(b)?.to_vec())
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
        Some(t) => unpack(&mut std::fs::read(t.join(file_name(key))).ok()?.as_slice()),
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
            let copy = unpack(&mut bytes.as_slice()).unwrap_or_default();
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

pub struct File {
    pub name: String,
    pub kind: String,
    pub bytes: Bytes,
}

impl Host for File {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        fn of(t: &JsValue, f: impl Fn(&File) -> JsValue) -> Result<JsValue, JsValue> {
            t.host_ref::<File>().map(|x| promise::resolved(f(x))).ok_or_else(|| error("not a file"))
        }
        Some(match key {
            "name" => self.name.as_str().into(),
            "type" => self.kind.as_str().into(),
            "size" => self.bytes.borrow().len().into(),
            "lastModified" => 0.into(),
            "arrayBuffer" => method(|t, _| of(t, |f| JsValue::new(Kind::Buffer(Rc::new(f.bytes.borrow().clone().into()))))),
            "text" => method(|t, _| of(t, |f| String::from_utf8_lossy(&f.bytes.borrow()).as_ref().into())),
            "slice" => method(|t, a| {
                let f = t.host_ref::<File>().ok_or_else(|| error("not a file"))?;
                let b = f.bytes.borrow();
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
    JsValue::host(File { name: name.into(), kind: kind.into(), bytes: Rc::new(bytes.into()) })
}

fn joined(parts: &JsValue) -> Vec<u8> {
    object::items(parts).iter().fold(Vec::new(), |mut out, p| {
        match p.kind() {
            Some(Kind::Buffer(b)) => out.extend_from_slice(&b.borrow()),
            Some(Kind::Typed { ty, bytes, at, len }) => out.extend_from_slice(&bytes.borrow()[*at..at + len * ty.size()]),
            _ => match p.host_ref::<File>() {
                Some(f) => out.extend_from_slice(&f.bytes.borrow()),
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
