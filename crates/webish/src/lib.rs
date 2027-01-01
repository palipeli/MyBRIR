//! Native stand-ins for the browser, as far as the page logic uses it. See `Cargo.toml`.

pub mod bindgen;
pub mod canvas;
pub mod dom;
pub mod files;
pub mod gauge;
pub mod globals;
pub mod js;
pub mod net;
pub mod object;
pub mod promise;
pub mod tables;
pub mod time;
pub mod timers;
pub mod value;
pub mod web;

pub use value::JsValue;

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use super::{object::*, promise, time, value::*};

    /// Between typed arrays of any kinds, and within one: as if each number had gone by itself.
    #[test]
    fn typed_arrays_copy_as_single_numbers_do() {
        use crate::{js::*, object::items};
        let all = |v: &JsValue| items(v).iter().map(JsValue::number).collect::<Vec<_>>();
        let f = Float32Array::from(&[1.5f32, -2.0, 300.25, 4.0, 5.0][..]);
        let plain = JsValue::array(items(&f.clone().into()));
        assert_eq!(all(&Uint8Array::new(&f.clone().into()).into()), all(&Uint8Array::new(&plain).into()));
        assert_eq!(all(&Float64Array::new(&f.clone().into()).into()), [1.5, -2.0, 300.25, 4.0, 5.0]);
        assert_eq!(all(&Float32Array::new(&f.clone().into()).into()), [1.5, -2.0, 300.25, 4.0, 5.0]);
        let to = Float32Array::new_with_length(4);
        to.set(&f.subarray(1, 4).into(), 1);
        assert_eq!(all(&to.clone().into()), [0.0, -2.0, 300.25, 4.0]);
        // It lies on itself.
        f.set(&f.subarray(0, 3).into(), 1);
        assert_eq!(all(&f.into()), [1.5, 1.5, -2.0, 300.25, 5.0]);
    }

    #[test]
    fn numbers_print_and_round_as_in_javascript() {
        for (x, s) in [(1.0, "1"), (0.1, "0.1"), (-0.0, "0"), (1e21, "1e+21"), (1.5e-7, "1.5e-7"), (123456789.25, "123456789.25"), (f64::NAN, "NaN")] {
            assert_eq!(number_text(x), s);
        }
        // From node: (0.5).toFixed(0), (2.5).toFixed(0), (1.005).toFixed(2), (-1.5).toFixed(0), (1.45).toFixed(1), (0).toFixed(2), (-0.04).toFixed(1)
        for (x, d, s) in [(0.5, 0, "1"), (2.5, 0, "3"), (1.005, 2, "1.00"), (-1.5, 0, "-2"), (1.45, 1, "1.4"), (0.0, 2, "0.00"), (-0.04, 1, "-0.0")] {
            assert_eq!(fixed(x, d), s, "{x} {d}");
        }
        assert_eq!((text_number(" 12.5 "), text_number(""), text_number("1a").is_nan()), (12.5, 0.0, true));
        assert_eq!((grouped(1234567.891), grouped(-1000.0), grouped(12.0)), ("1,234,567.891".into(), "-1,000".into(), "12".into()));
        assert_eq!(time::iso(1798700400123.0), "2026-12-31T07:00:00.123Z");
    }

    #[test]
    fn objects_arrays_and_json() {
        let v = from_json(&serde_json::from_str(r#"{"b":[1,2.5,"x",null],"a":{"on":true}}"#).unwrap());
        assert_eq!(to_json(&v).unwrap().to_string(), r#"{"b":[1,2.5,"x",null],"a":{"on":true}}"#);
        let b = v.get("b");
        let cut = b.call("splice", &[1.into(), 2.into(), "new".into()]).unwrap();
        assert_eq!((b.text(), cut.text(), length(&b)), ("1,new,".into(), "2.5,x".into(), 3));
        // Shared by reference.
        v.get("a").set("on", false);
        assert!(v.get("a").get("on") == false && v.get("a") == v.get("a") && JsValue::new(Kind::Plain) != JsValue::new(Kind::Plain));
        let t = typed(Ty::F32, &[1.0, 2.0, 3.0]);
        t.call("subarray", &[1.into()]).unwrap().set("0", 9.0);
        assert_eq!(items(&t).iter().map(JsValue::number).collect::<Vec<_>>(), [1.0, 9.0, 3.0]);
        t.call("slice", &[1.into()]).unwrap().set("0", 5.0);
        assert_eq!(index(&t, 1).number(), 9.0);
    }

    #[test]
    fn promises_tasks_and_timers_run_in_order() {
        let log: Rc<RefCell<Vec<&str>>> = Rc::default();
        let note = |s: &'static str| {
            let log = log.clone();
            move || log.borrow_mut().push(s)
        };
        let p = promise::new();
        let (q, a, b) = (p.clone(), note("waited"), note("failed"));
        promise::spawn_local(async move {
            assert_eq!(promise::JsFuture::from(q).await.unwrap().number(), 7.0);
            a();
            let bad = promise::future_to_promise(async { Err(error("no")) });
            assert_eq!(promise::JsFuture::from(bad).await.unwrap_err().get("message").text(), "no");
            b();
        });
        promise::run_ready();
        assert!(log.borrow().is_empty());
        promise::later(Duration::from_millis(20), note("late"));
        promise::later(Duration::from_millis(5), note("soon"));
        let never = promise::later(Duration::from_millis(1), note("never"));
        promise::cancel(never);
        let inner = promise::new();
        promise::settle(&p, Ok(inner.clone()));
        promise::settle(&inner, Ok(7.into()));
        promise::run_ready();
        std::thread::sleep(Duration::from_millis(25));
        assert!(promise::run_ready().is_none());
        assert_eq!(*log.borrow(), ["waited", "failed", "soon", "late"]);
    }
}
