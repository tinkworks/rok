//! Calls, and how a function begins.

use super::convention::{ARGUMENTS, EXIT, Pass, Places, RESULT, in_memory};
use super::place::At;
use super::words::{Base, Home, Pending, Val, Word};
use super::{Emit, Error, Shape};
use crate::check::{Ty, TypeKind};
use crate::codegen::arm64::asm::{Int, Operand as By, Slot, Trap};
use crate::codegen::arm64::encode::{Cond, Load, Store, W64, mov};
use crate::codegen::arm64::reg::{Reg, SP, X0, X1, X17};
use crate::codegen::arm64::runtime::Rt;
use crate::mir::{ArgsId, Builtin, CalleeId, InstId, Local, LocalId, Op, Operand, Use};

/// An argument on its way.
enum Argument {
    Value(Val, Shape),
    /// A local that is no value.
    Whole(LocalId),
}

impl Emit<'_, '_> {
    /// The place of the next argument, and its size.
    fn pass(&mut self, places: &mut Places, ty: Ty) -> (Pass, u64) {
        let size = self.size(ty);
        (places.next(size, matches!(self.shape(ty), Shape::One(_))), size)
    }

    /// The start of the function: its parameters go where their locals are.
    pub(super) fn enter(&mut self) {
        let mut most = 0;
        for c in &self.body.callees {
            let mut places = Places::default();
            for &ty in self.body.ty_list(c.params).unwrap_or_default() {
                self.pass(&mut places, ty);
            }
            most = most.max(places.stack());
        }
        self.a.outgoing(most);

        let params = &self.body.locals[..self.body.params as usize];
        let mut places = Places::default();
        let passed: Vec<(Pass, u64)> = params.iter().map(|p| self.pass(&mut places, p.ty)).collect();
        // None of the registers with one is given to another before that is out of it.
        for (p, (pass, _)) in params.iter().zip(&passed) {
            match *pass {
                Pass::Registers(first) => {
                    self.s.occupy(ARGUMENTS[first]);
                    if matches!(self.shape(p.ty), Shape::Two) || matches!(self.shape(p.ty), Shape::Memory) && self.size(p.ty) > 8 {
                        self.s.occupy(ARGUMENTS[first + 1]);
                    }
                }
                Pass::Address(r) => self.s.occupy(ARGUMENTS[r]),
                _ => {}
            }
        }
        if self.body.ret != Ty::UNIT && in_memory(self.size(self.body.ret)) {
            let slot = self.a.slot(8, 8);
            self.a.store(Store::B64, RESULT, SP, slot.offset());
            self.s.result = Some(slot);
        }
        for (i, (p, (pass, size))) in (0..).zip(params.iter().zip(passed)) {
            self.parameter(LocalId(i), p, pass, size);
        }
        self.done();
    }

    fn parameter(&mut self, l: LocalId, p: &Local, pass: Pass, size: u64) {
        let shape = self.shape(p.ty);
        let mut slot = None;
        let home = match pass {
            Pass::Nothing => {
                let s = self.room(0);
                slot = Some(s);
                Home::Memory(Base::Stack, s.offset())
            }
            Pass::Stack(at) => Home::Memory(Base::CALLER, Base::RECORD + i64::from(at)),
            Pass::StackAddress(at) => Home::BehindMemory(Base::CALLER, Base::RECORD + i64::from(at)),
            Pass::Address(r) => match self.settle(ARGUMENTS[r], p.crosses_call) {
                Ok(r) => Home::Behind(r),
                Err(s) => {
                    slot = Some(s);
                    Home::BehindMemory(Base::Stack, s.offset())
                }
            },
            Pass::Registers(first) => {
                let r = ARGUMENTS[first];
                match shape {
                    Shape::One(_) if !p.addressed => match self.settle(r, p.crosses_call) {
                        Ok(r) => Home::Register(r),
                        Err(s) => {
                            slot = Some(s);
                            Home::Memory(Base::Stack, s.offset())
                        }
                    },
                    Shape::Two if !p.addressed && !p.crosses_call => Home::Registers(r, ARGUMENTS[first + 1]),
                    Shape::Two if !p.addressed && self.s.two_long() => {
                        let to = [r, ARGUMENTS[first + 1]].map(|r| self.settle(r, true).unwrap_or(X17));
                        Home::Registers(to[0], to[1])
                    }
                    _ => {
                        let s = self.room(size);
                        slot = Some(s);
                        let at = At { base: Base::Stack, offset: s.offset() };
                        let second = (size > 8).then(|| Word::Shared(ARGUMENTS[first + 1]));
                        let whole = if size > 8 { Shape::Two } else { Shape::One(super::Num::ADDRESS) };
                        self.store_words(at, whole, Val { first: Word::Shared(r), second });
                        self.s.vacate(r);
                        if size > 8 {
                            self.s.vacate(ARGUMENTS[first + 1]);
                        }
                        Home::Memory(at.base, at.offset)
                    }
                }
            }
        };
        self.s.homes.push(home);
        self.s.locals.push((l, slot));
    }

    /// Where a word that came in `r` stays: there, or if it is used after calls in a register they keep, or in a slot.
    fn settle(&mut self, r: Reg, crosses_call: bool) -> Result<Reg, Slot> {
        if !crosses_call {
            return Ok(r);
        }
        self.s.vacate(r);
        if let Some(to) = self.s.long() {
            self.a.save(to);
            self.a.put(mov(W64, to, r));
            return Ok(to);
        }
        let slot = self.a.slot(8, 8);
        self.a.store(Store::B64, r, SP, slot.offset());
        Err(slot)
    }

    /// The register that a call wants this value in, if it is an argument of one word.
    pub(super) fn argument(&mut self, callee: CalleeId, args: ArgsId, id: InstId) -> Option<Reg> {
        let params = self.body.ty_list(self.body.callees[callee.index()].params)?;
        let i = self.body.args(args, params.len())?.iter().position(|a| a.get() == Use::Value(id))?;
        let mut places = Places::default();
        for &ty in params.get(..i)? {
            self.pass(&mut places, ty);
        }
        match self.pass(&mut places, *params.get(i)?).0 {
            Pass::Registers(r) => Some(ARGUMENTS[r]),
            _ => None,
        }
    }

    pub(super) fn call(&mut self, id: InstId, callee: CalleeId, args: ArgsId, to: Option<LocalId>) {
        let c = self.body.callees[callee.index()];
        let params = self.body.ty_list(c.params).unwrap_or_default();
        let args = self.body.args(args, params.len()).unwrap_or_default();
        let mut places = Places::default();
        let mut all = Vec::with_capacity(args.len());
        for (&a, &ty) in args.iter().zip(params) {
            let (pass, size) = self.pass(&mut places, ty);
            all.push((self.taken(a), pass, size));
        }
        self.spill_all(c.exits > 0);
        // First what goes to the stack from registers, then to registers, which frees the others for the copies.
        for (a, pass, size) in &all {
            if let (Pass::Stack(at), a) = (*pass, a) {
                self.pass_on_stack(a, at.into(), *size);
            }
        }
        for (a, pass, size) in &all {
            if let Pass::Registers(first) = *pass {
                let to = (ARGUMENTS[first], ARGUMENTS[(first + 1).min(7)]);
                match *a {
                    Argument::Value(v, _) => self.put_both(to, v),
                    Argument::Whole(l) => {
                        let from = self.home(l);
                        self.words_in(to, from, *size);
                    }
                }
            }
        }
        self.done();
        let mut copies = Vec::new();
        for (a, pass, size) in &all {
            let (Argument::Whole(l), Pass::Address(_) | Pass::StackAddress(_)) = (a, *pass) else { continue };
            let copy = self.room(*size);
            copies.push(copy);
            let from = self.home(*l);
            self.move_bytes(At { base: Base::Stack, offset: copy.offset() }, from, *size);
            match *pass {
                Pass::Address(r) => self.a.slot_address(ARGUMENTS[r], copy),
                Pass::StackAddress(at) => {
                    self.a.slot_address(X17, copy);
                    self.a.store(Store::B64, X17, SP, at.into());
                }
                _ => {}
            }
            self.done();
        }
        let mut result = None;
        if let Some(to) = to
            && in_memory(self.size(c.ret))
        {
            let at = if self.body.locals[to.index()].addressed {
                // The callee may see it through a reference, and may write the result before it is done.
                let size = self.size(c.ret);
                let slot = self.room(size);
                result = Some(slot);
                At { base: Base::Stack, offset: slot.offset() }
            } else {
                self.home(to)
            };
            self.a.add_imm(W64, RESULT, at.base, at.offset);
        }
        match (self.symbols)(self.store, c.def) {
            Ok(symbol) => self.a.call(symbol),
            Err(e) => self.fail(e.into()),
        }
        copies.into_iter().for_each(|s| self.a.release(s));
        self.done();
        if c.exits > 0 {
            let returned = self.a.label();
            self.a.cbz(W64, EXIT, returned);
            self.s.pending.push(Pending { call: id, returned, exits: c.exits, result });
        } else {
            self.results(id, result);
        }
    }

    fn taken(&mut self, a: Operand) -> Argument {
        match self.whole(a) {
            Some(l) => Argument::Whole(l),
            None => {
                let shape = self.shape(self.ty_of(a));
                Argument::Value(self.take(a), shape)
            }
        }
    }

    /// An argument on the stack. No register for values has to be free for it.
    fn pass_on_stack(&mut self, a: &Argument, at: i64, size: u64) {
        let put = |e: &mut Self, w: Word, what: Store, at: i64| {
            let r = if let Word::Own(r) | Word::Shared(r) = w { r } else { X17 };
            e.put_in(r, w);
            e.a.store(what, r, SP, at);
        };
        match *a {
            Argument::Value(v, shape) => {
                let what = if let Shape::One(n) = shape { n.store() } else { Store::B64 };
                put(self, v.first, what, at);
                if let Some(w) = v.second {
                    put(self, w, Store::B64, at + 8);
                }
            }
            Argument::Whole(l) => {
                // Up to two words, so it is in this function's own memory.
                let Home::Memory(base, offset) = self.s.homes[l.index()] else {
                    return self.fail(Error::Unsupported("MIR that isn't valid"));
                };
                put(self, Word::Memory(base, offset, Load::U64), Store::B64, at);
                if size > 8 {
                    put(self, Word::Memory(base, offset + 8, Load::U64), Store::B64, at + 8);
                }
            }
        }
    }

    /// Takes over what the call at `id` returned, right after it. `result`: where it is, if not yet in its local.
    pub(super) fn results(&mut self, id: InstId, result: Option<Slot>) {
        let (callee, to) = match self.body.insts[id.index()].op {
            Op::Call { callee, .. } => (callee, None),
            Op::CallInto { callee, to, .. } => (callee, Some(to)),
            _ => return,
        };
        let ty = self.body.callees[callee.index()].ret;
        if ty == Ty::UNIT {
            return;
        }
        match (self.shape(ty), to) {
            (Shape::One(_), _) => {
                let goal = self.goal(id);
                self.put_in(goal.reg, Word::Shared(X0));
                self.reached(id, goal);
            }
            (Shape::Two, _) => self.give_pair(id),
            (Shape::Memory, Some(to)) => {
                let size = self.size(ty);
                if let Some(slot) = result {
                    let to = self.home(to);
                    self.move_bytes(to, At { base: Base::Stack, offset: slot.offset() }, size);
                    self.a.release(slot);
                }
                if size == 0 || in_memory(size) {
                    return;
                }
                let at = self.home(to);
                if size > 8 {
                    self.store_words(at, Shape::Two, Val { first: Word::Shared(X0), second: Some(Word::Shared(X1)) });
                } else {
                    self.a.store(Store::B64, X0, at.base, at.offset);
                }
            }
            (Shape::Memory, None) => self.fail(Error::Unsupported("MIR that isn't valid")),
        }
    }

    pub(super) fn builtin(&mut self, id: InstId, which: Builtin, ty: Ty, args: ArgsId) {
        let Some(&arg) = self.body.args(args, which.arity()).and_then(|a| a.first()) else { return };
        let from = self.shape(self.ty_of(arg));
        let v = self.take(arg);
        self.spill_all(false);
        match which {
            Builtin::Print => {
                self.put_both((X0, X1), v);
                self.a.call_runtime(Rt::Print);
            }
            Builtin::PrintI64 => {
                self.put_in(X0, v.first);
                self.a.call_runtime(Rt::PrintI64);
            }
            Builtin::AllocArray => {
                let mut size = 0;
                if let TypeKind::Ref { to, .. } = self.body.types.kind(ty)
                    && let TypeKind::Slice { elem } = self.body.types.kind(to)
                {
                    size = self.size(elem);
                }
                self.put_in(X0, v.first);
                // The length is wanted after the call too.
                let len = match v.first {
                    Word::Number(n) => Word::Number(n),
                    Word::Shared(r) if r.number() >= 19 => Word::Shared(r),
                    _ => {
                        let slot = self.a.slot(8, 8);
                        self.a.store(Store::B64, X0, SP, slot.offset());
                        Word::Spilled(slot)
                    }
                };
                if size == 0 && matches!(from, Shape::One(n) if n.is_signed()) {
                    // Else the size says so: it is over what there can be.
                    self.a.cmp(Int::I64, X0, By::Imm(0));
                    self.a.trap_if(Cond::Lt, Trap::Memory);
                }
                self.a.constant(X1, size);
                self.a.alloc_array();
                self.done();
                let r = self.alloc();
                self.a.put(mov(W64, r, X0));
                self.give(id, Word::Own(r), Some(len));
            }
        }
    }
}
