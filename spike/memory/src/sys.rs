//! Memory from the system, size classes and large blocks: shared by both designs.
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
unsafe extern "C" {
    fn mmap(a: *mut u8, n: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn munmap(a: *mut u8, n: usize) -> i32;
    fn madvise(a: *mut u8, n: usize, advice: i32) -> i32;
}
#[cfg(target_os = "macos")]
const ANON: i32 = 0x1002;
#[cfg(target_os = "linux")]
const ANON: i32 = 0x22;
unsafe fn map_at(at: *mut u8, n: usize) -> *mut u8 {
    let p = unsafe { mmap(at, n, 3, ANON, -1, 0) };
    if p as isize == -1 { null_mut() } else { p }
}
pub unsafe fn map(n: usize) -> *mut u8 {
    unsafe { map_at(null_mut(), n) }
}
pub unsafe fn unmap(p: *mut u8, n: usize) {
    unsafe {
        munmap(p, n);
    }
}
/// `n` bytes aligned to `n`, a power of two.
pub unsafe fn map_aligned(n: usize) -> *mut u8 {
    unsafe {
        let p = map(2 * n);
        if p.is_null() {
            return p;
        }
        let a = (p as usize).next_multiple_of(n);
        let before = a - p as usize;
        if before > 0 {
            unmap(p, before)
        }
        unmap((a + n) as *mut u8, n - before);
        a as *mut u8
    }
}
pub struct Spin(AtomicBool);
impl Spin {
    pub const fn new() -> Self {
        Spin(AtomicBool::new(false))
    }
    pub fn with<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut n = 0;
        while self.0.swap(true, Acquire) {
            n += 1;
            if n < 100 { std::hint::spin_loop() } else { std::thread::yield_now() }
        }
        let r = f();
        self.0.store(false, Release);
        r
    }
}
/// 16 to 128 by 16, then four for each doubling, to 32 KiB.
pub const CLASSES: usize = 40;
pub const SMALL: usize = 32 << 10;
#[inline(always)]
pub const fn class(n: usize) -> usize {
    if n <= 128 {
        return if n == 0 { 0 } else { (n - 1) >> 4 };
    }
    let m = n - 1;
    let top = usize::BITS as usize - 1 - m.leading_zeros() as usize; // 7..=14
    8 + (top - 7) * 4 + ((m >> (top - 2)) & 3)
}
pub const fn size(c: usize) -> usize {
    if c < 8 {
        return (c + 1) << 4;
    }
    let (top, q) = ((c - 8) / 4 + 7, (c - 8) % 4);
    (1 << top) + ((q + 1) << (top - 2))
}

// Large: over 32 KiB. Four sizes for each doubling. Up to 1 MiB kept after a free; above, given back at once.
const KEEP: usize = 1 << 20;
const LARGE: usize = 24;
static LOCK: Spin = Spin::new();
static mut FREE: [*mut u8; LARGE] = [null_mut(); LARGE];
static KEPT: AtomicUsize = AtomicUsize::new(0);
fn round(n: usize) -> (usize, usize) {
    let m = n.max(SMALL + 1) - 1;
    let top = usize::BITS as usize - 1 - m.leading_zeros() as usize;
    let q = (m >> (top - 2)) & 3;
    (((1usize << top) + ((q + 1) << (top - 2))).next_multiple_of(16 << 10), (top - 15) * 4 + q)
}
#[cold]
pub unsafe fn large(n: usize) -> *mut u8 {
    unsafe {
        let (n, c) = round(n);
        if n <= KEEP {
            let p = LOCK.with(|| {
                let p = FREE[c];
                if !p.is_null() {
                    FREE[c] = *(p as *mut *mut u8);
                }
                p
            });
            if !p.is_null() {
                KEPT.fetch_sub(n, Relaxed);
                return p;
            }
        }
        map(n)
    }
}
#[cold]
pub unsafe fn large_free(p: *mut u8, n: usize) {
    unsafe {
        let (n, c) = round(n);
        if n <= KEEP && KEPT.load(Relaxed) < 64 << 20 {
            KEPT.fetch_add(n, Relaxed);
            LOCK.with(|| {
                *(p as *mut *mut u8) = FREE[c];
                FREE[c] = p;
            });
        } else {
            unmap(p, n)
        }
    }
}
/// Whether a block of `old` bytes holds `new` where it is, or could be made to.
pub unsafe fn in_place(p: *mut u8, old: usize, new: usize) -> bool {
    if old.max(new) <= SMALL {
        return class(old) == class(new);
    }
    if old <= SMALL || new <= SMALL {
        return false;
    }
    let (a, b) = (round(old).0, round(new).0);
    if a == b {
        return true;
    }
    if a <= KEEP || b < a {
        return false;
    }
    unsafe {
        let want = p.add(a);
        let got = map_at(want, b - a);
        if got == want {
            return true;
        }
        if !got.is_null() {
            unmap(got, b - a)
        }
    }
    false
}

/// The system may take these pages back; what they held is gone. (macOS counts them out only with its own two calls.)
pub unsafe fn give_back(p: *mut u8, n: usize) {
    unsafe {
        madvise(p, n, if cfg!(target_os = "macos") { 7 } else { 4 });
    }
}
pub unsafe fn take_again(p: *mut u8, n: usize) {
    if cfg!(target_os = "macos") {
        unsafe {
            madvise(p, n, 8);
        }
    }
}
