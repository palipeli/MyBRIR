//! Panels made from text: what Leptos did in the web app. A control says in its attributes what
//! is to be called (`Act`), and one listener for the whole panel does it.

use std::cell::RefCell;

use wasm_bindgen::JsValue;

use crate::js::*;

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// ` name` or nothing.
pub fn flag(on: bool, name: &str) -> String {
    if on { format!(" {name}") } else { String::new() }
}

pub fn option(value: &str, label: &str, now: &str) -> String {
    format!(r#"<option value="{value}"{}>{label}</option>"#, flag(value == now, "selected"))
}

/// What the control's own state adds to the call.
pub enum Give {
    Nothing,
    Checked,
    Text,
    /// Only if it is a number.
    Number,
    /// Only if it is above zero.
    Positive,
}

/// Attributes: on `event`, `window[call](...args, given)`. `args` is a JSON list.
pub fn act(event: &str, call: &str, args: &str, give: Give) -> String {
    let give = match give {
        Give::Nothing => "",
        Give::Checked => "checked",
        Give::Text => "text",
        Give::Number => "number",
        Give::Positive => "positive",
    };
    format!(r#"data-on="{event}" data-call="{call}" data-args="{}" data-give="{give}""#, escape(args))
}

/// Has the panel's controls do what they say.
pub fn obey(panel: &J) {
    for event in ["click", "input", "change"] {
        panel.on(event, move |e| {
            let el = e.get("target").call("closest", &["[data-on]".into()]);
            let data = el.get("dataset");
            if !el.some() || el.get("disabled").truthy() || data.str("on") != event {
                return;
            }
            let mut args: Vec<JsValue> = parse_json(&data.str("args")).map(|a| a.iter().map(JsValue::from).collect()).unwrap_or_default();
            let number = el.str("value").trim().parse::<f64>().unwrap_or(f64::NAN);
            match data.str("give").as_str() {
                "checked" => args.push(el.bool("checked").into()),
                "text" => args.push(el.get("value").into()),
                "number" if number.is_finite() => args.push(number.into()),
                "positive" if number.is_finite() && number > 0.0 => args.push(number.into()),
                "" => {}
                _ => return,
            }
            if let Err(e) = win().try_call(&data.str("call"), &args) {
                warn(&data.str("call"), &e);
            }
        });
    }
}

/// A value that something is drawn from. Lives as long as the page.
pub struct Shown<T> {
    now: RefCell<T>,
    draw: Box<dyn Fn(&T)>,
}

impl<T: Clone> Shown<T> {
    pub fn new(first: T, draw: impl Fn(&T) + 'static) -> &'static Shown<T> {
        draw(&first);
        Box::leak(Box::new(Shown { now: RefCell::new(first), draw: Box::new(draw) }))
    }
    pub fn get(&self) -> T {
        self.now.borrow().clone()
    }
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        let mut v = self.get();
        f(&mut v);
        self.set(v);
    }
    pub fn set(&self, v: T) {
        *self.now.borrow_mut() = v;
        (self.draw)(&self.now.borrow());
    }
}
