//! Design 2, "pages": pages of 64 KiB, each for one size class and one thread, in segments of 4 MiB aligned to their
//! size, so a block's page follows from its address. A block freed by another thread goes back to its owner, through
//! one atomic list for each thread. An empty page can take another class. A thread keeps 2 MiB of empty pages; the memory of
//! more goes to the system, and so does an empty segment. What an ended thread left is freed by whoever frees into it.
use crate::sys::*;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::*};
const SEG: usize = 4 << 20;
const PAGE: usize = 64 << 10;
struct Block {
    next: *mut Block,
}
struct Page {
    free: *mut Block,
    used: u32,
    fresh: u32,
    count: u32,
    size: u32,
    class: u8,
    listed: bool,
    given: bool,
    next: *mut Page,
    prev: *mut Page,
}
struct Segment {
    owner: *mut Heap,
    empty: *mut Page,
    used: u32,
    fresh: u32,
    next: *mut Segment,
    prev: *mut Segment,
    pages: [Page; 64],
}
struct Heap {
    now: [*mut Page; CLASSES],
    segments: *mut Segment,
    remote: AtomicPtr<Block>,
    next: *mut Heap,
    spare: *mut Segment,
    kept: u32,
    left: AtomicBool,
    late: AtomicU32,
}
static mut NONE: Page = Page {
    free: null_mut(),
    used: 0,
    fresh: 0,
    count: 0,
    size: 0,
    class: 0,
    listed: false,
    given: false,
    next: null_mut(),
    prev: null_mut(),
};
thread_local! {
    static HEAP: Cell<*mut Heap> = const { Cell::new(null_mut()) };
    static END: AtEnd = const { AtEnd(Cell::new(0)) };
}
struct AtEnd(Cell<u8>);
static LOCK: Spin = Spin::new();
static mut LEFT: *mut Heap = null_mut();
impl Drop for AtEnd {
    fn drop(&mut self) {
        unsafe {
            let h = HEAP.get();
            LOCK.with(|| {
                (*h).next = LEFT;
                LEFT = h;
                drain(h);
                (*h).left.store(true, Release);
            });
            HEAP.set(null_mut());
        }
    }
}
#[cold]
unsafe fn heap() -> *mut Heap {
    unsafe {
        let mut h = LOCK.with(|| {
            let h = LEFT;
            if !h.is_null() {
                LEFT = (*h).next;
                (*h).left.store(false, Relaxed)
            }
            h
        });
        if h.is_null() {
            h = map(16 << 10) as *mut Heap;
            if h.is_null() {
                return h;
            }
            for c in 0..CLASSES {
                (*h).now[c] = &raw mut NONE
            }
        }
        HEAP.set(h);
        END.with(|e| e.0.set(1));
        h
    }
}
#[inline(always)]
fn segment(p: *mut u8) -> *mut Segment {
    (p as usize & !(SEG - 1)) as *mut Segment
}
unsafe fn unlist(h: *mut Heap, g: *mut Page) {
    unsafe {
        let c = (*g).class as usize;
        if (*g).prev.is_null() {
            (*h).now[c] = if (*g).next.is_null() { &raw mut NONE } else { (*g).next }
        } else {
            (*(*g).prev).next = (*g).next
        }
        if !(*g).next.is_null() {
            (*(*g).next).prev = (*g).prev
        }
        (*g).listed = false;
        (*g).next = null_mut();
        (*g).prev = null_mut();
    }
}
/// After the first, so that the page in use stays in use.
unsafe fn list(h: *mut Heap, g: *mut Page) {
    unsafe {
        let c = (*g).class as usize;
        let f = (*h).now[c];
        (*g).listed = true;
        if f == &raw mut NONE {
            (*g).next = null_mut();
            (*g).prev = null_mut();
            (*h).now[c] = g
        } else {
            (*g).next = (*f).next;
            (*g).prev = f;
            if !(*f).next.is_null() {
                (*(*f).next).prev = g
            }
            (*f).next = g
        }
    }
}
unsafe fn start(g: *mut Page) -> *mut u8 {
    unsafe {
        let s = segment(g as *mut u8);
        let i = g.offset_from(&raw mut (*s).pages as *mut Page) as usize;
        (s as *mut u8).add(i * PAGE)
    }
}
unsafe fn page(h: *mut Heap, c: usize) -> *mut Page {
    unsafe {
        let mut s = (*h).segments;
        while !s.is_null() && (*s).empty.is_null() && (*s).fresh == 64 {
            s = (*s).next
        }
        if s.is_null() {
            s = (*h).spare;
            (*h).spare = null_mut();
            if s.is_null() {
                s = map_aligned(SEG) as *mut Segment;
                if s.is_null() {
                    return null_mut();
                }
                (*s).fresh = 1;
                (*s).owner = h;
            }
            (*s).prev = null_mut();
            (*s).next = (*h).segments;
            if !(*h).segments.is_null() {
                (*(*h).segments).prev = s
            }
            (*h).segments = s;
        }
        let g = if !(*s).empty.is_null() {
            let g = (*s).empty;
            (*s).empty = (*g).next;
            if (*g).given {
                take_again(start(g), PAGE)
            } else {
                (*h).kept -= 1
            }
            g
        } else {
            let g = (&raw mut (*s).pages as *mut Page).add((*s).fresh as usize);
            (*s).fresh += 1;
            g
        };
        (*s).used += 1;
        let z = size(c);
        *g = Page {
            free: null_mut(),
            used: 0,
            fresh: 0,
            count: (PAGE / z) as u32,
            size: z as u32,
            class: c as u8,
            listed: false,
            given: false,
            next: null_mut(),
            prev: null_mut(),
        };
        g
    }
}
/// Frees what other threads gave back.
unsafe fn drain(h: *mut Heap) {
    unsafe {
        if (*h).remote.load(Relaxed).is_null() {
            return;
        }
        let mut b = (*h).remote.swap(null_mut(), Acquire);
        while !b.is_null() {
            let n = (*b).next;
            free_here(h, b, page_of(b));
            b = n
        }
    }
}
#[cold]
unsafe fn slow(h: *mut Heap, c: usize) -> *mut u8 {
    unsafe {
        let h = if h.is_null() { heap() } else { h };
        if h.is_null() {
            return null_mut();
        }
        drain(h);
        loop {
            let g = (*h).now[c];
            if g == &raw mut NONE {
                break;
            }
            if !(*g).free.is_null() {
                let b = (*g).free;
                (*g).free = (*b).next;
                (*g).used += 1;
                return b as *mut u8;
            }
            if (*g).fresh < (*g).count {
                // The next 4 KiB of blocks.
                let (p, z) = (start(g), (*g).size as usize);
                let first = p.add((*g).fresh as usize * z);
                let end = ((*g).fresh + 1 + (4096 / z) as u32).min((*g).count);
                let mut i = end;
                while i > (*g).fresh + 1 {
                    i -= 1;
                    let b = p.add(i as usize * z) as *mut Block;
                    (*b).next = (*g).free;
                    (*g).free = b
                }
                (*g).fresh = end;
                (*g).used += 1;
                return first;
            }
            unlist(h, g); // full: a free lists it again
        }
        let g = page(h, c);
        if g.is_null() {
            return null_mut();
        }
        list(h, g);
        slow(h, c)
    }
}
#[inline(always)]
unsafe fn page_of(b: *mut Block) -> *mut Page {
    unsafe {
        let s = segment(b as *mut u8);
        (&raw mut (*s).pages as *mut Page).add((b as usize - s as usize) / PAGE)
    }
}
#[inline(always)]
unsafe fn free_here(h: *mut Heap, b: *mut Block, g: *mut Page) {
    unsafe {
        (*b).next = (*g).free;
        (*g).free = b;
        (*g).used -= 1;
        if (*g).used == 0 || !(*g).listed {
            changed(h, g)
        }
    }
}
#[cold]
unsafe fn changed(h: *mut Heap, g: *mut Page) {
    unsafe {
        if (*g).used > 0 {
            return list(h, g);
        }
        // Empty. The page in use stays, so that one block taken and freed in turn costs nothing here.
        if (*g).listed {
            if (*g).prev.is_null() {
                return;
            }
            unlist(h, g)
        }
        let s = segment(g as *mut u8);
        (*g).next = (*s).empty;
        (*s).empty = g;
        (*s).used -= 1;
        (*g).given = (*h).kept >= 32;
        if (*g).given {
            give_back(start(g), PAGE)
        } else {
            (*h).kept += 1
        }
        if (*s).used == 0 && (*s).fresh > 1 {
            if (*s).prev.is_null() {
                (*h).segments = (*s).next
            } else {
                (*(*s).prev).next = (*s).next
            }
            if !(*s).next.is_null() {
                (*(*s).next).prev = (*s).prev
            }
            if (*h).spare.is_null() {
                (*h).spare = s
            } else {
                let mut g = (*s).empty;
                while !g.is_null() {
                    if !(*g).given {
                        (*h).kept -= 1
                    }
                    g = (*g).next
                }
                unmap(s as *mut u8, SEG)
            }
        }
    }
}
#[cold]
unsafe fn free_there(b: *mut Block) {
    unsafe {
        let h = (*segment(b as *mut u8)).owner;
        let r = &(*h).remote;
        let mut old = r.load(Relaxed);
        loop {
            (*b).next = old;
            match r.compare_exchange_weak(old, b, Release, Relaxed) {
                Ok(_) => break,
                Err(o) => old = o,
            }
        }
        // The owner has ended: free for it, now and then. The segment may go, the heap never does.
        if (*h).left.load(Acquire) && (*h).late.fetch_add(1, Relaxed) % 256 == 0 {
            LOCK.with(|| {
                if (*h).left.load(Relaxed) {
                    drain(h)
                }
            })
        }
    }
}
pub struct Pages;
unsafe impl GlobalAlloc for Pages {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.size() > SMALL || l.align() > 16 {
            return unsafe { large(l.size()) };
        }
        let c = class(l.size());
        unsafe {
            let h = HEAP.get();
            if !h.is_null() {
                let g = (*h).now[c];
                let b = (*g).free;
                if !b.is_null() {
                    (*g).free = (*b).next;
                    (*g).used += 1;
                    return b as *mut u8;
                }
            }
            slow(h, c)
        }
    }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if l.size() > SMALL || l.align() > 16 {
            return unsafe { large_free(p, l.size()) };
        }
        unsafe {
            let h = HEAP.get();
            let b = p as *mut Block;
            if (*segment(p)).owner == h { free_here(h, b, page_of(b)) } else { free_there(b) }
        }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        unsafe { crate::regrow(self, p, l, n) }
    }
}
