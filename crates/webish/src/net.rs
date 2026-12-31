//! `fetch` for addresses on the web. Who gets the bytes is set from outside: the window
//! uses macOS, checks use local files.

use std::cell::RefCell;
use std::rc::Rc;

use futures_channel::mpsc::UnboundedReceiver;
use futures_util::StreamExt;

use crate::{files, object::method, promise, value::{error, Kind}, JsValue};

/// What comes in for one request, in this order. An end without `Head` is a failure too.
pub enum Part {
    Head { status: u16, length: Option<u64> },
    Bytes(Vec<u8>),
    Failed(String),
}

pub type Parts = UnboundedReceiver<Part>;
type Network = Rc<dyn Fn(&str) -> Parts>;

thread_local!(static NETWORK: RefCell<Option<Network>> = const { RefCell::new(None) });

pub fn set_network(f: impl Fn(&str) -> Parts + 'static) {
    NETWORK.set(Some(Rc::new(f)));
}

fn plain() -> JsValue {
    JsValue::new(Kind::Plain)
}

async fn next(parts: &RefCell<Option<Parts>>) -> Result<Option<Vec<u8>>, JsValue> {
    // Taken out while it waits, so that nothing is borrowed then.
    let mut p = parts.borrow_mut().take().ok_or_else(|| error("The answer is being read already"))?;
    let part = p.next().await;
    *parts.borrow_mut() = Some(p);
    match part {
        Some(Part::Bytes(b)) => Ok(Some(b)),
        Some(Part::Failed(e)) => Err(error(&e)),
        Some(Part::Head { .. }) => Err(error("A second answer to one request")),
        None => Ok(None),
    }
}

async fn rest(parts: &RefCell<Option<Parts>>) -> Result<JsValue, JsValue> {
    let mut all = Vec::new();
    while let Some(b) = next(parts).await? {
        if all.is_empty() { all = b } else { all.extend_from_slice(&b) }
    }
    Ok(files::file("", "", all))
}

/// The promise of `fetch(url)`, or nothing without a network.
pub fn fetch(url: &str) -> Option<JsValue> {
    let network = NETWORK.with_borrow(Clone::clone)?;
    let url = url.to_string();
    Some(promise::future_to_promise(async move {
        let mut parts = network(&url);
        let (status, length) = match parts.next().await {
            Some(Part::Head { status, length }) => (status, length),
            Some(Part::Failed(e)) => return Err(error(&e)),
            _ => return Err(error("No answer")),
        };
        let parts = Rc::new(RefCell::new(Some(parts)));
        let r = plain();
        r.set("ok", (200..300).contains(&status));
        r.set("status", status as u32);
        r.set("url", url.as_str());
        let headers = plain();
        headers.set("get", method(move |_, a| Ok(match length {
            Some(n) if a.first().is_some_and(|k| k.text().eq_ignore_ascii_case("content-length")) => n.to_string().into(),
            _ => JsValue::Null,
        })));
        r.set("headers", headers);
        for k in ["arrayBuffer", "text"] {
            let parts = parts.clone();
            r.set(k, method(move |_, _| {
                let parts = parts.clone();
                Ok(promise::future_to_promise(async move { promise::JsFuture::from(rest(&parts).await?.call(k, &[])?).await }).into())
            }));
        }
        let all = parts.clone();
        r.set("blob", method(move |_, _| {
            let parts = all.clone();
            Ok(promise::future_to_promise(async move { rest(&parts).await }).into())
        }));
        let all = parts.clone();
        r.set("json", method(move |_, _| {
            let parts = all.clone();
            Ok(promise::future_to_promise(async move {
                let text = promise::JsFuture::from(rest(&parts).await?.call("text", &[])?).await?;
                crate::js::JSON::parse(&text.text())
            }).into())
        }));
        let (body, reader) = (plain(), plain());
        reader.set("read", method(move |_, _| {
            let parts = parts.clone();
            Ok(promise::future_to_promise(async move {
                let (got, r) = (next(&parts).await?, plain());
                r.set("done", got.is_none());
                if let Some(b) = got {
                    r.set("value", crate::js::Uint8Array::from(b));
                }
                Ok(r)
            }).into())
        }));
        body.set("getReader", method(move |_, _| Ok(reader.clone())));
        r.set("body", body);
        Ok(r)
    }).into())
}
