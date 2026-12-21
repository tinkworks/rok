//! Numbers as rok defines them (docs/numbers.md), computed the same way on any host: for constants and
//! for the MIR interpreter, and as the reference that compiled code is tested against.
//!
//! A type is data, a [`Scalar`], and a value is its bits in the low end of a `u64`, the rest zero. So one
//! function serves every width, and nothing here depends on a Rust type of that width.

mod big;
mod float;
mod int;
#[cfg(test)]
mod tests;
mod text;

pub use float::{FloatOp, FloatType};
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
    /// Stop the program: the answer is a [`Fault`]. What the ordinary operators do.
    Stop,
    /// Keep the low bits.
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
            (Scalar::Int(from), Scalar::Float(to)) => from.bits() - u32::from(from.signed()) <= to.precision(),
            (Scalar::Float(from), Scalar::Float(to)) => from.precision() <= to.precision() && from.exponent_bits() <= to.exponent_bits(),
            (Scalar::Float(_), Scalar::Int(_)) => false,
        }
    }

    /// Converts a value. `how` is for an integer result that doesn't fit; a float result is rounded to the
    /// nearest, and a float's fraction is dropped on the way to an integer (see [`FloatType::is_whole`]).
    pub fn convert(self, bits: u64, to: Scalar, how: Fit) -> Result<u64, Fault> {
        match (self, to) {
            (Scalar::Int(from), Scalar::Int(to)) => to.fit(from.value(bits), how),
            (Scalar::Int(from), Scalar::Float(to)) => Ok(to.from_int(from.value(bits))),
            (Scalar::Float(from), Scalar::Float(to)) => Ok(from.to_float(bits, to)),
            (Scalar::Float(from), Scalar::Int(to)) => from.to_int(bits, to, how),
        }
    }
}
