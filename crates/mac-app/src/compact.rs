//! A tile at rest in less memory, without any loss: where all rows or all columns of an area are alike, one of them is kept and
//! stretched by the window server. The rest stays as it is. Which areas: the cheapest way to cut the tile again and again in two.
//! What is kept of some tiles lies together in one sheet, for a surface of its own takes whole pages of memory.

use objc2_core_foundation::CFRetained;
use objc2_io_surface::*;
use simd::*;

/// For checks: every tile stays whole.
pub static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How many times smaller the picture under a covered window is.
pub const K: usize = 4;

/// Pixels a side of the cells that areas consist of: at first, and where that leaves something whole, at the end.
const CELL: usize = 32;
const LEAST: usize = 16;
const MOST: usize = 512 / CELL;
/// What a layer more counts as, in bytes. The window server visits all of them for each frame of whatever moves, which was counted
/// (`tiles::tests::server`): a layer under or beside the moving shape takes it some 5,000 instructions a frame, any other one 1,300,
/// and that sixty times a second. So as long as nothing moves, the picture is cut small; else less, and hardly where it moves.
pub const LAYER: u32 = 3_000;
pub const LAYER_MOVING: u32 = 10_000;
pub const LAYER_BELOW: u32 = 40_000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// All its pixels are kept.
    Whole,
    /// One column stands for all, one row, or one pixel.
    Column,
    Row,
    One,
}

/// An area in pixels: left, top, right, bottom.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Part {
    pub kind: Kind,
    pub at: [usize; 4],
}

impl Part {
    /// How much of it is kept.
    pub fn kept(&self) -> (usize, usize) {
        let (w, h) = (self.at[2] - self.at[0], self.at[3] - self.at[1]);
        match self.kind {
            Kind::Whole => (w, h),
            Kind::Column => (1, h),
            Kind::Row => (w, 1),
            Kind::One => (1, 1),
        }
    }
}

/// How often something is so, summed up from the first cell.
type Sums = [[u16; MOST + 1]; MOST + 1];

fn sums(is: impl Fn(usize, usize) -> bool, nx: usize, ny: usize) -> Sums {
    let mut s = [[0; MOST + 1]; MOST + 1];
    for y in 0..ny {
        for x in 0..nx {
            s[y + 1][x + 1] = s[y][x + 1] + s[y + 1][x] - s[y][x] + is(x, y) as u16;
        }
    }
    s
}

fn all(s: &Sums, [x0, y0, x1, y1]: [usize; 4]) -> bool {
    x1 <= x0 || y1 <= y0 || (s[y1][x1] + s[y0][x0] - s[y0][x1] - s[y1][x0]) as usize == (x1 - x0) * (y1 - y0)
}

impl Part {
    fn cost(&self, layer: u32) -> u32 {
        let (w, h) = self.kept();
        layer + 4 * (w * h) as u32
    }
}

/// Whether all pixels of a cell's line are the same, and whether they are those of the line before.
#[inline]
fn alike(line: &[u32], before: &[u32]) -> (bool, bool) {
    let (line4, end) = line.as_chunks::<4>();
    let (before4, end_before) = before.as_chunks::<4>();
    let first = i32x4_splat(line[0] as i32);
    let (mut a, mut b) = (i32x4_splat(0), i32x4_splat(0));
    for (p, q) in line4.iter().zip(before4) {
        // SAFETY: four pixels each.
        let (p, q) = unsafe { (v128_load(p.as_ptr().cast()), v128_load(q.as_ptr().cast())) };
        (a, b) = (v128_or(a, v128_xor(p, first)), v128_or(b, v128_xor(p, q)));
    }
    (!v128_any_true(a) && end.iter().all(|p| *p == line[0]), !v128_any_true(b) && end == end_before)
}

/// Lays a part of a surface (`kept`: left, top, width, height), which is stretched over `area`, into a picture that is `K` times
/// smaller, with `w` pixels a line; there every colour is the sum of the `K` x `K` pixels.
pub fn shrink(from: &IOSurfaceRef, kept: [usize; 4], area: [usize; 4], to: &mut [[u16; 4]], w: usize) {
    const FULL: u32 = 255 * (K * K) as u32;
    let [x0, y0, x1, y1] = area;
    let (first, last) = (x0 / K, x1.div_ceil(K).min(w));
    let mut line = vec![0u32; (last - first) * K];
    let (into, end) = (x0 - first * K, x1.min(w * K) - first * K);
    // Of each pixel's four colours the first and third, and the others, two in 32 bits: sums of 16 never overflow.
    let mut sums = vec![[i32x4_splat(0); 2]; last - first];
    let low = i32x4_splat(0x00ff00ff);
    // SAFETY: the memory is only read between lock and unlock, within its size.
    unsafe {
        from.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        let [kx, ky, kw, kh] = kept;
        for y in y0..y1.min(to.len() / w * K) {
            let row = std::slice::from_raw_parts((from.base_address().as_ptr() as *const u8).add((ky + (y - y0).min(kh - 1)) * from.bytes_per_row()).cast::<u32>().add(kx), kw);
            if kw == 1 { line[into..end].fill(row[0]) } else { line[into..end].copy_from_slice(&row[..end - into]) }
            for (sum, p) in sums.iter_mut().zip(line.as_chunks::<K>().0) {
                let p = v128_load(p.as_ptr().cast());
                *sum = [i32x4_add(sum[0], v128_and(p, low)), i32x4_add(sum[1], v128_and(u32x4_shr(p, 8), low))];
            }
            if (y + 1) % K != 0 && y + 1 != y1 {
                continue;
            }
            for (to, sum) in to[y / K * w + first..].iter_mut().zip(&mut sums) {
                let [a, b] = std::mem::replace(sum, [i32x4_splat(0); 2]).map(|s| {
                    let mut p = [0u32; 4];
                    v128_store(p.as_mut_ptr().cast(), s);
                    p.iter().sum::<u32>()
                });
                let p = [a & 0xffff, b & 0xffff, a >> 16, b >> 16];
                (0..4).for_each(|c| to[c] = (p[c] + to[c] as u32 * (FULL - p[3]) / FULL) as u16);
            }
        }
        from.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
    }
}

const N: usize = MOST + 1;

/// For each area of cells its cost and where it is cut, upright ones above 0, level ones below. Kept for the next one.
pub struct Cuts(Vec<(u32, i8)>);

impl Default for Cuts {
    fn default() -> Cuts {
        Cuts(vec![(0, 0); N * N * N * N])
    }
}

impl Cuts {
    /// The areas of a picture `w` pixels wide, at most 512 a side; its rows are `row` pixels apart.
    pub fn parts(&mut self, p: &[u32], w: usize, h: usize, row: usize, layer: u32) -> Vec<Part> {
        let mut out = Vec::new();
        self.finer(p, row, [0, 0, w, h], CELL, layer, &mut out);
        out
    }

    /// Cut in cells, and what stays whole again in smaller ones, if that is worth it.
    fn finer(&mut self, p: &[u32], row: usize, at: [usize; 4], cell: usize, layer: u32, out: &mut Vec<Part>) {
        for part in self.cut(p, row, at, cell, layer) {
            let half = cell / 2;
            if part.kind != Kind::Whole || half < LEAST {
                out.push(part);
                continue;
            }
            let ([x0, y0, x1, y1], mut all) = (part.at, Vec::new());
            for y in (y0..y1).step_by(MOST * half) {
                for x in (x0..x1).step_by(MOST * half) {
                    self.finer(p, row, [x, y, (x + MOST * half).min(x1), (y + MOST * half).min(y1)], half, layer, &mut all);
                }
            }
            if all.iter().map(|p| p.cost(layer)).sum::<u32>() < part.cost(layer) { out.extend(all) } else { out.push(part) }
        }
    }

    fn cut(&mut self, p: &[u32], row: usize, at: [usize; 4], cell: usize, layer: u32) -> Vec<Part> {
        let (w, h) = (at[2] - at[0], at[3] - at[1]);
        let (nx, ny) = (w.div_ceil(cell), h.div_ceil(cell));
        debug_assert!(nx <= MOST && ny <= MOST);
        // Of each cell: whether its columns are alike, its rows, its first column and the one before, its first row and the one above.
        let (mut columns, mut rows, mut left, mut above) = ([[true; MOST]; MOST], [[true; MOST]; MOST], [[true; MOST]; MOST], [[true; MOST]; MOST]);
        let line_at = |y: usize| &p[(at[1] + y) * row + at[0]..][..w];
        for y in 0..h {
            let line = line_at(y);
            let before = (y > 0).then(|| line_at(y - 1));
            for x in 0..nx {
                let (a, b) = (x * cell, ((x + 1) * cell).min(w));
                let now = &line[a..b];
                let (column, same) = alike(now, before.map_or(now, |l| &l[a..b]));
                columns[y / cell][x] &= column;
                left[y / cell][x] &= a == 0 || line[a - 1] == now[0];
                if y % cell == 0 { above[y / cell][x] &= same } else { rows[y / cell][x] &= same }
            }
        }
        let [columns, rows, left, above] = [columns, rows, left, above].map(|m| sums(|x, y| m[y][x], nx, ny));
        let pixels = |[x0, y0, x1, y1]: [usize; 4]| [at[0] + x0 * cell, at[1] + y0 * cell, (at[0] + x1 * cell).min(at[2]), (at[1] + y1 * cell).min(at[3])];
        let kind = |r: [usize; 4]| {
            let [x0, y0, x1, y1] = r;
            match (all(&columns, r) && all(&left, [x0 + 1, y0, x1, y1]), all(&rows, r) && all(&above, [x0, y0 + 1, x1, y1])) {
                (true, true) => Kind::One,
                (true, _) => Kind::Column,
                (_, true) => Kind::Row,
                _ => Kind::Whole,
            }
        };
        let index = |[x0, y0, x1, y1]: [usize; 4]| ((x0 * N + y0) * N + x1) * N + y1;
        // The small ones first: what a larger one is cut into is known then.
        let best = &mut self.0;
        for high in 1..=ny {
            for wide in 1..=nx {
                for y0 in 0..=ny - high {
                    for x0 in 0..=nx - wide {
                        let r = [x0, y0, x0 + wide, y0 + high];
                        let [.., x1, y1] = r;
                        let part = Part { kind: kind(r), at: pixels(r) };
                        let mut now = (part.cost(layer), 0);
                        if part.kind == Kind::Whole {
                            for x in x0 + 1..x1 {
                                let c = best[index([x0, y0, x, y1])].0 + best[index([x, y0, x1, y1])].0;
                                if c < now.0 { now = (c, x as i8) }
                            }
                            for y in y0 + 1..y1 {
                                let c = best[index([x0, y0, x1, y])].0 + best[index([x0, y, x1, y1])].0;
                                if c < now.0 { now = (c, -(y as i8)) }
                            }
                        }
                        best[index(r)] = now;
                    }
                }
            }
        }
        let (mut open, mut out) = (vec![[0, 0, nx, ny]], Vec::new());
        while let Some(r) = open.pop() {
            let [x0, y0, x1, y1] = r;
            match best[index(r)].1 {
                0 => out.push(Part { kind: kind(r), at: pixels(r) }),
                x if x > 0 => open.extend([[x0, y0, x as usize, y1], [x as usize, y0, x1, y1]]),
                y => open.extend([[x0, y0, x1, -y as usize], [x0, -y as usize, x1, y1]]),
            }
        }
        out
    }

    /// The parts of a filled surface. `None`: it would save less than an eighth.
    pub fn of(&mut self, from: &IOSurfaceRef, layer: u32) -> Option<Vec<Part>> {
        let (w, h, row) = (from.width(), from.height(), from.bytes_per_row() / 4);
        // SAFETY: the memory is only read between lock and unlock, within its size; rows begin at whole pixels.
        let parts = unsafe {
            from.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            let parts = self.parts(std::slice::from_raw_parts(from.base_address().as_ptr() as *const u32, row * h), w, h, row, layer);
            from.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            parts
        };
        (parts.iter().map(|p| p.cost(layer) as usize).sum::<usize>() * 8 <= 4 * w * h * 7).then_some(parts)
    }
}

/// Places for pictures of these sizes in a sheet of this width, the high ones first: each where it ends highest up, along the line that
/// those before have drawn. Returns the sheet's height. `None`: one is too wide.
fn places(sizes: &[(usize, usize)], order: &[usize], wide: usize, to: &mut [[usize; 2]]) -> Option<usize> {
    // Left, width and how far down it is taken.
    let (mut line, mut high) = (vec![(0, wide, 0)], 0);
    for &i in order {
        let (w, h) = sizes[i];
        // Where it ends, what is lost above it, the first part of the line, its top.
        let mut best = None::<(usize, usize, usize, usize)>;
        for k in 0..line.len() {
            if line[k].0 + w > wide {
                break;
            }
            let (mut top, mut left, mut end) = (0, w, k);
            while left > 0 {
                top = top.max(line[end].2);
                left -= line[end].1.min(left);
                end += 1;
            }
            let (mut lost, mut left) = (0, w);
            for &(_, width, down) in &line[k..end] {
                let under = width.min(left);
                lost += (top - down) * under;
                left -= under;
            }
            if best.is_none_or(|b| (top + h, lost) < (b.0, b.1)) {
                best = Some((top + h, lost, k, top));
            }
        }
        let (end, _, k, top) = best?;
        to[i] = [line[k].0, top];
        let (x, mut left) = (line[k].0, w);
        while left > 0 {
            if line[k].1 <= left {
                left -= line[k].1;
                line.remove(k);
            } else {
                line[k] = (line[k].0 + left, line[k].1 - left, line[k].2);
                left = 0;
            }
        }
        line.insert(k, (x, w, end));
        // Neighbours as far down as each other are one.
        line.dedup_by(|b, a| a.2 == b.2 && { a.1 += b.1; true });
        high = high.max(end);
    }
    Some(high)
}

/// The sheet that takes the least memory: its size, and the place of each picture.
pub fn pack(sizes: &[(usize, usize)]) -> ((usize, usize), Vec<[usize; 2]>) {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse((sizes[i].1, sizes[i].0)));
    let widest = sizes.iter().map(|s| s.0).max().unwrap_or(1).next_multiple_of(16);
    let all: usize = sizes.iter().map(|s| s.0 * s.1).sum();
    // About square, but not narrower than the widest. Rows begin at multiples of 64 bytes.
    let middle = (all as f64).sqrt() as usize;
    (0..8).map(|i| (middle * (6 + i) / 8).next_multiple_of(16).max(widest)).filter_map(|wide| {
        let mut to = vec![[0; 2]; sizes.len()];
        places(sizes, &order, wide, &mut to).map(|high| ((wide, high), to))
    }).min_by_key(|(s, _)| s.0 * s.1).expect("at least the widest fits")
}

/// Copies pictures into a new sheet: from a surface, its left and top there, and its size.
pub fn sheet(list: &[(CFRetained<IOSurfaceRef>, [usize; 2], (usize, usize))]) -> Option<(CFRetained<IOSurfaceRef>, Vec<[usize; 2]>)> {
    let ((w, h), places) = pack(&list.iter().map(|l| l.2).collect::<Vec<_>>());
    let to = crate::tiles::surface(w as u32, h as u32)?;
    // SAFETY: the memory is only used between lock and unlock, and `pack` keeps all within the sheet.
    unsafe {
        to.lock(IOSurfaceLockOptions(0), std::ptr::null_mut());
        for ((from, [x, y], (w, h)), [tx, ty]) in list.iter().zip(&places) {
            from.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            for i in 0..*h {
                let line = (from.base_address().as_ptr() as *const u8).add((y + i) * from.bytes_per_row()).cast::<u32>().add(*x);
                let into = (to.base_address().as_ptr() as *mut u8).add((ty + i) * to.bytes_per_row()).cast::<u32>().add(*tx);
                std::ptr::copy_nonoverlapping(line, into, *w);
            }
            from.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        }
        to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
    }
    Some((to, places))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long a full tile takes, in detail only when asked for: `cargo test ... -- --nocapture scan`.
    #[test]
    fn scan() {
        let p: Vec<u32> = (0..512 * 512).map(|i| if i % 512 < 300 { 7 } else { (i / 512) as u32 }).collect();
        let begun = std::time::Instant::now();
        let mut cuts = Cuts::default();
        for _ in 0..50 { std::hint::black_box(cuts.parts(std::hint::black_box(&p), 512, 512, 512, LAYER)); }
        println!("a tile, cut: {:.0} us", begun.elapsed().as_secs_f64() * 1e6 / 50.0);
        let from = crate::tiles::surface(512, 512).unwrap();
        let mut to = vec![[0u16; 4]; 128 * 128];
        let begun = std::time::Instant::now();
        for _ in 0..50 { shrink(&from, [0, 0, 512, 512], [0, 0, 512, 512], std::hint::black_box(&mut to), 128); }
        println!("a tile, made smaller: {:.0} us", begun.elapsed().as_secs_f64() * 1e6 / 50.0);
        let begun = std::time::Instant::now();
        for _ in 0..50 { std::hint::black_box(p.chunks(512).zip(p[512..].chunks(512)).map(|(a, b)| a.chunks(CELL).zip(b.chunks(CELL)).filter(|(a, b)| a.iter().fold(0, |d, c| d | (c ^ a[0])) == 0 && a == b).count()).sum::<usize>()); }
        println!("the scan alone, plain code: {:.0} us", begun.elapsed().as_secs_f64() * 1e6 / 50.0);
        let begun = std::time::Instant::now();
        for _ in 0..50 { std::hint::black_box(p.chunks(512).zip(p[512..].chunks(512)).map(|(a, b)| a.chunks(CELL).zip(b.chunks(CELL)).filter(|(a, b)| alike(a, b) == (true, true)).count()).sum::<usize>()); }
        println!("the scan alone, NEON: {:.0} us", begun.elapsed().as_secs_f64() * 1e6 / 50.0);
    }

    /// What is kept gives every pixel back, each once.
    #[test]
    fn nothing_is_lost() {
        let mut seed = 7u32;
        let mut chance = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) % n
        };
        let mut cuts = Cuts::default();
        for (w, h) in [(512, 512), (512, 264), (320, 512), (97, 33)] {
            for _ in 0..6 {
                // Boxes, gradients both ways and noise on each other.
                let mut p = vec![5u32; w * h];
                for _ in 0..12 {
                    let (x0, y0) = (chance(w as u32) as usize, chance(h as u32) as usize);
                    let (x1, y1) = (x0 + 1 + chance((w - x0) as u32) as usize, y0 + 1 + chance((h - y0) as u32) as usize);
                    let (kind, c) = (chance(5), chance(1 << 24));
                    for y in y0..y1 {
                        for x in x0..x1 {
                            p[y * w + x] = match kind { 0 => c + x as u32, 1 => c + y as u32, 2 if x < x0 + 40 => chance(99), _ => c };
                        }
                    }
                }
                let list = cuts.parts(&p, w, h, w, [LAYER, LAYER_BELOW][chance(2) as usize]);
                let mut back = vec![None; w * h];
                // In the sheet none lies on another.
                let ((sw, sh), places) = pack(&list.iter().map(Part::kept).collect::<Vec<_>>());
                let mut taken = vec![false; sw * sh];
                for (part, [sx, sy]) in list.iter().zip(places) {
                    let (kw, kh) = part.kept();
                    for y in sy..sy + kh {
                        for x in sx..sx + kw {
                            assert!(x < sw && !std::mem::replace(&mut taken[y * sw + x], true), "{w}x{h}: {part:?} at {sx}, {sy}");
                        }
                    }
                }
                for part in &list {
                    let [x0, y0, x1, y1] = part.at;
                    let (kw, kh) = part.kept();
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let from = (y0 + (y - y0).min(kh - 1)) * w + x0 + (x - x0).min(kw - 1);
                            assert!(back[y * w + x].replace(p[from]).is_none(), "twice");
                        }
                    }
                }
                assert!(back.iter().zip(&p).all(|(a, b)| *a == Some(*b)), "{w}x{h}");
            }
        }
        // A plain picture is one pixel.
        assert_eq!(cuts.parts(&vec![3; 512 * 512], 512, 512, 512, LAYER), [Part { kind: Kind::One, at: [0, 0, 512, 512] }]);
    }
}
