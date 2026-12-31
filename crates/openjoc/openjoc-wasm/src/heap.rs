//! Allocator of the browser build. A decoded unit makes thousands of short-lived
//! buffers of a few recurring sizes: a free list per size class serves them in
//! a few instructions, and pages it has once taken are reused for ever. Sizes
//! above `LARGEST` go to the standard allocator.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

const ALIGN: usize = 16;
const LARGEST: usize = 64 * 1024;
/// Memory taken at once for small sizes.
const CHUNK: usize = 64 * 1024;
/// Four classes per doubling, from 16 bytes.
const CLASSES: usize = 52;

/// Class of a size and the bytes a block of it has.
fn class(size: usize) -> (usize, usize) {
    let units = size.div_ceil(ALIGN).max(1);
    if units <= 4 {
        return (units - 1, units * ALIGN);
    }
    // units in (2^(p+2), 2^(p+3)]: steps of 2^p
    let p = (units - 1).ilog2() as usize - 2;
    let steps = units.div_ceil(1 << p);
    (4 * p + steps - 1, (steps << p) * ALIGN)
}

struct Lists {
    free: [*mut u8; CLASSES],
    chunk: *mut u8,
    left: usize,
}

pub struct Heap(UnsafeCell<Lists>);

// SAFETY: this target has no threads.
unsafe impl Sync for Heap {}

impl Heap {
    pub const fn new() -> Self {
        Self(UnsafeCell::new(Lists { free: [null_mut(); CLASSES], chunk: null_mut(), left: 0 }))
    }
}

// SAFETY: blocks come from disjoint pieces of live system allocations and are
// aligned to 16 bytes; anything larger or more aligned is the system's.
unsafe impl GlobalAlloc for Heap {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe {
            if layout.size() > LARGEST || layout.align() > ALIGN {
                return System.alloc(layout);
            }
            let (class, size) = class(layout.size());
            let lists = &mut *self.0.get();
            let block = lists.free[class];
            if !block.is_null() {
                lists.free[class] = *block.cast::<*mut u8>();
                return block;
            }
            if lists.left < size {
                let bytes = CHUNK.max(size);
                let chunk = System.alloc(Layout::from_size_align_unchecked(bytes, ALIGN));
                if chunk.is_null() {
                    return chunk;
                }
                (lists.chunk, lists.left) = (chunk, bytes);
            }
            let block = lists.chunk;
            lists.chunk = block.add(size);
            lists.left -= size;
            block
        }
    }

    #[inline(never)]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        unsafe {
            if layout.size() > LARGEST || layout.align() > ALIGN {
                return System.dealloc(block, layout);
            }
            let (class, _) = class(layout.size());
            let lists = &mut *self.0.get();
            *block.cast::<*mut u8>() = lists.free[class];
            lists.free[class] = block;
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        unsafe {
            let small = |size: usize| size <= LARGEST && layout.align() <= ALIGN;
            if small(layout.size()) && small(size) && class(layout.size()).0 == class(size).0 {
                return block;
            }
            if !small(layout.size()) && !small(size) {
                return System.realloc(block, layout, size);
            }
            let new = self.alloc(Layout::from_size_align_unchecked(size, layout.align()));
            if !new.is_null() {
                block.copy_to_nonoverlapping(new, layout.size().min(size));
                self.dealloc(block, layout);
            }
            new
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_are_dense_and_large_enough() {
        let mut last = (0, 16);
        for size in 1..=LARGEST {
            let (class, bytes) = class(size);
            assert!(bytes >= size && bytes % ALIGN == 0 && class < CLASSES);
            assert!(bytes <= (size + ALIGN) * 5 / 4 + ALIGN, "{size} takes {bytes}");
            assert!((class, bytes) == last || class == last.0 + 1 && bytes > last.1);
            last = (class, bytes);
        }
    }

    #[test]
    fn blocks_do_not_overlap() {
        let heap = Heap::new();
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
        let mut seed = 1_u32;
        for i in 0..20_000_u32 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            unsafe {
                if live.len() > 200 || seed % 3 == 0 && !live.is_empty() {
                    let (p, layout, tag) = live.swap_remove(seed as usize % live.len());
                    assert!((0..layout.size()).all(|k| *p.add(k) == tag));
                    heap.dealloc(p, layout);
                } else {
                    let layout = Layout::from_size_align((seed as usize >> 7) % 70_000 + 1, 8).unwrap();
                    let p = heap.alloc(layout);
                    p.write_bytes(i as u8, layout.size());
                    let grown = Layout::from_size_align(layout.size() + 300, 8).unwrap();
                    let p = heap.realloc(p, layout, grown.size());
                    p.add(layout.size()).write_bytes(i as u8, 300);
                    live.push((p, grown, i as u8));
                }
            }
        }
        for (p, layout, tag) in live {
            unsafe {
                assert!((0..layout.size()).all(|k| *p.add(k) == tag));
                heap.dealloc(p, layout);
            }
        }
    }
}
