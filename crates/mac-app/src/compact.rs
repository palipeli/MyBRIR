//! A tile at rest in less memory, without any loss: where all rows or all columns of an area are alike, one of them is kept and
//! stretched by the window server. The rest stays as it is. Which areas: the cheapest way to cut the tile again and again in two.

use std::collections::HashMap;

use objc2_core_foundation::CFRetained;
use objc2_io_surface::*;
use simd::*;

/// For checks: every tile stays whole.
pub static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How many times smaller the picture under a covered window is.
pub const K: usize = 4;

/// Pixels a side of the cells that areas consist of.
const CELL: usize = 32;
const MOST: usize = 512 / CELL;
/// Memory comes in pages of 16 KB; and a layer more costs the window server something.
const PAGE: usize = 16384;
const LAYER: u32 = 6;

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

/// Pages for a picture of so many pixels; its rows begin at multiples of 64 bytes.
fn pages(w: usize, h: usize) -> u32 {
    ((4 * w).next_multiple_of(64) * h).div_ceil(PAGE) as u32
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

/// Lays a surface (or the part of one that is stretched over `area`) into a picture that is `K` times smaller, with `w` pixels a line;
/// there every colour is the sum of the `K` x `K` pixels.
pub fn shrink(from: &IOSurfaceRef, area: [usize; 4], to: &mut [[u16; 4]], w: usize) {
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
        let (kw, kh) = (from.width(), from.height());
        for y in y0..y1.min(to.len() / w * K) {
            let row = std::slice::from_raw_parts((from.base_address().as_ptr() as *const u8).add((y - y0).min(kh - 1) * from.bytes_per_row()).cast::<u32>(), kw);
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

/// The areas of a picture `w` pixels wide, at most 512 a side; its rows are `row` pixels apart.
pub fn parts(p: &[u32], w: usize, h: usize, row: usize) -> Vec<Part> {
    let (nx, ny) = (w.div_ceil(CELL), h.div_ceil(CELL));
    debug_assert!(nx <= MOST && ny <= MOST);
    // Of each cell: whether its columns are alike, its rows, its first column and the one before, its first row and the one above.
    let (mut columns, mut rows, mut left, mut above) = ([[true; MOST]; MOST], [[true; MOST]; MOST], [[true; MOST]; MOST], [[true; MOST]; MOST]);
    for y in 0..h {
        let line = &p[y * row..][..w];
        let before = (y > 0).then(|| &p[(y - 1) * row..][..w]);
        for x in 0..nx {
            let (a, b) = (x * CELL, ((x + 1) * CELL).min(w));
            let cell = &line[a..b];
            let (column, same) = alike(cell, before.map_or(cell, |l| &l[a..b]));
            columns[y / CELL][x] &= column;
            left[y / CELL][x] &= a == 0 || line[a - 1] == cell[0];
            if y % CELL == 0 { above[y / CELL][x] &= same } else { rows[y / CELL][x] &= same }
        }
    }
    let [columns, rows, left, above] = [columns, rows, left, above].map(|m| sums(|x, y| m[y][x], nx, ny));
    let pixels = |[x0, y0, x1, y1]: [usize; 4]| [x0 * CELL, y0 * CELL, (x1 * CELL).min(w), (y1 * CELL).min(h)];
    let kind = |r: [usize; 4]| {
        let [x0, y0, x1, y1] = r;
        match (all(&columns, r) && all(&left, [x0 + 1, y0, x1, y1]), all(&rows, r) && all(&above, [x0, y0 + 1, x1, y1])) {
            (true, true) => Kind::One,
            (true, _) => Kind::Column,
            (_, true) => Kind::Row,
            _ => Kind::Whole,
        }
    };
    // For each area, the small ones first: its cost and where it is cut, upright ones above 0, level ones below.
    const N: usize = MOST + 1;
    let index = |[x0, y0, x1, y1]: [usize; 4]| ((x0 * N + y0) * N + x1) * N + y1;
    let mut best = vec![(0u32, 0i8); N * N * N * N];
    for high in 1..=ny {
        for wide in 1..=nx {
            for y0 in 0..=ny - high {
                for x0 in 0..=nx - wide {
                    let r = [x0, y0, x0 + wide, y0 + high];
                    let [.., x1, y1] = r;
                    let part = Part { kind: kind(r), at: pixels(r) };
                    let (kw, kh) = part.kept();
                    let mut now = (LAYER + if part.kind == Kind::One { 0 } else { 10 * pages(kw, kh) }, 0);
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

/// The parts of a filled surface with a picture for each. `None`: it would save less than an eighth.
/// `colours`: pictures of one pixel, for all tiles.
pub fn compact(from: &IOSurfaceRef, colours: &mut HashMap<u32, CFRetained<IOSurfaceRef>>) -> Option<Vec<(Part, CFRetained<IOSurfaceRef>)>> {
    let (w, h, row) = (from.width(), from.height(), from.bytes_per_row() / 4);
    // SAFETY: the memory is only read between lock and unlock, within its size; rows begin at whole pixels.
    unsafe {
        from.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        let p = std::slice::from_raw_parts(from.base_address().as_ptr() as *const u32, row * h);
        let parts = parts(p, w, h, row);
        let less = parts.iter().map(|p| p.kept()).map(|(w, h)| pages(w, h)).sum::<u32>() * 8 <= pages(w, h) * 7;
        let made = less.then(|| parts.into_iter().map(|part| {
            let (kw, kh) = part.kept();
            let first = p[part.at[1] * row + part.at[0]];
            if let Some(known) = colours.get(&first).filter(|_| part.kind == Kind::One) {
                return Some((part, known.clone()));
            }
            let to = crate::tiles::surface(kw as u32, kh as u32)?;
            to.lock(IOSurfaceLockOptions(0), std::ptr::null_mut());
            for y in 0..kh {
                let line = std::slice::from_raw_parts_mut((to.base_address().as_ptr() as *mut u8).add(y * to.bytes_per_row()).cast::<u32>(), kw);
                line.copy_from_slice(&p[(part.at[1] + y) * row + part.at[0]..][..kw]);
            }
            to.unlock(IOSurfaceLockOptions(0), std::ptr::null_mut());
            if part.kind == Kind::One {
                colours.insert(first, to.clone());
            }
            Some((part, to))
        }).collect::<Option<Vec<_>>>()).flatten();
        from.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long a full tile takes, in detail only when asked for: `cargo test ... -- --nocapture scan`.
    #[test]
    fn scan() {
        let p: Vec<u32> = (0..512 * 512).map(|i| if i % 512 < 300 { 7 } else { (i / 512) as u32 }).collect();
        let begun = std::time::Instant::now();
        for _ in 0..50 { std::hint::black_box(parts(std::hint::black_box(&p), 512, 512, 512)); }
        println!("a tile, cut: {:.0} us", begun.elapsed().as_secs_f64() * 1e6 / 50.0);
        let from = crate::tiles::surface(512, 512).unwrap();
        let mut to = vec![[0u16; 4]; 128 * 128];
        let begun = std::time::Instant::now();
        for _ in 0..50 { shrink(&from, [0, 0, 512, 512], std::hint::black_box(&mut to), 128); }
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
                let list = parts(&p, w, h, w);
                let mut back = vec![None; w * h];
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
        assert_eq!(parts(&vec![3; 512 * 512], 512, 512, 512), [Part { kind: Kind::One, at: [0, 0, 512, 512] }]);
    }
}
