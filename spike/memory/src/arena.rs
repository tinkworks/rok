//! Design 3, "arena": inside `scope`, blocks are cut from one range of addresses for the thread, and a free does nothing
//! unless it is of the last block. The end of the scope frees all of it. Outside, and in `keep`, it is `pages`.
use crate::{pages::Pages, sys::*};
use std::alloc::{GlobalAlloc, Layout};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
const RANGE: usize = 4 << 30;
struct Arena {
    base: usize,
    at: usize,
    on: bool,
}
thread_local! { static A: UnsafeCell<Arena> = const { UnsafeCell::new(Arena { base: 0, at: 0, on: false }) }; }
pub fn scope<R>(f: impl FnOnce() -> R) -> R {
    let (from, was) = A.with(|a| unsafe {
        let a = &mut *a.get();
        if a.base == 0 {
            a.base = map(RANGE) as usize;
            a.at = a.base
        }
        (a.at, std::mem::replace(&mut a.on, true))
    });
    let r = f();
    A.with(|a| unsafe {
        let a = &mut *a.get();
        a.at = from;
        a.on = was
    });
    r
}
pub fn keep<R>(f: impl FnOnce() -> R) -> R {
    let was = A.with(|a| unsafe { std::mem::replace(&mut (*a.get()).on, false) });
    let r = f();
    A.with(|a| unsafe { (*a.get()).on = was });
    r
}
pub struct Arenas;
unsafe impl GlobalAlloc for Arenas {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        A.with(|a| unsafe {
            let a = &mut *a.get();
            if !a.on {
                return Pages.alloc(l);
            }
            let p = a.at.next_multiple_of(l.align());
            a.at = p + l.size();
            if a.at > a.base + RANGE {
                return null_mut();
            }
            p as *mut u8
        })
    }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        A.with(|a| unsafe {
            let a = &mut *a.get();
            let q = p as usize;
            if q.wrapping_sub(a.base) >= RANGE || a.base == 0 {
                return Pages.dealloc(p, l);
            }
            if q + l.size() == a.at {
                a.at = q
            }
        })
    }
    #[inline]
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let (mine, grown) = A.with(|a| unsafe {
            let a = &mut *a.get();
            let q = p as usize;
            let mine = a.base != 0 && q.wrapping_sub(a.base) < RANGE;
            if mine && q + l.size() == a.at {
                a.at = q + n;
                (true, true)
            } else {
                (mine, false)
            }
        });
        if grown {
            return p;
        }
        if mine {
            unsafe {
                let q = self.alloc(Layout::from_size_align_unchecked(n, l.align()));
                std::ptr::copy_nonoverlapping(p, q, l.size().min(n));
                return q;
            }
        }
        unsafe { crate::regrow(self, p, l, n) }
    }
}
