//! Sums of the dB spectra of the grid's cells on the GPU (`average.metal`): the same as the
//! threads do for the other elevations meanwhile. Memory is shared, so nothing is sent.

use std::ffi::c_void;
use std::ptr::NonNull;

use ash_core::cells::{HpModel, BODY};
use ash_core::fft::Complex;
use ash_core::session::{DF_HALF, DF_NF, HRIR};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use crate::crew::Crew;
use crate::Result;

/// Values of `r` (`average.metal`).
const ROWS: usize = 129;
const ROOM: usize = ROWS * 256;
const LOW: usize = 16;
/// Ear pairs of one thread group: an elevation.
const BATCH: usize = 72;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

pub struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    bodies: Pipeline,
    average: Pipeline,
    /// `exp(-2 pi i n / 65536)`
    turns: Buffer,
}

// SAFETY: Metal's devices, queues, pipelines and buffers may be used from any thread; the
// generator that holds this is used by one at a time.
unsafe impl Send for Gpu {}

#[repr(C)]
struct Settings {
    modes: u32,
    pairs: u32,
    batch: u32,
    stride: u32,
    scale: f32,
    rooms: u32,
}

pub struct Cells<'a> {
    /// `[pair][2][256 + modes]`, to be multiplied by `scale`.
    pub cells: &'a [f32],
    pub scale: f32,
    pub model: Option<&'a HpModel>,
    /// Channels of at least 65,536 samples, two for each room, and the room of every pair.
    pub rooms: Vec<&'a [f32]>,
    pub room_of: Vec<u32>,
}

impl Gpu {
    /// Takes up to half a second the first time on a Mac, which compiles the kernels then.
    pub fn new() -> Result<Gpu> {
        let device = MTLCreateSystemDefaultDevice().ok_or("Metal: no device")?;
        let queue = device.newCommandQueue().ok_or("Metal: no queue")?;
        let library = device.newLibraryWithSource_options_error(&NSString::from_str(include_str!("average.metal")), None).map_err(|e| format!("Metal: {}", e.localizedDescription()))?;
        let pipeline = |name: &str| -> Result<Pipeline> {
            let f = library.newFunctionWithName(&NSString::from_str(name)).ok_or(format!("Metal: no {name}"))?;
            device.newComputePipelineStateWithFunction_error(&f).map_err(|e| format!("Metal: {name}: {}", e.localizedDescription()))
        };
        let (bodies, average) = (pipeline("bodies")?, pipeline("average")?);
        if average.maxTotalThreadsPerThreadgroup() < 32 {
            return Err("Metal: this GPU's thread groups are too small".into());
        }
        let turns: Vec<[f32; 2]> = (0..DF_NF)
            .map(|n| {
                let (s, c) = (-2.0 * std::f64::consts::PI * n as f64 / DF_NF as f64).sin_cos();
                [c as f32, s as f32]
            })
            .collect();
        let turns = filled(&device, &turns)?;
        Ok(Gpu { device, queue, bodies, average, turns })
    }

    /// Start to sum the dB of all signals for each of the 32,769 bins.
    pub fn start(&self, crew: &mut Crew, c: &Cells) -> Result<Running> {
        autoreleasepool(|_| self.start_in_pool(crew, c))
    }

    fn start_in_pool(&self, crew: &mut Crew, c: &Cells) -> Result<Running> {
        let modes = c.model.map_or(0, |m| m.nb);
        let stride = HRIR + modes;
        let pairs = c.cells.len() / (2 * stride);
        let batches = pairs.div_ceil(BATCH);
        let settings = Settings { modes: modes as u32, pairs: pairs as u32, batch: BATCH as u32, stride: stride as u32, scale: c.scale, rooms: c.rooms.len() as u32 / 2 };

        // The modes' first 256 samples, tapered, and the low bins of the rest.
        let mut tails = vec![0.0f32; (modes * HRIR).max(1)];
        let mut low = vec![[0.0f32; 2]; (modes * ROWS * 2 * LOW).max(1)];
        if let Some(model) = c.model {
            let (mut cell, mut body) = (vec![0.0; stride], vec![0.0; BODY]);
            let spectra = model.lf_spectra(&mut crew.one().fft_cache);
            for (m, (tail, low)) in tails.chunks_exact_mut(HRIR).zip(low.chunks_exact_mut(ROWS * 2 * LOW)).enumerate() {
                cell.fill(0.0);
                cell[HRIR + m] = 1.0;
                model.body(&cell, &mut body);
                tail.copy_from_slice(&body[HRIR..]);
                for (i, v) in low.iter_mut().enumerate() {
                    let (r, q) = (i / (2 * LOW), i % (2 * LOW));
                    *v = bin(&spectra[m], 256 * if q < LOW { q } else { 256 - 2 * LOW + q } + r);
                }
            }
        }
        let rooms = self.empty(c.rooms.len().max(1) * ROOM * 8)?;
        {
            // SAFETY: just made with this size, and the GPU has not seen it yet.
            let all = unsafe { std::slice::from_raw_parts_mut(rooms.contents().as_ptr().cast::<[f32; 2]>(), c.rooms.len() * ROOM) };
            crew.each(all.chunks_exact_mut(ROOM).zip(&c.rooms), |s, (out, x)| {
                let mut spec = vec![Complex::new(0.0f32, 0.0); DF_HALF];
                s.fft_cache.rfft_c(&x[..DF_NF], DF_NF, &mut spec);
                out.iter_mut().enumerate().for_each(|(i, v)| *v = bin(&spec, 256 * (i % 256) + i / 256));
            });
        }
        let room_of = if c.rooms.is_empty() { &[0][..] } else { &c.room_of };
        let (cells, tails, low, room_of) = (filled(&self.device, c.cells)?, filled(&self.device, &tails)?, filled(&self.device, &low)?, filled(&self.device, room_of)?);
        let bodies = self.empty_private(2 * pairs * BODY * 4)?;
        let sums = self.empty(batches * 2 * ROOM * 4)?;

        let commands = self.queue.commandBuffer().ok_or("Metal: no command buffer")?;
        let encoder = commands.computeCommandEncoder().ok_or("Metal: no encoder")?;
        let size = |width, height| MTLSize { width, height, depth: 1 };
        // SAFETY: the buffers have the sizes that `average.metal` reads and writes.
        unsafe {
            let bytes = NonNull::from(&settings).cast::<c_void>();
            encoder.setBytes_length_atIndex(bytes, size_of::<Settings>(), 0);
            encoder.setComputePipelineState(&self.bodies);
            for (i, b) in [&cells, &tails, &bodies].into_iter().enumerate() {
                encoder.setBuffer_offset_atIndex(Some(b), 0, i + 1);
            }
            encoder.dispatchThreads_threadsPerThreadgroup(size(HRIR, 2 * pairs), size(HRIR, 1));
            encoder.setComputePipelineState(&self.average);
            for (i, b) in [&bodies, &self.turns, &rooms, &room_of, &low, &cells, &sums].into_iter().enumerate() {
                encoder.setBuffer_offset_atIndex(Some(b), 0, i + 1);
            }
            encoder.setThreadgroupMemoryLength_atIndex((4 * HRIR + modes * 2 * LOW).next_multiple_of(2) * 8, 0);
        }
        encoder.dispatchThreadgroups_threadsPerThreadgroup(size(ROWS, batches), size(32, 1));
        encoder.endEncoding();
        commands.commit();
        Ok(Running { commands, sums, len: batches * 2 * ROOM })
    }

    fn empty(&self, bytes: usize) -> Result<Buffer> {
        self.device.newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared).ok_or("Metal: no memory".into())
    }

    fn empty_private(&self, bytes: usize) -> Result<Buffer> {
        self.device.newBufferWithLength_options(bytes, MTLResourceOptions::StorageModePrivate).ok_or("Metal: no memory".into())
    }
}

/// The GPU at work.
pub struct Running {
    commands: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    sums: Buffer,
    len: usize,
}

impl Running {
    /// Wait, and add the sums to `all`.
    pub fn finish(self, all: &mut [f64]) -> Result<()> {
        self.commands.waitUntilCompleted();
        if let Some(e) = self.commands.error() {
            return Err(format!("Metal: {}", e.localizedDescription()));
        }
        // SAFETY: written completely by the GPU, which is done.
        let sums = unsafe { std::slice::from_raw_parts(self.sums.contents().as_ptr().cast::<f32>(), self.len) };
        for part in sums.chunks_exact(ROOM) {
            for (r, row) in part.chunks_exact(256).enumerate() {
                for (q, v) in row.iter().enumerate() {
                    let k = 256 * q + r;
                    // Those of r = 0 and r = 128 are there twice.
                    if k < DF_HALF {
                        all[k] += *v as f64;
                    } else if r != 0 && r != 128 {
                        all[DF_NF - k] += *v as f64;
                    }
                }
            }
        }
        Ok(())
    }
}

fn filled<T: Copy>(device: &ProtocolObject<dyn MTLDevice>, v: &[T]) -> Result<Buffer> {
    // SAFETY: copied at once, and read only within the slice.
    unsafe { device.newBufferWithBytes_length_options(NonNull::from(v).cast(), size_of_val(v), MTLResourceOptions::StorageModeShared) }.ok_or("Metal: no memory".into())
}

/// Bin `k` of 65,536 from the first bins of a half spectrum; zero where there are none.
fn bin(half: &[Complex<f32>], k: usize) -> [f32; 2] {
    let (k, sign) = if k < DF_HALF { (k, 1.0) } else { (DF_NF - k, -1.0) };
    half.get(k).map_or([0.0; 2], |c| [c.re, sign * c.im])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same input gives the same bits every time: a missing barrier shows here.
    #[test]
    fn a_run_repeats_exactly() {
        let mut seed = 1u32;
        let mut noise = |n: usize, fade: f32| -> Vec<f32> {
            (0..n).map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f32 / 2f32.powi(31) - 1.0) * (-(i as f32) / fade).exp()
            }).collect()
        };
        let sos = [0.99, -1.98, 0.99, -1.979, 0.9801, 0.98, -1.96, 0.98, -1.959, 0.9605];
        let model = HpModel::new(&sos, true);
        let cells: Vec<f32> = (0..15 * 144).flat_map(|_| { let mut c = noise(HRIR, 30.0); c.resize(HRIR + model.nb, 0.01); c }).collect();
        let rooms: Vec<Vec<f32>> = (0..14).map(|_| noise(DF_NF, 5000.0)).collect();
        let c = Cells { cells: &cells, scale: 0.7, model: Some(&model), rooms: rooms.iter().map(|r| &r[..]).collect(), room_of: (0..15 * 72).map(|i| (i % 72 / 11) as u32).collect() };
        let (gpu, mut crew) = (Gpu::new().unwrap(), Crew::default());
        let mut raw = || {
            let r = gpu.start(&mut crew, &c).unwrap();
            r.commands.waitUntilCompleted();
            unsafe { std::slice::from_raw_parts(r.sums.contents().as_ptr().cast::<f32>(), r.len) }.to_vec()
        };
        let first = raw();
        let mut wrong = Vec::new();
        for round in 0..60 {
            let now = raw();
            for (i, (a, b)) in first.iter().zip(&now).enumerate() {
                if a.to_bits() != b.to_bits() {
                    wrong.push((round, i / ROOM / 2, i / ROOM % 2, i % ROOM / 256, i % 256, *a, *b));
                }
            }
        }
        assert!(wrong.is_empty(), "{} values differ, the first (round, batch, ear, r, q, before, now): {:?}", wrong.len(), wrong[0]);
    }
}
