//! Integers of 8 to 64 bits. Everything is computed in `i128`, which holds the exact result of every
//! operation but the largest products of two `u64`s, and then fitted to the type.
#![expect(clippy::arithmetic_side_effects, reason = "values are below 2^64, so sums fit an i128, and products are checked")]

use super::{Fault, Fit};
use std::cmp::Ordering;

/// An integer type: signed or not, and its width.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct IntType {
    signed: bool,
    bits: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IntOp {
    Add,
    Sub,
    Mul,
    /// Rounds toward zero.
    Div,
    /// What `Div` leaves, with the sign of the left side.
    Rem,
}

impl IntType {
    pub const I8: IntType = IntType { signed: true, bits: 8 };
    pub const I16: IntType = IntType { signed: true, bits: 16 };
    pub const I32: IntType = IntType { signed: true, bits: 32 };
    pub const I64: IntType = IntType { signed: true, bits: 64 };
    pub const U8: IntType = IntType { signed: false, bits: 8 };
    pub const U16: IntType = IntType { signed: false, bits: 16 };
    pub const U32: IntType = IntType { signed: false, bits: 32 };
    pub const U64: IntType = IntType { signed: false, bits: 64 };

    pub fn signed(self) -> bool {
        self.signed
    }

    pub fn bits(self) -> u32 {
        u32::from(self.bits)
    }

    pub(super) fn name(self) -> &'static str {
        match (self.signed, self.bits) {
            (true, 8) => "i8",
            (true, 16) => "i16",
            (true, 32) => "i32",
            (true, _) => "i64",
            (false, 8) => "u8",
            (false, 16) => "u16",
            (false, 32) => "u32",
            (false, _) => "u64",
        }
    }

    pub fn min(self) -> i128 {
        if self.signed { -(1 << (self.bits - 1)) } else { 0 }
    }

    pub fn max(self) -> i128 {
        (1 << (self.bits - u8::from(self.signed))) - 1
    }

    fn mask(self) -> u64 {
        u64::MAX >> (64 - self.bits)
    }

    /// The number that `bits` stands for.
    pub fn value(self, bits: u64) -> i128 {
        let v = i128::from(bits & self.mask());
        if v > self.max() { v - (1 << self.bits) } else { v }
    }

    /// The bits of `v` if the type has it, and otherwise what `how` says. With [`Fit::Stop`] this is also
    /// the check of an integer literal, its minus sign included.
    pub fn fit(self, v: i128, how: Fit) -> Result<u64, Fault> {
        let v = if (self.min()..=self.max()).contains(&v) {
            v
        } else {
            match how {
                Fit::Stop => return Err(Fault::Overflow),
                Fit::Wrap => v,
                Fit::Clamp => v.clamp(self.min(), self.max()),
            }
        };
        Ok(self.low_bits(v))
    }

    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "keeps the low bits on purpose")]
    fn low_bits(self, v: i128) -> u64 {
        v as u64 & self.mask()
    }

    /// Division by zero stops whatever `how` says: there is no result to wrap or clamp.
    pub fn binary(self, op: IntOp, a: u64, b: u64, how: Fit) -> Result<u64, Fault> {
        let (x, y) = (self.value(a), self.value(b));
        if matches!(op, IntOp::Div | IntOp::Rem) && y == 0 {
            return Err(Fault::DivideByZero);
        }
        let exact = match op {
            IntOp::Add => x + y,
            IntOp::Sub => x - y,
            // Only two `u64`s can pass `i128`'s end: too large, and the low bits are still right.
            IntOp::Mul => match (x.checked_mul(y), how) {
                (Some(product), _) => product,
                (None, Fit::Wrap) => x.wrapping_mul(y),
                (None, _) => i128::MAX,
            },
            IntOp::Div => x / y,
            // The remainder is 0, but `/` overflows here and the two stop together, as in Rust.
            IntOp::Rem if how == Fit::Stop && self.signed && x == self.min() && y == -1 => {
                return Err(Fault::Overflow);
            }
            IntOp::Rem => x % y,
        };
        self.fit(exact, how)
    }

    pub fn neg(self, a: u64, how: Fit) -> Result<u64, Fault> {
        self.fit(-self.value(a), how)
    }

    /// Every bit flipped.
    pub fn not(self, a: u64) -> u64 {
        !a & self.mask()
    }

    /// Bits shifted past the end are lost, which is no overflow; `by` is the amount's own value. Only
    /// [`Fit::Wrap`] takes an amount outside `0..bits`, and keeps its low bits.
    pub fn shl(self, a: u64, by: i128, how: Fit) -> Result<u64, Fault> {
        Ok((a << self.amount(by, how)?) & self.mask())
    }

    /// Fills with the sign for a signed type and with zeros for an unsigned one.
    pub fn shr(self, a: u64, by: i128, how: Fit) -> Result<u64, Fault> {
        Ok(self.low_bits(self.value(a) >> self.amount(by, how)?))
    }

    fn amount(self, by: i128, how: Fit) -> Result<u32, Fault> {
        let by = if how == Fit::Wrap { by.rem_euclid(i128::from(self.bits)) } else { by };
        u32::try_from(by).ok().filter(|&n| n < self.bits()).ok_or(Fault::ShiftAmount)
    }

    pub fn order(self, a: u64, b: u64) -> Ordering {
        self.value(a).cmp(&self.value(b))
    }
}
