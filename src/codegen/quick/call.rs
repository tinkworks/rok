//! Calls, and how a function begins.

use super::convention::{ARGUMENTS, EXIT, Pass, Places, RESULT, in_memory};
use super::place::At;
use super::words::{Base, Home, Pending, Val, Word};
use super::{Emit, Error, Shape};
use crate::check::{Ty, TypeKind};
use crate::codegen::arm64::asm::{Int, Operand as By, Slot, Trap};
use crate::codegen::arm64::encode::{Cond, Load, Store, W64, mov};
use crate::codegen::arm64::reg::{Reg, SP, X0, X1, X2, X3, X4, X17};
use crate::codegen::arm64::runtime::{Rt, Shown};
use crate::mir::{ArgsId, Builtin, CalleeId, InstId, List, Local, LocalId, Op, Operand, Use};

/// An argument on its way.
#[derive(Clone, Copy, Debug)]
pub(super) enum Argument {
    Value(Val, Shape),
    /// A local that is no value.
    Whole(LocalId),
}

impl Emit<'_, '_> {
    /// The place of the next argument, how it is kept, and its size.
    fn pass(&mut self, places: &mut Places, ty: Ty) -> (Pass, Shape, u64) {
        let (shape, size) = self.shape_and_size(ty);
        (places.next(size, matches!(shape, Shape::One(_))), shape, size)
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
        if self.memory(self.body.ret, self.body.exits) > 0 {
            let slot = self.a.slot(8, 8);
            self.a.store(Store::B64, RESULT, SP, slot.offset());
            self.s.result = Some(slot);
        }
        let mut places = Places::default();
        for (i, p) in (0..).zip(params) {
            let (pass, shape, size) = self.pass(&mut places, p.ty);
            // What comes in one of these registers stays in it, or goes to memory or a register for longer: so none is
            // written to before it was read.
            if let Pass::Registers(r) | Pass::Address(r) = pass {
                self.s.occupy(ARGUMENTS[r]);
                if size > 8 && matches!(pass, Pass::Registers(_)) {
                    self.s.occupy(ARGUMENTS[r + 1]);
                }
            }
            self.parameter(LocalId(i), p, (pass, shape, size));
        }
        self.done();
    }

    fn parameter(&mut self, l: LocalId, p: &Local, (pass, shape, size): (Pass, Shape, u64)) {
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
        let mut all = std::mem::take(&mut self.s.arguments);
        all.clear();
        for (&a, &ty) in args.iter().zip(params) {
            let (pass, shape, size) = self.pass(&mut places, ty);
            all.push((self.taken(a, shape), pass, size));
        }
        self.spill_all(c.exits.len > 0);
        self.s.forget_elements(|_, _| true);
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
        let most = self.memory(c.ret, c.exits);
        if most > 0 {
            let only = self.memory(c.ret, List::default()) > 0 && self.memory(Ty::UNIT, c.exits) == 0;
            let at = match to {
                Some(to) if only && !self.body.locals[to.index()].addressed => self.home(to),
                _ => {
                    // An exit may need more room than the local has. Or the callee may see it through a reference, and
                    // write the result before it is done.
                    let slot = self.room(most);
                    result = Some(slot);
                    At { base: Base::Stack, offset: slot.offset() }
                }
            };
            self.a.add_imm(W64, RESULT, at.base, at.offset);
        }
        match c.def().map(|def| (self.symbols)(self.store, def)) {
            Some(Ok(symbol)) => self.a.call(symbol),
            Some(Err(e)) => self.fail(e.into()),
            None => self.fail(Error::Unsupported("calls of what is only known when the program runs")),
        }
        for slot in copies {
            self.a.release(slot);
        }
        self.s.arguments = all;
        self.done();
        if c.exits.len > 0 {
            let returned = self.a.label();
            self.a.cbz(W64, EXIT, returned);
            self.s.pending.push(Pending { call: id, returned, exits: c.exits.len as usize, result });
        } else {
            self.results(id, result);
        }
    }

    /// An argument whose type is kept like this.
    fn taken(&mut self, a: Operand, shape: Shape) -> Argument {
        match (shape, a.get()) {
            (Shape::Memory, Use::Copy(l) | Use::Move(l)) => Argument::Whole(l),
            _ => Argument::Value(self.take(a), shape),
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
                put(self, Word::memory(base, offset, Load::U64), Store::B64, at);
                if size > 8 {
                    put(self, Word::memory(base, offset + 8, Load::U64), Store::B64, at + 8);
                }
            }
        }
    }

    /// The most bytes that a function returns in memory, or leaves there by an exit. 0: it takes no address.
    fn memory(&mut self, ret: Ty, exits: List) -> u64 {
        let exits = self.body.ty_list(exits).unwrap_or_default();
        let mut most = 0;
        for &ty in exits.iter().chain([&ret]) {
            let size = if ty == Ty::UNIT { 0 } else { self.size(ty) };
            if in_memory(size) {
                most = most.max(size);
            }
        }
        most
    }

    /// Takes over what the call at `id` returned, right after it. `result`: where the callee put it, if not in
    /// registers or straight in its local.
    pub(super) fn results(&mut self, id: InstId, result: Option<Slot>) {
        match self.body.insts[id.index()].op {
            Op::CallInto { to, .. } => self.receive(to, result),
            Op::Call { callee, .. } if self.body.callees[callee.index()].ret != Ty::UNIT => {
                match self.shape(self.body.callees[callee.index()].ret) {
                    // The next operation reads it before anything else is in that register.
                    Shape::One(_) if self.read_next(id) => self.give(id, Word::Shared(X0), None),
                    Shape::One(_) => {
                        let goal = self.goal(id);
                        self.put_in(goal.reg, Word::Shared(X0));
                        self.reached(id, goal);
                    }
                    Shape::Two => self.give_pair(id),
                    Shape::Memory => self.fail(Error::Unsupported("MIR that isn't valid")),
                }
            }
            _ => {}
        }
        if let Some(slot) = result {
            self.a.release(slot);
        }
    }

    /// Whether the next operation is arithmetic on this value, or compares it.
    fn read_next(&self, id: InstId) -> bool {
        let mine = |o: Operand| o.get() == Use::Value(id);
        match self.body.insts.get(self.s.next).map(|i| i.op) {
            Some(Op::Binary { left, right, .. } | Op::Compare { left, right, .. }) => mine(left) || mine(right),
            _ => false,
        }
    }

    /// Writes what a call gave, as `results` finds it, to a whole local.
    pub(super) fn receive(&mut self, to: LocalId, from: Option<Slot>) {
        let ty = self.local_ty(to);
        let size = self.size(ty);
        let two = Val { first: Word::Shared(X0), second: Some(Word::Shared(X1)) };
        match (self.shape(ty), from) {
            (Shape::One(_), _) => self.set_words(to, Val { second: None, ..two }),
            (Shape::Two, _) => self.set_words(to, two),
            (Shape::Memory, Some(slot)) if in_memory(size) => {
                let to = self.home(to);
                self.move_bytes(to, At { base: Base::Stack, offset: slot.offset() }, size);
            }
            // It is there already.
            (Shape::Memory, _) if in_memory(size) || size == 0 => {}
            (Shape::Memory, _) => {
                let at = self.home(to);
                if size > 8 {
                    self.store_words(at, Shape::Two, two);
                } else {
                    self.a.store(Store::B64, X0, at.base, at.offset);
                }
            }
        }
    }

    pub(super) fn builtin(&mut self, id: InstId, which: Builtin, ty: Ty, args: ArgsId) {
        let Some(&arg) = self.body.args(args, which.arity()).and_then(|a| a.first()) else { return };
        let from = self.shape(self.ty_of(arg));
        let v = self.take(arg);
        self.spill_all(false);
        self.s.forget_elements(|_, _| true);
        match which {
            Builtin::Print => {
                self.put_both((X0, X1), v);
                self.a.call_runtime(Rt::Print);
            }
            Builtin::PrintI64 => {
                self.put_in(X0, v.first);
                self.a.call_runtime(Rt::PrintI64);
            }
            Builtin::Debug => {
                let kind = match self.ty_of(arg) {
                    Ty::I64 => Shown::Signed,
                    Ty::BOOL => Shown::Bool,
                    Ty::STR => Shown::Text,
                    _ => Shown::Unsigned,
                };
                match v.second {
                    Some(_) => self.put_both((X0, X1), v),
                    None => self.put_in(X0, v.first),
                }
                self.a.constant(X2, kind as u64);
                self.a.constant(X3, self.body.insts.get(id.index()).map_or(0, |i| i.node.0.into()));
                let name = self.store.name(self.own);
                let mut bytes = u32::try_from(name.len()).unwrap_or(0).to_le_bytes().to_vec();
                bytes.extend_from_slice(name.as_bytes());
                let name = self.a.data(&bytes);
                self.a.address_of(X4, name);
                self.a.call_runtime(Rt::Debug);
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
