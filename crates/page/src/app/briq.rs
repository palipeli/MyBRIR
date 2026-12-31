//! What is left of the web app's playback engine: a track rendered at once, for the blind test. Live
//! sound runs in `mac-core` (`sound.rs`).

use js_sys::Float32Array;

use super::sound;
use crate::{args, js::*, obj};

/// A BRIR that is not the state's: the blind test's.
#[derive(Clone)]
pub struct Source {
    pub channels: J,
    pub fs: f64,
    pub preset: J,
    pub id: String,
}

/// The web app's surround and Spatial nodes are worklets.
pub async fn add_worklet(_: &J) -> R<()> {
    Err(error("not in the Mac app yet"))
}

/// Like an AudioBuffer: channels by `getChannelData`.
pub fn buffer(channels: Vec<Vec<f32>>, rate: f64) -> J {
    let list: J = channels.iter().map(|c| J::from(Float32Array::from(c.as_slice()))).collect();
    let b = obj! { "numberOfChannels" => channels.len() as u32, "length" => channels.first().map_or(0, Vec::len) as u32, "sampleRate" => rate };
    b.set("getChannelData", function(move |[i, ..]| Ok(list.idx(i.num() as usize).into())));
    b
}

/// A decoded track through a chain, aligned to the track.
pub async fn render_offline(track: &J, preset: Option<J>, source: Option<Source>) -> R {
    let rate = track.f64("sampleRate");
    let channel = |i: u32| track.call("getChannelData", args![i]).f32s();
    let second = (track.f64("numberOfChannels") > 1.0) as u32;
    let (left, right) = (channel(0), channel(second));
    let now = sound::settings().live;
    let settings = mac_core::sound::Settings { on: true, ..sound::variant(now, &preset.unwrap_or_else(|| state().get("preset")), source.as_ref()) };
    // Not on this thread: the window would stand still.
    let (tell, done) = futures_channel::oneshot::channel();
    std::thread::spawn(move || tell.send(mac_core::mixer::render(&settings, rate, &left, &right)));
    let out = done.await.map_err(|_| error("rendering ended early"))?.map_err(|e| error(&e))?;
    Ok(buffer(out.into(), rate))
}
