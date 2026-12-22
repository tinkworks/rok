//! Numbers as rok defines them (docs/numbers.md), computed the same way on any host: for constants and
//! for the MIR interpreter, and as the reference that compiled code is tested against.
//!
//! A type is data, a [`Scalar`], and a value is its bits in the low end of a `u64`, the rest zero. So one
//! function serves every width, and nothing here depends on a Rust type of that width.

// The text of literals comes from outside: checked math, except where a module says what bounds its numbers.
#![deny(clippy::arithmetic_side_effects)]

mod big;
mod float;
mod int;
mod reduce;
#[cfg(test)]
#[expect(clippy::arithmetic_side_effects, reason = "test code: a wrong result fails the test")]
mod tests;
mod text;

pub use float::{FloatOp, FloatType, Whole};
pub use int::{IntOp, IntType};
pub use text::{Literal, LiteralError};

/// The type of one number.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Scalar {
    Int(IntType),
    Float(FloatType),
}

/// What to do with a result that its type can't hold.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Fit {
    /// Stop the program: the answer is a [`Fault`]. What the ordinary operators do in a dev build, the
    /// interpreter and `rok test`, and `/`, `%` and the conversion `u8(x)` in every build.
    Stop,
    /// Keep the low bits. What `+`, `-`, `*` and shifts do in a release build.
    Wrap,
    /// Take the nearest value the type has.
    Clamp,
}

/// Why a program stops at an operation.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Fault {
    /// The type can't hold the result.
    Overflow,
    DivideByZero,
    /// A shift by a negative amount, or by the type's width or more.
    ShiftAmount,
    /// A number with a fraction isn't an integer.
    Fraction,
    /// A NaN has no value as an integer.
    NotANumber,
}

impl Scalar {
    /// Every number type, in the order of the docs.
    pub const ALL: &[Scalar] = &[
        Scalar::Int(IntType::I8),
        Scalar::Int(IntType::I16),
        Scalar::Int(IntType::I32),
        Scalar::Int(IntType::I64),
        Scalar::Int(IntType::U8),
        Scalar::Int(IntType::U16),
        Scalar::Int(IntType::U32),
        Scalar::Int(IntType::U64),
        Scalar::Float(FloatType::F16),
        Scalar::Float(FloatType::Bf16),
        Scalar::Float(FloatType::F32),
        Scalar::Float(FloatType::F64),
    ];

    /// The type's name in rok.
    pub fn name(self) -> &'static str {
        match self {
            Scalar::Int(t) => t.name(),
            Scalar::Float(t) => t.name(),
        }
    }

    pub fn from_name(name: &str) -> Option<Scalar> {
        Self::ALL.iter().copied().find(|t| t.name() == name)
    }

    /// The width in bits.
    pub fn bits(self) -> u32 {
        match self {
            Scalar::Int(t) => t.bits(),
            Scalar::Float(t) => t.bits(),
        }
    }

    /// Whether `to` holds every value of this type, so that the conversion may happen by itself. For
    /// floats that includes -0.0 and the infinities, but not which NaN it is.
    pub fn converts_without_loss(self, to: Scalar) -> bool {
        match (self, to) {
            (Scalar::Int(from), Scalar::Int(to)) => from.min() >= to.min() && from.max() <= to.max(),
            // The lowest value of a signed type is a power of two, so it needs no more digits than the
            // highest. Every float type here reaches past the integers it has the digits for.
            (Scalar::Int(from), Scalar::Float(to)) => from.bits().saturating_sub(u32::from(from.signed())) <= to.precision(),
            (Scalar::Float(from), Scalar::Float(to)) => from.precision() <= to.precision() && from.exponent_bits() <= to.exponent_bits(),
            (Scalar::Float(_), Scalar::Int(_)) => false,
        }
    }

    /// Converts a value: `to(x)` in rok with [`Fit::Stop`], and `to.clamp(x)` and `to.wrap(x)`. A float result is
    /// rounded to the nearest. A finite number past the end of a float type stops, clamps to the largest
    /// finite one, or becomes infinity, since a float has nothing to wrap to.
    pub fn convert(self, bits: u64, to: Scalar, how: Fit) -> Result<u64, Fault> {
        let (to, rounded, was_infinite) = match (self, to) {
            (Scalar::Int(from), Scalar::Int(to)) => return to.fit(from.value(bits), how),
            (Scalar::Float(from), Scalar::Int(to)) => return from.to_int(bits, to, how),
            (Scalar::Int(from), Scalar::Float(to)) => (to, to.from_int(from.value(bits)), false),
            (Scalar::Float(from), Scalar::Float(to)) => (to, from.to_float(bits, to), from.is_infinite(bits)),
        };
        match how {
            Fit::Stop if to.is_infinite(rounded) && !was_infinite => Err(Fault::Overflow),
            Fit::Clamp if to.is_infinite(rounded) && !was_infinite => Ok(to.largest(to.is_negative(rounded))),
            _ => Ok(rounded),
        }
    }
}
