//! What `js_sys` offers.

use std::{cell::RefCell, rc::Rc};

use crate::{bindgen::JsCast, classes, dom, object, promise, value::{error, Data, Kind, Ty}, JsValue};

type R = Result<JsValue, JsValue>;

fn typed(v: &JsValue, want: Ty) -> bool {
    matches!(v.kind(), Some(Kind::Typed { ty, .. }) if *ty == want)
}

classes! {
    Object: JsValue, |v| v.obj().is_some();
    Array: Object, JsValue::is_array;
    Function: Object, JsValue::is_function;
    Promise: Object, |v| matches!(v.kind(), Some(Kind::Promise(_)));
    Error: Object, |v| matches!(v.kind(), Some(Kind::Error));
    Date: Object, |v| matches!(v.kind(), Some(Kind::Date(_)));
    ArrayBuffer: Object, |v| matches!(v.kind(), Some(Kind::Buffer(_)));
    Float32Array: Object, |v| typed(v, Ty::F32);
    Float64Array: Object, |v| typed(v, Ty::F64);
    Uint8Array: Object, |v| typed(v, Ty::U8);
    Uint32Array: Object, |v| typed(v, Ty::U32);
    Set: Object, |v| matches!(v.kind(), Some(Kind::Set(_)));
    WeakMap: Object, |v| matches!(v.kind(), Some(Kind::Map(_)));
    JsString: JsValue, JsValue::is_string;
    Number: JsValue, |v| v.as_f64().is_some();
}

impl Default for Object {
    fn default() -> Object {
        Object::new()
    }
}
impl Object {
    pub fn new() -> Object {
        JsValue::new(Kind::Plain).into()
    }
    pub fn assign(to: &Object, from: &Object) -> Object {
        dom::assign(to.as_ref(), from.as_ref());
        to.clone()
    }
    pub fn keys(o: &Object) -> Array {
        Array(JsValue::array(object::keys(o.as_ref()).into_iter().map(JsValue::Str).collect()))
    }
    pub fn is(a: &JsValue, b: &JsValue) -> bool {
        a == b || matches!((a, b), (JsValue::Num(x), JsValue::Num(y)) if x.is_nan() && y.is_nan())
    }
}

impl Default for Array {
    fn default() -> Array {
        Array::new()
    }
}
impl Array {
    pub fn new() -> Array {
        Array(JsValue::array(Vec::new()))
    }
    pub fn new_with_length(n: u32) -> Array {
        Array(JsValue::array(vec![JsValue::Undefined; n as usize]))
    }
    pub fn from(v: &JsValue) -> Array {
        Array(JsValue::array(object::items(v)))
    }
    pub fn is_array(v: &JsValue) -> bool {
        v.is_array()
    }
    pub fn of1(a: &JsValue) -> Array {
        Array(JsValue::array(vec![a.clone()]))
    }
    pub fn of2(a: &JsValue, b: &JsValue) -> Array {
        Array(JsValue::array(vec![a.clone(), b.clone()]))
    }
    pub fn of3(a: &JsValue, b: &JsValue, c: &JsValue) -> Array {
        Array(JsValue::array(vec![a.clone(), b.clone(), c.clone()]))
    }
    pub fn push(&self, v: &JsValue) -> u32 {
        if let Some(Kind::Array(a)) = self.0.kind() {
            a.borrow_mut().push(v.clone());
        }
        self.length()
    }
    pub fn length(&self) -> u32 {
        object::length(&self.0) as u32
    }
    pub fn get(&self, i: u32) -> JsValue {
        object::index(&self.0, i as usize)
    }
    pub fn set(&self, i: u32, v: JsValue) {
        self.0.set(&i.to_string(), v);
    }
    pub fn set_length(&self, n: u32) {
        self.0.set("length", n);
    }
    pub fn iter(&self) -> std::vec::IntoIter<JsValue> {
        object::items(&self.0).into_iter()
    }
    pub fn to_vec(&self) -> Vec<JsValue> {
        object::items(&self.0)
    }
    pub fn includes(&self, v: &JsValue, _from: i32) -> bool {
        self.iter().any(|x| x == *v)
    }
    pub fn slice(&self, a: u32, b: u32) -> Array {
        Array(JsValue::array(self.iter().take(b as usize).skip(a as usize).collect()))
    }
}
impl<T: Into<JsValue>> FromIterator<T> for Array {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Array {
        Array(JsValue::array(items.into_iter().map(Into::into).collect()))
    }
}
impl IntoIterator for Array {
    type Item = JsValue;
    type IntoIter = std::vec::IntoIter<JsValue>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl Function {
    pub fn call0(&self, this: &JsValue) -> R {
        self.0.apply(this, &[])
    }
    pub fn call1(&self, this: &JsValue, a: &JsValue) -> R {
        self.0.apply(this, std::slice::from_ref(a))
    }
    pub fn call2(&self, this: &JsValue, a: &JsValue, b: &JsValue) -> R {
        self.0.apply(this, &[a.clone(), b.clone()])
    }
    pub fn call3(&self, this: &JsValue, a: &JsValue, b: &JsValue, c: &JsValue) -> R {
        self.0.apply(this, &[a.clone(), b.clone(), c.clone()])
    }
    pub fn call4(&self, this: &JsValue, a: &JsValue, b: &JsValue, c: &JsValue, d: &JsValue) -> R {
        self.0.apply(this, &[a.clone(), b.clone(), c.clone(), d.clone()])
    }
    pub fn call5(&self, this: &JsValue, a: &JsValue, b: &JsValue, c: &JsValue, d: &JsValue, e: &JsValue) -> R {
        self.0.apply(this, &[a.clone(), b.clone(), c.clone(), d.clone(), e.clone()])
    }
    #[allow(clippy::too_many_arguments)]
    pub fn call6(&self, this: &JsValue, a: &JsValue, b: &JsValue, c: &JsValue, d: &JsValue, e: &JsValue, f: &JsValue) -> R {
        self.0.apply(this, &[a.clone(), b.clone(), c.clone(), d.clone(), e.clone(), f.clone()])
    }
    pub fn apply(&self, this: &JsValue, args: &Array) -> R {
        self.0.apply(this, &args.to_vec())
    }
}

impl Promise {
    pub fn resolve(v: &JsValue) -> Promise {
        Promise(promise::resolved(v.clone()))
    }
    pub fn reject(v: &JsValue) -> Promise {
        let p = promise::new();
        promise::settle(&p, Err(v.clone()));
        Promise(p)
    }
    pub fn new(f: &mut dyn FnMut(Function, Function)) -> Promise {
        let p = promise::new();
        let end = |ok: bool| {
            let p = p.clone();
            Function(JsValue::function(move |_, a| {
                let v = a.first().cloned().unwrap_or_default();
                promise::settle(&p, if ok { Ok(v) } else { Err(v) });
                Ok(JsValue::Undefined)
            }))
        };
        f(end(true), end(false));
        Promise(p)
    }
}

impl Error {
    pub fn new(message: &str) -> Error {
        Error(error(message))
    }
}

macro_rules! numbers {
    ($($name:ident $t:ty, $ty:expr;)*) => { $(
        impl $name {
            pub fn new_with_length(n: u32) -> $name {
                $name(object::zeros($ty, n as usize))
            }
            /// Of an array's numbers, or a view of a whole buffer.
            pub fn new(v: &JsValue) -> $name {
                match v.kind() {
                    Some(Kind::Buffer(b)) => {
                        let len = b.borrow().len() / $ty.size();
                        $name(JsValue::new(Kind::Typed { ty: $ty, bytes: b.clone(), at: 0, len }))
                    }
                    _ => match v.as_f64() {
                        Some(n) => $name::new_with_length(n as u32),
                        None => $name(object::typed_from($ty, v).unwrap_or_else(|| object::typed($ty, &object::items(v).iter().map(JsValue::number).collect::<Vec<_>>()))),
                    },
                }
            }
            pub fn new_with_byte_offset_and_length(buffer: &JsValue, at: u32, len: u32) -> $name {
                let bytes = if let Some(Kind::Buffer(b)) = buffer.kind() { b.clone() } else { Rc::default() };
                let room = bytes.borrow().len().saturating_sub(at as usize) / $ty.size();
                $name(JsValue::new(Kind::Typed { ty: $ty, bytes, at: at as usize, len: (len as usize).min(room) }))
            }
            pub fn fill(&self, v: $t, from: u32, to: u32) {
                (from..to.min(self.length())).for_each(|i| self.set_index(i, v));
            }
            pub fn length(&self) -> u32 {
                object::length(&self.0) as u32
            }
            /// `f` gets the numbers as they are kept.
            fn bytes<X>(&self, f: impl FnOnce(&[u8]) -> X) -> X {
                match self.0.kind() {
                    Some(Kind::Typed { ty, bytes, at, len }) => f(&bytes.borrow()[*at..at + len * ty.size()]),
                    _ => f(&[]),
                }
            }
            pub fn to_vec(&self) -> Vec<$t> {
                self.bytes(|b| b.chunks_exact(size_of::<$t>()).map(|c| <$t>::from_le_bytes(c.try_into().unwrap())).collect())
            }
            pub fn copy_to(&self, to: &mut [$t]) {
                self.bytes(|b| to.iter_mut().zip(b.chunks_exact(size_of::<$t>())).for_each(|(x, c)| *x = <$t>::from_le_bytes(c.try_into().unwrap())));
            }
            pub fn copy_from(&self, from: &[$t]) {
                if let Some(Kind::Typed { ty, bytes, at, len }) = self.0.kind() {
                    let mut b = bytes.borrow_mut();
                    from.iter().zip(b[*at..at + len * ty.size()].chunks_exact_mut(size_of::<$t>())).for_each(|(x, c)| c.copy_from_slice(&x.to_le_bytes()));
                }
            }
            pub fn get_index(&self, i: u32) -> $t {
                object::index(&self.0, i as usize).number() as $t
            }
            pub fn set_index(&self, i: u32, v: $t) {
                object::set(&self.0, &i.to_string(), v.into());
            }
            pub fn set(&self, from: &JsValue, at: u32) {
                let _ = self.0.call("set", &[from.clone(), at.into()]);
            }
            pub fn subarray(&self, a: u32, b: u32) -> $name {
                $name(self.0.call("subarray", &[a.into(), b.into()]).unwrap_or_default())
            }
            pub fn slice(&self, a: u32, b: u32) -> $name {
                $name(self.0.call("slice", &[a.into(), b.into()]).unwrap_or_default())
            }
            pub fn byte_length(&self) -> u32 {
                self.length() * $ty.size() as u32
            }
            pub fn byte_offset(&self) -> u32 {
                if let Some(Kind::Typed { at, .. }) = self.0.kind() { *at as u32 } else { 0 }
            }
            pub fn buffer(&self) -> ArrayBuffer {
                ArrayBuffer(self.0.get("buffer"))
            }
        }
        impl From<&[$t]> for $name {
            fn from(v: &[$t]) -> $name {
                let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
                $name(JsValue::new(Kind::Typed { ty: $ty, bytes: crate::value::bytes(bytes), at: 0, len: v.len() }))
            }
        }
        impl From<Vec<$t>> for $name {
            fn from(v: Vec<$t>) -> $name {
                v.as_slice().into()
            }
        }
    )* };
}
numbers! {
    Float32Array f32, Ty::F32;
    Float64Array f64, Ty::F64;
    Uint8Array u8, Ty::U8;
    Uint32Array u32, Ty::U32;
}

impl Float32Array {
    /// Its numbers for another thread, where they are: the memory, the first one's place in it in bytes, and how many. From now on they lie in a
    /// mapped file, if they did not already and the disk has room for them.
    pub fn shared(&self) -> Option<(crate::files::Shared, usize, usize)> {
        let Some(Kind::Typed { bytes, at, len, .. }) = self.0.kind() else { return None };
        let mut b = bytes.borrow_mut();
        if let Data::Shared(s) = &*b {
            if (b.as_ptr() as usize + at) % size_of::<f32>() == 0 {
                return Some((s.clone(), *at, *len));
            }
        }
        let shared = crate::files::aside(&b);
        *b = Data::Shared(shared.clone());
        Some((shared, *at, *len))
    }
}

impl ArrayBuffer {
    pub fn byte_length(&self) -> u32 {
        if let Some(Kind::Buffer(b)) = self.0.kind() { b.borrow().len() as u32 } else { 0 }
    }
}

impl JsString {
    pub fn as_str(&self) -> String {
        self.0.text()
    }
}
impl From<&str> for JsString {
    fn from(s: &str) -> JsString {
        JsString(s.into())
    }
}
impl From<&JsString> for String {
    fn from(s: &JsString) -> String {
        s.0.text()
    }
}
impl From<JsString> for String {
    fn from(s: JsString) -> String {
        s.0.text()
    }
}


#[allow(clippy::should_implement_trait)]
impl Number {
    /// `Number(value)`
    pub fn from(x: impl Into<JsValue>) -> Number {
        Number(x.into().number().into())
    }
    pub fn value_of(&self) -> f64 {
        self.0.number()
    }
    pub fn to_locale_string(&self, _: &str) -> JsString {
        JsString(object::grouped(self.0.number()).into())
    }
    pub fn to_fixed(&self, digits: u8) -> Result<JsString, JsValue> {
        Ok(JsString(object::fixed(self.0.number(), digits).into()))
    }
}

impl Default for WeakMap {
    fn default() -> WeakMap {
        WeakMap::new()
    }
}
impl WeakMap {
    pub fn new() -> WeakMap {
        WeakMap(JsValue::new(Kind::Map(RefCell::default())))
    }
    pub fn get(&self, k: &Object) -> JsValue {
        self.0.call("get", &[k.into()]).unwrap_or_default()
    }
    pub fn set(&self, k: &Object, v: &JsValue) -> WeakMap {
        let _ = self.0.call("set", &[k.into(), v.clone()]);
        self.clone()
    }
    pub fn has(&self, k: &Object) -> bool {
        self.0.call("has", &[k.into()]).is_ok_and(|v| v.is_truthy())
    }
}

impl Set {
    pub fn new(from: &JsValue) -> Set {
        let s = Set(JsValue::new(Kind::Set(RefCell::default())));
        object::items(from).iter().for_each(|v| {
            s.add(v);
        });
        s
    }
    pub fn add(&self, v: &JsValue) -> Set {
        let _ = self.0.call("add", &[v.clone()]);
        self.clone()
    }
    pub fn has(&self, v: &JsValue) -> bool {
        self.0.call("has", &[v.clone()]).is_ok_and(|v| v.is_truthy())
    }
    pub fn delete(&self, v: &JsValue) -> bool {
        let had = self.has(v);
        let _ = self.0.call("delete", &[v.clone()]);
        had
    }
    pub fn size(&self) -> u32 {
        self.0.get("size").number() as u32
    }
}

/// Local time, by the system's own rules.
fn local(ms: f64) -> [i32; 6] {
    #[repr(C)]
    struct Tm {
        sec: i32, min: i32, hour: i32, mday: i32, mon: i32, year: i32, wday: i32, yday: i32, isdst: i32, off: i64, zone: usize,
    }
    extern "C" {
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let mut tm = Tm { sec: 0, min: 0, hour: 0, mday: 1, mon: 0, year: 70, wday: 0, yday: 0, isdst: 0, off: 0, zone: 0 };
    // SAFETY: the C library's structure, as macOS defines it.
    unsafe { localtime_r(&((ms / 1e3).floor() as i64), &mut tm) };
    [tm.year + 1900, tm.mon, tm.mday, tm.hour, tm.min, tm.sec]
}
impl Date {
    pub fn now() -> f64 {
        crate::time::now()
    }
    pub fn new_0() -> Date {
        Date::new(&Date::now().into())
    }
    pub fn new(at: &JsValue) -> Date {
        Date(JsValue::new(Kind::Date(std::cell::Cell::new(at.number()))))
    }
    pub fn get_full_year(&self) -> u32 {
        local(self.0.number())[0] as u32
    }
    pub fn get_month(&self) -> u32 {
        local(self.0.number())[1] as u32
    }
    pub fn get_date(&self) -> u32 {
        local(self.0.number())[2] as u32
    }
    pub fn get_hours(&self) -> u32 {
        local(self.0.number())[3] as u32
    }
    pub fn get_minutes(&self) -> u32 {
        local(self.0.number())[4] as u32
    }
    pub fn get_seconds(&self) -> u32 {
        local(self.0.number())[5] as u32
    }
    pub fn set_time(&self, at: f64) -> f64 {
        if let Some(Kind::Date(t)) = self.0.kind() {
            t.set(at);
        }
        at
    }
    pub fn get_time(&self) -> f64 {
        self.0.number()
    }
    pub fn to_iso_string(&self) -> JsString {
        JsString(crate::time::iso(self.0.number()).into())
    }
}

#[allow(non_snake_case)]
pub mod JSON {
    use super::*;
    pub fn parse(s: &str) -> R {
        serde_json::from_str(s).map(|v| object::from_json(&v)).map_err(|e| error(&e.to_string()))
    }
    pub fn stringify(v: &JsValue) -> Result<JsString, JsValue> {
        object::to_json(v).map(|v| JsString(v.to_string().into())).ok_or_else(|| error("nothing to write"))
    }
    pub fn stringify_with_replacer_and_space(v: &JsValue, _: &JsValue, space: &JsValue) -> Result<JsString, JsValue> {
        use serde::Serialize;
        let v = object::to_json(v).ok_or_else(|| error("nothing to write"))?;
        let indent = " ".repeat(space.number().max(0.0) as usize);
        let mut out = Vec::new();
        let mut to = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes()));
        v.serialize(&mut to).map_err(|e| error(&e.to_string()))?;
        Ok(JsString(String::from_utf8_lossy(&out).as_ref().into()))
    }
}

#[allow(non_snake_case)]
pub mod Math {
    /// Not for secrets.
    pub fn random() -> f64 {
        use std::hash::{BuildHasher, Hasher};
        let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
        (n >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[allow(non_snake_case)]
pub mod Reflect {
    use super::*;
    pub fn get(o: &JsValue, k: &JsValue) -> R {
        match o {
            JsValue::Undefined | JsValue::Null => Err(error("no object")),
            _ => Ok(match k {
                JsValue::Str(s) => o.get(s),
                JsValue::Num(i) => object::index(o, *i as usize),
                _ => o.get(&k.text()),
            }),
        }
    }
    pub fn get_u32(o: &JsValue, i: u32) -> R {
        Ok(object::index(o, i as usize))
    }
    pub fn set(o: &JsValue, k: &JsValue, v: &JsValue) -> Result<bool, JsValue> {
        if o.obj().is_none() {
            return Err(error("no object"));
        }
        match k {
            JsValue::Str(s) => o.set(s, v),
            _ => o.set(&k.text(), v),
        }
        Ok(true)
    }
    pub fn set_u32(o: &JsValue, i: u32, v: &JsValue) -> Result<bool, JsValue> {
        set(o, &i.to_string().into(), v)
    }
    pub fn has(o: &JsValue, k: &JsValue) -> Result<bool, JsValue> {
        Ok(object::has(o, &k.text()))
    }
    pub fn delete_property(o: &Object, k: &JsValue) -> Result<bool, JsValue> {
        object::remove(o.as_ref(), &k.text());
        Ok(true)
    }
    pub fn get_prototype_of(o: &JsValue) -> Result<Object, JsValue> {
        o.obj().map(|_| Object(o.clone())).ok_or_else(|| error("no object"))
    }
    pub fn construct(f: &Function, args: &Array) -> R {
        f.apply(&JsValue::Undefined, args)
    }
}

pub fn global() -> Object {
    dom::window().unchecked_into()
}

/// The number a text begins with.
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start();
    for word in ["Infinity", "+Infinity", "-Infinity"] {
        if t.starts_with(word) {
            return if word.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY };
        }
    }
    let end = t.char_indices().map(|(i, _)| i).skip(1).chain([t.len()]).take_while(|i| t[..*i].bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)));
    end.filter_map(|i| t[..i].parse::<f64>().ok()).last().unwrap_or(f64::NAN)
}

fn escaped(s: &str, keep: &[u8]) -> JsString {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || keep.contains(&b) { out.push(b as char) } else { out += &format!("%{b:02X}") }
    }
    JsString(out.into())
}
pub fn encode_uri_component(s: &str) -> JsString {
    escaped(s, b"-_.!~*'()")
}
pub fn encode_uri(s: &str) -> JsString {
    escaped(s, b"-_.!~*'();/?:@&=+$,#")
}
