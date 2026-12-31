//! Room generation. Not here yet (phase 4): asking for it is an error, never silence.

use js_sys::Uint8Array;
use wasm_bindgen::JsValue;

type R<T = ()> = Result<T, JsValue>;

fn not_yet<T>() -> R<T> {
    Err(crate::js::error("Room generation is not part of this version yet"))
}

pub fn set_core(_: JsValue, _: JsValue) -> R {
    Ok(())
}
pub fn can_share() -> bool {
    false
}
pub fn shared_memory_module(_: &Uint8Array) -> R<JsValue> {
    not_yet()
}
pub fn forget_core() -> bool {
    true
}
pub fn configure(_: String, _: &JsValue) -> R {
    Ok(())
}
pub fn terminate_workers() {}
pub fn drop_edits() {}
pub fn drop_reuse() {}
pub async fn lufs(_: JsValue, _: f64) -> R<f64> {
    not_yet()
}
pub async fn synthesize(_: impl Into<JsValue>) -> R<JsValue> {
    not_yet()
}
pub async fn grid_flat(_: JsValue, _: impl Into<JsValue>) -> R<JsValue> {
    not_yet()
}
pub fn stage_sources(_: &JsValue, _: &JsValue) -> R {
    not_yet()
}
pub fn release_caches() {}
pub fn release_grid() {}
pub fn release_helpers() {}
pub fn prewarm() -> R {
    Ok(())
}
