//! What `wasm_bindgen` offers, for values that are native ones.

use std::ops::Deref;

pub use crate::value::JsValue;

/// A type that is a value of a certain class.
///
/// # Safety
/// The type must be a transparent wrapper of `JsValue`.
pub unsafe trait JsCast: Sized + AsRef<JsValue> + Into<JsValue> {
    fn is_type_of(v: &JsValue) -> bool;
    fn unchecked_from_js(v: JsValue) -> Self;

    fn has_type<T: JsCast>(&self) -> bool {
        T::is_type_of(self.as_ref())
    }
    fn dyn_into<T: JsCast>(self) -> Result<T, Self> {
        if self.has_type::<T>() { Ok(self.unchecked_into()) } else { Err(self) }
    }
    fn dyn_ref<T: JsCast>(&self) -> Option<&T> {
        self.has_type::<T>().then(|| self.unchecked_ref())
    }
    fn unchecked_into<T: JsCast>(self) -> T {
        T::unchecked_from_js(self.into())
    }
    fn unchecked_ref<T: JsCast>(&self) -> &T {
        // SAFETY: `T` is a transparent wrapper of the value.
        unsafe { &*(self.as_ref() as *const JsValue as *const T) }
    }
    fn is_instance_of<T: JsCast>(&self) -> bool {
        self.has_type::<T>()
    }
}

impl AsRef<JsValue> for JsValue {
    fn as_ref(&self) -> &JsValue {
        self
    }
}
// SAFETY: it is the value itself.
unsafe impl JsCast for JsValue {
    fn is_type_of(_: &JsValue) -> bool {
        true
    }
    fn unchecked_from_js(v: JsValue) -> JsValue {
        v
    }
}

/// Wrappers of `JsValue`: `Name: Parent, |value| whether it is one`.
#[macro_export]
macro_rules! classes {
    ($($(#[$m:meta])* $name:ident: $parent:ty, $is:expr;)*) => { $(
        $(#[$m])*
        #[derive(Clone, Debug, PartialEq)]
        #[repr(transparent)]
        pub struct $name($crate::JsValue);
        impl AsRef<$crate::JsValue> for $name {
            fn as_ref(&self) -> &$crate::JsValue {
                &self.0
            }
        }
        impl std::ops::Deref for $name {
            type Target = $parent;
            fn deref(&self) -> &$parent {
                $crate::bindgen::JsCast::unchecked_ref(&self.0)
            }
        }
        impl From<$name> for $crate::JsValue {
            fn from(v: $name) -> $crate::JsValue {
                v.0
            }
        }
        impl From<&$name> for $crate::JsValue {
            fn from(v: &$name) -> $crate::JsValue {
                v.0.clone()
            }
        }
        impl From<$crate::JsValue> for $name {
            fn from(v: $crate::JsValue) -> $name {
                $name(v)
            }
        }
        // SAFETY: transparent, above.
        unsafe impl $crate::bindgen::JsCast for $name {
            fn is_type_of(v: &$crate::JsValue) -> bool {
                let is: fn(&$crate::JsValue) -> bool = $is;
                is(v)
            }
            fn unchecked_from_js(v: $crate::JsValue) -> $name {
                $name(v)
            }
        }
    )* };
}

/// A Rust closure as a value. The value keeps the closure, so dropping this frees nothing in use.
pub struct Closure<T: ?Sized> {
    value: JsValue,
    of: std::marker::PhantomData<Box<T>>,
}

pub trait Callable {
    fn value(self: Box<Self>) -> JsValue;
}

/// What a closure may take.
pub trait Taken: 'static {
    fn take(v: JsValue) -> Self;
}
impl<T: JsCast + 'static> Taken for T {
    fn take(v: JsValue) -> T {
        T::unchecked_from_js(v)
    }
}
impl Taken for f64 {
    fn take(v: JsValue) -> f64 {
        v.number()
    }
}
impl Taken for bool {
    fn take(v: JsValue) -> bool {
        v.is_truthy()
    }
}

/// What a closure may return.
pub trait Returned: 'static {
    fn give(self) -> Result<JsValue, JsValue>;
}
impl Returned for () {
    fn give(self) -> Result<JsValue, JsValue> {
        Ok(JsValue::Undefined)
    }
}
impl<T: JsCast + 'static> Returned for T {
    fn give(self) -> Result<JsValue, JsValue> {
        Ok(self.into())
    }
}
impl Returned for f64 {
    fn give(self) -> Result<JsValue, JsValue> {
        Ok(self.into())
    }
}
impl<T: Returned> Returned for Result<T, JsValue> {
    fn give(self) -> Result<JsValue, JsValue> {
        self.and_then(T::give)
    }
}

/// A closure on its way into a box of the right kind.
pub trait Boxes<T: ?Sized> {
    fn boxed(self) -> Box<T>;
}

macro_rules! callable {
    ($($a:ident)*) => {
        impl<R: Returned $(, $a: Taken)*> Callable for dyn FnMut($($a),*) -> R {
            #[allow(unused, non_snake_case)]
            fn value(self: Box<Self>) -> JsValue {
                let f = std::cell::RefCell::new(self);
                JsValue::function(move |_, args| {
                    let mut args = args.iter().cloned();
                    $(let $a = $a::take(args.next().unwrap_or_default());)*
                    // As in the browser: a closure that is running cannot be called again.
                    match f.try_borrow_mut() {
                        Ok(mut f) => (*f)($($a),*).give(),
                        Err(_) => Err(crate::value::error("closure invoked recursively")),
                    }
                })
            }
        }
        impl<R: Returned $(, $a: Taken)*> Callable for dyn Fn($($a),*) -> R {
            #[allow(unused, non_snake_case)]
            fn value(self: Box<Self>) -> JsValue {
                JsValue::function(move |_, args| {
                    let mut args = args.iter().cloned();
                    $(let $a = $a::take(args.next().unwrap_or_default());)*
                    (*self)($($a),*).give()
                })
            }
        }
        impl<R: Returned, X: FnMut($($a),*) -> R + 'static $(, $a: Taken)*> Boxes<dyn FnMut($($a),*) -> R> for X {
            fn boxed(self) -> Box<dyn FnMut($($a),*) -> R> {
                Box::new(self)
            }
        }
    };
}
callable!();
callable!(A);
callable!(A B);
callable!(A B C);
callable!(A B C D);
callable!(A B C D E F G H);

impl<T: ?Sized + Callable> Closure<T> {
    pub fn new<F: Boxes<T>>(f: F) -> Closure<T> {
        Closure::wrap(f.boxed())
    }
    pub fn wrap(f: Box<T>) -> Closure<T> {
        Closure { value: f.value(), of: std::marker::PhantomData }
    }
    pub fn into_js_value(self) -> JsValue {
        self.value
    }
    pub fn forget(self) {}
}
impl Closure<dyn FnMut()> {
    pub fn once_into_js(f: impl FnOnce() + 'static) -> JsValue {
        let mut f = Some(f);
        Closure::wrap(Box::new(move || {
            if let Some(f) = f.take() {
                f();
            }
        }) as Box<dyn FnMut()>).into_js_value()
    }
}
impl<T: ?Sized> AsRef<JsValue> for Closure<T> {
    fn as_ref(&self) -> &JsValue {
        &self.value
    }
}
impl<T: ?Sized> Deref for Closure<T> {
    type Target = JsValue;
    fn deref(&self) -> &JsValue {
        &self.value
    }
}

pub trait UnwrapThrowExt<T> {
    fn unwrap_throw(self) -> T;
}
impl<T> UnwrapThrowExt<T> for Option<T> {
    fn unwrap_throw(self) -> T {
        self.expect("a value")
    }
}
impl<T, E: std::fmt::Debug> UnwrapThrowExt<T> for Result<T, E> {
    fn unwrap_throw(self) -> T {
        self.expect("a value")
    }
}

pub fn intern(s: &str) -> &str {
    s
}
