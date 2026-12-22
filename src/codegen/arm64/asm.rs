//! Builds one function after another: instructions, labels, calls, slots, checks and source marks go in as the
//! emitter walks a body once, and an artifact comes out. Everything is kept in flat arrays that the next function
//! uses again.
//!
//! What goes wrong on the way, such as an operand that doesn't fit, is kept, and `function` returns the first of
//! it instead of an artifact. So an emitter needs no check after each instruction, and no wrong code gets out.
#![expect(clippy::many_single_char_names, reason = "operands have the names the architecture's manual gives them")]

use std::collections::HashMap;
use std::fmt;

use super::constant::constant;
use super::encode::{
    Cond, Extend, Inst, Load, Mem, Shift, Store, W32, W64, Width, add_extended, add_imm, adds, adds_imm, adr, adrp, and, and_imm, asr,
    asrv, b, b_if, bl, blr, brk, cbnz, cbz, ccmp_imm, cmp, eor, eor_imm, load, lsl, lslv, lsr, lsrv, mov, msub, mul, orr, orr_imm, sdiv,
    smulh, smull, store, sub_imm, subs, subs_extended, subs_imm, tbnz, tbz, udiv, umulh, umull,
};
use super::frame::{MOST, Slots, saved_bit};
use super::reg::{Reg, RegSp, RegZr, X0, X1, X2, X3, X16, X17, ZR};
use super::runtime::{Rt, Used};
use crate::artifact::{
    Artifact, ArtifactError, ArtifactId, ArtifactKind, Artifacts, Epilogue, Origin, Prologue, Reloc, RelocKind, SourceMark, SymbolId,
};

pub use super::frame::Slot;

/// Bytes kept free before the body, where the prologue goes once it is known. It is written up against the body.
const ROOM: usize = 4 * MOST;

/// A place in the function's code, from `Asm::label`. It is bound once, before or after the branches to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(u32);

const UNBOUND: u32 = u32::MAX;
/// The end of a list in `uses`.
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct LabelRow {
    at: u32,
    /// The last branch that waits for it, in `uses`.
    uses: u32,
}

#[derive(Clone, Copy, Debug)]
struct Use {
    at: u32,
    /// The one before.
    next: u32,
}

/// An integer type of 32 or 64 bits, for the operations that check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Int {
    pub width: Width,
    pub signed: bool,
}

impl Int {
    pub const I32: Self = Self { width: W32, signed: true };
    pub const U32: Self = Self { width: W32, signed: false };
    pub const I64: Self = Self { width: W64, signed: true };
    pub const U64: Self = Self { width: W64, signed: false };
}

/// The right side of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Reg(Reg),
    /// A number of the operation's type. A signed one is sign-extended to 64 bits.
    Imm(u64),
}

/// Why a check stops the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trap {
    Bounds,
    Overflow,
    DivideByZero,
    /// The least number of a signed type divided by -1. It stops in every build, unlike `Overflow`.
    DivideOverflow,
    /// A shift by the type's width or more, or by less than 0.
    Shift,
    /// A conversion to a type that doesn't hold the number.
    Convert,
    /// `alloc_array` got none.
    Memory,
    /// The program's own message: its address is in x0 and its length in x1.
    Message,
}

impl Trap {
    fn function(self) -> Rt {
        match self {
            Self::Bounds => Rt::PanicBounds,
            Self::Overflow => Rt::PanicOverflow,
            Self::DivideByZero => Rt::PanicDivide,
            Self::DivideOverflow => Rt::PanicDivideOverflow,
            Self::Shift => Rt::PanicShift,
            Self::Convert => Rt::PanicConvert,
            Self::Memory => Rt::PanicMemory,
            Self::Message => Rt::Panic,
        }
    }
}

/// Where failed checks of one kind and place go, after the function's returns.
#[derive(Clone, Copy, Debug)]
struct Site {
    label: Label,
    trap: Trap,
    source: u32,
    of: SymbolId,
    /// In a group of `end_sites` already.
    grouped: bool,
}

/// From how many places of failed checks on `end_sites` sorts them, rather than search; measured in docs/codegen.md.
const SORT_SITES: usize = 32;

/// How far a conditional branch to a place not yet written is assumed to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    /// As far as the instruction reaches: 1 MiB, or 32 KiB for one that tests a bit.
    Near,
    /// 1 MiB: those that test a bit are two instructions, the opposite branch over a `b`.
    Middle,
    /// 128 MiB: all are two.
    Far,
}

/// Bytes for the constant pool, by label.
#[derive(Clone, Copy, Debug)]
struct Data {
    label: Label,
    start: usize,
    end: usize,
}

/// The assembler for one store of artifacts. Its buffers grow to the largest function and stay.
#[derive(Debug)]
pub struct Asm {
    /// `ROOM` bytes, then the body.
    code: Vec<u8>,
    relocs: Vec<Reloc>,
    marks: Vec<SourceMark>,
    labels: Vec<LabelRow>,
    uses: Vec<Use>,
    /// How many of `uses` wait.
    waiting: usize,
    /// Where the last label was bound, or the last inverted branch lands: code from there on can be reached.
    bound: u32,
    sites: Vec<Site>,
    /// `sites` in the order their code is written, and where each kind and definition starts in that.
    order: Vec<u32>,
    groups: Vec<(u32, usize, usize)>,
    /// Where the name of a definition was last written, for the messages of failed checks: searched from the end
    /// below `SORT_SITES` places, as there are few, and looked up in `named` from there on.
    names: Vec<(SymbolId, u32)>,
    named: HashMap<SymbolId, u32>,
    pool: Vec<u8>,
    data: Vec<Data>,
    /// Every return goes here.
    exit: Label,
    returns: bool,
    reach: Reach,
    slots: Slots,
    saved: u16,
    calls_indirectly: bool,
    error: Option<AsmError>,
    page: u32,
    runtime: [SymbolId; Rt::ALL.len()],
    used: Used,
}

impl Asm {
    /// An assembler whose functions go to `store`, and to no other.
    pub fn new(store: &mut Artifacts) -> Result<Self, AsmError> {
        let mut runtime = [store.intern(Rt::Start.name(), Origin::Rok)?; Rt::ALL.len()];
        for (to, rt) in runtime.iter_mut().zip(Rt::ALL) {
            *to = store.intern(rt.name(), Origin::Rok)?;
        }
        Ok(Self {
            code: Vec::new(),
            relocs: Vec::new(),
            marks: Vec::new(),
            labels: Vec::new(),
            uses: Vec::new(),
            waiting: 0,
            bound: 0,
            sites: Vec::new(),
            order: Vec::new(),
            groups: Vec::new(),
            names: Vec::new(),
            named: HashMap::new(),
            pool: Vec::new(),
            data: Vec::new(),
            exit: Label(0),
            returns: false,
            reach: Reach::Near,
            slots: Slots::default(),
            saved: 0,
            calls_indirectly: false,
            error: None,
            page: store.target().page_size,
            runtime,
            used: Used::default(),
        })
    }

    /// Makes the function `symbol` of what `emit` puts in, and adds it to the store.
    ///
    /// `emit` has to do the same if it is called again: that happens when a conditional branch turns out not to
    /// reach its label. Those that test a bit reach 32 KiB, and the others 1 MiB. The second time, forward branches
    /// of the first kind are written in a form that reaches 128 MiB, and if that isn't enough, the third time all are.
    /// Past that is an error.
    pub fn function(
        &mut self,
        store: &mut Artifacts,
        symbol: SymbolId,
        mut emit: impl FnMut(&mut Self, &mut Artifacts),
    ) -> Result<ArtifactId, AsmError> {
        for reach in [Reach::Near, Reach::Middle] {
            self.begin(symbol, reach);
            emit(self, store);
            match self.finish(store, symbol) {
                Err(AsmError::TooFar) => {}
                done => return done,
            }
        }
        self.begin(symbol, Reach::Far);
        emit(self, store);
        self.finish(store, symbol)
    }

    fn begin(&mut self, symbol: SymbolId, reach: Reach) {
        self.code.clear();
        self.code.resize(ROOM, 0);
        self.relocs.clear();
        self.marks.clear();
        // The prologue's: before any place in the body, so `mark` never replaces it.
        self.marks.push(SourceMark { code: 0, source: 0, of: symbol });
        self.labels.clear();
        self.uses.clear();
        self.waiting = 0;
        self.bound = 0;
        self.sites.clear();
        self.names.clear();
        self.named.clear();
        self.pool.clear();
        self.data.clear();
        self.exit = self.label();
        self.returns = false;
        self.reach = reach;
        self.slots.clear();
        self.saved = 0;
        self.calls_indirectly = false;
        self.error = None;
    }

    /// The runtime's functions that were called so far, in all functions: what `runtime::add_to` has to make.
    pub fn used(&self) -> Used {
        self.used
    }

    /// Which of the runtime's functions this symbol is.
    pub fn runtime(&self, symbol: SymbolId) -> Option<Rt> {
        self.runtime.iter().zip(Rt::ALL).find(|(s, _)| **s == symbol).map(|(_, rt)| rt)
    }

    fn fail(&mut self, e: AsmError) {
        self.error.get_or_insert(e);
    }

    /// Where the next instruction goes.
    #[inline]
    fn at(&self) -> u32 {
        u32::try_from(self.code.len()).unwrap_or(u32::MAX)
    }

    #[inline]
    pub fn put(&mut self, i: Inst) {
        self.code.extend_from_slice(&i.word().to_le_bytes());
    }

    /// `put`, for operands that fit. If they don't, the function is refused.
    #[inline]
    pub fn put_fitting(&mut self, i: Option<Inst>) {
        match i {
            Some(i) => self.put(i),
            None => self.fail(AsmError::Operand),
        }
    }

    fn word_at(&self, at: u32) -> Option<Inst> {
        let bytes = self.code.get(at as usize..)?.first_chunk()?;
        Some(Inst::from_word(u32::from_le_bytes(*bytes)))
    }

    /// What follows comes from `source` in the definition `of`, until the next mark.
    #[inline]
    pub fn mark(&mut self, source: u32, of: SymbolId) {
        let at = self.at();
        if let Some(last) = self.marks.last_mut() {
            if last.code == at {
                (last.source, last.of) = (source, of);
                return;
            }
            if last.source == source && last.of == of {
                return;
            }
        }
        self.marks.push(SourceMark { code: at, source, of });
    }

    // Labels and branches.

    pub fn label(&mut self) -> Label {
        let label = Label(u32::try_from(self.labels.len()).unwrap_or(u32::MAX));
        self.labels.push(LabelRow { at: UNBOUND, uses: NONE });
        label
    }

    /// Puts the label here, and fills in the branches that waited for it.
    pub fn bind(&mut self, label: Label) {
        let at = self.at();
        let Some(row) = self.labels.get_mut(label.0 as usize).filter(|row| row.at == UNBOUND) else {
            return self.fail(AsmError::Label);
        };
        row.at = at;
        self.bound = at;
        let mut next = std::mem::replace(&mut row.uses, NONE);
        while let Some(&u) = self.uses.get(next as usize) {
            let i = self.word_at(u.at);
            let aimed = i.and_then(|i| i.aimed(i64::from(at) - i64::from(u.at)));
            match (aimed, self.code.get_mut(u.at as usize..).and_then(|c| c.first_chunk_mut())) {
                (Some(i), Some(to)) => *to = i.word().to_le_bytes(),
                // Only a conditional branch has a longer form.
                _ if i.and_then(Inst::inverted).is_some() => self.fail(AsmError::TooFar),
                _ => self.fail(AsmError::TooLarge),
            }
            self.waiting -= 1;
            next = u.next;
        }
    }

    /// A branch or `adr` that points at itself so far, to `label`.
    #[inline]
    fn aim(&mut self, i: Option<Inst>, label: Label) {
        let (Some(i), Some(&LabelRow { at: to, .. })) = (i, self.labels.get(label.0 as usize)) else {
            return self.fail(if i.is_none() { AsmError::Operand } else { AsmError::Label });
        };
        if to == UNBOUND {
            let long = match self.reach {
                Reach::Near => false,
                Reach::Middle => i.tests_a_bit(),
                Reach::Far => i.inverted().is_some(),
            };
            return if long { self.jump_over(i, label) } else { self.wait(i, label) };
        }
        match i.aimed(i64::from(to) - i64::from(self.at())) {
            Some(i) => self.put(i),
            None if i.inverted().is_some() => self.jump_over(i, label),
            None => self.fail(AsmError::TooLarge),
        }
    }

    /// The opposite of a conditional branch, over a `b` to `label`.
    fn jump_over(&mut self, i: Inst, label: Label) {
        self.put_fitting(i.inverted().and_then(|i| i.aimed(8)));
        self.aim(b(0), label);
        // The inverted branch lands here, so the `b` before it doesn't end the function.
        self.bound = self.at();
    }

    #[inline]
    fn wait(&mut self, i: Inst, label: Label) {
        let (at, this) = (self.at(), u32::try_from(self.uses.len()).unwrap_or(NONE));
        if let Some(row) = self.labels.get_mut(label.0 as usize) {
            self.uses.push(Use { at, next: std::mem::replace(&mut row.uses, this) });
            self.waiting += 1;
        }
        self.put(i);
    }

    pub fn b(&mut self, to: Label) {
        self.aim(b(0), to);
    }

    #[inline]
    pub fn b_if(&mut self, cond: Cond, to: Label) {
        self.aim(b_if(cond, 0), to);
    }

    pub fn cbz(&mut self, w: Width, t: Reg, to: Label) {
        self.aim(cbz(w, t, 0), to);
    }

    pub fn cbnz(&mut self, w: Width, t: Reg, to: Label) {
        self.aim(cbnz(w, t, 0), to);
    }

    pub fn tbz(&mut self, t: Reg, bit: u32, to: Label) {
        self.aim(tbz(t, bit, 0), to);
    }

    pub fn tbnz(&mut self, t: Reg, bit: u32, to: Label) {
        self.aim(tbnz(t, bit, 0), to);
    }

    /// Returns, with the result in place. There is one epilogue, at the end of the body: this goes there, and is
    /// nothing at all when the body ends with it.
    pub fn ret(&mut self) {
        self.returns = true;
        self.b(self.exit);
    }

    // Calls and addresses.

    fn reloc(&mut self, i: Option<Inst>, kind: RelocKind, target: SymbolId, addend: i32) {
        self.relocs.push(Reloc { offset: self.at(), kind, target, addend });
        self.put_fitting(i);
    }

    pub fn call(&mut self, target: SymbolId) {
        self.reloc(bl(0), RelocKind::Call, target, 0);
    }

    /// Calls the function whose address is in `r`.
    pub fn call_register(&mut self, r: Reg) {
        self.calls_indirectly = true;
        self.put(blr(r));
    }

    /// Calls one of the runtime's functions, and sees to it that `runtime::add_to` makes it.
    pub fn call_runtime(&mut self, rt: Rt) {
        self.used.insert(rt);
        self.call(self.runtime[rt as usize]);
    }

    /// The address of a symbol, or, of a constant, of the byte `addend` after it.
    pub fn address(&mut self, d: Reg, target: SymbolId, addend: i32) {
        self.reloc(adrp(d, 0), RelocKind::Page, target, addend);
        self.reloc(add_imm(W64, d, d, 0), RelocKind::PageOffset, target, addend);
    }

    /// Loads from a constant. Its address has to be a multiple of the size loaded, or the linker refuses it.
    pub fn load_constant(&mut self, what: Load, d: Reg, target: SymbolId, addend: i32) {
        self.reloc(adrp(d, 0), RelocKind::Page, target, addend);
        self.reloc(load(what, d, Mem::Offset(d.into(), 0)), RelocKind::PageOffset, target, addend);
    }

    /// The address of a label of this function, or of its `data`. It reaches 1 MiB, and past that is an error.
    pub fn address_of(&mut self, d: Reg, label: Label) {
        self.aim(adr(d, 0), label);
    }

    /// Bytes that go into the function itself, after its code, for `address_of`. A string of the program's
    /// belongs in `Artifacts::constant` instead, where equal ones are one.
    pub fn data(&mut self, bytes: &[u8]) -> Label {
        let (label, start) = (self.label(), self.pool.len());
        self.pool.extend_from_slice(bytes);
        self.data.push(Data { label, start, end: self.pool.len() });
        label
    }

    // The frame.

    /// Room for the arguments that this function's calls pass on the stack, at its lowest addresses. Before the
    /// first slot.
    pub fn outgoing(&mut self, bytes: u32) {
        if self.slots.outgoing(bytes).is_none() {
            self.fail(AsmError::Frame);
        }
    }

    /// `size` bytes in the frame, with whatever was there. `align` is at most 16.
    pub fn slot(&mut self, size: u32, align: u32) -> Slot {
        self.slots.take(size, align).unwrap_or_else(|| {
            self.fail(AsmError::Frame);
            Slot::default()
        })
    }

    /// The slot's value is dead: a later one may have its place. Only a live slot of this function may be released.
    pub fn release(&mut self, slot: Slot) {
        if self.slots.release(slot).is_none() {
            self.fail(AsmError::Frame);
        }
    }

    /// The function changes `r`, one of x19 to x28, so its prologue saves it.
    pub fn save(&mut self, r: Reg) {
        match saved_bit(r) {
            Some(bit) => self.saved |= bit,
            None => self.fail(AsmError::Frame),
        }
    }

    // Operations on operands that may not fit one instruction. They use x16 and x17 where they don't, so an emitter
    // keeps no value there.

    /// x16 or x17, whichever isn't one of these.
    fn scratch(&mut self, taken: &[RegZr]) -> Reg {
        let free = [X16, X17].into_iter().find(|r| !taken.contains(&(*r).into()));
        if free.is_none() {
            self.fail(AsmError::Scratch);
        }
        free.unwrap_or(X16)
    }

    #[inline]
    pub fn constant(&mut self, d: Reg, value: u64) {
        for i in constant(d, value) {
            match i {
                Some(i) => self.put(i),
                None => return,
            }
        }
    }

    /// `n + value`, without a check. For `W32`, `value` is any number of 32 bits, signed or not.
    pub fn add_imm(&mut self, w: Width, d: impl Into<RegSp>, n: impl Into<RegSp>, value: i64) {
        let (d, n) = (d.into(), n.into());
        let value = match w {
            W64 => value,
            W32 => match (i32::try_from(value), u32::try_from(value)) {
                (Ok(v), _) => v.into(),
                (_, Ok(v)) => v.cast_signed().into(),
                _ => return self.fail(AsmError::Operand),
            },
        };
        let by = value.unsigned_abs();
        let one: fn(Width, RegSp, RegSp, u64) -> Option<Inst> = if value < 0 { sub_imm } else { add_imm };
        if let Some(i) = one(w, d, n, by) {
            self.put(i);
        } else if by >> 24 == 0 {
            // The upper part first: it keeps the stack pointer aligned.
            self.put_fitting(one(w, d, n, by & !0xfff));
            self.put_fitting(one(w, d, d, by & 0xfff));
        } else {
            let s = self.scratch(&[n.or_zero()]);
            self.constant(s, if w == W32 { value.cast_unsigned() & 0xffff_ffff } else { value.cast_unsigned() });
            self.put_fitting(add_extended(w, d, n, s, if w == W32 { Extend::Uxtw } else { Extend::Uxtx }, 0));
        }
    }

    /// The address of a slot.
    pub fn slot_address(&mut self, d: Reg, slot: Slot) {
        self.add_imm(W64, d, super::reg::SP, slot.offset());
    }

    /// Compares `n` with a number of the type, for any condition.
    pub fn cmp(&mut self, int: Int, n: Reg, with: Operand) {
        self.sum(false, int, ZR, n, with);
    }

    /// `adds` or `subs`.
    fn sum(&mut self, adds_up: bool, int: Int, d: RegZr, n: Reg, m: Operand) {
        let w = int.width;
        let imm = match m {
            Operand::Reg(m) => return self.put(if adds_up { adds(w, d, n, m) } else { subs(w, d, n, m) }),
            Operand::Imm(imm) => imm,
        };
        if !int.holds(imm) {
            return self.fail(AsmError::Operand);
        }
        let direct = if adds_up { adds_imm(w, d, n, imm) } else { subs_imm(w, d, n, imm) };
        // Taking away -5 is adding 5, for the flags too. Not so for 0, whose carry differs.
        let opposite = || {
            let by = imm.cast_signed().checked_neg().filter(|by| *by > 0)?.cast_unsigned();
            if adds_up { subs_imm(w, d, n, by) } else { adds_imm(w, d, n, by) }
        };
        if let Some(i) = direct.or_else(|| if int.signed { opposite() } else { None }) {
            return self.put(i);
        }
        let s = self.scratch(&[n.into()]);
        self.constant(s, int.bits(imm));
        self.put(if adds_up { adds(w, d, n, s) } else { subs(w, d, n, s) });
    }

    fn logic(&mut self, i: Option<Inst>, n: Reg, value: u64, with: impl FnOnce(Reg) -> Inst) {
        if let Some(i) = i {
            self.put(i);
        } else {
            let s = self.scratch(&[n.into()]);
            self.constant(s, value);
            self.put(with(s));
        }
    }

    /// For `W32`, the upper half of `value` is zero, or the function is refused. So for the next two.
    pub fn and_imm(&mut self, w: Width, d: Reg, n: Reg, value: u64) {
        self.fits_width(w, value);
        self.logic(and_imm(w, d, n, value), n, value, |s| and(w, d, n, s));
    }

    pub fn orr_imm(&mut self, w: Width, d: Reg, n: Reg, value: u64) {
        self.fits_width(w, value);
        self.logic(orr_imm(w, d, n, value), n, value, |s| orr(w, d, n, s));
    }

    pub fn eor_imm(&mut self, w: Width, d: Reg, n: Reg, value: u64) {
        self.fits_width(w, value);
        self.logic(eor_imm(w, d, n, value), n, value, |s| eor(w, d, n, s));
    }

    fn fits_width(&mut self, w: Width, value: u64) {
        if w == W32 && value >> 32 != 0 {
            self.fail(AsmError::Operand);
        }
    }

    /// Loads from `offset` bytes after `base`, at any distance.
    #[inline]
    pub fn load(&mut self, what: Load, t: impl Into<RegZr>, base: impl Into<RegSp>, offset: i64) {
        let (t, base) = (t.into(), base.into());
        if let Some(i) = load(what, t, Mem::Offset(base, offset)) {
            self.put(i);
        } else {
            let index = self.scratch(&[base.or_zero()]);
            self.constant(index, offset.cast_unsigned());
            self.put_fitting(load(what, t, Mem::Index { base, index, extend: Extend::Uxtx, scaled: false }));
        }
    }

    #[inline]
    pub fn store(&mut self, what: Store, t: impl Into<RegZr>, base: impl Into<RegSp>, offset: i64) {
        let (t, base) = (t.into(), base.into());
        if let Some(i) = store(what, t, Mem::Offset(base, offset)) {
            self.put(i);
        } else {
            let index = self.scratch(&[base.or_zero(), t]);
            self.constant(index, offset.cast_unsigned());
            self.put_fitting(store(what, t, Mem::Index { base, index, extend: Extend::Uxtx, scaled: false }));
        }
    }

    // Checks.

    /// Where a failed check at the current source position goes. Equal ones share their code.
    fn site(&mut self, trap: Trap) -> Label {
        let Some(&SourceMark { source, of, .. }) = self.marks.last() else { return self.exit };
        if let Some(s) = self.sites.last().filter(|s| s.trap == trap && s.source == source && s.of == of) {
            return s.label;
        }
        let label = self.label();
        self.sites.push(Site { label, trap, source, of, grouped: false });
        label
    }

    /// Stops the program if `cond` holds, with a message that names the place of the last `mark`.
    pub fn trap_if(&mut self, cond: Cond, trap: Trap) {
        let site = self.site(trap);
        self.b_if(cond, site);
    }

    pub fn trap_if_zero(&mut self, w: Width, t: Reg, trap: Trap) {
        let site = self.site(trap);
        self.cbz(w, t, site);
    }

    pub fn trap_if_nonzero(&mut self, w: Width, t: Reg, trap: Trap) {
        let site = self.site(trap);
        self.cbnz(w, t, site);
    }

    /// Stops the program.
    pub fn trap(&mut self, trap: Trap) {
        let site = self.site(trap);
        self.b(site);
    }

    /// `n + m`. If the type doesn't hold it, the program stops: `Trap::Overflow`.
    pub fn add_checked(&mut self, int: Int, d: Reg, n: Reg, m: Operand) {
        self.sum(true, int, d.into(), n, m);
        self.trap_if(if int.signed { Cond::Vs } else { Cond::Hs }, Trap::Overflow);
    }

    pub fn sub_checked(&mut self, int: Int, d: Reg, n: Reg, m: Operand) {
        self.sum(false, int, d.into(), n, m);
        self.trap_if(if int.signed { Cond::Vs } else { Cond::Lo }, Trap::Overflow);
    }

    /// `-n` of a signed number.
    pub fn neg_checked(&mut self, w: Width, d: Reg, n: Reg) {
        self.put(subs(w, d, ZR, n));
        self.trap_if(Cond::Vs, Trap::Overflow);
    }

    pub fn mul_checked(&mut self, int: Int, d: Reg, n: Reg, m: Operand) {
        let m = match m {
            Operand::Reg(m) => m,
            Operand::Imm(imm) if int.holds(imm) => {
                let s = self.scratch(&[n.into()]);
                self.constant(s, int.bits(imm));
                s
            }
            Operand::Imm(_) => return self.fail(AsmError::Operand),
        };
        let high = self.scratch(&[n.into(), m.into(), d.into()]);
        match (int.width, int.signed) {
            (W64, true) => {
                self.put(smulh(high, n, m));
                self.put(mul(W64, d, n, m));
                // The upper half is copies of the lower's sign.
                self.put_fitting(cmp(W64, high, d).shifted(Shift::Asr, 63));
                self.trap_if(Cond::Ne, Trap::Overflow);
            }
            (W64, false) => {
                self.put(umulh(high, n, m));
                self.put(mul(W64, d, n, m));
                self.trap_if_nonzero(W64, high, Trap::Overflow);
            }
            (W32, true) => {
                self.put(smull(high, n, m));
                self.put_fitting(subs_extended(W64, ZR, high, high, Extend::Sxtw, 0));
                self.trap_if(Cond::Ne, Trap::Overflow);
                self.put(mov(W32, d, high));
            }
            (W32, false) => {
                self.put(umull(high, n, m));
                self.put_fitting(cmp(W64, ZR, high).shifted(Shift::Lsr, 32));
                self.trap_if(Cond::Ne, Trap::Overflow);
                self.put(mov(W32, d, high));
            }
        }
    }

    /// Checks a division: `m` isn't zero, and, if signed, it isn't the least number by -1.
    fn division(&mut self, int: Int, n: Reg, m: Reg) {
        let w = int.width;
        self.trap_if_zero(w, m, Trap::DivideByZero);
        if int.signed {
            // If m is -1, n - 1 overflows only for the least n. Else the flags are cleared.
            self.put_fitting(adds_imm(w, ZR, m, 1));
            self.put_fitting(ccmp_imm(w, n, 1, 0, Cond::Eq));
            self.trap_if(Cond::Vs, Trap::DivideOverflow);
        }
    }

    pub fn div_checked(&mut self, int: Int, d: Reg, n: Reg, m: Reg) {
        self.division(int, n, m);
        self.put(if int.signed { sdiv(int.width, d, n, m) } else { udiv(int.width, d, n, m) });
    }

    /// The remainder, with the sign of `n`.
    pub fn rem_checked(&mut self, int: Int, d: Reg, n: Reg, m: Reg) {
        self.division(int, n, m);
        let q = self.scratch(&[n.into(), m.into()]);
        self.put(if int.signed { sdiv(int.width, q, n, m) } else { udiv(int.width, q, n, m) });
        self.put(msub(int.width, d, q, m, n));
    }

    /// `n` shifted by `m`, whose bits past the type are lost. The program stops if `m` isn't less than its width.
    /// `Lsr` is for unsigned numbers and `Asr` for signed ones. A rotation needs no check, and has none.
    pub fn shift_checked(&mut self, w: Width, shift: Shift, d: Reg, n: Reg, m: Operand) {
        match m {
            Operand::Reg(m) => {
                self.put_fitting(subs_imm(w, ZR, m, w.bits().into()));
                // Less than 0 is a large number here.
                self.trap_if(Cond::Hs, Trap::Shift);
                self.put(match shift {
                    Shift::Lsl => lslv(w, d, n, m),
                    Shift::Lsr => lsrv(w, d, n, m),
                    Shift::Asr => asrv(w, d, n, m),
                    Shift::Ror => return self.fail(AsmError::Operand),
                });
            }
            Operand::Imm(by) => {
                let by = u32::try_from(by).unwrap_or(u32::MAX);
                let i = match shift {
                    Shift::Lsl => lsl(w, d, n, by),
                    Shift::Lsr => lsr(w, d, n, by),
                    Shift::Asr => asr(w, d, n, by),
                    Shift::Ror => return self.fail(AsmError::Operand),
                };
                match i {
                    Some(i) => self.put(i),
                    None => self.trap(Trap::Shift),
                }
            }
        }
    }

    /// Stops the program if a number doesn't fit the other type of its width: a signed one below 0, or an unsigned
    /// one past the largest signed. Where it fits, the register is the same.
    pub fn check_sign_change(&mut self, w: Width, n: Reg) {
        let site = self.site(Trap::Convert);
        self.tbnz(n, w.bits() - 1, site);
    }

    /// Stops the program unless `index` is less than `len`. Both are 64 bits, so an index below 0 is past any length.
    pub fn check_bounds(&mut self, index: Reg, len: Operand) {
        self.cmp(Int::U64, index, len);
        self.trap_if(Cond::Hs, Trap::Bounds);
    }

    /// Calls `Rt::AllocArray`, which has its arguments in place. Without the memory, the program stops.
    pub fn alloc_array(&mut self) {
        self.call_runtime(Rt::AllocArray);
        self.trap_if_zero(W64, X0, Trap::Memory);
    }

    // The end.

    /// Ends the body: with the epilogue if there is a return, and never by running on into what follows.
    fn end_body(&mut self) {
        let last = self.at().saturating_sub(4);
        let row = self.labels.get(self.exit.0 as usize).copied();
        let newest = row.and_then(|row| self.uses.get(row.uses as usize)).copied();
        if let Some(u) = newest.filter(|u| u.at == last && self.bound <= last) {
            // The body ends with `ret`'s branch to what comes next. It isn't needed.
            self.code.truncate(last as usize);
            if let Some(row) = self.labels.get_mut(self.exit.0 as usize) {
                row.uses = u.next;
            }
            self.waiting -= 1;
            // A mark put after it is the epilogue's.
            if let Some(m) = self.marks.last().copied().filter(|m| m.code > last) {
                self.marks.pop();
                self.mark(m.source, m.of);
            }
        } else if self.bound > last || !self.word_at(last).is_some_and(Inst::ends) || self.code.len() == ROOM {
            self.put(brk(0));
        }
    }

    fn align(&mut self) {
        self.code.resize(self.code.len().next_multiple_of(4), 0);
    }

    /// The code of failed checks. For each kind and definition there is one call of the runtime, with the
    /// definition's name, which all places of that kind share: each is a constant, the place, and a branch. The name
    /// stands before the first call that needs it: a length in 4 bytes, and the text. The kinds and definitions come
    /// in the order of their first place.
    ///
    /// From `SORT_SITES` places on, they are sorted into those groups, so the time grows with their number and its
    /// logarithm: a search for each group's places, as `end_few_sites` does, would grow with its square once many
    /// definitions are inlined into one function.
    fn end_sites(&mut self, store: &Artifacts) {
        if self.sites.len() < SORT_SITES {
            self.end_few_sites(store);
            return;
        }
        let (mut order, mut groups) = (std::mem::take(&mut self.order), std::mem::take(&mut self.groups));
        let sites = &self.sites;
        order.clear();
        order.extend(0..u32::try_from(sites.len()).unwrap_or(u32::MAX));
        order.sort_unstable_by_key(|&i| sites.get(i as usize).map(|s| (s.trap, s.of, i)));
        groups.clear();
        for (at, pair) in order.iter().enumerate() {
            let site = |i: &u32| sites.get(*i as usize).map(|s| (s.trap, s.of));
            if at == 0 || order.get(at - 1).and_then(site) != site(pair) {
                groups.push((*pair, at, at));
            }
            if let Some(last) = groups.last_mut() {
                last.2 = at + 1;
            }
        }
        groups.sort_unstable();
        for &(_, start, end) in &groups {
            let (mut shared, mut call) = (self.exit, 0);
            for (n, &i) in order.get(start..end).unwrap_or(&[]).iter().enumerate() {
                let Some(&s) = self.sites.get(i as usize) else { continue };
                if n == 0 {
                    (shared, call) = self.first_site(store, s);
                } else {
                    self.other_site(s, shared, call, n == 1);
                }
            }
        }
        (self.order, self.groups) = (order, groups);
    }

    /// `end_sites` for a few places: for each kind and definition, its places are searched for among the rest.
    fn end_few_sites(&mut self, store: &Artifacts) {
        for i in 0..self.sites.len() {
            let Some(&first) = self.sites.get(i).filter(|s| !s.grouped) else { continue };
            let (shared, call) = self.first_site(store, first);
            let mut alone = true;
            for k in i + 1..self.sites.len() {
                let Some(s) = self.sites.get_mut(k).filter(|s| (s.trap, s.of) == (first.trap, first.of)) else { continue };
                s.grouped = true;
                let s = *s;
                self.other_site(s, shared, call, alone);
                alone = false;
            }
        }
    }

    /// A place after the first of its kind and definition, which goes back to its call.
    fn other_site(&mut self, s: Site, shared: Label, call: u32, second: bool) {
        if second {
            // A stack trace can't tell the places apart that share the call, so it isn't given one of them.
            self.marks.push(SourceMark { code: call, source: 0, of: s.of });
        }
        self.bind(s.label);
        self.mark(s.source, s.of);
        self.constant(if s.trap == Trap::Message { X3 } else { X1 }, s.source.into());
        self.b(shared);
    }

    /// The first place of a kind and definition, and the call that the others go back to, which is here already,
    /// so none is run into: its label, and where the call is.
    fn first_site(&mut self, store: &Artifacts, first: Site) -> (Label, u32) {
        let (trap, of) = (first.trap, first.of);
        let name = self.name(store, of);
        let (to, place) = if trap == Trap::Message { (X2, X3) } else { (X0, X1) };
        self.bind(first.label);
        self.mark(first.source, of);
        self.constant(place, first.source.into());
        let shared = self.label();
        self.bind(shared);
        let call = self.at();
        self.put_fitting(adr(to, i64::from(name) - i64::from(call)));
        self.call_runtime(trap.function());
        (shared, call)
    }

    /// Where a definition's name is, near enough for `adr`. Writes it here if it isn't yet.
    fn name(&mut self, store: &Artifacts, of: SymbolId) -> u32 {
        let at = self.at();
        let there = if self.sites.len() < SORT_SITES {
            self.names.iter().rev().find(|(symbol, _)| *symbol == of).map(|&(_, there)| there)
        } else {
            self.named.get(&of).copied()
        };
        if let Some(there) = there.filter(|there| at - there < 0xf_ff00) {
            return there;
        }
        // Another store's symbol has no name here, and `push` refuses the function for it.
        let name = u32::try_from(of.index()).ok().filter(|_| of.store() == store.number());
        let name = name.and_then(|i| store.symbols().name(i)).unwrap_or_default();
        self.code.extend_from_slice(&u32::try_from(name.len()).unwrap_or(0).to_le_bytes());
        self.code.extend_from_slice(name);
        self.align();
        if self.sites.len() < SORT_SITES {
            self.names.push((of, at));
        } else {
            self.named.insert(of, at);
        }
        at
    }

    fn end_data(&mut self) {
        for i in 0..self.data.len() {
            let Some(&Data { label, start, end }) = self.data.get(i) else { return };
            self.bind(label);
            self.code.extend_from_slice(self.pool.get(start..end).unwrap_or(&[]));
            self.align();
        }
    }

    fn finish(&mut self, store: &mut Artifacts, symbol: SymbolId) -> Result<ArtifactId, AsmError> {
        let bad = || AsmError::Frame;
        let frame = self.slots.frame(self.saved);
        self.end_body();
        let mut epilogue = None;
        if self.returns {
            self.bind(self.exit);
            let (code, start) = frame.epilogue();
            let start = self.code.len() + 4 * start;
            code.get().ok_or_else(bad)?.iter().for_each(|i| self.put(*i));
            epilogue = Some((start, self.code.len()));
        }
        self.end_data();
        self.end_sites(store);
        if let Some(e) = self.error {
            return Err(e);
        }
        if self.waiting > 0 {
            return Err(AsmError::Label);
        }

        let (code, frame_at) = frame.prologue(self.page);
        let code = code.get().ok_or_else(bad)?;
        let start = ROOM.checked_sub(4 * code.len()).ok_or_else(bad)?;
        for (to, i) in self.code.get_mut(start..ROOM).ok_or_else(bad)?.as_chunks_mut().0.iter_mut().zip(code) {
            *to = i.word().to_le_bytes();
        }
        let from_start = |at: usize| u32::try_from(at.saturating_sub(start)).map_err(|_| AsmError::TooLarge);
        let first = u32::try_from(start).map_err(|_| AsmError::TooLarge)?;
        self.relocs.iter_mut().for_each(|r| r.offset -= first);
        self.marks.iter_mut().for_each(|m| m.code = m.code.saturating_sub(first));
        let epilogue = match epilogue {
            Some((start, end)) => Some(Epilogue { start: from_start(start)?, end: from_start(end)? }),
            None => None,
        };
        Ok(store.push(Artifact {
            symbol,
            kind: ArtifactKind::Code,
            align: 4,
            bytes: self.code.get(start..).ok_or_else(bad)?,
            relocs: &self.relocs,
            bindings: &[],
            source_map: &self.marks,
            prologue: Some(Prologue { frame_at: from_start(start + 4 * frame_at)?, end: from_start(ROOM)?, saved: frame.saved }),
            epilogues: epilogue.as_slice(),
            frame_size: frame.size(),
            calls_indirectly: self.calls_indirectly,
        })?)
    }
}

impl Int {
    /// Whether `imm` is a number of this type, as `Operand::Imm` has it.
    fn holds(self, imm: u64) -> bool {
        match (self.width, self.signed) {
            (W64, _) => true,
            (W32, true) => i32::try_from(imm.cast_signed()).is_ok(),
            (W32, false) => u32::try_from(imm).is_ok(),
        }
    }

    /// The number as the register has it.
    fn bits(self, imm: u64) -> u64 {
        if self.width == W32 { imm & 0xffff_ffff } else { imm }
    }
}

/// Why a function wasn't made. Each is a mistake in what the emitter asked for, except `TooLarge` and `Artifact`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsmError {
    /// An operand doesn't fit its instruction.
    Operand,
    /// A label that is bound twice, or used and never bound, or another function's.
    Label,
    /// More than 1 GiB of slots, an alignment over 16, a slot released twice or not this function's, room for
    /// arguments after the first slot, a register that isn't callee-saved, or a page size that can't be.
    Frame,
    /// Both x16 and x17 are operands where a third register is needed.
    Scratch,
    /// A conditional branch doesn't reach. `function` answers it by itself.
    TooFar,
    /// A branch would have to go further than 128 MiB, or an address in the function than 1 MiB.
    TooLarge,
    Artifact(ArtifactError),
}

impl From<ArtifactError> for AsmError {
    fn from(e: ArtifactError) -> Self {
        Self::Artifact(e)
    }
}

impl fmt::Display for AsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Operand => "an operand doesn't fit its instruction",
            Self::Label => "a label is bound twice, never bound or not this function's",
            Self::Frame => "a frame can't be as asked for",
            Self::Scratch => "x16 and x17 are both in use",
            Self::TooFar => "a branch doesn't reach its label",
            Self::TooLarge => "a function is too large for its branches",
            Self::Artifact(e) => return e.fmt(f),
        })
    }
}

impl std::error::Error for AsmError {}
