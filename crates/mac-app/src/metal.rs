//! Draws a frame's commands with Metal into the window's tiles. Shapes are cut into edges here and filled
//! by the GPU with exact coverage (`shaders.metal`); letters and the blur of shadows are made once by Core
//! Text and Core Graphics (`screen.rs`), so that both ways of drawing look the same.
//!
//! All beyond the tiles themselves lives in the GPU's tile memory: layers, coverage and clips cost none
//! of ours. Needs Apple silicon, as the app does.

use std::{cell::{Cell, RefCell}, collections::{HashMap, VecDeque}, ffi::c_void, ptr::NonNull, rc::Rc, sync::{atomic::{AtomicU32, Ordering::Relaxed}, Arc, Mutex}, time::Instant};

use anyrender::{recording::RenderCommand, BoxShadowKind, Paint};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::{AnyObject, ProtocolObject}};
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_foundation::NSString;
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::*;
use objc2_quartz_core::{CALayer, CATransaction};
use peniko::{color::Srgb, Extend, Fill, GradientKind, ImageAlphaType, ImageFormat, StyleRef};

use crate::{frame::{Frame, Which}, screen::Resources};

type Device = Retained<ProtocolObject<dyn MTLDevice>>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
type Encoder = ProtocolObject<dyn MTLRenderCommandEncoder>;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Draw {
    bounds: [f32; 4],
    within: [f32; 4],
    shape: [f32; 4],
    back: [f32; 4],
    back_at: [f32; 4],
    colour: [f32; 4],
    from: [f32; 4],
    to: [f32; 4],
    what: [u32; 4],
    stops: [u32; 4],
    more: [f32; 4],
}

const PAINT: u32 = 0;
const CLIP: u32 = 1;
const UNCLIP: u32 = 2;
const OPEN: u32 = 3;
const CLOSE: u32 = 4;
const BOX: u32 = 0;
const NONZERO: u32 = 1;
const EVENODD: u32 = 2;
const ALL: u32 = 3;
const OUTSIDE: u32 = 4;
/// Layers that can be open within each other, the page itself included; more are drawn into the last.
const LEVELS: u32 = 3;
/// Width of the strips that wide shapes are cut into.
const STRIP: f64 = 64.0;
/// Letters are placed on quarters of a pixel.
const PARTS: f64 = 4.0;
const SHEET: usize = 1024;

/// What to do for one command, wherever it is drawn.
#[derive(Clone, Default)]
struct Step {
    /// Its number in the list of draws; the first of its edges and how many.
    draw: u32,
    edges: (u32, u32),
    /// Letters instead: the first and how many.
    letters: (u32, u32),
    picture: Option<Texture>,
    /// The curved clips around it, by their steps.
    clips: Vec<u32>,
    kind: Kind,
    /// On the page itself.
    page: bool,
    /// Only around its middle.
    bands: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Kind {
    #[default]
    Nothing,
    Draw,
    Letters,
    /// A layer with an alpha of its own begins or ends.
    Open,
    Close,
    /// A clip or a plain layer: only what is in it asks for it.
    Clip,
}

struct Sheet {
    texture: Texture,
    /// By font, letter and part of a pixel: where it is, and where from its origin it goes.
    known: HashMap<(usize, u16, u8), Option<([f32; 4], [f32; 2])>>,
    row: (usize, usize, usize),
}

pub struct Metal {
    device: Device,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    edge: Pipeline,
    cover: Pipeline,
    /// The same for level 0 without curved clips.
    plain: Pipeline,
    letter: Pipeline,
    sheet: Option<Sheet>,
    /// Blurred boxes, by the patch they come from, and pictures; with the frame they were last used in.
    patches: HashMap<usize, (Texture, u32)>,
    pictures: HashMap<u64, (Texture, u32)>,
    frame: u32,
    /// Pictures that are drawn on more than once, with the frame they were last used in. It has to be one and the same object each time, or
    /// Metal does not know that one drawing comes after the other.
    targets: HashMap<usize, (Texture, u32)>,
    /// Their memory, for the next frame.
    lists: Lists,
    steps: Vec<Step>,
}

/// A frame made ready for the GPU: may be drawn in any number of parts.
pub struct Ready {
    steps: Vec<Step>,
    draws: Option<Buffer>,
    edges: Option<Buffer>,
    stops: Option<Buffer>,
    letters: Option<Buffer>,
    /// The draw that empties a part.
    wipe: u32,
}

/// What to fill: a surface, the place of its first pixel in the frame, and the parts to draw there.
pub struct To<'a> {
    pub surface: &'a IOSurfaceRef,
    pub area: Rect,
    pub parts: &'a [(Rect, Which)],
    /// The rest of it stays as it is.
    pub onto: bool,
}

#[derive(Default)]
struct Lists {
    draws: Vec<Draw>,
    edges: Vec<[f32; 8]>,
    stops: Vec<[f32; 8]>,
    letters: Vec<[f32; 8]>,
}

fn f(r: Rect) -> [f32; 4] {
    [r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32]
}

fn out(r: Rect) -> Rect {
    Rect::new(r.x0.floor(), r.y0.floor(), r.x1.ceil(), r.y1.ceil())
}

/// The box a path is, if it is one with upright sides.
fn as_box(p: &BezPath, at: Affine) -> Option<Rect> {
    let [_, b, c, ..] = at.as_coeffs();
    if (b != 0.0 || c != 0.0) || p.elements().len() > 6 {
        return None;
    }
    let mut q: Vec<Point> = Vec::with_capacity(5);
    for e in p.elements() {
        match e {
            PathEl::MoveTo(x) if q.is_empty() => q.push(*x),
            PathEl::LineTo(x) => q.push(*x),
            PathEl::ClosePath => {}
            _ => return None,
        }
    }
    if q.len() == 5 && q[4] == q[0] {
        q.pop();
    }
    let level = |a: Point, b: Point| a.y == b.y;
    let upright = |a: Point, b: Point| a.x == b.x;
    let is = q.len() == 4 && ((level(q[0], q[1]) && upright(q[1], q[2]) && level(q[2], q[3]) && upright(q[3], q[0])) || (upright(q[0], q[1]) && level(q[1], q[2]) && upright(q[2], q[3]) && level(q[3], q[0])));
    is.then(|| at.transform_rect_bbox(Rect::from_points(q[0], q[2])))
}

impl Lists {
    /// The edges of a shape. Returns their place in the list and the box around them.
    fn shape(&mut self, p: impl Iterator<Item = PathEl>, at: Affine) -> ((u32, u32), Rect) {
        let first = self.edges.len();
        let (mut begin, mut last) = (Point::ZERO, Point::ZERO);
        {
            let mut line = |a: Point, b: Point| {
                if a != b {
                    self.edges.push([a.x as f32, a.y as f32, b.x as f32, b.y as f32, 0.0, 0.0, 0.0, 0.0]);
                }
            };
            kurbo::flatten(p.map(|e| at * e), 0.05, |e| match e {
                PathEl::MoveTo(p) => {
                    // An open shape is closed for filling.
                    line(last, begin);
                    (begin, last) = (p, p);
                }
                PathEl::LineTo(p) => {
                    line(last, p);
                    last = p;
                }
                PathEl::ClosePath => {
                    line(last, begin);
                    last = begin;
                }
                _ => {}
            });
            if last != begin {
                line(last, begin);
            }
        }
        let r = self.edges[first..].iter().fold(None, |r: Option<Rect>, e| {
            let one = Rect::from_points((e[0] as f64, e[1] as f64), (e[2] as f64, e[3] as f64));
            Some(r.map_or(one, |r| r.union(one)))
        });
        let r = out(r.unwrap_or(Rect::ZERO));
        self.edges[first..].iter_mut().for_each(|e| e[4..].copy_from_slice(&f(r)));
        if r.width() > 2.0 * STRIP {
            let all = self.edges.split_off(first);
            strips(&all, r, &mut self.edges);
        } else {
            // A level edge has no area; only the strips have to know of it.
            let mut n = first;
            for i in first..self.edges.len() {
                if self.edges[i][1] != self.edges[i][3] {
                    self.edges[n] = self.edges[i];
                    n += 1;
                }
            }
            self.edges.truncate(n);
        }
        ((first as u32, (self.edges.len() - first) as u32), r)
    }

    /// The draw of a clip, and after it the one that takes it back.
    fn clip(&mut self, d: Draw) {
        self.draws.push(d);
        self.draws.push(Draw { bounds: d.bounds, what: [UNCLIP, ALL, 0, 0], ..Default::default() });
    }

    fn filled(&mut self, p: &BezPath, at: Affine, rule: Fill, d: &mut Draw) -> (u32, u32) {
        if let Some(b) = as_box(p, at) {
            (d.what[1], d.shape, d.bounds) = (BOX, f(b), f(out(b)));
            return (0, 0);
        }
        let (edges, r) = self.shape(p.elements().iter().copied(), at);
        (d.what[1], d.bounds) = (if rule == Fill::EvenOdd { EVENODD } else { NONZERO }, f(r));
        edges
    }

    /// The brush, given in the space of `at`.
    fn brush(&mut self, d: &mut Draw, b: &Paint, at: Affine, own: Option<Affine>, gpu: &mut Metal) -> Option<Option<Texture>> {
        let [a, b1, c, e, x, y] = (at * own.unwrap_or(Affine::IDENTITY)).inverse().as_coeffs().map(|v| v as f32);
        (d.back, d.back_at) = ([a, b1, c, e], [x, y, 0.0, 0.0]);
        match b {
            Paint::Solid(c) => {
                d.colour = c.components;
                (c.components[3] > 0.0).then_some(None)
            }
            Paint::Gradient(g) => {
                if g.stops.is_empty() {
                    return None;
                }
                let plain = g.interpolation_alpha_space == peniko::InterpolationAlphaSpace::Unpremultiplied;
                d.stops = [self.stops.len() as u32, g.stops.len() as u32, match g.extend { Extend::Pad => 0, Extend::Repeat => 1, Extend::Reflect => 2 }, plain as u32];
                for s in g.stops.iter() {
                    let [r, g, b, a] = s.color.to_alpha_color::<Srgb>().components;
                    let k = if plain { 1.0 } else { a };
                    self.stops.push([r * k, g * k, b * k, a, s.offset, 0.0, 0.0, 0.0]);
                }
                let p = |p: Point, r: f32| [p.x as f32, p.y as f32, r, 0.0];
                match g.kind {
                    GradientKind::Linear(l) => (d.what[2], d.from, d.to) = (1, p(l.start, 0.0), p(l.end, 0.0)),
                    GradientKind::Radial(r) => (d.what[2], d.from, d.to) = (2, p(r.start_center, r.start_radius), p(r.end_center, r.end_radius)),
                    GradientKind::Sweep(s) => (d.what[2], d.from, d.to) = (3, p(s.center, s.start_angle), p(s.center, s.end_angle)),
                }
                Some(None)
            }
            Paint::Image(i) => {
                d.what[2] = 4;
                d.colour = [1.0, 1.0, 1.0, i.sampler.alpha];
                d.stops[2] = (i.sampler.x_extend != Extend::Pad) as u32;
                Some(Some(gpu.picture(&i.image)?))
            }
            // Nothing here makes these.
            Paint::Resource(_) | Paint::Custom(_) | Paint::Pattern(_) => None,
        }
    }
}

/// An edge changes all pixels right of it, up to the end of its shape: with the hundreds of edges of a curve
/// across the graph that is most of the GPU's work. So the shape is cut into upright strips. An edge ends
/// with its strip, and where the shape goes on over a strip's left side an upright edge stands for all before it.
fn strips(all: &[[f32; 8]], r: Rect, to: &mut Vec<[f32; 8]>) {
    let count = (r.width() / STRIP).ceil() as usize;
    let left = |k: usize| (r.x0 + k as f64 * STRIP) as f32;
    let around = |k: usize| [left(k), r.y0 as f32, left(k + 1).min(r.x1 as f32), r.y1 as f32];
    // For each strip's left side where the outline crosses it: +1 to the left, -1 to the right.
    let mut crossed: Vec<Vec<(f32, i32)>> = vec![Vec::new(); count + 1];
    for e in all {
        let [mut x, mut y, x1, y1, ..] = *e;
        let strip = |x: f32| (((x as f64 - r.x0) / STRIP).floor().max(0.0) as usize).min(count - 1);
        let (mut k, last) = (strip(x), strip(x1));
        loop {
            let (nx, ny) = if k == last {
                (x1, y1)
            } else {
                let side = left(if last > k { k + 1 } else { k });
                (side, if x1 == e[0] { y1 } else { e[1] + (y1 - e[1]) * (side - e[0]) / (x1 - e[0]) })
            };
            if ny != y {
                let [a, b, c, d] = around(k);
                to.push([x, y, nx, ny, a, b, c, d]);
            }
            if k == last {
                break;
            }
            crossed[if last > k { k + 1 } else { k }].push((ny, if last > k { -1 } else { 1 }));
            (x, y) = (nx, ny);
            if last > k { k += 1 } else { k -= 1 }
        }
    }
    for (k, list) in crossed.iter_mut().enumerate().take(count) {
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut times = 0i32;
        for w in list.windows(2) {
            times += w[0].1;
            let ((y0, _), (y1, _)) = (w[0], w[1]);
            if times == 0 || y0 == y1 {
                continue;
            }
            let [a, b, c, d] = around(k);
            for _ in 0..times.unsigned_abs() {
                to.push(if times > 0 { [a, y0, a, y1, a, b, c, d] } else { [a, y1, a, y0, a, b, c, d] });
            }
        }
    }
}

fn why<E: std::fmt::Debug>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("Metal: {what}: {e:?}")
}

const PAGE: MTLPixelFormat = MTLPixelFormat::BGRA8Unorm;
/// One byte for clips would be enough; the areas need signs and values above 1.
const SUMS: MTLPixelFormat = MTLPixelFormat::R16Float;

impl Metal {
    pub fn new() -> Result<Metal, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("Metal: there is no GPU")?;
        let queue = device.newCommandQueueWithMaxCommandBufferCount(6).ok_or("Metal: no command queue")?;
        // macOS keeps what it has compiled, so this takes time at the first start only.
        let library = device.newLibraryWithSource_options_error(&NSString::from_str(include_str!("shaders.metal")), None).map_err(why("the shaders"))?;
        let function = |name: &str| library.newFunctionWithName(&NSString::from_str(name)).ok_or(format!("Metal: no {name}"));
        let pipeline = |vertex: &str, fragment: &str, only: Option<[usize; 2]>| -> Result<Pipeline, String> {
            let p = MTLRenderPipelineDescriptor::new();
            p.setVertexFunction(Some(&*function(vertex)?));
            p.setFragmentFunction(Some(&*function(fragment)?));
            for (i, format) in [PAGE, PAGE, PAGE, SUMS, SUMS].into_iter().enumerate() {
                // SAFETY: there are eight.
                let a = unsafe { p.colorAttachments().objectAtIndexedSubscript(i) };
                a.setPixelFormat(format);
                if let Some(only) = only {
                    if !only.contains(&i) {
                        a.setWriteMask(MTLColorWriteMask::None);
                    }
                    // Only the areas: they are added up.
                    if only == [3, 3] && i == 3 {
                        a.setBlendingEnabled(true);
                        a.setSourceRGBBlendFactor(MTLBlendFactor::One);
                        a.setDestinationRGBBlendFactor(MTLBlendFactor::One);
                    }
                }
            }
            device.newRenderPipelineStateWithDescriptor_error(&p).map_err(why(fragment))
        };
        let (edge, cover, letter) = (pipeline("edge", "edge_area", Some([3, 3]))?, pipeline("corner_of", "cover", None)?, pipeline("letter", "letter_cover", None)?);
        let plain = pipeline("corner_of", "cover_plain", Some([0, 3]))?;
        Ok(Metal { device, queue, edge, cover, plain, letter, sheet: None, patches: HashMap::new(), pictures: HashMap::new(), frame: 0, targets: HashMap::new(), lists: Lists::default(), steps: Vec::new() })
    }

    fn texture(&self, format: MTLPixelFormat, w: usize, h: usize, levels: bool, bytes: Option<(&[u8], usize)>) -> Option<Texture> {
        // SAFETY: plain numbers.
        let d = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, w, h, levels) };
        d.setUsage(MTLTextureUsage::ShaderRead);
        d.setStorageMode(MTLStorageMode::Shared);
        let t = self.device.newTextureWithDescriptor(&d)?;
        if let Some((b, row)) = bytes {
            put(&t, 0, 0, 0, w, h, b, row);
        }
        Some(t)
    }

    fn picture(&mut self, image: &peniko::ImageData) -> Option<Texture> {
        let now = self.frame;
        if let Some((t, used)) = self.pictures.get_mut(&image.data.id()) {
            *used = now;
            return Some(t.clone());
        }
        let (w, h) = (image.width as usize, image.height as usize);
        // Multiplied by alpha, red first.
        let mut p = image.data.data().to_vec();
        for x in p.chunks_exact_mut(4) {
            if image.format != ImageFormat::Rgba8 {
                x.swap(0, 2);
            }
            if image.alpha_type == ImageAlphaType::Alpha {
                let a = x[3] as u32;
                x[..3].iter_mut().for_each(|c| *c = ((*c as u32 * a + 127) / 255) as u8);
            }
        }
        let t = self.texture(MTLPixelFormat::RGBA8Unorm, w, h, true, Some((&p, 4 * w)))?;
        // Smaller ones for when it is shown smaller: the mean of four.
        let (mut w, mut h, mut level) = (w, h, 1);
        while (w > 1 || h > 1) && level < t.mipmapLevelCount() {
            let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
            let at = |x: usize, y: usize, c: usize| p[(y.min(h - 1) * w + x.min(w - 1)) * 4 + c] as u32;
            let next: Vec<u8> = (0..nh).flat_map(|y| (0..nw).flat_map(move |x| (0..4).map(move |c| (x, y, c)))).map(|(x, y, c)| {
                ((at(2 * x, 2 * y, c) + at(2 * x + 1, 2 * y, c) + at(2 * x, 2 * y + 1, c) + at(2 * x + 1, 2 * y + 1, c) + 2) / 4) as u8
            }).collect();
            put(&t, level, 0, 0, nw, nh, &next, 4 * nw);
            (p, w, h, level) = (next, nw, nh, level + 1);
        }
        self.pictures.insert(image.data.id(), (t.clone(), now));
        Some(t)
    }

    /// Where a letter is in the sheet and where it goes; `None`: it has no ink. `Err`: the sheet is full.
    fn letter(&mut self, font: &objc2_core_text::CTFont, id: u16, part: u8) -> Result<Option<([f32; 4], [f32; 2])>, ()> {
        if self.sheet.is_none() {
            let texture = self.texture(MTLPixelFormat::R8Unorm, SHEET, SHEET, false, None).ok_or(())?;
            self.sheet = Some(Sheet { texture, known: HashMap::new(), row: (0, 0, 0) });
        }
        let sheet = self.sheet.as_mut().ok_or(())?;
        let key = (font as *const _ as usize, id, part);
        if let Some(k) = sheet.known.get(&key) {
            return Ok(*k);
        }
        let made = crate::screen::letter(font, id, (part % 4) as f64 / PARTS, (part / 4) as f64 / PARTS);
        let place = match made {
            None => None,
            Some((w, h, left, top, bytes)) => {
                let (mut x, mut y, mut high) = sheet.row;
                if x + w > SHEET {
                    (x, y, high) = (0, y + high, 0);
                }
                if y + h > SHEET || w > SHEET {
                    return Err(());
                }
                put(&sheet.texture, 0, x, y, w, h, &bytes, w);
                sheet.row = (x + w, y, high.max(h));
                Some(([x as f32, y as f32, (x + w) as f32, (y + h) as f32], [left as f32, top as f32]))
            }
        };
        sheet.known.insert(key, place);
        Ok(place)
    }

    /// Cuts the commands that are seen in one of these areas into what the GPU draws.
    pub fn prepare(&mut self, frame: &Frame, res: &Resources, areas: &[Rect]) -> Ready {
        self.frame = self.frame.wrapping_add(1);
        let ready = self.lists(frame, res, areas).or_else(|()| {
            // The sheet of letters is full: a new one, with only what is seen now.
            self.sheet = None;
            self.lists(frame, res, areas)
        });
        let now = self.frame;
        self.patches.retain(|_, (_, used)| now.wrapping_sub(*used) < 600);
        self.pictures.retain(|_, (_, used)| now.wrapping_sub(*used) < 600);
        self.targets.retain(|_, (_, used)| now.wrapping_sub(*used) < 30);
        // More letters at once than a sheet holds: none, and it is said.
        let (steps, mut l) = ready.unwrap_or_else(|()| {
            eprintln!("Metal: too many different letters for one picture");
            Default::default()
        });
        let wipe = l.draws.len() as u32;
        l.draws.push(Draw { bounds: [-1e6, -1e6, 1e6, 1e6], what: [OPEN, ALL, 0, 0], ..Default::default() });
        let buffer = |bytes: &[u8]| self.buffer(bytes);
        let ready = Ready { steps, draws: buffer(bytes(&l.draws)), edges: buffer(bytes(&l.edges)), stops: buffer(bytes(&l.stops)), letters: buffer(bytes(&l.letters)), wipe };
        self.lists = l;
        ready
    }

    /// Nothing more is drawn of it: its memory is for the next one.
    fn over(&mut self, ready: Ready) {
        self.steps = ready.steps;
        self.steps.clear();
    }

    fn buffer(&self, b: &[u8]) -> Option<Buffer> {
        if b.is_empty() {
            return None;
        }
        // SAFETY: the bytes are copied.
        unsafe { self.device.newBufferWithBytes_length_options(NonNull::new(b.as_ptr() as *mut c_void)?, b.len(), MTLResourceOptions::StorageModeShared) }
    }

    fn lists(&mut self, frame: &Frame, res: &Resources, areas: &[Rect]) -> Result<(Vec<Step>, Lists), ()> {
        let mut l = std::mem::take(&mut self.lists);
        l.draws.clear();
        l.edges.clear();
        l.stops.clear();
        l.letters.clear();
        let mut steps = std::mem::take(&mut self.steps);
        steps.clear();
        steps.reserve(frame.len());
        let everywhere = Rect::new(-1e6, -1e6, 1e6, 1e6);
        // Of the open layers: the straight clip, the curved ones, the level.
        let mut open: Vec<(Rect, Vec<u32>, u32, Kind)> = Vec::new();
        // Layers in which nothing is to be drawn, one in the other.
        let mut skipped = 0usize;
        for (i, (c, seen)) in frame.list().enumerate() {
            let opens = matches!(c, RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_));
            let closes = matches!(c, RenderCommand::PopLayer);
            if skipped > 0 || !closes && !areas.iter().any(|a| a.overlaps(*seen)) {
                skipped = skipped + opens as usize - (closes && skipped > 0) as usize;
                steps.push(Step::default());
                continue;
            }
            let (within, clips, level) = open.last().map_or((everywhere, Vec::new(), 0), |o| (o.0, o.1.clone(), o.2));
            let mut d = Draw { within: f(within), what: [PAINT, 0, 0, level], more: [1.0, 0.0, 0.0, 0.0], ..Default::default() };
            let mut step = Step { clips, kind: Kind::Draw, page: level == 0, ..Default::default() };
            let layer = match c {
                RenderCommand::PushLayer(c) => Some((&c.clip, c.fill, c.transform, c.alpha)),
                RenderCommand::PushClipLayer(c) => Some((&c.clip, c.fill, c.transform, 1.0)),
                RenderCommand::PushMaskLayer(c) => Some((&c.clip, c.fill, c.transform, 1.0)),
                _ => None,
            };
            if let Some((clip, rule, at, alpha)) = layer {
                let mut now = (within, step.clips.clone(), level, Kind::Clip);
                match as_box(clip, at) {
                    Some(b) => now.0 = within.intersect(b),
                    None => {
                        (d.what[0], step.edges) = (CLIP, l.filled(clip, at, rule, &mut d));
                        now.1.push(steps.len() as u32);
                        now.0 = within.intersect(Rect::new(d.bounds[0] as f64, d.bounds[1] as f64, d.bounds[2] as f64, d.bounds[3] as f64));
                        // All around the shape is clipped as well: `within` does that.
                    }
                }
                if let Some(s) = frame.slide_at(i) {
                    (now.0, now.1) = (s.reach, Vec::new());
                }
                step.kind = Kind::Clip;
                // The end of a transition may fall short by a rounding error.
                if alpha < 0.998 && level + 1 < LEVELS {
                    now.2 = level + 1;
                    now.3 = Kind::Open;
                    step.kind = Kind::Open;
                    if d.what[0] == CLIP {
                        // The layer's own draw comes after the one of its clip.
                        step.draw = l.draws.len() as u32;
                        l.clip(d);
                    }
                    d = Draw { bounds: f(out(*seen)), what: [OPEN, ALL, 0, level + 1], more: [alpha, 0.0, 0.0, 0.0], ..Default::default() };
                    l.draws.push(d);
                    step.letters = (l.draws.len() as u32 - 1, 0);
                    open.push(now);
                    steps.push(step);
                    continue;
                }
                step.draw = l.draws.len() as u32;
                l.clip(d);
                open.push(now);
                steps.push(step);
                continue;
            }
            let mut wanted = true;
            match c {
                RenderCommand::PopLayer => {
                    let was = open.pop();
                    step.kind = Kind::Nothing;
                    if let Some((_, _, level, Kind::Open)) = was {
                        // Its area and alpha are in the draw that opened it.
                        let opened = l.draws.iter().rev().find(|d| d.what[0] == OPEN && d.what[3] == level).copied().unwrap_or_default();
                        d = Draw { what: [CLOSE, ALL, 0, level], ..opened };
                        step.kind = Kind::Close;
                    }
                }
                RenderCommand::Fill(c) => {
                    step.edges = l.filled(&c.shape, c.transform, c.fill, &mut d);
                    match l.brush(&mut d, &c.brush, c.transform, c.brush_transform, self) {
                        Some(t) => step.picture = t,
                        None => wanted = false,
                    }
                }
                RenderCommand::Stroke(c) => {
                    match l.brush(&mut d, &c.brush, c.transform, c.brush_transform, self) {
                        Some(t) => step.picture = t,
                        None => wanted = false,
                    }
                    if wanted {
                        let wide = outline(&c.shape, &c.style, c.transform);
                        let (edges, r) = l.shape(wide.elements().iter().copied(), c.transform);
                        (step.edges, d.what[1], d.bounds) = (edges, NONZERO, f(r));
                    }
                }
                RenderCommand::GlyphRun(c) => wanted = self.run(c, &mut d, &mut step, &mut l, res)?,
                RenderCommand::BoxShadow(c) => {
                    let [scale, skew, _, _, tx, ty] = c.transform.as_coeffs();
                    let inset = c.kind == BoxShadowKind::Inset;
                    match res.blur(&c.box_shape, c.offset, c.spread, c.std_dev, [scale, tx, ty], inset).filter(|_| skew == 0.0 && c.color.components[3] > 0.0) {
                        None => wanted = false,
                        Some(b) => {
                            step.picture = self.patch(&b);
                            wanted = step.picture.is_some();
                            d.colour = c.color.components;
                            (d.shape, d.from) = (f(b.to), [b.corner.0 as f32, b.corner.1 as f32, b.side as f32, b.n as f32]);
                            d.what[2] = if inset { 6 } else { 5 };
                            d.stops[0] = (inset || c.kind == BoxShadowKind::OutsetUnclipped) as u32;
                            if c.kind == BoxShadowKind::OutsetUnclipped {
                                (d.what[1], d.bounds) = (ALL, f(b.to));
                            } else {
                                let (edges, r) = l.shape(c.box_shape.path_elements(0.05), c.transform);
                                step.edges = edges;
                                (d.what[1], d.bounds) = if inset { (NONZERO, f(r)) } else { (OUTSIDE, f(b.to.union(r))) };
                                // Nothing in the middle, if there is one: under the box, or not reached by the blur.
                                let hole = Rect::new(b.to.x0 + b.corner.0, b.to.y0 + b.corner.1, b.to.x1 - b.corner.0, b.to.y1 - b.corner.1);
                                let hole = if inset { hole } else { hole.intersect(r.inset(-c.box_shape.radii.top_left.x.max(c.box_shape.radii.bottom_right.x) * scale - 1.0)) };
                                let hole = Rect::new(hole.x0.ceil(), hole.y0.ceil(), hole.x1.floor(), hole.y1.floor());
                                if hole.width() > 32.0 && hole.height() > 32.0 {
                                    (d.to, d.more[1]) = (f(hole), 1.0);
                                    step.bands = true;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            if !wanted {
                step = Step { kind: Kind::Nothing, ..Default::default() };
            }
            if step.kind != Kind::Nothing {
                step.draw = l.draws.len() as u32;
                l.draws.push(d);
            }
            steps.push(step);
        }
        Ok((steps, l))
    }

    /// Letters as they are drawn by `screen.rs`. `false`: nothing to draw.
    fn run(&mut self, c: &anyrender::recording::GlyphRunCommand, d: &mut Draw, step: &mut Step, l: &mut Lists, res: &Resources) -> Result<bool, ()> {
        let Paint::Solid(colour) = &c.brush else { return Ok(false) };
        d.colour = colour.multiply_alpha(c.brush_alpha).components;
        if d.colour[3] <= 0.0 {
            return Ok(false);
        }
        let [scale, skew, turned, down, tx, ty] = c.transform.as_coeffs();
        let place = |g: &anyrender::Glyph| {
            let y = g.y as f64 * down + ty;
            (g.x as f64 * scale + g.y as f64 * turned + tx, if c.pixel_snap.snaps_baseline() { y.round() } else { y })
        };
        let line = match (&c.style).into() {
            StyleRef::Stroke(s) => Some(s.clone()),
            StyleRef::Fill(_) => None,
        };
        let straight = skew == 0.0 && turned == 0.0 && (scale - down).abs() < 1e-9 && line.is_none();
        if !straight {
            // Rare: turned text, or its outline. As shapes.
            let Some(font) = res.font_of(&c.font_data, c.font_size, &c.normalized_coords) else { return Ok(false) };
            let mut all = BezPath::new();
            for g in &c.glyphs {
                let at = Affine::translate((g.x as f64, g.y as f64)) * Affine::scale_non_uniform(1.0, -1.0);
                all.extend((at * crate::screen::outline_of(&font, g.id as u16)).into_iter());
            }
            if let Some(s) = line {
                all = outline(&all, &s, c.transform);
            }
            let (edges, r) = l.shape(all.elements().iter().copied(), c.transform);
            (step.edges, d.what[1], d.bounds) = (edges, NONZERO, f(r));
            return Ok(edges.1 > 0);
        }
        // Of the size it has on the screen.
        let Some(font) = res.font_of(&c.font_data, (c.font_size as f64 * scale) as f32, &c.normalized_coords) else { return Ok(false) };
        let first = l.letters.len();
        for g in &c.glyphs {
            let (x, y) = place(g);
            // Down, as Core Graphics does.
            let x = (x * PARTS + 1e-6).floor() / PARTS;
            let y = if c.pixel_snap.snaps_baseline() { y } else { (y * PARTS + 1e-6).floor() / PARTS };
            let (whole, part) = (x.floor(), ((x - x.floor()) * PARTS) as u8 + 4 * ((y - y.floor()) * PARTS) as u8);
            if let Some((source, from)) = self.letter(&font, g.id as u16, part)? {
                let (x, y) = (whole as f32 + from[0], y.floor() as f32 + from[1]);
                l.letters.push([x, y, x + source[2] - source[0], y + source[3] - source[1], source[0], source[1], source[2], source[3]]);
            }
        }
        step.kind = Kind::Letters;
        step.letters = (first as u32, (l.letters.len() - first) as u32);
        Ok(step.letters.1 > 0)
    }

    fn patch(&mut self, b: &crate::screen::Blur) -> Option<Texture> {
        let key = b.levels.as_ptr() as usize;
        let now = self.frame;
        if let Some((t, used)) = self.patches.get_mut(&key) {
            *used = now;
            return Some(t.clone());
        }
        let t = self.texture(MTLPixelFormat::R8Unorm, b.n, b.n, false, Some((&b.levels, b.n)))?;
        self.patches.insert(key, (t.clone(), now));
        Some(t)
    }

    /// Draws into surfaces, each with the place of its first pixel and the parts to draw there; what they
    /// had before is gone. Returns when all is there. `Err`: why the GPU could not.
    pub fn draw(&mut self, frame: &Frame, ready: &Ready, to: &[To]) -> Result<(), String> {
        finished(&*self.commands(frame, ready, to)?)
    }

    /// The same, only written down.
    fn commands(&mut self, frame: &Frame, ready: &Ready, to: &[To]) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>, String> {
        let commands = self.queue.commandBuffer().ok_or("Metal: no command buffer")?;
        for t in to {
            let (key, now) = (t.surface as *const _ as usize, self.frame);
            let known = self.targets.get_mut(&key).filter(|_| t.onto).map(|k| {
                k.1 = now;
                k.0.clone()
            });
            let target = match known {
                Some(k) => k,
                None => {
                    // SAFETY: plain numbers.
                    let d = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(PAGE, t.surface.width(), t.surface.height(), false) };
                    d.setUsage(MTLTextureUsage::RenderTarget);
                    let target = self.device.newTextureWithDescriptor_iosurface_plane(&d, t.surface, 0).ok_or("Metal: no picture over the surface")?;
                    if t.onto {
                        // It holds on to the surface, so no other one can have this address meanwhile.
                        self.targets.insert(key, (target.clone(), now));
                    }
                    target
                }
            };
            self.pass(&commands, &target, frame, ready, t.area, t.parts, t.onto)?;
        }
        Ok(commands)
    }

    #[allow(clippy::too_many_arguments)]
    fn pass(&self, commands: &ProtocolObject<dyn MTLCommandBuffer>, target: &ProtocolObject<dyn MTLTexture>, frame: &Frame, ready: &Ready, area: Rect, parts: &[(Rect, Which)], onto: bool) -> Result<(), String> {
        let (w, h) = (target.width(), target.height());
        let pass = MTLRenderPassDescriptor::new();
        for i in 0..5 {
            // SAFETY: there are eight.
            let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
            a.setLoadAction(MTLLoadAction::Clear);
            a.setClearColor(MTLClearColor { red: (i == 4) as u8 as f64, green: 0.0, blue: 0.0, alpha: 0.0 });
            if i == 0 {
                a.setTexture(Some(target));
                a.setStoreAction(MTLStoreAction::Store);
                if onto {
                    a.setLoadAction(MTLLoadAction::Load);
                }
            } else {
                // SAFETY: plain numbers.
                let d = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(if i < 3 { PAGE } else { SUMS }, w, h, false) };
                d.setUsage(MTLTextureUsage::RenderTarget);
                d.setStorageMode(MTLStorageMode::Memoryless);
                a.setTexture(Some(&*self.device.newTextureWithDescriptor(&d).ok_or("Metal: no tile memory")?));
                a.setStoreAction(MTLStoreAction::DontCare);
            }
        }
        let e = commands.renderCommandEncoderWithDescriptor(&pass).ok_or("Metal: no encoder")?;
        let view = [area.x0 as f32, area.y0 as f32, w as f32, h as f32];
        let draws = ready.draws.as_deref();
        // SAFETY: the bytes are copied; the buffers are of the types the shaders have.
        unsafe {
            let v = NonNull::from(&view).cast();
            e.setVertexBytes_length_atIndex(v, 16, 1);
            e.setFragmentBytes_length_atIndex(v, 16, 1);
            e.setFragmentBuffer_offset_atIndex(draws, 0, 0);
            e.setFragmentBuffer_offset_atIndex(ready.stops.as_deref(), 0, 2);
        }
        for (r, which) in parts {
            let r = r.intersect(area);
            if r.width() <= 0.0 || r.height() <= 0.0 {
                continue;
            }
            e.setScissorRect(MTLScissorRect { x: (r.x0 - area.x0) as usize, y: (r.y0 - area.y0) as usize, width: r.width() as usize, height: r.height() as usize });
            if onto {
                self.quad(&e, ready, ready.wipe, (0, 0), None);
            }
            self.part(&e, frame, ready, r, *which);
        }
        e.endEncoding();
        Ok(())
    }

    fn quad(&self, e: &Encoder, ready: &Ready, draw: u32, edges: (u32, u32), picture: Option<&Texture>) {
        self.shape(e, ready, draw, edges, picture, &self.cover, 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn shape(&self, e: &Encoder, ready: &Ready, draw: u32, edges: (u32, u32), picture: Option<&Texture>, how: &Pipeline, bands: usize) {
        let at = draw as usize * size_of::<Draw>();
        // SAFETY: the numbers are those of `lists`, within the buffers.
        unsafe {
            if edges.1 > 0 {
                e.setRenderPipelineState(&self.edge);
                e.setVertexBuffer_offset_atIndex(ready.edges.as_deref(), edges.0 as usize * 32, 0);
                e.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, edges.1 as usize);
            }
            e.setRenderPipelineState(how);
            e.setVertexBuffer_offset_atIndex(ready.draws.as_deref(), at, 0);
            e.setFragmentBufferOffset_atIndex(at, 0);
            if let Some(p) = picture {
                e.setFragmentTexture_atIndex(Some(p), 0);
            }
            e.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, bands);
        }
    }

    fn unclip(&self, e: &Encoder, ready: &Ready, clips: &[u32]) {
        for &k in clips {
            self.quad(e, ready, ready.steps[k as usize].draw + 1, (0, 0), None);
        }
    }

    fn part(&self, e: &Encoder, frame: &Frame, ready: &Ready, area: Rect, which: Which) {
        let (from, until) = frame.range(area, which);
        let mut clips: Vec<u32> = Vec::new();
        // The layers with an alpha that are open here.
        let mut layers = 0usize;
        // Within a layer that is out of sight.
        let mut skipped = 0usize;
        // After a list that is scrolled, for which there are layers of its own.
        let mut next = 0;
        for (i, ((c, seen), step)) in frame.list().zip(&ready.steps).enumerate().take(until) {
            next = frame.leaves_out(i, which).unwrap_or(next);
            if i < next {
                continue;
            }
            let push = matches!(c, RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_));
            if skipped > 0 {
                skipped += push as usize;
                skipped -= matches!(c, RenderCommand::PopLayer) as usize;
                continue;
            }
            if push {
                if !seen.overlaps(area) {
                    skipped = 1;
                } else if step.kind == Kind::Open {
                    self.quad(e, ready, step.letters.0, (0, 0), None);
                    layers += 1;
                }
                continue;
            }
            if step.kind == Kind::Close {
                self.quad(e, ready, step.draw, (0, 0), None);
                layers -= 1;
                continue;
            }
            if step.kind == Kind::Nothing || i < from || !seen.overlaps(area) {
                continue;
            }
            if step.clips != clips {
                // One more is added; else all begins anew.
                let known = step.clips.starts_with(&clips);
                if !known {
                    self.unclip(e, ready, &clips);
                }
                for &k in &step.clips[if known { clips.len() } else { 0 }..] {
                    let s = &ready.steps[k as usize];
                    self.quad(e, ready, s.draw, s.edges, None);
                }
                clips.clone_from(&step.clips);
            }
            if step.kind == Kind::Letters {
                let Some(sheet) = &self.sheet else { continue };
                // SAFETY: as in `quad`.
                unsafe {
                    e.setRenderPipelineState(&self.letter);
                    e.setVertexBuffer_offset_atIndex(ready.letters.as_deref(), step.letters.0 as usize * 32, 0);
                    e.setFragmentBufferOffset_atIndex(step.draw as usize * size_of::<Draw>(), 0);
                    e.setFragmentTexture_atIndex(Some(&sheet.texture), 0);
                    e.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, step.letters.1 as usize);
                }
            } else {
                let how = if step.page && step.clips.is_empty() { &self.plain } else { &self.cover };
                self.shape(e, ready, step.draw, step.edges, step.picture.as_ref(), how, if step.bands { 4 } else { 1 });
            }
        }
        // For a part drawn after this one in the same tile.
        self.unclip(e, ready, &clips);
        // What lies under a live canvas ends within its layers.
        if layers > 0 {
            for (_, step) in frame.list().zip(&ready.steps).skip(until).filter(|(_, s)| s.kind == Kind::Close).take(layers) {
                self.quad(e, ready, step.draw, (0, 0), None);
            }
        }
    }
}

fn bytes<T: Copy>(v: &[T]) -> &[u8] {
    // SAFETY: only plain numbers without gaps are given.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), size_of_val(v)) }
}

#[allow(clippy::too_many_arguments)]
fn put(t: &ProtocolObject<dyn MTLTexture>, level: usize, x: usize, y: usize, w: usize, h: usize, b: &[u8], row: usize) {
    debug_assert!(b.len() >= row * h);
    let region = MTLRegion { origin: MTLOrigin { x, y, z: 0 }, size: MTLSize { width: w, height: h, depth: 1 } };
    // SAFETY: there are h rows of so many bytes.
    unsafe { t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, level, NonNull::new_unchecked(b.as_ptr() as *mut c_void), row) };
}

/// A surface to fill, and the layer that shows it then.
struct Job {
    surface: CFRetained<IOSurfaceRef>,
    /// The place of its first pixel in the frame, and which part of that goes where.
    area: Rect,
    parts: Vec<(Rect, Which)>,
    /// The rest of the surface stays as it is.
    onto: bool,
    /// `None`: it is shown already, where nobody sees this part of it yet.
    layer: Option<Retained<CALayer>>,
    /// The layer gets this place with it.
    place: Option<CGRect>,
    /// What it takes the place of, and where that goes then.
    old: Option<(CFRetained<IOSurfaceRef>, Pool)>,
    /// What was there, and the few parts that are others now: see `Painter::patch`.
    patch: Option<Patch>,
}

#[derive(Clone)]
struct Patch {
    base: CFRetained<IOSurfaceRef>,
    parts: Vec<(Rect, Which)>,
}

impl Patch {
    fn area(&self) -> f64 {
        self.parts.iter().map(|p| p.0.area()).sum()
    }
}

/// How long it took lately until the GPU was done, in microseconds, after the last of a frame's commands.
static TAKES: AtomicU32 = AtomicU32::new(0);

/// What becomes visible at once: pictures, layers that go, and layers that move.
struct Batch {
    number: u64,
    done: bool,
    jobs: Vec<Job>,
    gone: Vec<Retained<CALayer>>,
    moved: Vec<(Retained<CALayer>, CGRect)>,
    /// Pictures that were only in what goes, and where they can be used again.
    back: Vec<(CFRetained<IOSurfaceRef>, Pool)>,
    /// What begins in the moment it is shown.
    then: Option<Box<dyn FnOnce()>>,
}

thread_local! {
    /// Batches that are not on the screen yet, in their order. None is shown before those ahead of it.
    static BATCHES: RefCell<VecDeque<Batch>> = const { RefCell::new(VecDeque::new()) };
    /// How often a picture was to be filled again before it was shown: never, if all is right.
    /// Frames that were waited for and came too late for it: they are shown with the next.
    pub static LATE: Cell<u32> = const { Cell::new(0) };
    pub static CLASHES: Cell<u32> = const { Cell::new(0) };
}

/// The batches up to this one have their pictures (the GPU does them in their order); what can be shown is.
fn done(number: u64) {
    BATCHES.with_borrow_mut(|b| b.iter_mut().filter(|b| b.number <= number).for_each(|b| b.done = true));
    while let Some(b) = BATCHES.with_borrow_mut(|b| b.pop_front_if(|b| b.done)) {
        shown(b);
    }
}

/// All that was drawn is there and shown.
pub fn idle() -> bool {
    BATCHES.with_borrow(VecDeque::is_empty)
}

/// Milliseconds after which a picture that another one took the place of is not shown any more.
const RETIRED: u128 = 25;

/// Pictures that were on the screen and can be filled again, for tiles of the same kind.
#[derive(Clone, Default)]
pub struct Pool(Rc<Held>);

#[derive(Default)]
struct Held {
    list: RefCell<Vec<(CFRetained<IOSurfaceRef>, Instant)>>,
    most: Cell<usize>,
    /// How many the last frame took, and when.
    last: Cell<Option<(usize, Instant)>>,
}

impl Pool {
    /// One of this size, old or new. That another picture took its place is not enough: the window server may show it for
    /// some frames more, and says so (`is_in_use`) only once it has begun. After a frame on the screen and these milliseconds it has.
    pub fn take(&self, w: u32, h: u32) -> Option<CFRetained<IOSurfaceRef>> {
        let mut list = self.0.list.borrow_mut();
        let fits = |(s, since): &(CFRetained<IOSurfaceRef>, Instant)| (s.width(), s.height()) == (w as usize, h as usize) && since.elapsed().as_millis() >= RETIRED && !s.is_in_use();
        match list.iter().position(fits) {
            Some(i) => Some(list.swap_remove(i).0),
            None => crate::tiles::surface(w, h),
        }
    }

    /// Not more than these, neither now nor when others come back.
    pub fn keep(&self, most: usize) {
        self.0.most.set(most);
        let mut list = self.0.list.borrow_mut();
        let more = list.len().saturating_sub(most);
        for (s, since) in list.drain(..more) {
            if since.elapsed().as_millis() >= RETIRED && !s.is_in_use() {
                crate::tiles::empty(&s);
            }
        }
    }

    /// A frame has taken so many. Keeps as many as the next ones of the same movement need: one comes back after `RETIRED`, and until
    /// then others are filled. At 60 frames a second that is twice what a frame takes, at ten once; and nothing for a frame like no
    /// other, as when a dialog dims all of the window (20 MB).
    pub fn frame(&self, used: usize) {
        let before = self.0.last.replace(Some((used, Instant::now())));
        let (again, gap) = before.map_or((0, 1000.0), |(n, t)| (n.min(used), t.elapsed().as_secs_f64() * 1e3));
        let sets = (RETIRED as f64 / gap.max(1.0)).ceil().clamp(1.0, 4.0) as usize;
        self.keep(sets * again + 2);
    }

    pub fn bytes(&self) -> usize {
        self.0.list.borrow().iter().map(|(s, _)| s.alloc_size()).sum()
    }

    fn put(&self, surface: CFRetained<IOSurfaceRef>) {
        self.0.list.borrow_mut().push((surface, Instant::now()));
        self.keep(self.0.most.get());
    }
}

/// Draws by the GPU, or by Core Graphics where that is not possible or not wanted (`MYBRIR_CPU=1`).
pub struct Painter {
    gpu: Option<Metal>,
    /// The GPU can be used, also if there is nothing for it now.
    wanted: bool,
    used: Option<Instant>,
    jobs: Vec<Job>,
    /// Layers that go when those are shown.
    gone: Vec<Retained<CALayer>>,
    moved: Vec<(Retained<CALayer>, CGRect)>,
    back: Vec<(CFRetained<IOSurfaceRef>, Pool)>,
    /// For the next `flush`: begins with its picture.
    pub then: Option<Box<dyn FnOnce()>>,
    number: u64,
    /// Set by Metal's thread if something went wrong there.
    failed: Arc<Mutex<Option<String>>>,
}

impl Default for Painter {
    fn default() -> Painter {
        let wanted = std::env::var_os("MYBRIR_CPU").is_none();
        let gpu = wanted.then(|| Metal::new().map_err(|e| eprintln!("{e}; the window is drawn without the GPU")).ok()).flatten();
        Painter { wanted: gpu.is_some(), used: None, gpu, jobs: Vec::new(), gone: Vec::new(), moved: Vec::new(), back: Vec::new(), then: None, number: 0, failed: Arc::default() }
    }
}

/// All at once, so that nobody sees a part of a frame.
fn shown(b: Batch) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    b.gone.iter().for_each(|l| l.removeFromSuperlayer());
    b.moved.iter().for_each(|(l, to)| l.setFrame(*to));
    for j in b.jobs {
        if let Some(layer) = j.layer {
            if let Some(r) = j.place {
                layer.setFrame(r);
            }
            // SAFETY: a layer takes a surface as its contents.
            unsafe { layer.setContents(Some(&*(CFRetained::as_ptr(&j.surface).as_ptr() as *const AnyObject))) };
        }
        if let Some((old, pool)) = j.old {
            pool.put(old);
        }
    }
    b.back.into_iter().for_each(|(s, pool)| pool.put(s));
    if let Some(then) = b.then {
        then();
    }
    CATransaction::commit();
}

impl Painter {
    /// To be filled with the next `flush`. `old`: what the layer has now, and the pool it goes to then.
    pub fn add(&mut self, surface: &CFRetained<IOSurfaceRef>, area: Rect, parts: Vec<(Rect, Which)>, layer: &Retained<CALayer>, place: Option<CGRect>, old: Option<(CFRetained<IOSurfaceRef>, Pool)>) {
        let waits = BATCHES.with_borrow(|b| b.iter().flat_map(|b| &b.jobs).chain(&self.jobs).any(|j| j.surface == *surface));
        CLASHES.set(CLASHES.get() + waits as u32);
        self.jobs.push(Job { surface: surface.clone(), area, parts, onto: false, layer: Some(layer.clone()), place, old, patch: None });
    }

    /// Only these parts of a surface are drawn, over what it has there, and the rest stays. Nobody may see them before the next `flush` is
    /// shown. `layer`: one that is to show it then, if it is not shown yet.
    pub fn add_onto(&mut self, surface: &CFRetained<IOSurfaceRef>, area: Rect, parts: Vec<(Rect, Which)>, layer: Option<&Retained<CALayer>>) {
        self.jobs.push(Job { surface: surface.clone(), area, parts, onto: true, layer: layer.cloned(), place: None, old: None, patch: None });
    }

    /// A picture that nothing shows any more after the next `flush`.
    pub fn give_back(&mut self, surface: CFRetained<IOSurfaceRef>, to: Pool) {
        self.back.push((surface, to));
    }

    /// Whether changes as little as these should not wake the GPU: it has gone, or nothing has used it for a second. A clock that goes
    /// on while something plays kept all it needs for good.
    pub fn leaves_out_gpu(&self, dirty: &[Rect]) -> bool {
        const LITTLE: f64 = 20_000.0;
        (self.gpu.is_none() || self.used.is_none_or(|t| t.elapsed().as_secs() >= 1)) && dirty.iter().map(|d| d.area()).sum::<f64>() < LITTLE
    }

    /// Of what was added last only these areas differ from `base`: so Core Graphics makes them, if the GPU is not at work anyway.
    pub fn patch(&mut self, base: CFRetained<IOSurfaceRef>, dirty: &[Rect]) {
        let Some(job) = self.jobs.last_mut() else { return };
        let whole = |r: Rect| Rect::new(r.x0.floor(), r.y0.floor(), r.x1.ceil(), r.y1.ceil());
        let parts = job.parts.iter().flat_map(|&(r, which)| dirty.iter().map(move |d| (whole(d.inflate(1.0, 1.0)).intersect(r), which))).filter(|(r, _)| r.width() > 0.0 && r.height() > 0.0);
        job.patch = Some(Patch { base, parts: parts.collect() });
    }

    /// This layer moves with the next `flush`.
    pub fn place(&mut self, layer: &Retained<CALayer>, to: CGRect) {
        self.moved.push((layer.clone(), to));
    }

    /// Nothing was drawn for a while: what the GPU needs for it (letters, shadows, pipelines, 15 MB) goes until then.
    /// `now`: nothing more will be drawn. True: it has gone.
    pub fn rest(&mut self, now: bool) -> bool {
        if BATCHES.with_borrow(VecDeque::is_empty) && (now || self.used.is_none_or(|t| t.elapsed().as_secs() >= 3)) {
            self.gpu = None;
        }
        self.wanted && self.gpu.is_none()
    }

    /// This layer goes with the next `flush`.
    pub fn remove(&mut self, layer: Retained<CALayer>) {
        self.gone.push(layer);
    }

    /// Nothing is to be done with the next `flush`.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty() && self.gone.is_empty() && self.moved.is_empty() && self.back.is_empty()
    }

    /// Fills all that was added from `frame`. `until`: waits for it, but not longer; it is on the screen when this returns, or
    /// else as soon as the GPU is done.
    pub fn flush(&mut self, frame: &Frame, res: &Resources, until: Option<Instant>) {
        // What Metal and AppKit make on the way goes at once.
        objc2::rc::autoreleasepool(|_| self.fill(frame, res, until, false));
    }

    /// The same by Core Graphics, for a few small things.
    pub fn flush_by_hand(&mut self, frame: &Frame, res: &Resources) {
        objc2::rc::autoreleasepool(|_| self.fill(frame, res, None, true));
    }

    fn fill(&mut self, frame: &Frame, res: &Resources, until: Option<Instant>, by_hand: bool) {
        let (jobs, gone, moved, back) = (std::mem::take(&mut self.jobs), std::mem::take(&mut self.gone), std::mem::take(&mut self.moved), std::mem::take(&mut self.back));
        self.number += 1;
        let number = self.number;
        struct One { surface: CFRetained<IOSurfaceRef>, area: Rect, parts: Vec<(Rect, Which)>, onto: bool, patch: Option<Patch> }
        let list: Vec<One> = jobs.iter().map(|j| One { surface: j.surface.clone(), area: j.area, parts: j.parts.clone(), onto: j.onto, patch: j.patch.clone() }).collect();
        BATCHES.with_borrow_mut(|b| b.push_back(Batch { number, done: false, jobs, gone, moved, back, then: self.then.take() }));
        if list.is_empty() {
            return ready(number);
        }
        res.tidy();
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(e) = failed {
            eprintln!("{e}; the window is drawn without the GPU from now on");
            self.gpu = None;
            self.wanted = false;
        }
        // A few numbers are not worth waking the GPU for.
        let drawn = |j: &One| match &j.patch {
            Some(p) => p.area(),
            None if j.onto => j.parts.iter().map(|p| p.0.area()).sum(),
            None => j.area.area(),
        };
        // What is drawn on again and again is drawn by one of them: letters differ by parts of a pixel, and a line of them comes in strips.
        let small = by_hand || !list.iter().any(|j| j.onto) && list.iter().map(drawn).sum::<f64>() < 40_000.0;
        if self.wanted && !small && self.gpu.is_none() {
            let t = Instant::now();
            match Metal::new() {
                Ok(m) => self.gpu = Some(m),
                Err(e) => {
                    eprintln!("{e}; the window is drawn without the GPU from now on");
                    self.wanted = false;
                }
            }
            if std::env::var_os("MYBRIR_TIMES").is_some() {
                println!("GPU: ready again after {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
            }
        }
        if let Some(gpu) = self.gpu.as_mut().filter(|_| !small) {
            self.used = Some(Instant::now());
            let areas: Vec<Rect> = list.iter().flat_map(|j| j.parts.iter().map(|p| p.0)).collect();
            let prepared = gpu.prepare(frame, res, &areas);
            let to: Vec<To> = list.iter().map(|j| To { surface: &j.surface, area: j.area, parts: &j.parts, onto: j.onto }).collect();
            // The GPU begins with the first half while the second is written down.
            let half = if to.len() > 7 { to.len() / 2 } else { 0 };
            let made = if half == 0 { Ok(()) } else { gpu.commands(frame, &prepared, &to[..half]).map(|c| watch(&self.failed, &c, None)) };
            let made = made.and_then(|()| gpu.commands(frame, &prepared, &to[half..]));
            gpu.over(prepared);
            match made {
                Ok(commands) => {
                    let there = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
                    watch(&self.failed, &commands, Some((number, there.clone())));
                    if let Some(until) = until {
                        // Waiting for what will not be there in time would only cost the next frame some of its own.
                        let left = until.saturating_duration_since(Instant::now());
                        let left = if TAKES.load(Relaxed) as u128 * 3 / 2 > left.as_micros() { Default::default() } else { left };
                        let lock = there.0.lock().unwrap_or_else(|e| e.into_inner());
                        let (ready, _) = there.1.wait_timeout_while(lock, left, |d| !*d).unwrap_or_else(|e| e.into_inner());
                        if *ready {
                            drop(ready);
                            done(number);
                        } else {
                            LATE.set(LATE.get() + 1);
                        }
                    }
                    return;
                }
                Err(e) => {
                    eprintln!("{e}; the window is drawn without the GPU from now on");
                    self.gpu = None;
                    self.wanted = false;
                }
            }
        }
        for One { surface, area, parts, onto, patch } in &list {
            let paint = |s: &mut crate::screen::Screen, r: Rect, which: Which| frame.draw_timed(s, r, which, None);
            if let Some(p) = patch {
                crate::tiles::patch(surface, Some(&p.base), *area, &p.parts, paint, res);
                continue;
            }
            if *onto {
                crate::tiles::patch(surface, None, *area, parts, paint, res);
                continue;
            }
            crate::tiles::draw(surface, *area, |s| {
                for (r, which) in parts {
                    s.within(*r, |s| frame.draw_timed(s, *r, *which, None));
                }
            }, res);
        }
        ready(number);
    }
}

/// Has the commands done. When they are, whoever waits hears of it, and the batch is shown.
fn watch(failed: &Arc<Mutex<Option<String>>>, commands: &ProtocolObject<dyn MTLCommandBuffer>, last: Option<(u64, Arc<(Mutex<bool>, std::sync::Condvar)>)>) {
    let (failed, begun) = (failed.clone(), Instant::now());
    let finished = RcBlock::new(move |c: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
        // SAFETY: Metal gives the commands that are done.
        if let Some(e) = unsafe { c.as_ref() }.error() {
            *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("Metal: {}", e.localizedDescription()));
        }
        if let Some((number, there)) = &last {
            let took = begun.elapsed().as_micros() as u32;
            TAKES.store((took + 300 + 3 * TAKES.load(Relaxed)) / 4, Relaxed);
            *there.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            there.1.notify_all();
            let number = *number;
            dispatch2::DispatchQueue::main().exec_async(move || done(number));
        }
    });
    // SAFETY: the block is copied, and called once.
    unsafe { commands.addCompletedHandler(RcBlock::as_ptr(&finished)) };
    commands.commit();
}

/// This batch has its pictures. It is shown now, or with the last of those ahead of it.
fn ready(number: u64) {
    BATCHES.with_borrow_mut(|b| b.iter_mut().filter(|b| b.number == number).for_each(|b| b.done = true));
    done(0);
}

/// Has the commands done and waits for it.
fn finished(commands: &ProtocolObject<dyn MTLCommandBuffer>) -> Result<(), String> {
    commands.commit();
    commands.waitUntilCompleted();
    if std::env::var_os("MYBRIR_TIMES").is_some() {
        println!("GPU: worked {:.2} ms", (commands.GPUEndTime() - commands.GPUStartTime()) * 1e3);
    }
    match commands.error() {
        Some(e) => Err(format!("Metal: {}", e.localizedDescription())),
        None => Ok(()),
    }
}

/// A line as the shape it covers.
fn outline(p: &BezPath, s: &Stroke, at: Affine) -> BezPath {
    let fine = 0.05 / at.determinant().abs().sqrt().max(1e-6);
    kurbo::stroke(p.elements().iter().copied(), s, &Default::default(), fine)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Coverage of a row of pixels as the shader sums it up, at a fine grid.
    fn covered(edges: &[[f32; 8]], x: f32, y: f32) -> f32 {
        edges.iter().filter(|e| x >= e[4] && x < e[6]).map(|e| {
            let (a, b, way) = if e[3] > e[1] { ((e[0], e[1]), (e[2], e[3]), 1.0) } else { ((e[2], e[3]), (e[0], e[1]), -1.0) };
            let inside = y >= a.1 && y < b.1 && a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1) <= x;
            if inside { way } else { 0.0 }
        }).sum()
    }

    /// Drawn by the GPU as by Core Graphics: groups side by side and in each other, round clips, lines,
    /// gradients and shadows.
    #[test]
    fn draws_as_core_graphics() {
        use anyrender::{AntiAliasing, PaintScene};
        use peniko::{BlendMode, Color, Gradient};
        let rect = |x: f64, y: f64, w: f64, h: f64| Rect::new(x, y, x + w, y + h);
        let round = |x: f64, y: f64, w: f64, h: f64, r: f64| kurbo::RoundedRect::from_rect(rect(x, y, w, h), r);
        let (aa, one, id) = (AntiAliasing::Enabled, Fill::NonZero, Affine::IDENTITY);
        let red = Color::from_rgb8(220, 40, 30);
        let frame = Frame::record(|s| {
            s.fill(one, id, Color::from_rgb8(20, 30, 60), None, &rect(0.0, 0.0, 400.0, 300.0), aa);
            for (i, alpha) in [0.45, 0.6, 0.45].into_iter().enumerate() {
                let x = 10.0 + 90.0 * i as f64;
                s.push_layer(one, BlendMode::default(), alpha, id, &round(x, 10.0, 80.0, 60.0, 14.0), None, None);
                s.fill(one, id, red, None, &rect(x + 5.0, 5.0, 60.0, 50.0), aa);
                s.push_layer(one, BlendMode::default(), 0.5, id, &rect(x + 20.0, 20.0, 50.5, 40.0), None, None);
                s.fill(one, id, Color::WHITE, None, &round(x + 10.0, 30.0, 60.0, 35.0, 8.0), aa);
                s.pop_layer();
                s.pop_layer();
            }
            let blend = Gradient::new_linear((0.0, 90.0), (0.0, 170.0)).with_stops([red, Color::from_rgb8(30, 200, 90)]);
            s.fill(one, id, &blend, None, &round(10.0, 90.0, 300.0, 80.0, 20.0), aa);
            let dots = Gradient::new_radial((330.0, 40.0), 40.0).with_stops([Color::WHITE, Color::from_rgb8(90, 20, 160)]);
            s.fill(one, id, &dots, None, &kurbo::Circle::new((330.0, 40.0), 33.0), aa);
            s.draw_box_shadow(id, &round(330.0, 110.0, 50.0, 40.0, 9.0).into(), (0.0, 4.0).into(), 1.0, 6.0, Color::BLACK, BoxShadowKind::Outset);
            let wave: BezPath = (0..200).map(|i| (5.0 + 2.0 * i as f64, 230.0 + 40.0 * (i as f64 * 0.1).sin())).enumerate().map(|(i, p)| if i == 0 { PathEl::MoveTo(p.into()) } else { PathEl::LineTo(p.into()) }).collect();
            s.push_clip_layer(one, id, &round(20.0, 180.0, 350.0, 100.0, 40.0));
            s.stroke(&Stroke::new(7.0), id, red.with_alpha(0.4), None, &wave, aa);
            s.stroke(&Stroke::new(2.5), id, Color::WHITE, None, &wave, aa);
            s.pop_layer();
        });
        let (res, all) = (Resources::default(), rect(0.0, 0.0, 400.0, 300.0));
        let right = crate::screen::picture(400, 300, &res, |s| frame.draw(s, all));
        let mut gpu = Metal::new().unwrap();
        let to = crate::tiles::surface(400, 300).unwrap();
        let ready = gpu.prepare(&frame, &res, &[all]);
        gpu.draw(&frame, &ready, &[To { surface: &to, area: all, parts: &[(all, Which::ALL)], onto: false }]).unwrap();
        let (mut far, mut off) = (0, 0);
        // SAFETY: read between lock and unlock, within the surface.
        unsafe {
            use objc2_io_surface::IOSurfaceLockOptions;
            to.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            for y in 0..300 {
                let row = std::slice::from_raw_parts((to.base_address().as_ptr() as *const u8).add(y * to.bytes_per_row()), 1600);
                for x in 0..400 {
                    let (a, b) = (&row[4 * x..][..4], &right[(y * 400 + x) * 4..][..4]);
                    let d = [a[2].abs_diff(b[0]), a[1].abs_diff(b[1]), a[0].abs_diff(b[2])].into_iter().max().unwrap();
                    far = far.max(d);
                    off += (d > 8) as u32;
                }
            }
            to.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        }
        // Edges are rounded otherwise here and there.
        assert!(off < 60, "{off} pixels by more than 8 of 255, at most {far}");
    }

    /// Cut into strips, a shape covers the same places as often as before.
    #[test]
    fn strips_change_nothing() {
        // A star that crosses itself, and a box around it the other way round.
        let mut p = BezPath::new();
        for i in 0..5 {
            let a = i as f64 * 144f64.to_radians();
            let q = Point::new(300.0 + 290.0 * a.sin(), 100.0 - 90.0 * a.cos());
            if i == 0 { p.move_to(q) } else { p.line_to(q) }
        }
        p.close_path();
        p.extend(Rect::new(3.3, 4.4, 611.0, 199.0).to_path(0.1).reverse_subpaths());
        let wide: Vec<[f32; 8]> = p.segments().map(|s| {
            let (a, b) = (kurbo::ParamCurve::start(&s), kurbo::ParamCurve::end(&s));
            [a.x as f32, a.y as f32, b.x as f32, b.y as f32, 0.0, 0.0, 700.0, 200.0]
        }).collect();
        let mut cut = Vec::new();
        strips(&wide, Rect::new(0.0, 0.0, 700.0, 200.0), &mut cut);
        assert!(cut.len() > wide.len());
        for y in 0..200 {
            for x in 0..700 {
                let (x, y) = (x as f32 + 0.37, y as f32 + 0.41);
                let (a, b) = (covered(&wide, x, y), covered(&cut, x, y));
                assert!(a == b, "{a} and {b} at {x}, {y}");
            }
        }
    }
}
