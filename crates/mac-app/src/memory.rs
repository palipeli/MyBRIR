//! Small blocks, packed. macOS's allocator hands out the block that was freed last, wherever that lies: what stays for long gets in between what
//! one frame needed for a moment, and a page with a single block in use is a page in use. After some minutes of mixed use 14 MB were such gaps.
//!
//! Here a page has blocks of one size only, a new one always comes from the lowest page that has room, and so the higher ones run empty by
//! themselves and go back to macOS (`give_back`). Blocks above 8 KB are macOS's as before, and so is all that its frameworks allocate.
//! `MYBRIR_MALLOC=1` leaves everything to it, for its tools (`malloc_history`) and to compare.

use std::{alloc::{GlobalAlloc, Layout, System}, cell::UnsafeCell, ffi::c_void, ptr::null_mut, sync::atomic::{AtomicU8, AtomicUsize, Ordering::*}};

/// As large as macOS's own on these Macs.
const PAGE: usize = 1 << 14;
/// Addresses for 256 MB. What does not fit is macOS's.
const PAGES: usize = 1 << 14;
const LARGEST: usize = 8192;
/// Up to here every multiple of 16 has pages of its own.
const EXACT: usize = 512;
/// Above, as many as fit a page well.
const ABOVE: [u16; 17] = [576, 640, 704, 768, 816, 896, 1024, 1168, 1360, 1632, 2048, 2336, 2720, 3264, 4096, 5456, 8192];
const KINDS: usize = EXACT / 16 + ABOVE.len();

const SIZES: [u16; KINDS] = {
    let (mut s, mut i) = ([0; KINDS], 0);
    while i < KINDS {
        s[i] = if i < EXACT / 16 { (i as u16 + 1) * 16 } else { ABOVE[i - EXACT / 16] };
        i += 1;
    }
    s
};

/// Which kind a block is of, by its size in steps of 16.
const KIND: [u8; LARGEST / 16 + 1] = {
    let (mut k, mut i, mut kind) = ([0; LARGEST / 16 + 1], 0, 0);
    while i <= LARGEST / 16 {
        while (SIZES[kind] as usize) < i * 16 {
            kind += 1;
        }
        k[i] = kind as u8;
        i += 1;
    }
    k
};

/// A set of pages, and the lowest of it at once.
struct Set {
    some: [u64; PAGES / 4096],
    bits: [u64; PAGES / 64],
}

impl Set {
    const EMPTY: Set = Set { some: [0; PAGES / 4096], bits: [0; PAGES / 64] };

    fn first(&self) -> Option<usize> {
        let s = self.some.iter().position(|w| *w != 0)?;
        let w = s * 64 + self.some[s].trailing_zeros() as usize;
        Some(w * 64 + self.bits[w].trailing_zeros() as usize)
    }

    fn add(&mut self, page: usize) {
        self.bits[page / 64] |= 1 << (page % 64);
        self.some[page / 4096] |= 1 << (page / 64 % 64);
    }

    fn remove(&mut self, page: usize) {
        self.bits[page / 64] &= !(1 << (page % 64));
        if self.bits[page / 64] == 0 {
            self.some[page / 4096] &= !(1 << (page / 64 % 64));
        }
    }

    fn has(&self, page: usize) -> bool {
        self.bits[page / 64] >> (page % 64) & 1 == 1
    }
}

/// One page's blocks: those that came back form a list, each with the number of the next in its first two bytes (one more, for 0 is the end).
#[derive(Clone, Copy)]
struct Page {
    back: u16,
    /// From here on none was ever handed out.
    fresh: u16,
    used: u16,
}

/// The pages of one size. The page's own numbers are only touched with this lock, too.
struct Kind {
    lock: u32,
    room: Set,
}

/// The pages that are nobody's.
struct Free {
    lock: u32,
    /// Were used before; those in `given` have no memory any more.
    pages: Set,
    given: Set,
    /// Count of pages in `pages` that have not yet been returned via `madvise(FREE_REUSABLE)`.
    ungiven: usize,
    /// From here on none was ever used.
    next: usize,
}

struct Shared<T>(UnsafeCell<T>);
// SAFETY: every access is made with the lock that the structure comments name.
unsafe impl<T> Sync for Shared<T> {}

static OF: [AtomicU8; PAGES] = [const { AtomicU8::new(0) }; PAGES];
static PAGE_OF: Shared<[Page; PAGES]> = Shared(UnsafeCell::new([Page { back: 0, fresh: 0, used: 0 }; PAGES]));
static KINDS_OF: [Shared<Kind>; KINDS] = [const { Shared(UnsafeCell::new(Kind { lock: 0, room: Set::EMPTY })) }; KINDS];
static FREE: Shared<Free> = Shared(UnsafeCell::new(Free { lock: 0, pages: Set::EMPTY, given: Set::EMPTY, ungiven: 0, next: 0 }));
/// Relaxed mirror of `FREE.ungiven` for lock-free idle checks in `give_back_if_needed(false)`.
static UNGIVEN: AtomicUsize = AtomicUsize::new(0);
/// Where the pages begin; 0 before the first block, `OFF` if all are macOS's.
static BASE: AtomicUsize = AtomicUsize::new(0);
const OFF: usize = usize::MAX;

extern "C" {
    fn os_unfair_lock_lock(lock: *mut u32);
    fn os_unfair_lock_unlock(lock: *mut u32);
    fn mmap(at: *mut c_void, size: usize, protection: i32, flags: i32, file: i32, from: i64) -> *mut c_void;
    fn munmap(at: *mut c_void, size: usize) -> i32;
    fn madvise(at: *mut c_void, size: usize, what: i32) -> i32;
    fn getenv(name: *const std::ffi::c_char) -> *const std::ffi::c_char;
}
/// The memory goes at once, and is not counted as ours any more; before it is used again macOS has to hear of that.
const FREE_REUSABLE: i32 = 7;
const FREE_REUSE: i32 = 8;

/// The addresses, reserved by the first who needs them. Nothing here may allocate.
#[cold]
fn begin() -> usize {
    const READ_WRITE: i32 = 3;
    const PRIVATE_ANONYMOUS_NO_RESERVE: i32 = 0x1000 | 0x2 | 0x40;
    /// "app-specific tag 3" in `footprint` and `vmmap`.
    const TAG: i32 = 242 << 24;
    // SAFETY: new addresses at no particular place; a page's start is a multiple of its size. Whoever comes second gives its own back.
    unsafe {
        let at = if getenv(c"MYBRIR_MALLOC".as_ptr()).is_null() { mmap(null_mut(), PAGE * PAGES, READ_WRITE, PRIVATE_ANONYMOUS_NO_RESERVE, TAG, 0) as usize } else { OFF };
        match BASE.compare_exchange(0, at, AcqRel, Acquire) {
            Ok(_) => at,
            Err(first) => {
                if at != OFF {
                    munmap(at as *mut c_void, PAGE * PAGES);
                }
                first
            }
        }
    }
}

/// The lowest page that is nobody's, for blocks of this kind.
///
/// # Safety
/// With the lock of this kind.
unsafe fn new_page(base: usize, kind: usize) -> Option<usize> {
    let free = FREE.0.get();
    os_unfair_lock_lock(&raw mut (*free).lock);
    let page = match (*free).pages.first() {
        Some(p) => {
            (*free).pages.remove(p);
            if (*free).given.has(p) {
                (*free).given.remove(p);
                madvise((base + p * PAGE) as *mut c_void, PAGE, FREE_REUSE);
            } else {
                (*free).ungiven = (*free).ungiven.saturating_sub(1);
                UNGIVEN.store((*free).ungiven, Relaxed);
            }
            Some(p)
        }
        None if (*free).next < PAGES => {
            (*free).next += 1;
            Some((*free).next - 1)
        }
        None => None,
    };
    os_unfair_lock_unlock(&raw mut (*free).lock);
    if let Some(p) = page {
        (*PAGE_OF.0.get())[p] = Page { back: 0, fresh: 0, used: 0 };
        OF[p].store(kind as u8, Relaxed);
    }
    page
}

/// A block of this kind, or none if all addresses are taken.
unsafe fn take(base: usize, kind: usize) -> *mut u8 {
    let (k, size) = (KINDS_OF[kind].0.get(), SIZES[kind] as usize);
    os_unfair_lock_lock(&raw mut (*k).lock);
    let page = (*k).room.first().or_else(|| {
        let p = new_page(base, kind)?;
        (*k).room.add(p);
        Some(p)
    });
    let at = page.map_or(null_mut(), |p| {
        let page = &mut (*PAGE_OF.0.get())[p];
        let at = |i: u16| (base + p * PAGE + i as usize * size) as *mut u8;
        let at = if page.back != 0 {
            let at = at(page.back - 1);
            page.back = *(at as *const u16);
            at
        } else {
            page.fresh += 1;
            at(page.fresh - 1)
        };
        page.used += 1;
        if page.back == 0 && (page.fresh as usize + 1) * size > PAGE {
            (*k).room.remove(p);
        }
        at
    });
    os_unfair_lock_unlock(&raw mut (*k).lock);
    at
}

/// A block comes back. `from`: how far behind the first page it lies.
unsafe fn give(at: *mut u8, from: usize) {
    let p = from / PAGE;
    // It has a block in use, this one: so nobody gives it to another kind now.
    let kind = OF[p].load(Relaxed) as usize;
    let k = KINDS_OF[kind].0.get();
    os_unfair_lock_lock(&raw mut (*k).lock);
    let page = &mut (*PAGE_OF.0.get())[p];
    page.used -= 1;
    if page.used == 0 {
        (*k).room.remove(p);
        let free = FREE.0.get();
        os_unfair_lock_lock(&raw mut (*free).lock);
        (*free).pages.add(p);
        (*free).ungiven += 1;
        UNGIVEN.store((*free).ungiven, Relaxed);
        os_unfair_lock_unlock(&raw mut (*free).lock);
    } else {
        *(at as *mut u16) = page.back;
        page.back = ((from % PAGE) / SIZES[kind] as usize) as u16 + 1;
        (*k).room.add(p);
    }
    os_unfair_lock_unlock(&raw mut (*k).lock);
}

/// The kind of a block, if it is small. Blocks lie at multiples of their size: so one that has to lie at a multiple of 64 takes a size that is one.
fn kind(l: &Layout) -> Option<usize> {
    let size = if l.align() <= 16 { l.size() } else { l.size().next_multiple_of(l.align()) };
    (size <= if l.align() <= 16 { LARGEST } else { EXACT }).then(|| KIND[size.div_ceil(16)] as usize)
}

/// Gives the memory of empty pages back to macOS, and tells its own allocator to do the same.
pub fn give_back() {
    give_back_if_needed(true);
}

/// Fast-path variant for routine idle ticks: skips `malloc_zone_pressure_relief` when `< 1 MB`
/// of large allocations occurred and skips locking/scanning `FREE` when `UNGIVEN == 0`.
pub fn give_back_if_needed(force: bool) {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    }
    if force || worked() {
        LARGE.store(0, Relaxed);
        // SAFETY: no zone and no goal: as much as there is, in all of them.
        unsafe { malloc_zone_pressure_relief(null_mut(), 0) };
    }
    let base = BASE.load(Relaxed);
    if base == 0 || base == OFF {
        return;
    }
    if !force && UNGIVEN.load(Relaxed) == 0 {
        return;
    }
    // SAFETY: with the lock of the pages that are nobody's.
    unsafe {
        let free = FREE.0.get();
        os_unfair_lock_lock(&raw mut (*free).lock);
        if (*free).ungiven > 0 {
            let mut p = 0;
            while p < (*free).next && (*free).ungiven > 0 {
                let from = p;
                while p < (*free).next && (*free).pages.has(p) && !(*free).given.has(p) {
                    (*free).given.add(p);
                    (*free).ungiven -= 1;
                    p += 1;
                }
                if p > from {
                    madvise((base + from * PAGE) as *mut c_void, (p - from) * PAGE, FREE_REUSABLE);
                } else {
                    p += 1;
                }
            }
            UNGIVEN.store((*free).ungiven, Relaxed);
        }
        os_unfair_lock_unlock(&raw mut (*free).lock);
    }
}

/// For checks: bytes of blocks that are in use, and of the pages that are held for them.
pub fn held() -> (usize, usize) {
    let (mut used, mut pages) = (0, 0);
    for (kind, size) in SIZES.iter().enumerate() {
        // SAFETY: with the lock of this kind; a page is of it as long as it has a block in use.
        unsafe {
            let k = KINDS_OF[kind].0.get();
            os_unfair_lock_lock(&raw mut (*k).lock);
            let next = (*FREE.0.get()).next;
            for p in (0..next).filter(|p| OF[*p].load(Relaxed) as usize == kind) {
                let n = (*PAGE_OF.0.get())[p].used as usize;
                used += n * *size as usize;
                pages += (n > 0) as usize;
            }
            os_unfair_lock_unlock(&raw mut (*k).lock);
        }
    }
    (used, pages * PAGE)
}

/// Bytes of larger blocks that were asked for since the last time that memory was given back.
static LARGE: AtomicUsize = AtomicUsize::new(0);

/// Whether so much was allocated since memory was last given back that macOS's allocator may hold on to some of it.
pub fn worked() -> bool {
    LARGE.load(Relaxed) > 1 << 20
}

/// The app's allocator.
pub struct Packed;

// SAFETY: blocks of a page do not overlap, and each is handed out once until it comes back; the rest is the system's own.
unsafe impl GlobalAlloc for Packed {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let base = match BASE.load(Acquire) {
            0 => begin(),
            b => b,
        };
        if let (Some(kind), true) = (kind(&l), base != OFF) {
            let at = take(base, kind);
            if !at.is_null() {
                return at;
            }
        }
        LARGE.fetch_add(l.size(), Relaxed);
        System.alloc(l)
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if kind(&l).is_none() {
            LARGE.fetch_add(l.size(), Relaxed);
            return System.alloc_zeroed(l);
        }
        let at = self.alloc(l);
        if !at.is_null() {
            at.write_bytes(0, l.size());
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, l: Layout) {
        let from = (at as usize).wrapping_sub(BASE.load(Relaxed));
        if from < PAGE * PAGES {
            give(at, from);
        } else {
            LARGE.fetch_add(l.size(), Relaxed);
            System.dealloc(at, l);
        }
    }

    unsafe fn realloc(&self, at: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(size, l.align());
        let ours = (at as usize).wrapping_sub(BASE.load(Relaxed)) < PAGE * PAGES;
        match (ours, kind(&l), kind(&new)) {
            (true, a, b) if a == b => return at,
            (false, _, None) => {
                LARGE.fetch_add(size, Relaxed);
                return System.realloc(at, l, size);
            }
            _ => {}
        }
        let to = self.alloc(new);
        if !to.is_null() {
            std::ptr::copy_nonoverlapping(at, to, l.size().min(size));
            self.dealloc(at, l);
        }
        to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chance that is the same each time.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }
    }

    /// Blocks of all sizes and alignments, by four threads that also free each other's: nobody writes into another one's.
    #[test]
    fn blocks_are_their_owners() {
        struct Block(*mut u8, Layout, u8);
        // SAFETY: memory, for one thread at a time.
        unsafe impl Send for Block {}
        let shelf = std::sync::Mutex::new(Vec::<Block>::new());
        // SAFETY: every block is used within its size and freed once, as it was allocated.
        let whole = |b: &Block| unsafe { std::slice::from_raw_parts(b.0, b.1.size()) }.iter().all(|x| *x == b.2);
        std::thread::scope(|s| for t in 0..4u64 {
            let (shelf, whole) = (&shelf, &whole);
            s.spawn(move || {
                let (mut dice, mut mine) = (Dice(t * 977 + 5), Vec::<Block>::new());
                for i in 0..60_000usize {
                    let size = match dice.roll(10) { 0..6 => 1 + dice.roll(300), 6..9 => 1 + dice.roll(9000), _ => 1 + dice.roll(40_000) };
                    let l = Layout::from_size_align(size, [1, 2, 8, 16, 16, 32, 64, 128, 4096][dice.roll(9)]).unwrap();
                    unsafe {
                        let zero = dice.roll(4) == 0;
                        let at = if zero { Packed.alloc_zeroed(l) } else { Packed.alloc(l) };
                        assert!(!at.is_null() && at as usize % l.align() == 0);
                        assert!(!zero || std::slice::from_raw_parts(at, size).iter().all(|x| *x == 0));
                        at.write_bytes(i as u8, size);
                        mine.push(Block(at, l, i as u8));
                        if dice.roll(3) == 0 {
                            let n = dice.roll(mine.len());
                            let b = &mut mine[n];
                            assert!(whole(b));
                            let (was, now) = (b.1.size(), 1 + dice.roll(b.1.size() * 2));
                            b.0 = Packed.realloc(b.0, b.1, now);
                            b.1 = Layout::from_size_align(now, b.1.align()).unwrap();
                            assert!(std::slice::from_raw_parts(b.0, was.min(now)).iter().all(|x| *x == b.2));
                            b.0.write_bytes(b.2, now);
                        }
                        while mine.len() > 800 || (dice.roll(3) == 0 && !mine.is_empty()) {
                            let b = mine.swap_remove(dice.roll(mine.len()));
                            assert!(whole(&b), "another one wrote into a block of {}", b.1.size());
                            if dice.roll(4) == 0 { shelf.lock().unwrap().push(b) } else { Packed.dealloc(b.0, b.1) }
                        }
                        if let Some(b) = (dice.roll(3) == 0).then(|| shelf.lock().unwrap().pop()).flatten() {
                            assert!(whole(&b));
                            Packed.dealloc(b.0, b.1);
                        }
                        if i % 5000 == 0 {
                            give_back();
                        }
                    }
                }
                shelf.lock().unwrap().extend(mine);
            });
        });
        for b in shelf.into_inner().unwrap() {
            assert!(whole(&b));
            unsafe { Packed.dealloc(b.0, b.1) };
        }
    }

    /// What is left of much fills the lowest pages again, and the others go.
    #[test]
    fn pages_run_empty() {
        let l = Layout::from_size_align(4080 / 8, 8).unwrap();
        let mut dice = Dice(3);
        // SAFETY: as above.
        unsafe {
            let mut all: Vec<*mut u8> = (0..20_000).map(|_| Packed.alloc(l)).collect();
            let kind = kind(&l).unwrap();
            let pages = || (0..PAGES).filter(|p| OF[*p].load(Relaxed) as usize == kind && (*PAGE_OF.0.get())[*p].used > 0).count();
            let most = pages();
            while all.len() > 2000 {
                Packed.dealloc(all.swap_remove(dice.roll(all.len())), l);
            }
            let scattered = pages();
            // Everything is replaced, one by one, as in an app that goes on being used.
            for _ in 0..14_000 {
                all.push(Packed.alloc(l));
                Packed.dealloc(all.swap_remove(dice.roll(all.len())), l);
            }
            let (after, least) = (pages(), 2000usize.div_ceil(PAGE / 512));
            println!("pages: {most} at most, {scattered} when 2,000 of 20,000 were left, {after} later; {least} would be the least");
            assert!(after < least * 3 / 2, "{after} pages for {least}");
            all.into_iter().for_each(|b| Packed.dealloc(b, l));
        }
    }

    #[test]
    fn sizes_fit() {
        for size in 1..=LARGEST {
            let k = kind(&Layout::from_size_align(size, 8).unwrap()).unwrap();
            assert!(SIZES[k] as usize >= size && (k == 0 || (SIZES[k - 1] as usize) < size));
        }
        for (align, size) in [(32, 33), (64, 1), (64, 500), (128, 129), (256, 300)] {
            let l = Layout::from_size_align(size, align).unwrap();
            assert!(kind(&l).is_none_or(|k| SIZES[k] as usize % align == 0), "{l:?}");
        }
        assert!(kind(&Layout::from_size_align(LARGEST + 1, 8).unwrap()).is_none());
    }
}
