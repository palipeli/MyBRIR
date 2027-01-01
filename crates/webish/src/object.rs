//! Properties and the methods of arrays, texts, typed arrays, maps and dates.

use std::rc::Rc;

use crate::{promise, value::{error, Bytes, JsValue, Kind, Ty}};

type R = Result<JsValue, JsValue>;

fn arg(a: &[JsValue], i: usize) -> JsValue {
    a.get(i).cloned().unwrap_or_default()
}

/// A place given as JavaScript does: negative from the end, missing for a default.
fn place(v: &JsValue, len: usize, default: usize) -> usize {
    if v.is_undefined() {
        return default;
    }
    let x = v.number();
    let x = if x.is_nan() { 0.0 } else { x.trunc() };
    if x < 0.0 { (len as f64 + x).max(0.0) as usize } else { (x as usize).min(len) }
}

pub fn get(this: &JsValue, key: &str) -> JsValue {
    match this {
        JsValue::Str(s) => text(s, key),
        JsValue::Obj(o) => {
            if let Kind::Host(h) = &o.kind {
                if let Some(v) = h.get(this, key) {
                    return v;
                }
            }
            if let Some(v) = o.props.borrow().get(key) {
                return v.clone();
            }
            built_in(this, &o.kind, key)
        }
        JsValue::Num(_) if key == "toFixed" => method(|t, a| Ok(fixed(t.number(), arg(a, 0).number() as u8).into())),
        JsValue::Num(_) if key == "toLocaleString" => method(|t, _| Ok(grouped(t.number()).into())),
        _ => JsValue::Undefined,
    }
}

pub fn set(this: &JsValue, key: &str, value: JsValue) {
    let JsValue::Obj(o) = this else { return };
    match &o.kind {
        Kind::Host(h) if h.set(this, key, &value) => return,
        Kind::Array(a) => {
            if let Ok(i) = key.parse::<usize>() {
                return put(&mut a.borrow_mut(), i, value);
            }
            if key == "length" {
                return a.borrow_mut().resize(value.number() as usize, JsValue::Undefined);
            }
        }
        Kind::Typed { ty, bytes, at, len } => {
            if let Ok(i) = key.parse::<usize>() {
                if i < *len {
                    write(*ty, bytes, at + i * ty.size(), value.number());
                }
                return;
            }
        }
        _ => {}
    }
    let mut props = o.props.borrow_mut();
    match props.get_mut(key) {
        Some(v) => *v = value,
        None => {
            props.insert(key.into(), value);
        }
    }
}

fn put(a: &mut Vec<JsValue>, i: usize, v: JsValue) {
    if i >= a.len() {
        a.resize(i + 1, JsValue::Undefined);
    }
    a[i] = v;
}

pub fn has(this: &JsValue, key: &str) -> bool {
    match this {
        JsValue::Obj(o) if o.props.borrow().contains_key(key) => true,
        JsValue::Obj(_) => !get(this, key).is_undefined(),
        _ => false,
    }
}

pub fn remove(this: &JsValue, key: &str) {
    if let JsValue::Obj(o) = this {
        if let Kind::Host(h) = &o.kind {
            h.remove(key);
        }
        o.props.borrow_mut().shift_remove(key);
    }
}

/// Own properties, in the order they were made.
pub fn keys(this: &JsValue) -> Vec<Rc<str>> {
    match this {
        JsValue::Obj(o) => match &o.kind {
            Kind::Array(a) => (0..a.borrow().len()).map(|i| i.to_string().into()).collect(),
            _ => {
                let mut keys: Vec<Rc<str>> = o.props.borrow().keys().cloned().collect();
                // Whole numbers come first, in their order.
                keys.sort_by_key(|k| k.parse::<u32>().map_or((1, 0), |n| (0, n)));
                keys
            }
        },
        _ => Vec::new(),
    }
}

pub fn index(this: &JsValue, i: usize) -> JsValue {
    match this.kind() {
        Some(Kind::Array(a)) => a.borrow().get(i).cloned().unwrap_or_default(),
        Some(Kind::Typed { ty, bytes, at, len }) if i < *len => JsValue::Num(read(*ty, bytes, at + i * ty.size())),
        Some(Kind::Typed { .. }) => JsValue::Undefined,
        _ => get(this, &i.to_string()),
    }
}

pub fn length(this: &JsValue) -> usize {
    match this.kind() {
        Some(Kind::Array(a)) => a.borrow().len(),
        Some(Kind::Typed { len, .. }) => *len,
        _ => get(this, "length").as_f64().unwrap_or(0.0) as usize,
    }
}

/// The items of anything with a length.
pub fn items(this: &JsValue) -> Vec<JsValue> {
    match this {
        JsValue::Str(s) => s.chars().map(|c| JsValue::from(c.to_string())).collect(),
        _ => match this.kind() {
            Some(Kind::Array(a)) => a.borrow().clone(),
            Some(Kind::Set(s)) => s.borrow().clone(),
            Some(Kind::Map(m)) => m.borrow().iter().map(|(k, v)| JsValue::array(vec![k.clone(), v.clone()])).collect(),
            _ => (0..length(this)).map(|i| index(this, i)).collect(),
        },
    }
}

pub fn method(f: impl Fn(&JsValue, &[JsValue]) -> R + 'static) -> JsValue {
    JsValue::function(f)
}

pub fn read(ty: Ty, b: &Bytes, at: usize) -> f64 {
    let b = b.borrow();
    macro_rules! of {
        ($t:ty) => {
            <$t>::from_le_bytes(b[at..at + size_of::<$t>()].try_into().unwrap()) as f64
        };
    }
    match ty {
        Ty::U8 => b[at] as f64,
        Ty::I8 => b[at] as i8 as f64,
        Ty::U16 => of!(u16),
        Ty::I16 => of!(i16),
        Ty::U32 => of!(u32),
        Ty::I32 => of!(i32),
        Ty::F32 => of!(f32),
        Ty::F64 => of!(f64),
    }
}

pub fn write(ty: Ty, b: &Bytes, at: usize, x: f64) {
    let mut b = b.borrow_mut();
    let whole = if x.is_finite() { x as i64 } else { 0 };
    macro_rules! to {
        ($v:expr) => {{
            let v = $v.to_le_bytes();
            b[at..at + v.len()].copy_from_slice(&v);
        }};
    }
    match ty {
        Ty::U8 | Ty::I8 => b[at] = whole as u8,
        Ty::U16 | Ty::I16 => to!((whole as u16)),
        Ty::U32 | Ty::I32 => to!((whole as u32)),
        Ty::F32 => to!((x as f32)),
        Ty::F64 => to!(x),
    }
}

pub fn zeros(ty: Ty, len: usize) -> JsValue {
    JsValue::new(Kind::Typed { ty, bytes: Rc::new(std::cell::RefCell::new(vec![0; len * ty.size()])), at: 0, len })
}

pub fn typed(ty: Ty, values: &[f64]) -> JsValue {
    let bytes: Bytes = Rc::new(std::cell::RefCell::new(vec![0; values.len() * ty.size()]));
    values.iter().enumerate().for_each(|(i, v)| write(ty, &bytes, i * ty.size(), *v));
    JsValue::new(Kind::Typed { ty, bytes, at: 0, len: values.len() })
}

/// The first numbers of one typed array into another, without a value for each on the way: for 4 MB of samples these were 90 MB.
/// `None`: `from` is none.
pub fn copy(from: &JsValue, (ty, bytes, at): (Ty, &Bytes, usize), most: usize) -> Option<()> {
    let Some(Kind::Typed { ty: kind, bytes: source, at: start, len }) = from.kind() else { return None };
    let n = most.min(*len);
    if *kind == ty {
        let size = n * ty.size();
        if Rc::ptr_eq(source, bytes) {
            bytes.borrow_mut().copy_within(*start..start + size, at);
        } else {
            bytes.borrow_mut()[at..at + size].copy_from_slice(&source.borrow()[*start..start + size]);
        }
    } else if Rc::ptr_eq(source, bytes) {
        // They may lie on each other.
        let values: Vec<f64> = (0..n).map(|i| read(*kind, source, start + i * kind.size())).collect();
        values.iter().enumerate().for_each(|(i, v)| write(ty, bytes, at + i * ty.size(), *v));
    } else {
        (0..n).for_each(|i| write(ty, bytes, at + i * ty.size(), read(*kind, source, start + i * kind.size())));
    }
    Some(())
}

/// A new typed array with the numbers of another one.
pub fn typed_from(ty: Ty, from: &JsValue) -> Option<JsValue> {
    let Some(Kind::Typed { len, .. }) = from.kind() else { return None };
    let bytes: Bytes = Rc::new(std::cell::RefCell::new(vec![0; len * ty.size()]));
    copy(from, (ty, &bytes, 0), *len)?;
    Some(JsValue::new(Kind::Typed { ty, bytes, at: 0, len: *len }))
}

/// `toFixed`: the exact value, halves away from zero.
pub fn fixed(x: f64, digits: u8) -> String {
    if !x.is_finite() {
        return crate::value::number_text(x);
    }
    let s = format!("{:.*}", digits as usize, x);
    // Rust rounds exact halves to even, JavaScript up.
    let exact = format!("{:.*}", digits as usize + 30, x.abs());
    let cut = exact.len() - 30;
    let s = if exact[cut..].starts_with('5') && exact[cut + 1..].bytes().all(|b| b == b'0') {
        let up = x.abs() + 0.5f64 * 10f64.powi(-(digits as i32));
        format!("{}{:.*}", if x < 0.0 { "-" } else { "" }, digits as usize, (up * 10f64.powi(digits as i32)).floor() / 10f64.powi(digits as i32))
    } else {
        s
    };
    if s.trim_start_matches(['-', '0', '.']).is_empty() && x == 0.0 { s.trim_start_matches('-').into() } else { s }
}

/// With separators for thousands, at most three decimals.
pub fn grouped(x: f64) -> String {
    let s = fixed(x.abs(), 3);
    let (whole, rest) = s.split_once('.').unwrap_or((&s, ""));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    let rest = rest.trim_end_matches('0');
    format!("{}{out}{}{rest}", if x < 0.0 { "-" } else { "" }, if rest.is_empty() { "" } else { "." })
}

fn text(s: &Rc<str>, key: &str) -> JsValue {
    match key {
        "length" => s.encode_utf16().count().into(),
        "trim" => method(|t, _| Ok(t.text().trim().into())),
        "toLowerCase" => method(|t, _| Ok(t.text().to_lowercase().into())),
        "toUpperCase" => method(|t, _| Ok(t.text().to_uppercase().into())),
        "split" => method(|t, a| Ok(JsValue::array(t.text().split(&arg(a, 0).text()).map(Into::into).collect()))),
        "includes" => method(|t, a| Ok(t.text().contains(&arg(a, 0).text()).into())),
        "startsWith" => method(|t, a| Ok(t.text().starts_with(&arg(a, 0).text()).into())),
        "slice" => method(|t, a| {
            let c: Vec<char> = t.text().chars().collect();
            let (i, j) = (place(&arg(a, 0), c.len(), 0), place(&arg(a, 1), c.len(), c.len()));
            Ok(c[i.min(j)..j].iter().collect::<String>().into())
        }),
        _ => key.parse::<usize>().ok().and_then(|i| s.chars().nth(i)).map_or(JsValue::Undefined, |c| c.to_string().into()),
    }
}

fn list(t: &JsValue) -> Result<std::cell::RefMut<'_, Vec<JsValue>>, JsValue> {
    match t.kind() {
        Some(Kind::Array(a)) => Ok(a.borrow_mut()),
        _ => Err(error("not an array")),
    }
}

fn built_in(this: &JsValue, kind: &Kind, key: &str) -> JsValue {
    match kind {
        Kind::Array(a) => match key {
            "length" => a.borrow().len().into(),
            "push" => method(|t, a| {
                let mut l = list(t)?;
                l.extend_from_slice(a);
                Ok(l.len().into())
            }),
            "pop" => method(|t, _| Ok(list(t)?.pop().unwrap_or_default())),
            "shift" => method(|t, _| {
                let mut l = list(t)?;
                Ok(if l.is_empty() { JsValue::Undefined } else { l.remove(0) })
            }),
            "unshift" => method(|t, a| {
                let mut l = list(t)?;
                l.splice(0..0, a.iter().cloned());
                Ok(l.len().into())
            }),
            "splice" => method(|t, a| {
                let mut l = list(t)?;
                let from = place(&arg(a, 0), l.len(), 0);
                let count = if a.len() < 2 { l.len() - from } else { (arg(a, 1).number().max(0.0) as usize).min(l.len() - from) };
                Ok(JsValue::array(l.splice(from..from + count, a.iter().skip(2).cloned()).collect()))
            }),
            "slice" => method(|t, a| {
                let l = list(t)?;
                let (i, j) = (place(&arg(a, 0), l.len(), 0), place(&arg(a, 1), l.len(), l.len()));
                Ok(JsValue::array(l[i.min(j)..j].to_vec()))
            }),
            "join" => method(|t, a| {
                let by = if a.is_empty() { ",".into() } else { arg(a, 0).text() };
                Ok(list(t)?.iter().map(JsValue::text).collect::<Vec<_>>().join(&by).into())
            }),
            "includes" => method(|t, a| Ok(list(t)?.contains(&arg(a, 0)).into())),
            "indexOf" => method(|t, a| Ok(list(t)?.iter().position(|x| *x == arg(a, 0)).map_or(-1.0, |i| i as f64).into())),
            "concat" => method(|t, a| Ok(JsValue::array(list(t)?.iter().cloned().chain(a.iter().flat_map(items)).collect()))),
            "reverse" => method(|t, _| {
                list(t)?.reverse();
                Ok(t.clone())
            }),
            "forEach" | "map" | "filter" | "find" | "some" | "every" => {
                let key = key.to_string();
                method(move |t, a| {
                    let f = arg(a, 0);
                    let mut out = Vec::new();
                    for (i, x) in items(t).into_iter().enumerate() {
                        let r = f.apply(&JsValue::Undefined, &[x.clone(), i.into(), t.clone()])?;
                        match key.as_str() {
                            "map" => out.push(r),
                            "filter" if r.is_truthy() => out.push(x),
                            "find" if r.is_truthy() => return Ok(x),
                            "some" if r.is_truthy() => return Ok(true.into()),
                            "every" if !r.is_truthy() => return Ok(false.into()),
                            _ => {}
                        }
                    }
                    Ok(match key.as_str() {
                        "map" | "filter" => JsValue::array(out),
                        "some" => false.into(),
                        "every" => true.into(),
                        _ => JsValue::Undefined,
                    })
                })
            }
            _ => key.parse().map_or(JsValue::Undefined, |i: usize| index(this, i)),
        },
        Kind::Typed { ty, bytes, at, len } => match key {
            "length" => (*len).into(),
            "byteLength" => (len * ty.size()).into(),
            "byteOffset" => (*at).into(),
            "buffer" => JsValue::new(Kind::Buffer(bytes.clone())),
            "subarray" | "slice" => {
                let copy = key == "slice";
                method(move |t, a| {
                    let Some(Kind::Typed { ty, bytes, at, len }) = t.kind() else { return Err(error("not a typed array")) };
                    let (i, j) = (place(&arg(a, 0), *len, 0), place(&arg(a, 1), *len, *len));
                    let (from, n) = (at + i.min(j) * ty.size(), j.saturating_sub(i));
                    Ok(JsValue::new(if copy {
                        let part = bytes.borrow()[from..from + n * ty.size()].to_vec();
                        Kind::Typed { ty: *ty, bytes: Rc::new(part.into()), at: 0, len: n }
                    } else {
                        Kind::Typed { ty: *ty, bytes: bytes.clone(), at: from, len: n }
                    }))
                })
            }
            "set" => method(|t, a| {
                let Some(Kind::Typed { ty, bytes, at, len }) = t.kind() else { return Err(error("not a typed array")) };
                let offset = place(&arg(a, 1), *len, 0);
                if copy(&arg(a, 0), (*ty, bytes, at + offset * ty.size()), len - offset).is_some() {
                    return Ok(JsValue::Undefined);
                }
                for (i, v) in items(&arg(a, 0)).iter().enumerate().take(len - offset) {
                    write(*ty, bytes, at + (offset + i) * ty.size(), v.number());
                }
                Ok(JsValue::Undefined)
            }),
            "fill" => method(|t, a| {
                let Some(Kind::Typed { ty, bytes, at, len }) = t.kind() else { return Err(error("not a typed array")) };
                (0..*len).for_each(|i| write(*ty, bytes, at + i * ty.size(), arg(a, 0).number()));
                Ok(t.clone())
            }),
            _ => key.parse().map_or(JsValue::Undefined, |i: usize| index(this, i)),
        },
        Kind::Buffer(b) => match key {
            "byteLength" => b.borrow().len().into(),
            "slice" => method(|t, a| {
                let Some(Kind::Buffer(b)) = t.kind() else { return Err(error("not a buffer")) };
                let b = b.borrow();
                let (i, j) = (place(&arg(a, 0), b.len(), 0), place(&arg(a, 1), b.len(), b.len()));
                Ok(JsValue::new(Kind::Buffer(Rc::new(b[i.min(j)..j].to_vec().into()))))
            }),
            _ => JsValue::Undefined,
        },
        Kind::Map(m) => match key {
            "size" => m.borrow().len().into(),
            "get" => method(|t, a| Ok(map(t)?.borrow().iter().find(|(k, _)| *k == arg(a, 0)).map(|(_, v)| v.clone()).unwrap_or_default())),
            "has" => method(|t, a| Ok(map(t)?.borrow().iter().any(|(k, _)| *k == arg(a, 0)).into())),
            "set" => method(|t, a| {
                let mut m = map(t)?.borrow_mut();
                match m.iter_mut().find(|(k, _)| *k == arg(a, 0)) {
                    Some((_, v)) => *v = arg(a, 1),
                    None => m.push((arg(a, 0), arg(a, 1))),
                }
                Ok(t.clone())
            }),
            "delete" => method(|t, a| {
                let mut m = map(t)?.borrow_mut();
                let before = m.len();
                m.retain(|(k, _)| *k != arg(a, 0));
                Ok((m.len() < before).into())
            }),
            "clear" => method(|t, _| {
                map(t)?.borrow_mut().clear();
                Ok(JsValue::Undefined)
            }),
            _ => JsValue::Undefined,
        },
        Kind::Set(s) => match key {
            "size" => s.borrow().len().into(),
            "has" => method(|t, a| Ok(items(t).contains(&arg(a, 0)).into())),
            "add" => method(|t, a| {
                if let Some(Kind::Set(s)) = t.kind() {
                    if !s.borrow().contains(&arg(a, 0)) {
                        s.borrow_mut().push(arg(a, 0));
                    }
                }
                Ok(t.clone())
            }),
            "delete" => method(|t, a| {
                if let Some(Kind::Set(s)) = t.kind() {
                    s.borrow_mut().retain(|x| *x != arg(a, 0));
                }
                Ok(JsValue::Undefined)
            }),
            _ => JsValue::Undefined,
        },
        Kind::Promise(_) => match key {
            "finally" => method(|t, a| {
                let _ = promise::then(t, arg(a, 0), arg(a, 0));
                Ok(t.clone())
            }),
            "then" => method(|t, a| Ok(promise::then(t, arg(a, 0), arg(a, 1)))),
            "catch" => method(|t, a| Ok(promise::then(t, JsValue::Undefined, arg(a, 0)))),
            _ => JsValue::Undefined,
        },
        Kind::Error if key == "name" => "Error".into(),
        Kind::Date(_) => match key {
            "getTime" | "valueOf" => method(|t, _| Ok(t.number().into())),
            "toISOString" => method(|t, _| Ok(crate::time::iso(t.number()).into())),
            _ => JsValue::Undefined,
        },
        Kind::Function(_) if key == "call" => method(|t, a| t.apply(&arg(a, 0), a.get(1..).unwrap_or_default())),
        _ => JsValue::Undefined,
    }
}

fn map(t: &JsValue) -> Result<&std::cell::RefCell<Vec<(JsValue, JsValue)>>, JsValue> {
    match t.kind() {
        Some(Kind::Map(m)) => Ok(m),
        _ => Err(error("not a map")),
    }
}

// ---------------- JSON ----------------

pub fn to_json(v: &JsValue) -> Option<serde_json::Value> {
    use serde_json::Value as S;
    Some(match v {
        JsValue::Undefined => return None,
        JsValue::Null => S::Null,
        JsValue::Bool(b) => S::Bool(*b),
        JsValue::Num(x) if x.is_finite() && x.fract() == 0.0 && x.abs() < 9e15 => S::from(*x as i64),
        JsValue::Num(x) => serde_json::Number::from_f64(*x).map_or(S::Null, S::Number),
        JsValue::Str(s) => S::String(s.to_string()),
        JsValue::Obj(o) => match &o.kind {
            Kind::Function(_) => return None,
            Kind::Array(a) => S::Array(a.borrow().iter().map(|v| to_json(v).unwrap_or(S::Null)).collect()),
            Kind::Date(t) => S::String(crate::time::iso(t.get())),
            Kind::Typed { len, .. } => S::Object((0..*len).map(|i| (i.to_string(), to_json(&index(v, i)).unwrap_or(S::Null))).collect()),
            _ => S::Object(keys(v).iter().filter_map(|k| Some((k.to_string(), to_json(&get(v, k))?))).collect()),
        },
    })
}

pub fn from_json(v: &serde_json::Value) -> JsValue {
    json(v, &mut Default::default())
}

/// `keys`: each name is kept once, however many objects have it. The catalogue of rooms and listeners has thousands.
fn json(v: &serde_json::Value, keys: &mut std::collections::HashSet<Rc<str>>) -> JsValue {
    use serde_json::Value as S;
    match v {
        S::Null => JsValue::Null,
        S::Bool(b) => JsValue::Bool(*b),
        S::Number(n) => JsValue::Num(n.as_f64().unwrap_or(f64::NAN)),
        S::String(s) => JsValue::from_str(s),
        S::Array(a) => JsValue::array(a.iter().map(|v| json(v, keys)).collect()),
        S::Object(o) => {
            let out = JsValue::new(Kind::Plain);
            if let JsValue::Obj(made) = &out {
                let mut props = made.props.borrow_mut();
                props.reserve_exact(o.len());
                for (k, v) in o {
                    let key = keys.get(k.as_str()).cloned().unwrap_or_else(|| {
                        let key: Rc<str> = k.as_str().into();
                        keys.insert(key.clone());
                        key
                    });
                    props.insert(key, json(v, keys));
                }
            }
            out
        }
    }
}
