//! The context switch, for arm64: macOS and Linux use the same registers.

#[cfg(not(target_arch = "aarch64"))]
compile_error!("the prototype is for arm64 only");

use std::arch::{asm, naked_asm};

/// What `switch` keeps on the stack of a context that isn't running.
pub const SAVED: usize = 160;

/// Parks the running context, with its stack pointer in `*from`, and continues the one parked at `to`.
///
/// It is an ordinary call, so the caller has already saved what a call may lose. Left are x19 to x28,
/// the frame record (x29, x30) and the lower halves of v8 to v15. The frame record is at the parked
/// stack pointer, so a sampler walks a parked task from there as it walks a running one from x29.
///
/// # Safety
/// `to` must come from `prepare` or an earlier `switch`, be used once, and its stack must be live.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(from: *mut *mut u8, to: *mut u8) {
    naked_asm!(
        "stp x29, x30, [sp, #-160]!",
        "mov x29, sp",
        "stp x19, x20, [sp, #16]",
        "stp x21, x22, [sp, #32]",
        "stp x23, x24, [sp, #48]",
        "stp x25, x26, [sp, #64]",
        "stp x27, x28, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "str x29, [x0]",
        "mov sp, x1",
        "ldp x19, x20, [sp, #16]",
        "ldp x21, x22, [sp, #32]",
        "ldp x23, x24, [sp, #48]",
        "ldp x25, x26, [sp, #64]",
        "ldp x27, x28, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldp x29, x30, [sp], #160",
        // Not `ret`, which predicts a return to the context that was left: 12.7 ns a switch instead of 6.9.
        "br x30",
    )
}

/// The same switch, inlined, telling the compiler that every register is lost: it saves only those that
/// hold a live value. This is what a back end that knows the switch could do. x19 and x29 are kept by
/// hand, because Rust's `asm!` can't name them as lost.
///
/// # Safety
/// As `switch`, but `to` must come from `prepare_inlined` or an earlier `switch_inlined`.
#[inline(always)]
pub unsafe fn switch_inlined(from: *mut *mut u8, to: *mut u8) {
    // SAFETY: the caller's promise; everything the other context may change is declared lost.
    unsafe {
        asm!(
            "adr x9, 2f",
            "stp x29, x9, [sp, #-32]!",
            "str x19, [sp, #16]",
            "mov x9, sp",
            "str x9, [x0]",
            "mov sp, x1",
            "ldr x19, [sp, #16]",
            "ldp x29, x9, [sp], #32",
            "br x9",
            "2:",
            inout("x0") from => _,
            inout("x1") to => _,
            out("x20") _, out("x21") _, out("x22") _, out("x23") _, out("x24") _,
            out("x25") _, out("x26") _, out("x27") _, out("x28") _,
            out("v8") _, out("v9") _, out("v10") _, out("v11") _,
            out("v12") _, out("v13") _, out("v14") _, out("v15") _,
            clobber_abi("C"),
        );
    }
}

/// A context's first function. It must not return.
pub type Entry = unsafe extern "C" fn(*mut u8) -> !;

/// Where a new context starts: `switch` has put the argument in x19 and the function in x20. x29 is 0,
/// so `entry`'s frame record ends the chain.
#[unsafe(naked)]
unsafe extern "C" fn first() {
    naked_asm!("mov x0, x19", "blr x20", "brk #1")
}

/// Makes a context that `switch` can start: it calls `entry(arg)` on the stack that ends at `top`.
///
/// # Safety
/// `SAVED` bytes below `top`, which is a multiple of 16, must be writable and unused.
pub unsafe fn prepare(top: *mut u8, entry: Entry, arg: *mut u8) -> *mut u8 {
    // SAFETY: in the `SAVED` bytes the caller promised.
    unsafe {
        let sp = top.sub(SAVED);
        sp.write_bytes(0, SAVED);
        sp.cast::<usize>().add(1).write(first as *const () as usize);
        sp.cast::<usize>().add(2).write(arg as usize);
        sp.cast::<usize>().add(3).write(entry as *const () as usize);
        sp
    }
}

/// Where a context for `switch_inlined` starts: its function is above the popped frame.
#[unsafe(naked)]
unsafe extern "C" fn first_inlined() {
    naked_asm!("mov x0, x19", "ldr x9, [sp]", "blr x9", "brk #1")
}

/// `prepare` for `switch_inlined`.
///
/// # Safety
/// As `prepare`.
pub unsafe fn prepare_inlined(top: *mut u8, entry: Entry, arg: *mut u8) -> *mut u8 {
    // SAFETY: 48 bytes, fewer than the caller promised.
    unsafe {
        let sp = top.sub(48);
        let words = sp.cast::<usize>();
        words.write(0);
        words.add(1).write(first_inlined as *const () as usize);
        words.add(2).write(arg as usize);
        words.add(4).write(entry as *const () as usize);
        sp
    }
}

/// The return addresses of a parked context, innermost first, by its frame records alone.
///
/// # Safety
/// `sp` must be a context parked by `switch`, and stay parked.
pub unsafe fn backtrace(sp: *const u8) -> Vec<usize> {
    let mut frames = Vec::new();
    let mut record = sp.cast::<usize>();
    while !record.is_null() && frames.len() < 256 {
        // SAFETY: each record holds the address of its caller's, and the first frame's is 0.
        let (next, back) = unsafe { (record.read(), record.add(1).read()) };
        frames.push(back);
        record = next as *const usize;
    }
    frames
}
