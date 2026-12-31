//! The briq core as the processor of a route.

use briq::{Engine, MAX_CHANNELS, MAX_FRAMES};

use crate::route::Process;

pub struct Chain {
    engine: Engine,
    work: Box<[f32; MAX_CHANNELS * MAX_FRAMES]>,
}

/// Interleaved channels turned into the core's channel-major order.
pub struct Response {
    pub channels: usize,
    pub samples: Vec<f32>,
}

impl Chain {
    /// `chain`: JSON list of stages, as `tests/reference/briq-chain.json`.
    pub fn load(chain: &str, response: Option<&Response>, rate: f64, block: usize) -> Result<Chain, String> {
        let doc = format!("{{\"version\":1,\"chain\":{chain}}}");
        let (channels, frames) = response.map_or((0, 0), |r| (r.channels, r.samples.len() / r.channels));
        let program = briq::compiler::compile_program(doc.as_bytes(), rate, channels as i32, frames as i32, -1).ok_or("the chain cannot be compiled")?;
        let samples = response.map_or(&[][..], |r| &r.samples);
        let engine = Engine::new(&program.bytes, samples, block).ok_or("the core refused the program")?;
        Ok(Chain { engine, work: Box::new([0.0; MAX_CHANNELS * MAX_FRAMES]) })
    }
}

impl Process for Chain {
    fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
        for (at, (l, r)) in (0..left.len()).step_by(MAX_FRAMES).zip(left.chunks_mut(MAX_FRAMES).zip(right.chunks_mut(MAX_FRAMES))) {
            let (a, b) = self.work.split_at_mut(MAX_FRAMES);
            for (i, frame) in input[at * channels..].chunks_exact(channels).take(l.len()).enumerate() {
                (a[i], b[i]) = (frame[0], frame[(channels > 1) as usize]);
            }
            self.engine.process(&mut self.work, l.len());
            l.copy_from_slice(&self.work[..l.len()]);
            r.copy_from_slice(&self.work[MAX_FRAMES..][..r.len()]);
        }
    }
}
