//! Places as addresses, and what is moved from place to place: loads, stores, copies, and structs and arrays made of
//! their parts.

use cranelift_codegen::ir::types::{I8, I16, I32, I64};
use cranelift_codegen::ir::{InstBuilder as _, MemFlagsData, Type, Value};

use super::Error;
use super::emit::{Emit, Home, Words};
use super::shape::Shape;
use crate::check::{Ty, TypeKind};
use crate::mir::{ArgsId, LocalId, Operand, PlaceId, Step, Use, is_value};

/// Where a place is.
#[derive(Clone, Copy, Debug)]
enum At {
    /// A whole local that is kept in variables.
    Local(LocalId),
    /// In memory: an address and a constant offset, and for a slice or a string, its length.
    Memory { base: Value, offset: i64, len: Option<Value> },
}

/// Copies of up to this many bytes are made of loads and stores; longer ones are a loop.
const UNROLLED: u64 = 64;

/// An array made of this many elements or fewer is written element by element; a longer one in a loop.
const FILLED: u64 = 8;

impl Emit<'_, '_, '_> {
    /// Where a place is, and its type.
    fn place(&mut self, id: PlaceId) -> (At, Ty) {
        let Some(place) = self.body.places.get(id.index()).copied() else {
            self.fail(Error::Unsupported("an unknown place"));
            return (At::Local(LocalId(0)), Ty::ERROR);
        };
        let mut ty = self.local_ty(place.local);
        let mut at = match self.homes[place.local.index()] {
            Home::Memory(base) => At::Memory { base, offset: 0, len: None },
            _ => At::Local(place.local),
        };
        let steps = self.body.steps(place).unwrap_or_default();
        for &step in steps {
            match (step, self.body.types.kind(ty)) {
                (Step::Deref, TypeKind::Ref { to, .. }) => {
                    let w = self.read_at(at, ty);
                    let len = match w {
                        Words::Two(_, len) => Some(len),
                        Words::One(_) => None,
                    };
                    at = At::Memory { base: w.first(), offset: 0, len };
                    ty = to;
                }
                (Step::Field(i), TypeKind::Struct(_)) => {
                    let field = self.layouts.field(self.body, ty, i);
                    let fields = self.body.fields(ty).and_then(|f| f.get(i as usize).copied());
                    let (Some(by), Some(field_ty), At::Memory { base, offset, .. }) = (field, fields, at) else {
                        self.fail(Error::Unsupported("a field of this place"));
                        return (at, ty);
                    };
                    at = At::Memory { base, offset: offset.saturating_add(by.cast_signed()), len: None };
                    ty = field_ty;
                }
                (Step::Index(index), TypeKind::Array { elem, .. } | TypeKind::Slice { elem }) => {
                    let (size, _) = self.layout(elem);
                    let At::Memory { base, offset, .. } = at else {
                        self.fail(Error::Unsupported("an element of this place"));
                        return (at, ty);
                    };
                    let size = size.cast_signed();
                    // A constant index is part of the offset.
                    at = if let Use::Const(c) = index.get() {
                        let i = self.body.consts.get(c.index()).map_or(0, |k| k.bits.cast_signed());
                        At::Memory { base, offset: offset.saturating_add(i.saturating_mul(size)), len: None }
                    } else {
                        let i = self.words(index).first();
                        let by = self.b.ins().imul_imm_s(i, size);
                        At::Memory { base: self.b.ins().iadd(base, by), offset, len: None }
                    };
                    ty = elem;
                }
                _ => {
                    self.fail(Error::Unsupported("a step of this kind from this type"));
                    return (at, ty);
                }
            }
        }
        (at, ty)
    }

    /// An address and an offset that fits a load's.
    fn address(&mut self, at: At) -> (Value, i32) {
        match at {
            At::Memory { base, offset, .. } => match i32::try_from(offset) {
                Ok(o) => (base, o),
                Err(_) => (self.b.ins().iadd_imm_s(base, offset), 0),
            },
            At::Local(l) => (self.home_address(l), 0),
        }
    }

    fn read_at(&mut self, at: At, ty: Ty) -> Words {
        match at {
            At::Local(l) => self.get_local_words(l),
            At::Memory { .. } => {
                let (base, offset) = self.address(at);
                self.read(base, offset, ty)
            }
        }
    }

    fn get_local_words(&mut self, l: LocalId) -> Words {
        self.words(Operand::new(Use::Copy(l)))
    }

    pub(super) fn load(&mut self, from: PlaceId, ty: Ty) -> Words {
        let (at, _) = self.place(from);
        self.read_at(at, ty)
    }

    pub(super) fn store_to(&mut self, to: PlaceId, value: Operand) {
        let (at, ty) = self.place(to);
        match at {
            At::Local(l) => {
                let w = self.words(value);
                self.set_words(l, w);
            }
            At::Memory { .. } => {
                let (base, offset) = self.address(at);
                if self.shape(ty) == Shape::Memory {
                    let from = self.operand_address(value);
                    self.copy_bytes(base, offset, from, 0, ty);
                } else {
                    let w = self.words(value);
                    self.write(base, offset, w);
                }
            }
        }
    }

    pub(super) fn copy(&mut self, to: PlaceId, from: PlaceId) {
        // The source is found first: it is read before anything is written.
        let (source, ty) = self.place(from);
        if is_value(&self.body.types, ty) {
            // Only what was a type parameter is copied so. Either place may be a local in registers.
            return self.fail(Error::Unsupported("a copy of a value from place to place"));
        }
        let (target, _) = self.place(to);
        let (src, src_offset) = self.address(source);
        let (dst, dst_offset) = self.address(target);
        self.copy_bytes(dst, dst_offset, src, src_offset, ty);
    }

    pub(super) fn reference(&mut self, ty: Ty, place: PlaceId) -> Words {
        let (at, _) = self.place(place);
        let len = if let At::Memory { len, .. } = at { len } else { None };
        let (base, offset) = self.address(at);
        let address = if offset == 0 { base } else { self.b.ins().iadd_imm_s(base, i64::from(offset)) };
        match (self.shape(ty), len) {
            (Shape::Two, Some(len)) => Words::Two(address, len),
            (Shape::Two, None) => {
                self.fail(Error::Unsupported("a reference to a slice without its length"));
                Words::Two(address, address)
            }
            _ => Words::One(address),
        }
    }

    pub(super) fn coerce(&mut self, ty: Ty, value: Operand) -> Words {
        let from = self.ty_of(value);
        let w = self.words(value);
        let to = |ty: Ty| if let TypeKind::Ref { to, .. } = self.body.types.kind(ty) { self.body.types.kind(to) } else { TypeKind::Error };
        match (to(from), to(ty)) {
            (TypeKind::Array { len, .. }, TypeKind::Slice { .. }) => {
                let len = self.b.ins().iconst(I64, len.cast_signed());
                Words::Two(w.first(), len)
            }
            _ => w,
        }
    }

    /// A struct of its fields, or an array of its elements.
    pub(super) fn make(&mut self, to: LocalId, parts: ArgsId) {
        let ty = self.local_ty(to);
        let at = self.home_address(to);
        let (types, offsets): (Vec<Ty>, Vec<u64>) = match self.body.types.kind(ty) {
            TypeKind::Struct(_) => {
                let fields = self.body.fields(ty).unwrap_or_default().to_vec();
                let offsets =
                    (0..fields.len()).map(|i| self.layouts.field(self.body, ty, u32::try_from(i).unwrap_or(0)).unwrap_or(0)).collect();
                (fields, offsets)
            }
            TypeKind::Array { elem, len } => {
                let (size, _) = self.layout(elem);
                (vec![elem; usize::try_from(len).unwrap_or(0)], (0..len).map(|i| i.saturating_mul(size)).collect())
            }
            _ => return self.fail(Error::Unsupported("making a value of this type")),
        };
        let given = self.body.args(parts, types.len()).unwrap_or_default();
        for ((&part, &part_ty), &offset) in given.iter().zip(&types).zip(&offsets) {
            let offset = i32::try_from(offset).unwrap_or(i32::MAX);
            self.put_at(at, offset, part, part_ty);
        }
    }

    /// Writes an operand of `ty` to memory at an offset.
    fn put_at(&mut self, at: Value, offset: i32, part: Operand, ty: Ty) {
        if self.shape(ty) == Shape::Memory {
            let from = self.operand_address(part);
            self.copy_bytes(at, offset, from, 0, ty);
        } else {
            let w = self.words(part);
            self.write(at, offset, w);
        }
    }

    /// An array of one element, repeated.
    pub(super) fn fill(&mut self, to: LocalId, value: Operand) {
        let ty = self.local_ty(to);
        let TypeKind::Array { elem, len } = self.body.types.kind(ty) else { return self.fail(Error::Unsupported("filling this type")) };
        let at = self.home_address(to);
        let (size, _) = self.layout(elem);
        let memory = self.shape(elem) == Shape::Memory;
        let (words, from) = if memory { (None, Some(self.operand_address(value))) } else { (Some(self.words(value)), None) };
        let put = |e: &mut Self, base: Value, offset: i32| match (words, from) {
            (Some(w), _) => e.write(base, offset, w),
            (_, Some(from)) => e.copy_bytes(base, offset, from, 0, elem),
            _ => {}
        };
        if len <= FILLED {
            for i in 0..len {
                put(self, at, i32::try_from(i.saturating_mul(size)).unwrap_or(i32::MAX));
            }
            return;
        }
        // A pointer that steps from the first element to past the last.
        let end = self.b.ins().iadd_imm_s(at, len.saturating_mul(size).cast_signed());
        let (head, after) = (self.b.create_block(), self.b.create_block());
        self.b.append_block_param(head, I64);
        self.b.ins().jump(head, &[at.into()]);
        self.b.switch_to_block(head);
        let p = self.b.block_params(head)[0];
        put(self, p, 0);
        let next = self.b.ins().iadd_imm_s(p, size.cast_signed());
        let more = self.b.ins().icmp(cranelift_codegen::ir::condcodes::IntCC::UnsignedLessThan, next, end);
        self.b.ins().brif(more, head, &[next.into()], after, &[]);
        self.b.seal_block(head);
        self.b.switch_to_block(after);
        self.b.seal_block(after);
    }

    /// Copies a value of `ty` from memory to memory. Two places of one type are the same or apart, so a copy forward
    /// is right for either.
    pub(super) fn copy_bytes(&mut self, to: Value, to_offset: i32, from: Value, from_offset: i32, ty: Ty) {
        let (size, _) = self.layout(ty);
        // What is copied may lie anywhere, and x86-64 reads a word from any address.
        let mut flags = MemFlagsData::new();
        flags.set_notrap();
        // An offset past what a load's holds is a value more than 2 GiB into the place it is part of.
        let piece = |e: &mut Self, t: Type, to: Value, to_offset: i32, from: Value, from_offset: i32, at: i32| {
            let (Some(to_offset), Some(from_offset)) = (to_offset.checked_add(at), from_offset.checked_add(at)) else {
                return e.fail(Error::TooLarge);
            };
            let v = e.b.ins().load(t, flags, from, from_offset);
            e.b.ins().store(flags, v, to, to_offset);
        };
        let whole = size / 8 * 8;
        let (mut to, mut to_offset, mut from, mut from_offset) = (to, to_offset, from, from_offset);
        if size <= UNROLLED {
            for at in (0..whole).step_by(8) {
                let at = i32::try_from(at).unwrap_or(0);
                piece(self, I64, to, to_offset, from, from_offset, at);
            }
        } else {
            let start_to = if to_offset == 0 { to } else { self.b.ins().iadd_imm_s(to, i64::from(to_offset)) };
            let start_from = if from_offset == 0 { from } else { self.b.ins().iadd_imm_s(from, i64::from(from_offset)) };
            let end = self.b.ins().iadd_imm_s(start_from, whole.cast_signed());
            let (head, after) = (self.b.create_block(), self.b.create_block());
            self.b.append_block_param(head, I64);
            self.b.append_block_param(head, I64);
            self.b.ins().jump(head, &[start_to.into(), start_from.into()]);
            self.b.switch_to_block(head);
            let (t, f) = (self.b.block_params(head)[0], self.b.block_params(head)[1]);
            piece(self, I64, t, 0, f, 0, 0);
            let (t, f) = (self.b.ins().iadd_imm_s(t, 8), self.b.ins().iadd_imm_s(f, 8));
            let more = self.b.ins().icmp(cranelift_codegen::ir::condcodes::IntCC::UnsignedLessThan, f, end);
            self.b.ins().brif(more, head, &[t.into(), f.into()], after, &[]);
            self.b.seal_block(head);
            self.b.switch_to_block(after);
            self.b.seal_block(after);
            // The rest is from the ends of the loop, which may be further than an offset reaches.
            (to, to_offset, from, from_offset) = (self.b.ins().iadd_imm_s(start_to, whole.cast_signed()), 0, end, 0);
        }
        // The rest, in pieces of 4, 2 and 1 bytes.
        let mut at = if size <= UNROLLED { i32::try_from(whole).unwrap_or(0) } else { 0 };
        let mut left = size % 8;
        for (t, n) in [(I32, 4), (I16, 2), (I8, 1)] {
            if left >= n {
                piece(self, t, to, to_offset, from, from_offset, at);
                at += i32::try_from(n).unwrap_or(0);
                left -= n;
            }
        }
    }
}
