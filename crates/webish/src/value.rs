//! Values as the page logic knows them: numbers, texts, objects shared by reference.

use std::{any::Any, cell::{Cell, RefCell}, fmt, rc::Rc};

use indexmap::IndexMap;

#[derive(Clone, Default)]
pub enum JsValue {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Obj(Rc<Obj>),
}

pub type Call = dyn Fn(&JsValue, &[JsValue]) -> Result<JsValue, JsValue>;

/// A thing with behaviour of its own, such as an element.
pub trait Host: Any {
    /// `None`: not one of its own properties.
    fn get(&self, this: &JsValue, key: &str) -> Option<JsValue>;
    /// `false`: kept as a plain property.
    fn set(&self, _this: &JsValue, _key: &str, _value: &JsValue) -> bool {
        false
    }
    fn remove(&self, _key: &str) {}
    /// The names of the classes it belongs to.
    fn classes(&self) -> &[&'static str];
    /// Two values for the same thing are equal.
    fn same(&self, _other: &dyn Host) -> bool {
        false
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ty {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    F32,
    F64,
}

impl Ty {
    pub fn size(self) -> usize {
        match self {
            Ty::U8 | Ty::I8 => 1,
            Ty::U16 | Ty::I16 => 2,
            Ty::U32 | Ty::I32 | Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }
}

/// The memory of a buffer. What is large and only read lies in a mapped file (`files::Shared`): then it takes no memory of ours that macOS
/// could not have back at any time. Written to, it is our own again.
pub enum Data {
    Own(Vec<u8>),
    Shared(crate::files::Shared),
}

impl Default for Data {
    fn default() -> Data {
        Data::Own(Vec::new())
    }
}

impl std::ops::Deref for Data {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Data::Own(v) => v,
            Data::Shared(s) => (**s).as_ref(),
        }
    }
}

impl std::ops::DerefMut for Data {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.own()
    }
}

impl Data {
    /// To be changed.
    pub fn own(&mut self) -> &mut Vec<u8> {
        if let Data::Shared(s) = self {
            *self = Data::Own((**s).as_ref().to_vec());
        }
        match self {
            Data::Own(v) => v,
            Data::Shared(_) => unreachable!("it has just become our own"),
        }
    }
}

pub type Bytes = Rc<RefCell<Data>>;

pub fn bytes(v: Vec<u8>) -> Bytes {
    Rc::new(RefCell::new(Data::Own(v)))
}

pub enum Kind {
    Plain,
    Array(RefCell<Vec<JsValue>>),
    Function(Box<Call>),
    Buffer(Bytes),
    Typed { ty: Ty, bytes: Bytes, at: usize, len: usize },
    Promise(crate::promise::State),
    /// By identity or value; weak ones are not weak here.
    Map(RefCell<Vec<(JsValue, JsValue)>>),
    Set(RefCell<Vec<JsValue>>),
    Error,
    Date(Cell<f64>),
    Host(Box<dyn Host>),
}

pub struct Obj {
    pub kind: Kind,
    pub props: RefCell<IndexMap<Rc<str>, JsValue>>,
}

impl JsValue {
    pub const UNDEFINED: JsValue = JsValue::Undefined;
    pub const NULL: JsValue = JsValue::Null;
    pub const TRUE: JsValue = JsValue::Bool(true);
    pub const FALSE: JsValue = JsValue::Bool(false);

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> JsValue {
        JsValue::Str(s.into())
    }
    pub fn from_f64(x: f64) -> JsValue {
        JsValue::Num(x)
    }
    pub fn from_bool(x: bool) -> JsValue {
        JsValue::Bool(x)
    }
    pub fn new(kind: Kind) -> JsValue {
        JsValue::Obj(Rc::new(Obj { kind, props: RefCell::default() }))
    }
    pub fn host(h: impl Host) -> JsValue {
        JsValue::new(Kind::Host(Box::new(h)))
    }
    pub fn function(f: impl Fn(&JsValue, &[JsValue]) -> Result<JsValue, JsValue> + 'static) -> JsValue {
        JsValue::new(Kind::Function(Box::new(f)))
    }
    pub fn array(items: Vec<JsValue>) -> JsValue {
        JsValue::new(Kind::Array(RefCell::new(items)))
    }
    pub fn obj(&self) -> Option<&Rc<Obj>> {
        match self {
            JsValue::Obj(o) => Some(o),
            _ => None,
        }
    }
    pub fn kind(&self) -> Option<&Kind> {
        self.obj().map(|o| &o.kind)
    }
    /// The host object, if it is a `T`.
    pub fn host_ref<T: Host>(&self) -> Option<&T> {
        match self.kind()? {
            Kind::Host(h) => (&**h as &dyn Any).downcast_ref(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        if let JsValue::Num(x) = self { Some(*x) } else { None }
    }
    pub fn as_bool(&self) -> Option<bool> {
        if let JsValue::Bool(x) = self { Some(*x) } else { None }
    }
    pub fn as_string(&self) -> Option<String> {
        if let JsValue::Str(s) = self { Some(s.to_string()) } else { None }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, JsValue::Null)
    }
    pub fn is_undefined(&self) -> bool {
        matches!(self, JsValue::Undefined)
    }
    pub fn is_string(&self) -> bool {
        matches!(self, JsValue::Str(_))
    }
    pub fn is_function(&self) -> bool {
        matches!(self.kind(), Some(Kind::Function(_)))
    }
    pub fn is_object(&self) -> bool {
        self.obj().is_some() && !self.is_function()
    }
    pub fn is_array(&self) -> bool {
        matches!(self.kind(), Some(Kind::Array(_)))
    }
    pub fn is_truthy(&self) -> bool {
        match self {
            JsValue::Undefined | JsValue::Null => false,
            JsValue::Bool(b) => *b,
            JsValue::Num(x) => *x != 0.0 && !x.is_nan(),
            JsValue::Str(s) => !s.is_empty(),
            JsValue::Obj(_) => true,
        }
    }
    pub fn is_falsy(&self) -> bool {
        !self.is_truthy()
    }

    /// `Number(value)`
    pub fn number(&self) -> f64 {
        match self {
            JsValue::Undefined => f64::NAN,
            JsValue::Null => 0.0,
            JsValue::Bool(b) => *b as u8 as f64,
            JsValue::Num(x) => *x,
            JsValue::Str(s) => text_number(s),
            JsValue::Obj(o) => match &o.kind {
                Kind::Date(t) => t.get(),
                Kind::Array(_) => text_number(&self.text()),
                _ => f64::NAN,
            },
        }
    }

    /// `String(value)`
    pub fn text(&self) -> String {
        match self {
            JsValue::Undefined => "undefined".into(),
            JsValue::Null => "null".into(),
            JsValue::Bool(b) => b.to_string(),
            JsValue::Num(x) => number_text(*x),
            JsValue::Str(s) => s.to_string(),
            JsValue::Obj(o) => match &o.kind {
                Kind::Array(a) => a.borrow().iter().map(|v| if matches!(v, JsValue::Undefined | JsValue::Null) { String::new() } else { v.text() }).collect::<Vec<_>>().join(","),
                Kind::Error => {
                    let of = |k: &str| o.props.borrow().get(k).map(JsValue::text).unwrap_or_default();
                    format!("{}: {}", if of("name").is_empty() { "Error".into() } else { of("name") }, of("message"))
                }
                Kind::Function(_) => "function".into(),
                _ => match self.get("href") {
                    JsValue::Str(s) => s.to_string(),
                    _ => "[object Object]".into(),
                },
            },
        }
    }

    /// `===`
    pub fn same(&self, other: &JsValue) -> bool {
        match (self, other) {
            (JsValue::Undefined, JsValue::Undefined) | (JsValue::Null, JsValue::Null) => true,
            (JsValue::Bool(a), JsValue::Bool(b)) => a == b,
            (JsValue::Num(a), JsValue::Num(b)) => a == b,
            (JsValue::Str(a), JsValue::Str(b)) => a == b,
            (JsValue::Obj(a), JsValue::Obj(b)) => {
                Rc::ptr_eq(a, b) || matches!((&a.kind, &b.kind), (Kind::Host(x), Kind::Host(y)) if x.same(&**y))
            }
            _ => false,
        }
    }

    pub fn get(&self, key: &str) -> JsValue {
        crate::object::get(self, key)
    }
    pub fn set(&self, key: &str, value: impl Into<JsValue>) {
        crate::object::set(self, key, value.into());
    }
    /// Calls it as a function.
    pub fn apply(&self, this: &JsValue, args: &[JsValue]) -> Result<JsValue, JsValue> {
        match self.obj() {
            Some(o) => match &o.kind {
                Kind::Function(f) => f(this, args),
                _ => Err(error("not a function")),
            },
            None => Err(error("not a function")),
        }
    }
    /// Calls a method.
    pub fn call(&self, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
        let f = self.get(name);
        if f.is_function() { f.apply(self, args) } else { Err(error(&format!("{name} is not a function"))) }
    }
}

pub fn error(message: &str) -> JsValue {
    let e = JsValue::new(Kind::Error);
    e.set("message", message);
    e
}

pub fn text_number(s: &str) -> f64 {
    let t = s.trim();
    match t {
        "" => 0.0,
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if t.starts_with("0x") => u64::from_str_radix(&t[2..], 16).map_or(f64::NAN, |x| x as f64),
        _ if t.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)) => t.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// A number as JavaScript prints it.
pub fn number_text(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if x == 0.0 {
        return "0".into();
    }
    let a = x.abs();
    if (1e-6..1e21).contains(&a) {
        return format!("{x}");
    }
    let s = format!("{x:e}");
    match s.split_once('e') {
        Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
        _ => s,
    }
}

impl PartialEq for JsValue {
    fn eq(&self, other: &JsValue) -> bool {
        self.same(other)
    }
}
impl PartialEq<bool> for JsValue {
    fn eq(&self, other: &bool) -> bool {
        self.as_bool() == Some(*other)
    }
}
impl PartialEq<&str> for JsValue {
    fn eq(&self, other: &&str) -> bool {
        matches!(self, JsValue::Str(s) if &**s == *other)
    }
}
impl PartialEq<str> for JsValue {
    fn eq(&self, other: &str) -> bool {
        matches!(self, JsValue::Str(s) if &**s == other)
    }
}
impl PartialEq<f64> for JsValue {
    fn eq(&self, other: &f64) -> bool {
        self.as_f64() == Some(*other)
    }
}

impl fmt::Debug for JsValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.text())
    }
}

macro_rules! numbers {
    ($($t:ty),*) => { $(impl From<$t> for JsValue { fn from(x: $t) -> JsValue { JsValue::Num(x as f64) } })* };
}
numbers!(f32, f64, i8, i16, i32, i64, u8, u16, u32, u64, usize, isize);
impl From<bool> for JsValue {
    fn from(x: bool) -> JsValue {
        JsValue::Bool(x)
    }
}
impl From<&str> for JsValue {
    fn from(x: &str) -> JsValue {
        JsValue::from_str(x)
    }
}
impl From<String> for JsValue {
    fn from(x: String) -> JsValue {
        JsValue::Str(x.into())
    }
}
impl From<&String> for JsValue {
    fn from(x: &String) -> JsValue {
        JsValue::from_str(x)
    }
}
impl From<&JsValue> for JsValue {
    fn from(x: &JsValue) -> JsValue {
        x.clone()
    }
}
impl<T: Into<JsValue>> From<Option<T>> for JsValue {
    fn from(x: Option<T>) -> JsValue {
        x.map_or(JsValue::Undefined, Into::into)
    }
}
