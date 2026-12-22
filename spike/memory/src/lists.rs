//! Design 1, "lists": each thread has a list of free blocks for each size class. A freed block goes to the list of the
//! thread that frees it. Too long a list hands half to a shared one. A block's class comes from its size, which the
//! caller knows, so no block and no page says anything about itself, and memory never changes its class.
use crate::sys::*;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, UnsafeCell};
use std::ptr::null_mut;
struct Block {
    next: *mut Block,
    batch: *mut Block,
}
struct Heap {
    free: [*mut Block; CLASSES],
    count: [u32; CLASSES],
    at: *mut u8,
    end: *mut u8,
    live: bool,
}
thread_local! {
    static HEAP: UnsafeCell<Heap> = const { UnsafeCell::new(Heap { free: [null_mut(); CLASSES], count: [0; CLASSES], at: null_mut(), end: null_mut(), live: false }) };
    static END: AtEnd = const { AtEnd(Cell::new(0)) };
}
struct AtEnd(Cell<u8>);
impl Drop for AtEnd {
    fn drop(&mut self) {
        HEAP.with(|h| unsafe {
            let h = &mut *h.get();
            for c in 0..CLASSES {
                let n = h.count[c];
                give(h, c, n)
            }
        })
    }
}
struct Shared {
    lock: Spin,
    batches: UnsafeCell<*mut Block>,
}
unsafe impl Sync for Shared {}
static SHARED: [Shared; CLASSES] = [const { Shared { lock: Spin::new(), batches: UnsafeCell::new(null_mut()) } }; CLASSES];
const fn batch(c: usize) -> u32 {
    let n = 16384 / size(c);
    if n < 2 {
        2
    } else if n > 128 {
        128
    } else {
        n as u32
    }
}
static BATCH: [u32; CLASSES] = {
    let mut t = [0; CLASSES];
    let mut i = 0;
    while i < CLASSES {
        t[i] = batch(i);
        i += 1
    }
    t
};
#[cold]
unsafe fn give(h: &mut Heap, c: usize, n: u32) {
    unsafe {
        if n == 0 {
            return;
        }
        let first = h.free[c];
        let mut last = first;
        for _ in 1..n {
            last = (*last).next
        }
        h.free[c] = (*last).next;
        h.count[c] -= n;
        (*last).next = null_mut();
        SHARED[c].lock.with(|| {
            let b = SHARED[c].batches.get();
            (*first).batch = *b;
            *b = first;
        });
    }
}
#[cold]
unsafe fn refill(h: &mut Heap, c: usize) -> *mut u8 {
    unsafe {
        if !h.live {
            h.live = true;
            END.with(|e| e.0.set(1));
        }
        let got = SHARED[c].lock.with(|| {
            let b = SHARED[c].batches.get();
            let f = *b;
            if !f.is_null() {
                *b = (*f).batch
            }
            f
        });
        if !got.is_null() {
            let mut n = 0;
            let mut p = (*got).next;
            while !p.is_null() {
                n += 1;
                p = (*p).next
            }
            h.free[c] = (*got).next;
            h.count[c] = n;
            return got as *mut u8;
        }
        let s = size(c);
        if (h.end as usize) - (h.at as usize) < s {
            h.at = map(1 << 20);
            if h.at.is_null() {
                h.end = null_mut();
                return null_mut();
            }
            h.end = h.at.add(1 << 20);
        }
        let first = h.at;
        h.at = h.at.add(s);
        // Up to 4 KiB of blocks at once, so that a class used once doesn't touch many pages.
        let k = (4096 / s).min(((h.end as usize) - (h.at as usize)) / s);
        let from = h.at;
        h.at = h.at.add(k * s);
        for i in (0..k).rev() {
            let b = from.add(i * s) as *mut Block;
            (*b).next = h.free[c];
            h.free[c] = b;
            h.count[c] += 1
        }
        first
    }
}
pub struct Lists;
unsafe impl GlobalAlloc for Lists {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.size() > SMALL || l.align() > 16 {
            return unsafe { large(l.size()) };
        }
        let c = class(l.size());
        HEAP.with(|h| unsafe {
            let h = &mut *h.get();
            let b = h.free[c];
            if b.is_null() {
                return refill(h, c);
            }
            h.free[c] = (*b).next;
            h.count[c] -= 1;
            b as *mut u8
        })
    }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if l.size() > SMALL || l.align() > 16 {
            return unsafe { large_free(p, l.size()) };
        }
        let c = class(l.size());
        HEAP.with(|h| unsafe {
            let h = &mut *h.get();
            let b = p as *mut Block;
            (*b).next = h.free[c];
            h.free[c] = b;
            h.count[c] += 1;
            if h.count[c] >= 2 * BATCH[c] {
                give(h, c, BATCH[c])
            }
        })
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        unsafe { crate::regrow(self, p, l, n) }
    }
}
