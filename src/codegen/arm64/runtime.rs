//! The functions the compiler adds to a program (#85), written with `asm`. Each holds its own messages, so there is
//! nothing to link but the functions that are used. They call the C library only through `_write`, `_exit` and
//! `_mmap`. See docs/codegen.md.

use super::asm::{Asm, AsmError, Int, Operand, Trap};
use super::encode::{Cond, Load, Store, W32, W64, add, add_imm, brk, csel, csinc, csneg, load, mov, msub, mul, store, sub, udiv, umulh};
use super::encode::{Mem, subs_imm};
use super::reg::{Reg, SP, X0, X1, X2, X3, X4, X5, X9, X10, X11, X12, X13, X19, X20, X21, X22, X23, ZR};
use crate::artifact::{ArtifactId, Artifacts, Origin, SymbolId};

/// The exit code of a program that can't write its output: `EX_IOERR` of sysexits.h.
pub const WRITE_FAILED: u16 = 74;

/// A function of the runtime. One comes before those it calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Rt {
    /// The entry, with C's `main` arguments. Calls the program's `main` and returns 0, or the number that gives.
    Start,
    /// x0: a number, signed. Writes it in decimal, and a newline, to the output.
    PrintI64,
    /// x0, x1: a string's address and length. Writes it and a newline to the output.
    Print,
    /// x0, x1: a value, and its length if it is a string. x2: which [`Shown`] it is. x3, x4: the place and the name of the
    /// definition, as `Panic` has them in x3 and x2. Writes them on a line of the error output. If that gives an
    /// error, the program goes on.
    Debug,
    /// x0, x1: how many elements, and the bytes of each. Gives the address of that much memory, all zeros, on pages of
    /// its own that are never given back. Or 0, if the size is over 64 bits or the system refuses it:
    /// `Asm::alloc_array` stops the program then.
    AllocArray,
    /// x0, x1: where, as `Panic` has it in x2 and x3. Doesn't return; so for the next five.
    PanicBounds,
    PanicOverflow,
    PanicDivide,
    PanicDivideOverflow,
    PanicShift,
    PanicConvert,
    PanicMemory,
    /// x0, x1: a message's address and length. x2: the name of the definition it happened in, a length in 4 bytes and
    /// the text. x3: the place in its source, as a node of its tree. Writes all that to the error output and stops by a signal.
    Panic,
    /// Says on the error output that the output can't be written, and exits with `WRITE_FAILED`.
    WriteFailed,
    /// x0: a file. x1: a signed number. x2: a character to write after it. Gives what `Write` does.
    WriteI64,
    /// x0: a file. x1, x2: bytes and their number. Writes until all are out and gives 0, or 1 if that fails.
    Write,
}

impl Rt {
    pub const ALL: [Self; 16] = [
        Self::Start,
        Self::PrintI64,
        Self::Print,
        Self::Debug,
        Self::AllocArray,
        Self::PanicBounds,
        Self::PanicOverflow,
        Self::PanicDivide,
        Self::PanicDivideOverflow,
        Self::PanicShift,
        Self::PanicConvert,
        Self::PanicMemory,
        Self::Panic,
        Self::WriteFailed,
        Self::WriteI64,
        Self::Write,
    ];

    /// Its symbol.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Start => "rok.rt.start",
            Self::PrintI64 => "rok.rt.print_i64",
            Self::Print => "rok.rt.print",
            Self::Debug => "rok.rt.debug",
            Self::AllocArray => "rok.rt.alloc_array",
            Self::PanicBounds => "rok.rt.panic.bounds",
            Self::PanicOverflow => "rok.rt.panic.overflow",
            Self::PanicDivide => "rok.rt.panic.divide",
            Self::PanicDivideOverflow => "rok.rt.panic.divide_overflow",
            Self::PanicShift => "rok.rt.panic.shift",
            Self::PanicConvert => "rok.rt.panic.convert",
            Self::PanicMemory => "rok.rt.panic.memory",
            Self::Panic => "rok.rt.panic",
            Self::WriteFailed => "rok.rt.write_failed",
            Self::WriteI64 => "rok.rt.write_i64",
            Self::Write => "rok.rt.write",
        }
    }
}

/// What `Rt::Debug` shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Shown {
    Signed,
    Unsigned,
    Bool,
    Text,
}

/// A set of the runtime's functions. Each thread's assembler has one; the program needs all of them together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Used(u32);

/// Each has a bit of its own.
const _: () = assert!(Rt::ALL.len() <= u32::BITS as usize);

impl Used {
    pub(super) fn insert(&mut self, rt: Rt) {
        self.0 |= 1 << rt as u32;
    }

    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn has(self, rt: Rt) -> bool {
        self.0 >> rt as u32 & 1 == 1
    }
}

/// What stored code refers to is known without an assembler.
impl FromIterator<Rt> for Used {
    fn from_iter<I: IntoIterator<Item = Rt>>(all: I) -> Self {
        let mut used = Self::default();
        all.into_iter().for_each(|rt| used.insert(rt));
        used
    }
}

/// Adds the entry of the program whose `main` this is, and those functions of the runtime that `used` names or that
/// they call themselves. Link the ids after the program's. `main` takes nothing, and what it returns is dropped.
pub fn add_to(store: &mut Artifacts, main: SymbolId, used: Used) -> Result<Vec<ArtifactId>, AsmError> {
    make(store, main, None, used)
}

/// The same for a `main` that returns an i64, which the program exits with. If it isn't from 0 to 255, which is what an exit
/// code can be, the program stops as at a failed check, at `node` of `main`: the owner's decision of 2026-12-21.
pub fn add_to_with_number(store: &mut Artifacts, main: SymbolId, node: u32, used: Used) -> Result<Vec<ArtifactId>, AsmError> {
    make(store, main, Some(node), used)
}

fn make(store: &mut Artifacts, main: SymbolId, number: Option<u32>, used: Used) -> Result<Vec<ArtifactId>, AsmError> {
    let mut a = Asm::new(store)?;
    let mut ids = Vec::new();
    for rt in Rt::ALL {
        // What the ones before call is in `a.used()` by now.
        if rt == Rt::Start || used.and(a.used()).has(rt) {
            let symbol = store.intern(rt.name(), Origin::Rok)?;
            let write = store.intern("_write", Origin::System)?;
            let exit = store.intern("_exit", Origin::System)?;
            let id = match rt {
                Rt::Start => a.function(store, symbol, |a, _| start(a, main, number)),
                Rt::PrintI64 => a.function(store, symbol, |a, _| print_i64(a)),
                Rt::Print => a.function(store, symbol, |a, _| print(a)),
                Rt::Debug => a.function(store, symbol, |a, _| debug(a)),
                Rt::AllocArray => {
                    let mmap = store.intern("_mmap", Origin::System)?;
                    a.function(store, symbol, |a, _| alloc_array(a, mmap))
                }
                Rt::PanicBounds => a.function(store, symbol, |a, _| panic_with(a, "index out of bounds")),
                Rt::PanicOverflow => a.function(store, symbol, |a, _| panic_with(a, "integer overflow")),
                Rt::PanicDivide => a.function(store, symbol, |a, _| panic_with(a, "division by zero")),
                Rt::PanicDivideOverflow => a.function(store, symbol, |a, _| panic_with(a, "smallest number divided by -1")),
                Rt::PanicShift => a.function(store, symbol, |a, _| panic_with(a, "shift by too many bits")),
                Rt::PanicConvert => a.function(store, symbol, |a, _| panic_with(a, "number doesn't fit the type it is converted to")),
                Rt::PanicMemory => a.function(store, symbol, |a, _| panic_with(a, "no memory for an array this large")),
                Rt::Panic => a.function(store, symbol, |a, _| panic(a)),
                Rt::WriteFailed => a.function(store, symbol, |a, _| write_failed(a, exit)),
                Rt::WriteI64 => a.function(store, symbol, |a, _| write_i64(a)),
                Rt::Write => a.function(store, symbol, |a, _| write_all(a, write)),
            }?;
            ids.push(id);
        }
    }
    Ok(ids)
}

const OUTPUT: u64 = 1;
const ERRORS: u64 = 2;

fn start(a: &mut Asm, main: SymbolId, number: Option<u32>) {
    a.call(main);
    let Some(node) = number else {
        a.constant(X0, 0);
        a.ret();
        return;
    };
    let wrong = a.label();
    // Less than 0 is a large number here.
    a.cmp(Int::U64, X0, Operand::Imm(256));
    a.b_if(Cond::Hs, wrong);
    a.ret();
    a.bind(wrong);
    a.mark(node, main);
    string(a, X0, X1, "`main` returned a number that is no exit code (0 to 255)");
    a.trap(Trap::Message);
}

/// Puts a string's address and length into two registers.
fn string(a: &mut Asm, address: Reg, len: Reg, text: &str) {
    let label = a.data(text.as_bytes());
    a.address_of(address, label);
    a.constant(len, text.len() as u64);
}

fn write_all(a: &mut Asm, write: SymbolId) {
    let (file, at, left) = (X19, X20, X21);
    let (again, done, failed) = (a.label(), a.label(), a.label());
    for (to, from) in [(file, X0), (at, X1), (left, X2)] {
        a.save(to);
        a.put(mov(W64, to, from));
    }
    a.bind(again);
    a.cbz(W64, left, done);
    for (to, from) in [(X0, file), (X1, at), (X2, left)] {
        a.put(mov(W64, to, from));
    }
    a.call(write);
    // -1 is an error. 0 would be asked for again for ever.
    a.cmp(Int::I64, X0, Operand::Imm(0));
    a.b_if(Cond::Le, failed);
    a.put(add(W64, at, at, X0));
    a.put(sub(W64, left, left, X0));
    a.b(again);
    a.bind(failed);
    a.constant(X0, 1);
    a.ret();
    a.bind(done);
    a.constant(X0, 0);
    a.ret();
}

fn print(a: &mut Asm) {
    let failed = a.label();
    a.put(mov(W64, X2, X1));
    a.put(mov(W64, X1, X0));
    a.constant(X0, OUTPUT);
    a.call_runtime(Rt::Write);
    a.cbnz(W64, X0, failed);
    string(a, X1, X2, "\n");
    a.constant(X0, OUTPUT);
    a.call_runtime(Rt::Write);
    a.cbnz(W64, X0, failed);
    a.ret();
    a.bind(failed);
    a.call_runtime(Rt::WriteFailed);
}

fn print_i64(a: &mut Asm) {
    let failed = a.label();
    a.put(mov(W64, X1, X0));
    a.constant(X0, OUTPUT);
    a.constant(X2, b'\n'.into());
    a.call_runtime(Rt::WriteI64);
    a.cbnz(W64, X0, failed);
    a.ret();
    a.bind(failed);
    a.call_runtime(Rt::WriteFailed);
}

fn write_failed(a: &mut Asm, exit: SymbolId) {
    string(a, X1, X2, "error: the program's output can't be written\n");
    a.constant(X0, ERRORS);
    a.call_runtime(Rt::Write);
    a.constant(X0, WRITE_FAILED.into());
    a.call(exit);
}

fn write_i64(a: &mut Asm) {
    // A number has at most twenty characters, and one follows.
    let text = a.slot(32, 16);
    let end = text.offset() + i64::from(text.size());
    let (at, rest, ten, next, digit) = (X9, X10, X11, X12, X13);
    let (again, positive) = (a.label(), a.label());
    let before = Mem::Pre(at.into(), -1);
    a.add_imm(W64, at, SP, end);
    a.put_fitting(store(Store::B8, X2, before));
    // The least number has no positive one of its own type: as an unsigned one it is right.
    a.cmp(Int::I64, X1, Operand::Imm(0));
    a.put(csneg(W64, rest, X1, X1, Cond::Ge));
    a.constant(ten, 10);
    a.bind(again);
    a.put(udiv(W64, next, rest, ten));
    a.put(msub(W64, digit, next, ten, rest));
    a.put_fitting(add_imm(W32, digit, digit, b'0'.into()));
    a.put_fitting(store(Store::B8, digit, before));
    a.put(mov(W64, rest, next));
    a.cbnz(W64, rest, again);
    a.tbz(X1, 63, positive);
    a.constant(digit, b'-'.into());
    a.put_fitting(store(Store::B8, digit, before));
    a.bind(positive);
    a.put(mov(W64, X1, at));
    a.add_imm(W64, X2, SP, end);
    a.put(sub(W64, X2, X2, X1));
    a.call_runtime(Rt::Write);
    a.ret();
}

fn panic_with(a: &mut Asm, message: &str) {
    a.put(mov(W64, X2, X0));
    a.put(mov(W64, X3, X1));
    string(a, X0, X1, message);
    a.call_runtime(Rt::Panic);
}

/// Writes a text to the error output.
fn say(a: &mut Asm, text: &str) {
    string(a, X1, X2, text);
    a.constant(X0, ERRORS);
    a.call_runtime(Rt::Write);
}

/// `debug at node N of NAME: VALUE`. A write that gives an error changes nothing. As with `print`, the system ends a program that writes
/// to a pipe whose reader has gone, by `SIGPIPE`.
fn debug(a: &mut Asm) {
    let (value, len, kind, node, name) = (X19, X20, X21, X22, X23);
    for (to, from) in [(value, X0), (len, X1), (kind, X2), (node, X3), (name, X4)] {
        a.save(to);
        a.put(mov(W64, to, from));
    }
    let (text, truth, yes, small) = (a.label(), a.label(), a.label(), a.label());
    say(a, "debug at node ");
    a.constant(X0, ERRORS);
    a.put(mov(W64, X1, node));
    a.constant(X2, b' '.into());
    a.call_runtime(Rt::WriteI64);
    say(a, "of ");
    a.constant(X0, ERRORS);
    a.put_fitting(load(Load::U32, X2, Mem::Offset(name.into(), 0)));
    a.put_fitting(add_imm(W64, X1, name, 4));
    a.call_runtime(Rt::Write);
    say(a, ": ");
    for (shown, to) in [(Shown::Text, text), (Shown::Bool, truth), (Shown::Signed, small)] {
        a.cmp(Int::U64, kind, Operand::Imm(shown as u64));
        a.b_if(Cond::Eq, to);
    }
    a.tbz(value, 63, small);
    // Too large for a signed number: all digits but the last, and that one after them.
    a.constant(X9, 10);
    a.put(udiv(W64, X1, value, X9));
    a.put(msub(W64, X2, X1, X9, value));
    a.put_fitting(add_imm(W32, X2, X2, b'0'.into()));
    a.constant(X0, ERRORS);
    a.call_runtime(Rt::WriteI64);
    say(a, "\n");
    a.ret();
    a.bind(small);
    a.constant(X0, ERRORS);
    a.put(mov(W64, X1, value));
    a.constant(X2, b'\n'.into());
    a.call_runtime(Rt::WriteI64);
    a.ret();
    a.bind(truth);
    a.cbnz(W64, value, yes);
    say(a, "false\n");
    a.ret();
    a.bind(yes);
    say(a, "true\n");
    a.ret();
    a.bind(text);
    a.constant(X0, ERRORS);
    a.put(mov(W64, X1, value));
    a.put(mov(W64, X2, len));
    a.call_runtime(Rt::Write);
    say(a, "\n");
    a.ret();
}

/// `panic: MESSAGE at node N of NAME`. A write that fails changes nothing: the program ends anyway.
fn panic(a: &mut Asm) {
    let (message, len, name, place) = (X19, X20, X21, X22);
    for (to, from) in [(message, X0), (len, X1), (name, X2), (place, X3)] {
        a.save(to);
        a.put(mov(W64, to, from));
    }
    say(a, "panic: ");
    a.constant(X0, ERRORS);
    a.put(mov(W64, X1, message));
    a.put(mov(W64, X2, len));
    a.call_runtime(Rt::Write);
    say(a, " at node ");
    a.constant(X0, ERRORS);
    a.put(mov(W64, X1, place));
    a.constant(X2, b' '.into());
    a.call_runtime(Rt::WriteI64);
    say(a, "of ");
    a.constant(X0, ERRORS);
    a.put_fitting(load(Load::U32, X2, Mem::Offset(name.into(), 0)));
    a.put_fitting(add_imm(W64, X1, name, 4));
    a.call_runtime(Rt::Write);
    say(a, "\n");
    a.put(brk(1));
}

fn alloc_array(a: &mut Asm, mmap: SymbolId) {
    /// `PROT_READ | PROT_WRITE`, and `MAP_PRIVATE | MAP_ANON` as macOS numbers them.
    const READ_WRITE: u64 = 3;
    const PRIVATE_ANONYMOUS: u64 = 0x1002;
    let none = a.label();
    let (high, len) = (X9, X10);
    a.put(umulh(high, X0, X1));
    a.put(mul(W64, len, X0, X1));
    a.cbnz(W64, high, none);
    // An empty array has an address too, and `mmap` refuses 0 bytes.
    a.put_fitting(subs_imm(W64, ZR, len, 0));
    a.put(csinc(W64, X1, len, ZR, Cond::Ne));
    a.constant(X0, 0);
    a.constant(X2, READ_WRITE);
    a.constant(X3, PRIVATE_ANONYMOUS);
    a.constant(X4, u64::MAX);
    a.constant(X5, 0);
    a.call(mmap);
    // It fails with -1.
    a.cmp(Int::I64, X0, Operand::Imm(u64::MAX));
    a.put(csel(W64, X0, ZR, X0, Cond::Eq));
    a.ret();
    a.bind(none);
    a.constant(X0, 0);
    a.ret();
}
