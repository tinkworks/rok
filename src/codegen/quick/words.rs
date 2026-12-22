//! Where values and locals are. A value is one or two words, each on its own in a register, in the frame or known.
//!
//! - **x9 to x15** are for values. When none is free, the value that was made first goes to the frame, because the last
//!   one made is most often used first.
//! - **x0 to x7** are for locals that are gone at the next call, a parameter in the register it came in; **x19 to x28**
//!   for the others, and for more of the first.
//! - **x16 and x17** hold something only within a few instructions written here with `put`: the assembler uses them too.
//!
//! Before a region opens, all values that wait are put in the frame. So every way out of it finds them there.

use super::call::Argument;
use super::convention::Pass;
use super::{Emit, Error, Shape};
use crate::artifact::SymbolId;
use crate::codegen::arm64::asm::{Label, Operand as By, Slot};
use crate::codegen::arm64::encode::{Load, Store, W64, mov};
use crate::codegen::arm64::reg::{FP, Reg, RegSp, RegZr, SP, X0, X1, X17, ZR};
use crate::mir::{InstId, LocalId, Op, Operand, Use};

/// What an address counts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// The stack pointer.
    Stack,
    In(Reg),
}

impl Base {
    /// What the caller put on the stack is from here on, after the frame record.
    pub(super) const CALLER: Self = Self::In(FP);
    pub(super) const RECORD: i64 = 16;
}

impl From<Base> for RegSp {
    fn from(b: Base) -> Self {
        match b {
            Base::Stack => SP,
            Base::In(r) => r.into(),
        }
    }
}

/// One word of a value.
#[derive(Clone, Copy, Debug)]
pub(super) enum Word {
    /// In a register of its own, one of x9 to x15.
    Own(Reg),
    /// In a register that is a local's, or already where the next operation wants it.
    Shared(Reg),
    Number(u64),
    /// The address of a string.
    Text(SymbolId),
    /// In the frame, until the operation that uses it is done.
    Memory(Base, i32, Load),
    /// In a slot of its own.
    Spilled(Slot),
}

impl Word {
    /// A frame is at most 1 GiB, so an offset in it always fits; the assembler refuses a larger one.
    pub(super) fn memory(base: Base, at: i64, what: Load) -> Self {
        Self::Memory(base, i32::try_from(at).unwrap_or(i32::MAX), what)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Val {
    pub(super) first: Word,
    pub(super) second: Option<Word>,
}

/// Where a local is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Register(Reg),
    /// An address and a length.
    Registers(Reg, Reg),
    /// This far from the stack pointer, or, if the caller put a parameter there, from the frame pointer.
    Memory(Base, i64),
    /// At the address in this register: a parameter larger than two words.
    Behind(Reg),
    /// At the address that is there.
    BehindMemory(Base, i64),
}

/// Where the result of an operation goes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Goal {
    pub(super) reg: Reg,
    /// `None` if it is a local that the next operation would have set.
    word: Option<Word>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Region {
    pub(super) opener: InstId,
    /// Of a loop its start; of an `if` or an exit, where to go if it isn't taken.
    pub(super) other: Label,
    pub(super) end: Label,
    /// How many locals were live when it began.
    pub(super) locals: usize,
    /// And how many values waited.
    pub(super) waiting: usize,
}

/// A call whose exits are being handled.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pending {
    pub(super) call: InstId,
    /// Where the call goes on if it returned.
    pub(super) returned: Label,
    pub(super) exits: usize,
    /// Where its result is until then, if not where it is wanted, or what an exit carries.
    pub(super) result: Option<Slot>,
}

/// What the pass knows at an operation. The buffers stay from function to function.
#[derive(Debug, Default)]
pub(super) struct State {
    /// The next operation to do.
    pub(super) next: usize,
    /// Registers that are free, by number: for values, for locals until a call, and for locals across calls.
    values: u32,
    /// Registers for values that aren't to be used, by number: a test takes some away.
    #[cfg(test)]
    pub(super) without: u32,
    short: u32,
    long: u32,
    /// Registers of values that this operation uses, free when it is done.
    held: u32,
    /// The same for slots.
    dropped: Vec<Slot>,
    pub(super) known: Known,
    /// Values that weren't used yet, the oldest first.
    waiting: Vec<(InstId, Val)>,
    /// Of every local so far, dead ones too.
    pub(super) homes: Vec<Home>,
    /// The locals that are live, and the slot of each that has one.
    pub(super) locals: Vec<(LocalId, Option<Slot>)>,
    pub(super) regions: Vec<Region>,
    pub(super) pending: Vec<Pending>,
    /// Where the caller wants a result that is returned in memory: the address is in this slot.
    pub(super) result: Option<Slot>,
    /// The arguments of a call, and where they go.
    pub(super) arguments: Vec<(Argument, Pass, u64)>,
}

/// What was worked out from locals in registers, and so stays true until one of those changes: a repeated check or
/// address costs nothing. It is forgotten where another way joins, and at the start of a loop.
#[derive(Debug, Default)]
pub(super) struct Known {
    /// Registers that are below a length: that of a slice, or a number.
    pub(super) checked: Vec<(Reg, By)>,
    /// Addresses of elements, the newest first. Their registers are the first to make room.
    elements: [Option<(Element, Reg)>; 2],
    /// Those registers, by number.
    registers: u32,
}

/// What the address of an element is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Element {
    pub(super) base: Base,
    pub(super) index: Reg,
    pub(super) size: u64,
}

impl Known {
    /// Checks that are remembered. A search has to stay cheaper than what it saves.
    const CHECKS: usize = 8;

    fn clear(&mut self) {
        self.checked.clear();
        self.elements = [None; 2];
        self.registers = 0;
    }

    fn is_empty(&self) -> bool {
        self.checked.is_empty() && self.registers == 0
    }

    /// Whether the check was made before. If not, it is from now on.
    pub(super) fn check(&mut self, index: Reg, len: By) -> bool {
        if !stays(index) || matches!(len, By::Reg(r) if !stays(r)) {
            return false;
        }
        let known = self.checked.contains(&(index, len));
        if !known && self.checked.len() < Self::CHECKS {
            self.checked.push((index, len));
        }
        known
    }
}

/// Whether a register is a local's, or the frame's, and not a value's.
pub(super) fn stays(r: Reg) -> bool {
    VALUES & bit(r) == 0
}

const VALUES: u32 = 0x7f << 9;
const SHORT: u32 = 0xff;
const LONG: u32 = 0x3ff << 19;

fn bit(r: Reg) -> u32 {
    1 << r.number()
}

/// The lowest of a set, taken out.
fn pop(free: &mut u32) -> Option<Reg> {
    let r = Reg::new(u8::try_from(free.trailing_zeros()).ok()?)?;
    *free &= free.wrapping_sub(1);
    Some(r)
}

impl State {
    pub(super) fn clear(&mut self) {
        (self.values, self.short, self.long, self.held) = (VALUES, SHORT, LONG, 0);
        #[cfg(test)]
        {
            self.values &= !self.without;
        }
        self.dropped.clear();
        self.known.clear();
        self.waiting.clear();
        self.homes.clear();
        self.locals.clear();
        self.regions.clear();
        self.pending.clear();
        self.result = None;
        self.next = 0;
    }

    /// A parameter came in this register, and stays in it.
    pub(super) fn occupy(&mut self, r: Reg) {
        self.short &= !bit(r);
    }

    /// What came in this register is elsewhere now.
    pub(super) fn vacate(&mut self, r: Reg) {
        self.short |= bit(r);
    }

    /// Whether two are free that keep their content across calls.
    pub(super) fn two_long(&self) -> bool {
        self.long.count_ones() >= 2
    }

    /// What is held so far, to give back only what comes later.
    pub(super) fn holding(&self) -> u32 {
        self.held
    }

    pub(super) fn release_since(&mut self, before: u32) {
        self.values |= self.held & !before & !self.known.registers;
        self.held &= before;
    }

    /// Gives a register back early, if this operation holds it.
    pub(super) fn release(&mut self, r: Reg) {
        self.values |= self.held & bit(r) & !self.known.registers;
        self.held &= !bit(r);
    }

    /// Where the element was found before, if its address is still there. The operation holds it then.
    pub(super) fn found(&mut self, e: Element) -> Option<Reg> {
        let r = self.known.elements.iter().flatten().find(|(known, _)| *known == e)?.1;
        self.held |= bit(r);
        Some(r)
    }

    /// The operation holds `r`, which has the element's address. It stays there for later ones.
    pub(super) fn remember(&mut self, e: Element, r: Reg) {
        let [newer, older] = self.known.elements;
        self.known.elements = [Some((e, r)), newer];
        self.known.registers |= bit(r);
        self.give_up(older);
    }

    /// An address that is no longer known leaves its register, now or when the operation is done with it.
    fn give_up(&mut self, known: Option<(Element, Reg)>) {
        if let Some((_, r)) = known {
            self.known.registers &= !bit(r);
            self.values |= bit(r) & !self.held;
        }
    }

    /// Forgets the addresses that `which` says: before a call, all, since their registers are lost.
    pub(super) fn forget_elements(&mut self, which: impl Fn(&Element, Reg) -> bool) {
        if self.known.registers == 0 {
            return;
        }
        for i in 0..self.known.elements.len() {
            if self.known.elements[i].is_some_and(|(e, r)| which(&e, r)) {
                let known = self.known.elements[i].take();
                self.give_up(known);
            }
        }
    }

    /// Code from here on is reached in more ways than one, or again.
    pub(super) fn forget_known(&mut self) {
        self.known.checked.clear();
        self.forget_elements(|_, _| true);
    }

    /// A local's register changes.
    fn changes(&mut self, r: Reg) {
        self.known.checked.retain(|&(index, len)| index != r && len != By::Reg(r));
        self.forget_elements(|e, _| e.base == Base::In(r) || e.index == r);
    }

    /// A register that keeps its content across calls.
    pub(super) fn long(&mut self) -> Option<Reg> {
        pop(&mut self.long)
    }
}

impl Emit<'_, '_> {
    /// The operation is done with what it used.
    pub(super) fn done(&mut self) {
        self.s.release_since(0);
        while let Some(slot) = self.s.dropped.pop() {
            self.a.release(slot);
        }
    }

    // Registers.

    /// A register for a value. If there is none, the value that waits the longest makes room.
    pub(super) fn alloc(&mut self) -> Reg {
        if self.s.values == 0 {
            let held = self.s.held;
            self.s.forget_elements(|_, r| held & bit(r) == 0);
        }
        if self.s.values == 0 {
            let oldest = |v: &(InstId, Val)| matches!(v.1.first, Word::Own(_)) || matches!(v.1.second, Some(Word::Own(_)));
            match self.s.waiting.iter().position(oldest) {
                Some(i) => self.spill(i, false),
                // `place` says why there is always one.
                None => self.fail(Error::Registers),
            }
        }
        pop(&mut self.s.values).unwrap_or(X17)
    }

    /// Makes room for this many registers now, so that no value goes to the frame in the middle of a loop: it would go
    /// there again in each turn, when its register has something else.
    pub(super) fn reserve(&mut self, registers: u32) {
        let mut taken = 0;
        while self.s.values.count_ones() < registers {
            let r = self.alloc();
            if self.error.is_some() {
                return;
            }
            taken |= bit(r);
            if taken.count_ones() >= registers {
                break;
            }
        }
        self.s.values |= taken;
    }

    /// A register until the operation is done.
    pub(super) fn temp(&mut self) -> Reg {
        let r = self.alloc();
        self.s.held |= bit(r) & VALUES;
        r
    }

    /// Puts a waiting value in the frame. `shared`: also what is in a local's register.
    fn spill(&mut self, i: usize, shared: bool) {
        let Some((_, mut v)) = self.s.waiting.get(i).copied() else { return };
        for w in std::iter::once(&mut v.first).chain(v.second.as_mut()) {
            let r = match *w {
                Word::Own(r) => r,
                Word::Shared(r) if shared => r,
                _ => continue,
            };
            let slot = self.a.slot(8, 8);
            self.a.store(Store::B64, r, SP, slot.offset());
            if matches!(w, Word::Own(_)) {
                self.s.values |= bit(r);
            }
            *w = Word::Spilled(slot);
        }
        self.s.waiting[i].1 = v;
    }

    /// Puts all that waits in the frame: before a call, which loses registers, or, with what is in locals' registers
    /// too, before a region.
    pub(super) fn spill_all(&mut self, shared: bool) {
        for i in 0..self.s.waiting.len() {
            self.spill(i, shared);
        }
    }

    /// How many values wait.
    pub(super) fn waiting(&self) -> usize {
        self.s.waiting.len()
    }

    /// The region they were made in was left without using them.
    pub(super) fn forget(&mut self, keep: usize) {
        while self.s.waiting.len() > keep {
            let Some((_, v)) = self.s.waiting.pop() else { return };
            for w in std::iter::once(v.first).chain(v.second) {
                match w {
                    Word::Own(r) => self.s.values |= bit(r),
                    Word::Spilled(slot) => self.a.release(slot),
                    _ => {}
                }
            }
        }
    }

    // Values.

    /// Uses up an operand that is a value.
    pub(super) fn take(&mut self, o: Operand) -> Val {
        match o.get() {
            Use::Value(id) => {
                // Nearly always the last.
                let last = self.s.waiting.pop_if(|w| w.0 == id);
                let older = |s: &mut State| Some(s.waiting.remove(s.waiting.iter().rposition(|w| w.0 == id)?));
                let Some((_, v)) = last.or_else(|| older(self.s)) else {
                    self.fail(Error::Unsupported("MIR that isn't valid"));
                    return Val { first: Word::Number(0), second: None };
                };
                Val { first: self.hold(v.first), second: v.second.map(|w| self.hold(w)) }
            }
            Use::Copy(l) | Use::Move(l) => self.local(l),
            Use::Const(c) => {
                let c = self.body.consts[c.index()];
                match self.shape(c.ty) {
                    Shape::One(n) => Val { first: Word::Number(n.widen(c.bits)), second: None },
                    _ => self.text(c.bits),
                }
            }
        }
    }

    /// A word of a value that waited is this operation's now.
    fn hold(&mut self, w: Word) -> Word {
        match w {
            Word::Own(r) => {
                self.s.held |= bit(r);
                w
            }
            Word::Spilled(slot) => {
                self.s.dropped.push(slot);
                Word::memory(Base::Stack, slot.offset(), Load::U64)
            }
            _ => w,
        }
    }

    fn text(&mut self, i: u64) -> Val {
        let text = usize::try_from(i).ok().and_then(|i| self.body.strings.get(i)).map_or("", |s| s);
        let first = match self.store.constant(text.as_bytes(), 1) {
            Ok((symbol, _)) => Word::Text(symbol),
            Err(e) => {
                self.fail(e.into());
                Word::Number(0)
            }
        };
        Val { first, second: Some(Word::Number(text.len() as u64)) }
    }

    /// What a local that is a value holds.
    pub(super) fn local(&mut self, l: LocalId) -> Val {
        match self.s.homes[l.index()] {
            Home::Register(r) => Val { first: Word::Shared(r), second: None },
            Home::Registers(r, s) => Val { first: Word::Shared(r), second: Some(Word::Shared(s)) },
            Home::Memory(base, at) => match self.shape(self.local_ty(l)) {
                Shape::One(n) => Val { first: Word::memory(base, at, n.load()), second: None },
                _ => Val { first: Word::memory(base, at, Load::U64), second: Some(Word::memory(base, at + 8, Load::U64)) },
            },
            Home::Behind(_) | Home::BehindMemory(..) => {
                self.fail(Error::Unsupported("MIR that isn't valid"));
                Val { first: Word::Number(0), second: None }
            }
        }
    }

    /// The word in a register, until the operation is done.
    pub(super) fn reg(&mut self, w: Word) -> Reg {
        match w {
            Word::Own(r) | Word::Shared(r) => r,
            _ => {
                let r = self.temp();
                self.put_in(r, w);
                r
            }
        }
    }

    /// The same, or the zero register.
    pub(super) fn reg_or_zero(&mut self, w: Word) -> RegZr {
        if let Word::Number(0) = w { ZR } else { self.reg(w).into() }
    }

    /// Puts the word in a register.
    pub(super) fn put_in(&mut self, d: Reg, w: Word) {
        match w {
            Word::Own(r) | Word::Shared(r) if r == d => {}
            Word::Own(r) | Word::Shared(r) => self.a.put(mov(W64, d, r)),
            Word::Number(n) => self.a.constant(d, n),
            Word::Text(symbol) => self.a.address(d, symbol, 0),
            Word::Memory(base, at, what) => self.a.load(what, d, base, at.into()),
            Word::Spilled(slot) => self.a.load(Load::U64, d, SP, slot.offset()),
        }
    }

    /// Puts a value in two registers, each of which the other word may be in.
    pub(super) fn put_both(&mut self, d: (Reg, Reg), v: Val) {
        let is = |w: Word, r: Reg| matches!(w, Word::Own(s) | Word::Shared(s) if s == r);
        let Some(second) = v.second else { return self.put_in(d.0, v.first) };
        if !is(second, d.0) {
            self.put_in(d.0, v.first);
            self.put_in(d.1, second);
        } else if !is(v.first, d.1) {
            self.put_in(d.1, second);
            self.put_in(d.0, v.first);
        } else {
            self.a.put(mov(W64, X17, d.1));
            self.a.put(mov(W64, d.1, d.0));
            self.a.put(mov(W64, d.0, X17));
        }
    }

    /// Takes a word over into a value that waits: what this operation holds isn't given back, and what is in memory,
    /// which may change, is read.
    pub(super) fn keep(&mut self, w: Word) -> Word {
        match w {
            Word::Own(r) => {
                self.s.held &= !bit(r);
                w
            }
            Word::Memory(..) | Word::Spilled(_) => {
                let r = self.alloc();
                self.put_in(r, w);
                Word::Own(r)
            }
            Word::Shared(_) | Word::Number(_) | Word::Text(_) => w,
        }
    }

    /// `keep`, of a word that is in this register already.
    pub(super) fn keep_reg(&mut self, w: Word, r: Reg) -> Word {
        match w {
            Word::Memory(..) => self.keep(Word::Own(r)),
            _ => self.keep(w),
        }
    }

    /// What the operation gives.
    pub(super) fn give(&mut self, id: InstId, first: Word, second: Option<Word>) {
        self.s.waiting.push((id, Val { first, second }));
    }

    /// Where the one word that `id` gives should go: straight to where the next operation wants it, if that is all it
    /// does with it. The operands are in registers by now, and are given back: so what is written there may be one of them,
    /// and a sequence that needs them later mustn't write it early.
    pub(super) fn goal(&mut self, id: InstId) -> Goal {
        let mine = |o: Operand| o.get() == Use::Value(id);
        match self.body.insts.get(self.s.next).map(|i| i.op) {
            Some(Op::Set { to, value }) if mine(value) => {
                if let Home::Register(reg) = self.s.homes[to.index()] {
                    self.detach(to);
                    self.s.next += 1;
                    self.done();
                    return Goal { reg, word: None };
                }
            }
            Some(Op::Return { value: Some(value) } | Op::Exit { value: Some(value), .. }) if mine(value) => {
                self.done();
                return Goal { reg: X0, word: Some(Word::Shared(X0)) };
            }
            Some(Op::Call { callee, args } | Op::CallInto { callee, args, .. }) => {
                if let Some(reg) = self.argument(callee, args, id) {
                    self.done();
                    return Goal { reg, word: Some(Word::Shared(reg)) };
                }
            }
            _ => {}
        }
        self.done();
        let reg = self.alloc();
        Goal { reg, word: Some(Word::Own(reg)) }
    }

    /// The goal has the result now.
    pub(super) fn reached(&mut self, id: InstId, goal: Goal) {
        if let Some(word) = goal.word {
            self.give(id, word, None);
        }
    }

    // Locals.

    pub(super) fn live(&mut self, l: LocalId) {
        let local = self.body.locals[l.index()];
        let shape = self.shape(local.ty);
        let mut slot = None;
        let one = |e: &mut Self| {
            let short = if local.crosses_call { None } else { pop(&mut e.s.short) };
            let r = short.or_else(|| pop(&mut e.s.long));
            if let Some(r) = r.filter(|r| r.number() >= 19) {
                e.a.save(r);
            }
            r
        };
        let home = match shape {
            Shape::One(_) if !local.addressed => one(self).map(Home::Register),
            Shape::Two if !local.addressed => {
                let first = one(self);
                let second = first.and_then(|_| one(self));
                if let (Some(r), None) = (first, second) {
                    self.free(r);
                }
                first.zip(second).map(|(r, s)| Home::Registers(r, s))
            }
            _ => None,
        };
        let home = home.unwrap_or_else(|| {
            let size = self.size(local.ty);
            let s = self.room(size);
            slot = Some(s);
            Home::Memory(Base::Stack, s.offset())
        });
        self.s.homes.push(home);
        self.s.locals.push((l, slot));
    }

    /// A slot for this many bytes. It has whole words, so that one can be read or written at its end.
    pub(super) fn room(&mut self, size: u64) -> Slot {
        if let Some(size) = u32::try_from(size).ok().and_then(|s| s.max(1).checked_next_multiple_of(8)) {
            return self.a.slot(size, 8);
        }
        self.fail(Error::TooLarge);
        self.a.slot(8, 8)
    }

    fn free(&mut self, r: Reg) {
        if r.number() < 8 {
            self.s.short |= bit(r);
        } else {
            self.s.long |= bit(r);
        }
    }

    /// Before a local's registers change: a value that is still there gets a register of its own.
    pub(super) fn detach(&mut self, l: LocalId) {
        let (first, other) = match self.s.homes[l.index()] {
            Home::Register(r) => (r, None),
            Home::Registers(r, s) => (r, Some(s)),
            _ => return,
        };
        if !self.s.known.is_empty() {
            self.s.changes(first);
            if let Some(other) = other {
                self.s.changes(other);
            }
        }
        for i in 0..self.s.waiting.len() {
            for second in [false, true] {
                // Read again each time: making room may have moved it.
                let v = self.s.waiting[i].1;
                let w = if second { v.second } else { Some(v.first) };
                let Some(Word::Shared(from)) = w.filter(|w| matches!(w, Word::Shared(x) if *x == first || Some(*x) == other)) else {
                    continue;
                };
                let d = self.alloc();
                self.a.put(mov(W64, d, from));
                let v = &mut self.s.waiting[i].1;
                if second {
                    v.second = Some(Word::Own(d));
                } else {
                    v.first = Word::Own(d);
                }
            }
        }
    }

    /// Ends the locals but for the first `keep`.
    pub(super) fn end_locals(&mut self, keep: usize) {
        while self.s.locals.len() > keep {
            let Some((l, slot)) = self.s.locals.pop() else { return };
            match self.s.homes[l.index()] {
                Home::Register(r) | Home::Behind(r) => self.free(r),
                Home::Registers(r, s) => {
                    self.free(r);
                    self.free(s);
                }
                Home::Memory(..) | Home::BehindMemory(..) => {}
            }
            if let Some(slot) = slot {
                self.a.release(slot);
            }
        }
    }

    pub(super) fn set(&mut self, to: LocalId, value: Operand) {
        let memory = matches!(self.s.homes[to.index()], Home::Memory(..) | Home::Behind(_) | Home::BehindMemory(..));
        if memory && let Some(from) = self.whole(value) {
            let size = self.size(self.local_ty(to));
            let (to, from) = (self.home(to), self.home(from));
            return self.move_bytes(to, from, size);
        }
        let v = self.take(value);
        self.set_words(to, v);
    }

    /// Writes a value to a whole local.
    pub(super) fn set_words(&mut self, to: LocalId, v: Val) {
        match self.s.homes[to.index()] {
            Home::Register(r) => {
                self.detach(to);
                self.put_in(r, v.first);
            }
            Home::Registers(r, s) => {
                self.detach(to);
                self.put_both((r, s), v);
            }
            _ => {
                let at = self.home(to);
                self.store_words(at, self.shape(self.local_ty(to)), v);
            }
        }
    }

    /// Two registers of their own for a value of two words that a call gives.
    pub(super) fn give_pair(&mut self, id: InstId) {
        let (r, s) = (self.alloc(), self.alloc());
        self.a.put(mov(W64, r, X0));
        self.a.put(mov(W64, s, X1));
        self.give(id, Word::Own(r), Some(Word::Own(s)));
    }
}
