//! Memory for stacks: mapped 64 at a time, kept when a task ends, given back when the pool goes.

use std::io;

/// Stacks that share one mapping. 64 KiB stacks of 100,000 tasks are then 1,563 calls of `mmap`.
const TOGETHER: usize = 64;

#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub bytes: usize,
    /// A page below each stack that stops an overflow. Without one, `bytes` may be less than a page,
    /// which is safe only when the compiler has proved the size.
    pub guard: bool,
}

pub struct Pool {
    shape: Shape,
    page: usize,
    free: Vec<*mut u8>,
    maps: Vec<(*mut u8, usize)>,
}

pub fn page_size() -> usize {
    // SAFETY: reads a constant of the system.
    usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).expect("the system has a page size")
}

impl Pool {
    pub fn new(shape: Shape) -> Self {
        let page = page_size();
        assert!(shape.bytes.is_multiple_of(if shape.guard { page } else { 1024 }), "a stack of {} bytes", shape.bytes);
        Self { shape, page, free: Vec::new(), maps: Vec::new() }
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// The top of a stack: its highest address, a multiple of 16.
    pub fn take(&mut self) -> *mut u8 {
        if let Some(top) = self.free.pop() {
            return top;
        }
        self.map().expect("memory for stacks");
        self.free.pop().expect("map adds stacks")
    }

    /// Keeps a stack for the next task. Its pages stay in memory.
    pub fn give(&mut self, top: *mut u8) {
        self.free.push(top);
    }

    fn map(&mut self) -> io::Result<()> {
        let guard = if self.shape.guard { self.page } else { 0 };
        let stride = self.shape.bytes + guard;
        let len = (stride * TOGETHER).next_multiple_of(self.page);
        // SAFETY: a new mapping, wherever the system wants it.
        let base =
            unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let base = base.cast::<u8>();
        self.maps.push((base, len));
        for i in (0..TOGETHER).rev() {
            // SAFETY: inside the mapping that was just made.
            unsafe {
                let low = base.add(i * stride);
                if guard > 0 && libc::mprotect(low.cast(), guard, libc::PROT_NONE) != 0 {
                    return Err(io::Error::last_os_error());
                }
                self.free.push(low.add(stride));
            }
        }
        Ok(())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for &(base, len) in &self.maps {
            // SAFETY: mapped by `map`; the scheduler drops the pool after its last task.
            unsafe { libc::munmap(base.cast(), len) };
        }
    }
}

const PAINT: u8 = 0xA5;

/// Fills the `bytes` below `end`, so that `depth` can tell later how deep a stack went.
///
/// # Safety
/// Those bytes must be writable and unused.
pub unsafe fn paint(end: *mut u8, bytes: usize) {
    // SAFETY: the caller's promise.
    unsafe { end.sub(bytes).write_bytes(PAINT, bytes) };
}

/// How many of the `bytes` below `end` were written since `paint`.
///
/// # Safety
/// Those bytes must be readable, and nothing may write them meanwhile.
pub unsafe fn depth(end: *const u8, bytes: usize) -> usize {
    // SAFETY: the caller's promise.
    let stack = unsafe { std::slice::from_raw_parts(end.sub(bytes), bytes) };
    bytes - stack.iter().take_while(|&&b| b == PAINT).count()
}
