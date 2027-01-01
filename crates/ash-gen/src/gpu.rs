//! Sums of the dB spectra of the grid's cells on the GPU (`average.metal`): the same as the
//! threads do for the other elevations meanwhile (`average.rs`). Memory is shared, so nothing
//! is sent; what lies on pages of its own is not even copied.

use std::ffi::c_void;
use std::ptr::NonNull;

use ash_core::session::HRIR;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use crate::average::{Bins, Modes, Tables, BLOCKS, ORDER, STEP};
use crate::Result;

/// Ear pairs of a batch, an elevation.
const BATCH: usize = 72;
const POINTS: usize = 65536 / STEP;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

pub struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    coefficients: Pipeline,
    products: Pipeline,
}

// SAFETY: Metal's devices, queues, pipelines and buffers may be used from any thread; the
// generator that holds this is used by one at a time.
unsafe impl Send for Gpu {}

#[repr(C)]
struct Settings {
    modes: u32,
    stride: u32,
    vectors: u32,
    near: u32,
    pairs: u32,
    rooms: u32,
    scale: f32,
}

/// What `average::Setting` says, for whole elevations of cells.
pub struct Cells<'a> {
    pub tables: &'a Tables,
    pub bins: &'a Bins,
    pub modes: Option<&'a Modes>,
    /// `[pair][2][256 + modes]`, to be multiplied by `scale`.
    pub cells: &'a [f32],
    pub scale: f32,
    /// `average::rooms`, and the room of each of the 72 pairs of an elevation.
    pub rooms: &'a [f32],
    pub room_of: &'a [u32],
    /// Elevations to add up.
    pub elevations: &'a [usize],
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
        let (coefficients, products) = (pipeline("coefficients")?, pipeline("products")?);
        if coefficients.maxTotalThreadsPerThreadgroup() < 64 {
            return Err("Metal: this GPU's thread groups are too small".into());
        }
        Ok(Gpu { device, queue, coefficients, products })
    }

    /// Start to sum the dB of the elevations' signals at the needed bins. The signals and
    /// rooms are read until `Running` is done with.
    pub fn start<'a>(&self, c: &Cells<'a>) -> Result<Running<'a>> {
        autoreleasepool(|_| self.start_in_pool(c))
    }

    fn start_in_pool<'a>(&self, c: &Cells<'a>) -> Result<Running<'a>> {
        let (modes, near) = c.modes.map_or((0, 0), |m| (m.cubics.len(), m.near / 4));
        let (stride, vectors) = (HRIR + modes, c.bins.list.len() / 4);
        let settings = Settings {
            modes: modes as u32,
            stride: stride as u32,
            vectors: vectors as u32,
            near: near as u32,
            pairs: BATCH as u32,
            rooms: (c.rooms.len() / (16 * vectors)) as u32,
            scale: c.scale,
        };
        let turns: Vec<[f32; 2]> = (0..POINTS)
            .map(|n| {
                let (s, c) = (-std::f64::consts::TAU * n as f64 / POINTS as f64).sin_cos();
                [c as f32, s as f32]
            })
            .collect();
        let mut cubics = Vec::with_capacity(modes * ORDER * BLOCKS);
        let mut low = Vec::with_capacity(modes * near * 8);
        for (cubic, [re, im]) in c.modes.iter().flat_map(|m| m.cubics.iter().zip(&m.low)) {
            cubics.extend(cubic.iter().flat_map(|[re, im]| re[..BLOCKS].iter().zip(&im[..BLOCKS]).map(|(&a, &b)| [a, b])));
            low.extend(re.chunks_exact(4).zip(im.chunks_exact(4)).flat_map(|(a, b)| a.iter().chain(b).copied()));
        }
        let block: Vec<u16> = c.bins.parts.iter().enumerate().flat_map(|(b, p)| std::iter::repeat_n(b as u16, p.vectors)).collect();
        let cells = self.lent(c.cells)?;
        let rooms = if c.rooms.is_empty() { self.filled(&[0.0f32; 4])? } else { self.lent(c.rooms)? };
        let (turns, cubics, low) = (self.filled(&turns)?, self.filled(&cubics)?, self.filled(&low)?);
        let (weights, place, block, room_of) = (self.filled(c.tables.weights.as_flattened())?, self.filled(&c.bins.place)?, self.filled(&block)?, self.filled(c.room_of)?);
        let made = self.empty(2 * BATCH * BLOCKS * ORDER * 8, MTLResourceOptions::StorageModePrivate)?;
        let bytes = 16 * vectors;
        let sums = self.empty(c.elevations.len() * bytes, MTLResourceOptions::StorageModeShared)?;

        let commands = self.queue.commandBuffer().ok_or("Metal: no command buffer")?;
        let encoder = commands.computeCommandEncoder().ok_or("Metal: no encoder")?;
        let size = |width, height| MTLSize { width, height, depth: 1 };
        let set = |buffers: &[(&Buffer, usize)]| {
            for (i, (b, offset)) in buffers.iter().enumerate() {
                // SAFETY: the buffers have the sizes that `average.metal` reads and writes.
                unsafe { encoder.setBuffer_offset_atIndex(Some(b), *offset, i + 1) };
            }
        };
        // SAFETY: as above; the settings are copied at once.
        unsafe {
            encoder.setBytes_length_atIndex(NonNull::from(&settings).cast::<c_void>(), size_of::<Settings>(), 0);
            encoder.setThreadgroupMemoryLength_atIndex(POINTS * 8, 0);
        }
        // One after the other: with two elevations at work at a time it was no faster.
        for (i, elevation) in c.elevations.iter().enumerate() {
            let from = elevation * BATCH * 2 * stride * 4;
            encoder.setComputePipelineState(&self.coefficients);
            set(&[(&cells, from), (&weights, 0), (&turns, 0), (&cubics, 0), (&made, 0)]);
            encoder.dispatchThreadgroups_threadsPerThreadgroup(size(BATCH, ORDER), size(64, 1));
            encoder.setComputePipelineState(&self.products);
            set(&[(&cells, from), (&made, 0), (&place, 0), (&block, 0), (&rooms, 0), (&room_of, 0), (&low, 0), (&sums, i * bytes)]);
            encoder.dispatchThreads_threadsPerThreadgroup(size(vectors, 1), size(32, 1));
        }
        encoder.endEncoding();
        commands.commit();
        Ok(Running { commands, sums, len: 4 * vectors, count: c.elevations.len(), read: std::marker::PhantomData })
    }

    fn empty(&self, bytes: usize, options: MTLResourceOptions) -> Result<Buffer> {
        self.device.newBufferWithLength_options(bytes, options).ok_or("Metal: no memory".into())
    }

    fn filled<T: Copy>(&self, v: &[T]) -> Result<Buffer> {
        if v.is_empty() {
            return self.empty(16, MTLResourceOptions::StorageModeShared);
        }
        // SAFETY: copied at once, and read only within the slice.
        unsafe { self.device.newBufferWithBytes_length_options(NonNull::from(v).cast(), size_of_val(v), MTLResourceOptions::StorageModeShared) }.ok_or("Metal: no memory".into())
    }

    /// The numbers where they are, if they fill pages of their own, as large allocations do;
    /// else a copy. `Running` keeps them borrowed.
    fn lent(&self, v: &[f32]) -> Result<Buffer> {
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        let whole = size_of_val(v).next_multiple_of(page);
        // SAFETY: only asks for the size of an allocation, 0 if none begins there.
        if v.as_ptr() as usize % page != 0 || unsafe { libc::malloc_size(v.as_ptr().cast()) } < whole {
            return self.filled(v);
        }
        // SAFETY: whole pages of one allocation, which outlives its use; the GPU only reads.
        unsafe { self.device.newBufferWithBytesNoCopy_length_options_deallocator(NonNull::from(v).cast(), whole, MTLResourceOptions::StorageModeShared, None) }.ok_or("Metal: no memory".into())
    }
}

/// The GPU at work.
pub struct Running<'a> {
    commands: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    sums: Buffer,
    len: usize,
    count: usize,
    read: std::marker::PhantomData<&'a [f32]>,
}

impl Running<'_> {
    /// Wait; the sums of each elevation.
    pub fn finish(self) -> Result<Vec<Vec<f32>>> {
        self.commands.waitUntilCompleted();
        if let Some(e) = self.commands.error() {
            return Err(format!("Metal: {}", e.localizedDescription()));
        }
        // SAFETY: written completely by the GPU, which is done.
        let sums = unsafe { std::slice::from_raw_parts(self.sums.contents().as_ptr().cast::<f32>(), self.count * self.len) };
        Ok(sums.chunks_exact(self.len).map(<[f32]>::to_vec).collect())
    }
}

impl Drop for Running<'_> {
    /// What it reads is only borrowed until here.
    fn drop(&mut self) {
        self.commands.waitUntilCompleted();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::average::{self, Pair, Setting};
    use crate::crew::Crew;
    use ash_core::cells::HpModel;

    /// The same input gives the same bits every time, a missing barrier shows here, and what
    /// the threads give.
    #[test]
    fn a_run_repeats_exactly() {
        let mut seed = 1u32;
        let mut noise = |n: usize, fade: f32| -> Vec<f32> {
            (0..n).map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f32 / 2f32.powi(31) - 1.0) * (-(i as f32) / fade).exp()
            }).collect()
        };
        let model = HpModel::new(&crate::butterworth(105.0, 4, true).unwrap(), true);
        let (mut crew, bins, tables) = (Crew::default(), Bins::new(&[]), Tables::default());
        let modes = Modes::new(&mut Default::default(), &model, &bins);
        let cells: Vec<f32> = (0..15 * 2 * BATCH).flat_map(|_| { let mut c = noise(HRIR, 30.0); c.resize(HRIR + model.nb, 0.01); c }).collect();
        let base: Vec<f32> = (0..14).flat_map(|_| noise(65536, 5000.0)).collect();
        let rooms = average::rooms(&mut crew, &bins, 14, |c, x| x.copy_from_slice(&base[c * 65536..][..65536]));
        let room_of: Vec<u32> = (0..BATCH as u32).map(|i| i / 11).collect();
        let elevations: Vec<usize> = (0..15).collect();
        let c = Cells { tables: &tables, bins: &bins, modes: Some(&modes), cells: &cells, scale: 0.7, rooms: &rooms, room_of: &room_of, elevations: &elevations };
        let gpu = Gpu::new().unwrap();
        let first = gpu.start(&c).unwrap().finish().unwrap();
        for round in 0..60 {
            let now = gpu.start(&c).unwrap().finish().unwrap();
            let wrong = first.iter().flatten().zip(now.iter().flatten()).filter(|(a, b)| a.to_bits() != b.to_bits()).count();
            assert_eq!(wrong, 0, "values differ in round {round}");
        }
        let setting = Setting { tables: &tables, bins: &bins, modes: Some(&modes), rooms: &rooms, gain: 0.7 };
        for (elevation, got) in first.iter().enumerate() {
            let stride = HRIR + model.nb;
            let cells = cells[elevation * BATCH * 2 * stride..].chunks_exact(2 * stride).zip(&room_of);
            let pairs: Vec<Pair> = cells.map(|(c, &r)| Pair { ears: [&c[..stride], &c[stride..]], room: Some(r as usize) }).collect();
            let want = average::sum(&setting, &pairs);
            let far = got.iter().zip(&want).zip(&bins.list).filter(|(_, &k)| k > 13).map(|((a, b), _)| (a - b).abs() / (2 * BATCH) as f32).fold(0.0, f32::max);
            assert!(far < 1e-3, "{far} dB apart at elevation {elevation}");
        }
    }
}
