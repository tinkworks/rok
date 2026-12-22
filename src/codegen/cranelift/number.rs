//! Arithmetic, comparisons, conversions, and the checks that stop the program.
//!
//! This is the back end of release builds, so overflow of `+ - *` and negation wraps, and a shift takes its count
//! modulo the type's width (docs/design.md): the `checked_` and `wrapping_` forms of those are the same here. What
//! has no answer stops in every build: dividing by zero, the smallest number divided by -1 in the `checked_` form, an
//! index out of bounds, and a conversion that doesn't fit.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::types::{I64, I128};
use cranelift_codegen::ir::{InstBuilder as _, Type, Value};

use super::emit::{Emit, Fail, Words};
use super::shape::scalar;
use crate::check::{ScalarKind, Ty, TypeKind};
use crate::codegen::arm64::runtime::Rt;
use crate::mir::{BinOp, CmpOp, Fit, Operand, Overflow};

/// An integer type: Cranelift's, whether it has a sign, and its bits.
#[derive(Clone, Copy, Debug)]
struct Int {
    ty: Type,
    signed: bool,
    bits: u32,
}

impl Int {
    fn least(self) -> i64 {
        if self.signed { i64::MIN >> (64 - self.bits) } else { 0 }
    }

    fn most(self) -> u64 {
        let all = u64::MAX >> (64 - self.bits);
        if self.signed { all >> 1 } else { all }
    }
}

impl Emit<'_, '_, '_> {
    fn int(&self, ty: Ty) -> Int {
        match self.body.types.kind(ty) {
            TypeKind::Scalar(s) => {
                let t = scalar(s.kind, s.bits).unwrap_or(I64);
                Int { ty: t, signed: s.kind == ScalarKind::Signed, bits: t.bits() }
            }
            _ => Int { ty: I64, signed: false, bits: 64 },
        }
    }

    /// A number as an `i64` or `u64`, widened by its sign.
    pub(super) fn widen(&mut self, v: Value, from: Ty) -> Value {
        let int = self.int(from);
        if int.bits == 64 {
            v
        } else if int.signed {
            self.b.ins().sextend(I64, v)
        } else {
            self.b.ins().uextend(I64, v)
        }
    }

    /// Stops unless `index`, widened by its sign and read as unsigned, is below `len`. Gives the index as a `u64`.
    pub(super) fn bounds(&mut self, index: Operand, len: Operand) -> Words {
        let from = self.ty_of(index);
        let i = self.words(index).first();
        let i = self.widen(i, from);
        let n = self.words(len).first();
        let outside = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, n);
        self.stop_if(outside, Fail::Bounds);
        Words::One(i)
    }

    pub(super) fn binary(&mut self, op: BinOp, overflow: Overflow, ty: Ty, left: Operand, right: Operand) -> Words {
        let int = self.int(ty);
        let a = self.words(left).first();
        let b = self.words(right).first();
        let ins = self.b.ins();
        let v = match op {
            BinOp::Add => ins.iadd(a, b),
            BinOp::Sub => ins.isub(a, b),
            BinOp::Mul => ins.imul(a, b),
            BinOp::And => ins.band(a, b),
            BinOp::Or => ins.bor(a, b),
            BinOp::Xor => ins.bxor(a, b),
            // The count is taken modulo the width, which is what Cranelift does with it.
            BinOp::Shl => ins.ishl(a, b),
            BinOp::Shr if int.signed => ins.sshr(a, b),
            BinOp::Shr => ins.ushr(a, b),
            // The release rule keeps them checked: the smallest number by -1 stops in every build.
            BinOp::Div | BinOp::Rem => return Words::One(self.divide(op, op.in_release(overflow), int, a, b)),
        };
        Words::One(v)
    }

    fn divide(&mut self, op: BinOp, overflow: Overflow, int: Int, a: Value, b: Value) -> Value {
        let zero = self.is(IntCC::Equal, b, 0);
        self.stop_if(zero, Fail::Divide);
        if !int.signed {
            return if op == BinOp::Div { self.b.ins().udiv(a, b) } else { self.b.ins().urem(a, b) };
        }
        let minus_one = self.is(IntCC::Equal, b, -1);
        if overflow == Overflow::Stops {
            let least = self.is(IntCC::Equal, a, int.least());
            let both = self.b.ins().band(least, minus_one);
            self.stop_if(both, Fail::DivideOverflow);
            return if op == BinOp::Div { self.b.ins().sdiv(a, b) } else { self.b.ins().srem(a, b) };
        }
        // Wrapping: by -1 is the negation, and the remainder 0. The divisor becomes 1 there, so the instruction can't trap.
        let one = self.b.ins().iconst(int.ty, 1);
        let by = self.b.ins().select(minus_one, one, b);
        if op == BinOp::Rem {
            return self.b.ins().srem(a, by);
        }
        let q = self.b.ins().sdiv(a, by);
        let negated = self.b.ins().ineg(a);
        self.b.ins().select(minus_one, negated, q)
    }

    pub(super) fn compare(&mut self, op: CmpOp, ty: Ty, left: Operand, right: Operand) -> Words {
        let signed = self.int(ty).signed;
        let a = self.words(left).first();
        let b = self.words(right).first();
        let cc = match (op, signed) {
            (CmpOp::Eq, _) => IntCC::Equal,
            (CmpOp::Ne, _) => IntCC::NotEqual,
            (CmpOp::Lt, true) => IntCC::SignedLessThan,
            (CmpOp::Le, true) => IntCC::SignedLessThanOrEqual,
            (CmpOp::Gt, true) => IntCC::SignedGreaterThan,
            (CmpOp::Ge, true) => IntCC::SignedGreaterThanOrEqual,
            (CmpOp::Lt, false) => IntCC::UnsignedLessThan,
            (CmpOp::Le, false) => IntCC::UnsignedLessThanOrEqual,
            (CmpOp::Gt, false) => IntCC::UnsignedGreaterThan,
            (CmpOp::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
        };
        Words::One(self.b.ins().icmp(cc, a, b))
    }

    /// The low bits of a number, or the number widened by the sign of `from`.
    fn resize(&mut self, v: Value, from: Int, to: Type) -> Value {
        match from.ty.bits().cmp(&to.bits()) {
            std::cmp::Ordering::Equal => v,
            std::cmp::Ordering::Greater => self.b.ins().ireduce(to, v),
            std::cmp::Ordering::Less if from.signed => self.b.ins().sextend(to, v),
            std::cmp::Ordering::Less => self.b.ins().uextend(to, v),
        }
    }

    pub(super) fn convert(&mut self, fit: Fit, ty: Ty, of: Operand) -> Words {
        let (from, to) = (self.int(self.ty_of(of)), self.int(ty));
        let x = self.words(of).first();
        let v = match fit {
            Fit::Wraps => self.resize(x, from, to.ty),
            Fit::Stops => {
                let r = self.resize(x, from, to.ty);
                // It fits if it comes back the same, and, where one of the two has a sign and the other not, isn't below 0.
                let back = self.resize(r, to, from.ty);
                let mut lost = self.b.ins().icmp(IntCC::NotEqual, back, x);
                if from.signed != to.signed {
                    let negative = if from.signed { self.is(IntCC::SignedLessThan, x, 0) } else { self.is(IntCC::SignedLessThan, r, 0) };
                    lost = self.b.ins().bor(lost, negative);
                }
                self.stop_if(lost, Fail::Convert);
                r
            }
            Fit::Clamps => {
                // In 128 bits, where both types' numbers fit.
                let wide = self.resize(x, from, I128);
                let least = self.b.ins().iconst(I64, to.least());
                let least = self.b.ins().sextend(I128, least);
                let most = self.b.ins().iconst(I64, to.most().cast_signed());
                let most = self.b.ins().uextend(I128, most);
                let below = self.b.ins().icmp(IntCC::SignedLessThan, wide, least);
                let v = self.b.ins().select(below, least, wide);
                let above = self.b.ins().icmp(IntCC::SignedGreaterThan, v, most);
                let v = self.b.ins().select(above, most, v);
                self.b.ins().ireduce(to.ty, v)
            }
        };
        Words::One(v)
    }

    /// A new slice of `n` elements, all zero. Stops if `n` is below 0 or the bytes don't fit in an `i64`, and if the
    /// system has no memory for them.
    pub(super) fn alloc_array(&mut self, n: Operand, ty: Ty) -> Words {
        let elem = match self.body.types.kind(ty) {
            TypeKind::Ref { to, .. } => match self.body.types.kind(to) {
                TypeKind::Slice { elem } => elem,
                _ => Ty::ERROR,
            },
            _ => Ty::ERROR,
        };
        let (size, _) = self.layout(elem);
        let from = self.ty_of(n);
        let count = self.words(n).first();
        let count = self.widen(count, from);
        // Read as signed, a count of 2^63 or more is below 0, as one that is.
        let most = if size == 0 { i64::MAX } else { i64::MAX / size.cast_signed() };
        let too_many = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, count, most);
        self.stop_if(too_many, Fail::Memory);
        let size = self.b.ins().iconst(I64, size.cast_signed());
        let at = self.runtime(Rt::AllocArray, &[count, size], 1)[0];
        let none = self.is(IntCC::Equal, at, 0);
        self.stop_if(none, Fail::Memory);
        Words::Two(at, count)
    }
}
