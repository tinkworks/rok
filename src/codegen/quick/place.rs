//! Places as addresses, and whatever goes to memory or comes from it.
//!
//! An operation can't put its own operands in the frame, so what it holds at once has a bound, however long a place is:
//! each step gives back what the one before it needed. An address takes one register, two with an index or a length, and
//! up to four on the way. The most is six of the seven: a store of a value of two words, on the way to its place.

use super::words::{Base, Element, Home, Val, Word, stays};
use super::{Emit, Error, Shape};
use crate::check::{Ty, TypeKind};
use crate::codegen::arm64::asm::{Int, Operand as By, Trap};
use crate::codegen::arm64::encode::{Cond, Extend, Load, Mem, Shift, Store, W64, add, add_extended, cmp, ldp, load, madd, mul, store, stp};
use crate::codegen::arm64::reg::{Reg, RegZr, X16, X17};
use crate::mir::{ArgsId, InstId, LocalId, Operand, PlaceId, Step, is_value};

/// An address.
#[derive(Clone, Copy, Debug)]
pub(super) struct At {
    pub(super) base: Base,
    pub(super) offset: i64,
}

/// An address on the way to a place: `index` counts elements of so many bytes.
#[derive(Clone, Copy, Debug)]
struct Way {
    at: At,
    index: Option<(Reg, u64)>,
}

/// Where a place is.
enum Spot {
    /// A whole local, in registers.
    Local(LocalId),
    /// With the length, if it is a slice.
    Memory(Way, Option<Word>),
}

/// Bytes that are moved without a loop.
const INLINE: u64 = 128;
/// What fits in the offset of a pair.
const PAIR: i64 = 504;

impl Emit<'_, '_> {
    /// Where a local in memory is.
    pub(super) fn home(&mut self, l: LocalId) -> At {
        match self.s.homes[l.index()] {
            Home::Memory(base, offset) => At { base, offset },
            Home::Behind(r) => At { base: Base::In(r), offset: 0 },
            Home::BehindMemory(base, offset) => {
                let r = self.temp();
                self.a.load(Load::U64, r, base, offset);
                At { base: Base::In(r), offset: 0 }
            }
            Home::Register(_) | Home::Registers(..) => {
                self.fail(Error::Unsupported("MIR that isn't valid"));
                At { base: Base::In(X17), offset: 0 }
            }
        }
    }

    fn place(&mut self, id: PlaceId) -> Spot {
        let place = self.body.places[id.index()];
        let steps = self.body.steps(place).unwrap_or_default();
        let mut ty = self.local_ty(place.local);
        let registers = matches!(self.s.homes[place.local.index()], Home::Register(_) | Home::Registers(..));
        let (mut way, rest) = if registers {
            // The first step can only follow a reference.
            let Some((_, rest)) = steps.split_first() else { return Spot::Local(place.local) };
            let v = self.local(place.local);
            ty = self.target(ty);
            (Spot::Memory(Way { at: At { base: Base::In(self.reg(v.first)), offset: 0 }, index: None }, v.second), rest)
        } else {
            (Spot::Memory(Way { at: self.home(place.local), index: None }, None), steps)
        };
        for &step in rest {
            let Spot::Memory(from, len) = way else { break };
            if let Some(Word::Own(r)) = len {
                self.s.release(r);
            }
            way = match step {
                Step::Deref => {
                    ty = self.target(ty);
                    let slice = matches!(self.body.types.kind(ty), TypeKind::Slice { .. });
                    let at = self.flat(from);
                    let r = self.temp();
                    let len = slice.then(|| {
                        let len = self.temp();
                        self.a.load(Load::U64, len, at.base, at.offset + 8);
                        Word::Own(len)
                    });
                    self.a.load(Load::U64, r, at.base, at.offset);
                    self.drop_base(at);
                    Spot::Memory(Way { at: At { base: Base::In(r), offset: 0 }, index: None }, len)
                }
                Step::Field(i) => {
                    let by = self.field(ty, i);
                    ty = self.body.fields(ty).and_then(|f| f.get(i as usize)).copied().unwrap_or(Ty::ERROR);
                    Spot::Memory(self.further(from, by), None)
                }
                Step::Index(i) => {
                    if let TypeKind::Array { elem, .. } | TypeKind::Slice { elem } = self.body.types.kind(ty) {
                        ty = elem;
                    }
                    let size = self.size(ty);
                    match self.take(i).first {
                        // One that is large was refused by the check before, so this is never reached.
                        Word::Number(n) if n >> 31 == 0 && size >> 31 == 0 => Spot::Memory(self.further(from, n * size), None),
                        _ if size == 0 => Spot::Memory(from, None),
                        w => {
                            let from = Way { at: self.flat(from), index: None };
                            Spot::Memory(Way { index: Some((self.reg(w), size)), ..from }, None)
                        }
                    }
                }
            };
        }
        way
    }

    /// The address isn't used again.
    fn drop_base(&mut self, at: At) {
        if let Base::In(r) = at.base {
            self.s.release(r);
        }
    }

    /// What a reference refers to.
    fn target(&self, ty: Ty) -> Ty {
        if let TypeKind::Ref { to, .. } = self.body.types.kind(ty) { to } else { Ty::ERROR }
    }

    fn further(&mut self, way: Way, by: u64) -> Way {
        let offset = i64::try_from(by).ok().and_then(|by| way.at.offset.checked_add(by));
        if offset.is_none() {
            self.fail(Error::TooLarge);
        }
        Way { at: At { offset: offset.unwrap_or(0), ..way.at }, ..way }
    }

    /// The address without an index.
    fn flat(&mut self, way: Way) -> At {
        let Some((index, size)) = way.index else { return way.at };
        let base = way.at.base;
        let element = Element { base, index, size };
        let lasts = stays(index) && !matches!(base, Base::In(r) if !stays(r));
        if lasts && let Some(d) = self.s.found(element) {
            return At { base: Base::In(d), offset: way.at.offset };
        }
        let d = self.temp();
        let power = size.is_power_of_two().then(|| size.trailing_zeros());
        match (base, power) {
            (_, Some(k @ 0..=4)) => self.a.put_fitting(add_extended(W64, d, base, index, Extend::Uxtx, k)),
            (Base::In(base), Some(k)) => self.a.put_fitting(add(W64, d, base, index).shifted(Shift::Lsl, k)),
            (Base::In(base), None) => {
                self.a.constant(d, size);
                self.a.put(madd(W64, d, index, d, base));
            }
            // The stack pointer can only be added to what is there.
            (Base::Stack, _) => {
                self.a.constant(d, size);
                self.a.put(mul(W64, d, index, d));
                self.a.put_fitting(add_extended(W64, d, base, d, Extend::Uxtx, 0));
            }
        }
        if lasts {
            self.s.remember(element, d);
        }
        self.s.release(index);
        self.drop_base(way.at);
        At { base: Base::In(d), offset: way.at.offset }
    }

    /// The operand of one load or store of `size` bytes, if the index fits in it.
    fn indexed(&mut self, way: Way, size: u64) -> Result<Mem, At> {
        match way.index {
            Some((index, by)) if by == size && way.at.offset == 0 => {
                Ok(Mem::Index { base: way.at.base.into(), index, extend: Extend::Uxtx, scaled: size > 1 })
            }
            _ => Err(self.flat(way)),
        }
    }

    pub(super) fn load(&mut self, id: InstId, ty: Ty, from: PlaceId) {
        let way = match self.place(from) {
            Spot::Local(l) => {
                // It stays where it is until the local changes.
                let v = self.local(l);
                return self.give(id, v.first, v.second);
            }
            Spot::Memory(way, _) => way,
        };
        if let Shape::One(n) = self.shape(ty) {
            let mem = self.indexed(way, n.bytes());
            let goal = self.goal(id);
            match mem {
                Ok(mem) => self.a.put_fitting(load(n.load(), goal.reg, mem)),
                Err(at) => self.a.load(n.load(), goal.reg, at.base, at.offset),
            }
            return self.reached(id, goal);
        }
        let at = self.flat(way);
        let (r, s) = (self.alloc(), self.alloc());
        self.load_pair(r, s, at);
        self.give(id, Word::Own(r), Some(Word::Own(s)));
    }

    /// Two words, into registers that aren't the address.
    pub(super) fn load_pair(&mut self, r: Reg, s: Reg, at: At) {
        if let Some(i) = ldp(W64, r, s, Mem::Offset(at.base.into(), at.offset)) {
            return self.a.put(i);
        }
        self.a.load(Load::U64, r, at.base, at.offset);
        self.a.load(Load::U64, s, at.base, at.offset + 8);
    }

    pub(super) fn store_words(&mut self, at: At, shape: Shape, v: Val) {
        let first = self.reg_or_zero(v.first);
        if let Shape::One(n) = shape {
            return self.a.store(n.store(), first, at.base, at.offset);
        }
        let second = self.reg_or_zero(v.second.unwrap_or(Word::Number(0)));
        if let Some(i) = stp(W64, first, second, Mem::Offset(at.base.into(), at.offset)) {
            return self.a.put(i);
        }
        self.a.store(Store::B64, first, at.base, at.offset);
        self.a.store(Store::B64, second, at.base, at.offset + 8);
    }

    pub(super) fn store(&mut self, to: PlaceId, value: Operand) {
        let ty = self.ty_of(value);
        if let Some(from) = self.whole(value) {
            let to = self.address(to);
            let (from, size) = (self.home(from), self.size(ty));
            return self.move_bytes(to, from, size);
        }
        let v = self.take(value);
        let Spot::Memory(way, _) = self.place(to) else { return self.fail(Error::Unsupported("MIR that isn't valid")) };
        let shape = self.shape(ty);
        if let Shape::One(n) = shape {
            let first: RegZr = self.reg_or_zero(v.first);
            match self.indexed(way, n.bytes()) {
                Ok(mem) => self.a.put_fitting(store(n.store(), first, mem)),
                Err(at) => self.a.store(n.store(), first, at.base, at.offset),
            }
        } else {
            let at = self.flat(way);
            self.store_words(at, shape, v);
        }
    }

    /// Where a place in memory is.
    fn address(&mut self, id: PlaceId) -> At {
        match self.place(id) {
            Spot::Memory(way, _) => self.flat(way),
            Spot::Local(l) => self.home(l),
        }
    }

    pub(super) fn copy(&mut self, to: PlaceId, from: PlaceId) {
        let ty = self.body.place(from).map_or(Ty::ERROR, |p| p.ty);
        if is_value(&self.body.types, ty) {
            // Only what was a type parameter is copied so. Either place may be a local in registers.
            return self.fail(Error::Unsupported("a copy of a value from place to place"));
        }
        let size = self.size(ty);
        let (to, from) = (self.address(to), self.address(from));
        self.move_bytes(to, from, size);
    }

    /// Copies bytes that are the same or don't overlap.
    pub(super) fn move_bytes(&mut self, to: At, from: At, size: u64) {
        if size == 0 || (to.base == from.base && to.offset == from.offset) {
            return;
        }
        let before = self.s.holding();
        let (mut to, mut from) = (to, from);
        let mut rest = size;
        if size > INLINE {
            (to, from) = (self.lea(to), self.lea(from));
            let (Base::In(d), Base::In(s)) = (to.base, from.base) else { return };
            let end = self.temp();
            self.a.add_imm(W64, end, s, (size & !15).cast_signed());
            let again = self.a.label();
            self.a.bind(again);
            self.a.put_fitting(ldp(W64, X16, X17, Mem::Post(s.into(), 16)));
            self.a.put_fitting(stp(W64, X16, X17, Mem::Post(d.into(), 16)));
            self.a.put(cmp(W64, s, end));
            self.a.b_if(Cond::Ne, again);
            rest = size & 15;
        } else {
            let last = size.cast_signed();
            for at in [&mut to, &mut from] {
                if at.offset % 8 != 0 || at.offset < 0 || at.offset + last > PAIR {
                    *at = self.lea(*at);
                }
            }
        }
        let mut done = 0i64;
        while rest >= 16 {
            self.a.put_fitting(ldp(W64, X16, X17, Mem::Offset(from.base.into(), from.offset + done)));
            self.a.put_fitting(stp(W64, X16, X17, Mem::Offset(to.base.into(), to.offset + done)));
            done += 16;
            rest -= 16;
        }
        for (bytes, read, write) in
            [(8, Load::U64, Store::B64), (4, Load::U32, Store::B32), (2, Load::U16, Store::B16), (1, Load::U8, Store::B8)]
        {
            if rest & i64::cast_unsigned(bytes) != 0 {
                self.a.put_fitting(load(read, X17, Mem::Offset(from.base.into(), from.offset + done)));
                self.a.put_fitting(store(write, X17, Mem::Offset(to.base.into(), to.offset + done)));
                done += bytes;
            }
        }
        self.s.release_since(before);
    }

    /// The address in a register of its own.
    fn lea(&mut self, at: At) -> At {
        let r = self.temp();
        self.a.add_imm(W64, r, at.base, at.offset);
        At { base: Base::In(r), offset: 0 }
    }

    /// One field or element of what is being made.
    fn part(&mut self, at: At, value: Operand, size: u64) {
        let before = self.s.holding();
        if let Some(from) = self.whole(value) {
            let from = self.home(from);
            self.move_bytes(at, from, size);
        } else {
            let shape = self.shape(self.ty_of(value));
            let v = self.take(value);
            self.store_words(at, shape, v);
        }
        self.s.release_since(before);
    }

    pub(super) fn make(&mut self, to: LocalId, parts: ArgsId) {
        let ty = self.local_ty(to);
        let at = self.home(to);
        match self.body.types.kind(ty) {
            TypeKind::Struct(_) => {
                let n = self.body.fields(ty).map_or(0, <[Ty]>::len);
                for (i, &p) in (0..).zip(self.body.args(parts, n).unwrap_or_default()) {
                    let by = self.field(ty, i).cast_signed();
                    let size = self.size(self.ty_of(p));
                    self.part(At { offset: at.offset + by, ..at }, p, size);
                }
            }
            TypeKind::Array { elem, len } => {
                let size = self.size(elem);
                let parts = usize::try_from(len).ok().and_then(|n| self.body.args(parts, n)).unwrap_or_default();
                let mut offset = at.offset;
                for &p in parts {
                    self.part(At { offset, ..at }, p, size);
                    offset += size.cast_signed();
                }
            }
            _ => self.fail(Error::Unsupported("MIR that isn't valid")),
        }
    }

    pub(super) fn fill(&mut self, to: LocalId, value: Operand) {
        /// Elements that are written without a loop.
        const FEW: u64 = 8;
        let TypeKind::Array { elem, len } = self.body.types.kind(self.local_ty(to)) else { return };
        let size = self.size(elem);
        let at = self.home(to);
        let whole = self.whole(value).map(|l| self.home(l));
        let shape = self.shape(elem);
        let v = whole.is_none().then(|| {
            let v = self.take(value);
            // Once, and not in each turn.
            let mut once = |w| if let Word::Number(0) = w { w } else { Word::Shared(self.reg(w)) };
            Val { first: once(v.first), second: v.second.map(once) }
        });
        if len == 0 || size == 0 {
            return;
        }
        let one = |e: &mut Self, at: At, whole: Option<At>| match (whole, v) {
            (Some(from), _) => e.move_bytes(at, from, size),
            (None, Some(v)) => e.store_words(at, shape, v),
            (None, None) => {}
        };
        if len <= FEW && size.saturating_mul(len) <= INLINE {
            for i in 0..len {
                one(self, At { offset: at.offset + (i * size).cast_signed(), ..at }, whole);
            }
            return;
        }
        let (Some(total), Ok(step)) = (size.checked_mul(len).and_then(|n| i64::try_from(n).ok()), i64::try_from(size)) else {
            return self.fail(Error::TooLarge);
        };
        let mut near = |at: At| {
            let near = self.lea(at);
            self.drop_base(at);
            near
        };
        let whole = whole.map(&mut near);
        let start = near(at);
        let Base::In(p) = start.base else { return };
        let end = self.temp();
        self.a.add_imm(W64, end, p, total);
        if whole.is_some() && size > INLINE {
            // What `move_bytes` takes.
            self.reserve(3);
        }
        let again = self.a.label();
        self.a.bind(again);
        one(self, start, whole);
        self.a.add_imm(W64, p, p, step);
        self.a.put(cmp(W64, p, end));
        self.a.b_if(Cond::Ne, again);
    }

    pub(super) fn reference(&mut self, id: InstId, place: PlaceId) {
        match self.place(place) {
            // Only what is behind a reference has a length.
            Spot::Memory(way, Some(len)) => {
                let at = self.flat(way);
                let len = self.keep(len);
                let r = self.alloc();
                self.a.add_imm(W64, r, at.base, at.offset);
                self.give(id, Word::Own(r), Some(len));
            }
            Spot::Memory(way, None) => {
                let at = self.flat(way);
                let goal = self.goal(id);
                self.a.add_imm(W64, goal.reg, at.base, at.offset);
                self.reached(id, goal);
            }
            Spot::Local(_) => self.fail(Error::Unsupported("MIR that isn't valid")),
        }
    }

    pub(super) fn coerce(&mut self, id: InstId, ty: Ty, value: Operand) {
        let from = self.target(self.ty_of(value));
        let v = self.take(value);
        let first = self.keep(v.first);
        let second = match (self.body.types.kind(from), self.body.types.kind(self.target(ty))) {
            (TypeKind::Array { len, .. }, TypeKind::Slice { .. }) => Some(Word::Number(len)),
            _ => v.second.map(|w| self.keep(w)),
        };
        self.give(id, first, second);
    }

    pub(super) fn bounds(&mut self, id: InstId, index: Operand, len: Operand) {
        let (i, n) = (self.take(index).first, self.take(len).first);
        let kept = match (i, n) {
            (Word::Number(i), Word::Number(n)) => {
                if i >= n {
                    self.a.trap(Trap::Bounds);
                }
                Word::Number(i)
            }
            (Word::Number(x), n) => {
                // The other way round, so that the number may be in the instruction: `n <= x` stops.
                let n = self.reg(n);
                self.a.cmp(Int::U64, n, By::Imm(x));
                self.a.trap_if(Cond::Ls, Trap::Bounds);
                i
            }
            (i, n) => {
                let r = self.reg(i);
                let by = self.by(n);
                if !self.s.known.check(r, by) {
                    self.a.check_bounds(r, by);
                }
                self.keep_reg(i, r)
            }
        };
        self.give(id, kept, None);
    }

    /// A word as the right side of an operation.
    pub(super) fn by(&mut self, w: Word) -> By {
        if let Word::Number(n) = w { By::Imm(n) } else { By::Reg(self.reg(w)) }
    }
}
