//! Floats: IEEE 754 binary formats, rounded to the nearest and ties to even.
//!
//! Every operation has a version in integers here, the same for the four formats. For `+ - * /` and the
//! square root of `f32` and `f64` Rust's own operations are used instead: Rust promises the IEEE result
//! for them, but not which NaN comes out. The fused multiply-add and the remainder go through the
//! platform's libm in Rust on some hosts, so those are always computed here.

use super::{Fault, Fit, IntType};
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FloatType {
    F16,
    /// `f32` with the last 16 bits cut off: its range, with 8 bits of precision.
    Bf16,
    F32,
    F64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
    /// Exact, with the sign of the left side: Rust's `%` and C's `fmod`, not IEEE's `remainder`.
    Rem,
}

/// A finite number: `sig * 2^exp`, negative if `neg`. Zero has a sign too.
#[derive(Clone, Copy)]
struct Finite {
    neg: bool,
    sig: u128,
    exp: i32,
}

#[derive(Clone, Copy)]
enum Parts {
    Nan,
    Inf { neg: bool },
    Finite(Finite),
}

impl FloatType {
    /// The width in bits.
    pub fn bits(self) -> u32 {
        match self {
            FloatType::F16 | FloatType::Bf16 => 16,
            FloatType::F32 => 32,
            FloatType::F64 => 64,
        }
    }

    /// The bits of precision, the leading one that isn't stored included.
    pub fn precision(self) -> u32 {
        match self {
            FloatType::F16 => 11,
            FloatType::Bf16 => 8,
            FloatType::F32 => 24,
            FloatType::F64 => 53,
        }
    }

    pub(super) fn exponent_bits(self) -> u32 {
        self.bits() - self.precision()
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            FloatType::F16 => "f16",
            FloatType::Bf16 => "bf16",
            FloatType::F32 => "f32",
            FloatType::F64 => "f64",
        }
    }

    /// The exponent of the smallest number above zero, and of the last bit of the smallest normal one.
    pub(super) fn min_exponent(self) -> i32 {
        3 - (1 << (self.exponent_bits() - 1)) - self.precision().cast_signed()
    }

    fn sign_bit(self) -> u64 {
        1 << (self.bits() - 1)
    }

    fn signed(self, neg: bool, magnitude: u64) -> u64 {
        if neg { magnitude | self.sign_bit() } else { magnitude }
    }

    pub fn infinity(self, neg: bool) -> u64 {
        self.signed(neg, ((1 << self.exponent_bits()) - 1) << (self.precision() - 1))
    }

    /// The one NaN that every operation here gives: positive and quiet, with no payload.
    pub fn nan(self) -> u64 {
        self.infinity(false) | 1 << (self.precision() - 2)
    }

    pub fn is_nan(self, a: u64) -> bool {
        self.abs(a) > self.infinity(false)
    }

    pub fn is_infinite(self, a: u64) -> bool {
        self.abs(a) == self.infinity(false)
    }

    pub fn is_negative(self, a: u64) -> bool {
        a & self.sign_bit() != 0
    }

    fn parts(self, a: u64) -> Parts {
        let neg = self.is_negative(a);
        let magnitude = self.abs(a);
        match magnitude.cmp(&self.infinity(false)) {
            Ordering::Greater => Parts::Nan,
            Ordering::Equal => Parts::Inf { neg },
            Ordering::Less => {
                let (sig, exp) = self.significand(magnitude);
                Parts::Finite(Finite { neg, sig: u128::from(sig), exp })
            }
        }
    }

    /// A finite magnitude as `sig * 2^exp`.
    pub(super) fn significand(self, magnitude: u64) -> (u64, i32) {
        let stored = self.precision() - 1;
        let fraction = magnitude & ((1 << stored) - 1);
        // The exponent field has at most 11 bits.
        match i32::try_from(magnitude >> stored).unwrap_or(i32::MAX) {
            0 => (fraction, self.min_exponent()),
            field => (fraction | 1 << stored, self.min_exponent() + field - 1),
        }
    }

    /// The float nearest to `sig * 2^exp`, and whether it is that number. `more` says that the number is a
    /// little larger, by less than one in the last place of `sig`, which then has more bits than the
    /// precision and one to spare.
    pub(super) fn round(self, neg: bool, sig: u128, exp: i32, more: bool) -> (u64, bool) {
        if sig == 0 {
            return (self.signed(neg, 0), !more);
        }
        let length = 128 - sig.leading_zeros().cast_signed();
        // The exponent of the result's last bit.
        let last = (exp + length - self.precision().cast_signed()).max(self.min_exponent());
        let (mut kept, mut exact) = (0, false);
        if last <= exp {
            // At most the precision wide, so nothing is shifted out.
            kept = sig << (exp - last);
            exact = !more;
        } else if last - exp <= 128 {
            let cut = last - exp;
            let half = 1 << (cut - 1);
            kept = sig.checked_shr(cut.cast_unsigned()).unwrap_or(0);
            let rest = sig & (half | (half - 1));
            exact = rest == 0 && !more;
            if rest > half || rest == half && (more || kept & 1 == 1) {
                kept += 1;
            }
        }
        // A normal number's leading one adds one to the exponent field, and so does a carry out of the
        // fraction.
        let field = u64::from((last - self.min_exponent()).cast_unsigned());
        let infinity = self.infinity(false);
        if field >= 1 << self.exponent_bits() {
            return (self.signed(neg, infinity), false);
        }
        let magnitude = (field << (self.precision() - 1)) + u64::try_from(kept).unwrap_or(u64::MAX);
        if magnitude >= infinity {
            return (self.signed(neg, infinity), false);
        }
        (self.signed(neg, magnitude), exact)
    }

    fn rounded(self, n: Finite, more: bool) -> u64 {
        self.round(n.neg, n.sig, n.exp, more).0
    }

    pub fn binary(self, op: FloatOp, a: u64, b: u64) -> u64 {
        let native = match self {
            FloatType::F32 => native32(op, a, b),
            FloatType::F64 => native64(op, a, b),
            FloatType::F16 | FloatType::Bf16 => None,
        };
        match native {
            Some(bits) if self.is_nan(bits) => self.nan(),
            Some(bits) => bits,
            None => self.binary_in_integers(op, a, b),
        }
    }

    pub(super) fn binary_in_integers(self, op: FloatOp, a: u64, b: u64) -> u64 {
        let b = if op == FloatOp::Sub { self.neg(b) } else { b };
        let (x, y) = (self.parts(a), self.parts(b));
        // The signs differ.
        let neg = self.is_negative(a) != self.is_negative(b);
        match (op, x, y) {
            (_, Parts::Nan, _)
            | (_, _, Parts::Nan)
            | (FloatOp::Rem, Parts::Inf { .. }, _)
            | (FloatOp::Div, Parts::Inf { .. }, Parts::Inf { .. }) => self.nan(),
            (FloatOp::Add | FloatOp::Sub, Parts::Finite(x), Parts::Finite(y)) => self.sum(x, y),
            (FloatOp::Add | FloatOp::Sub, Parts::Inf { .. }, Parts::Inf { .. }) if neg => self.nan(),
            (FloatOp::Add | FloatOp::Sub, Parts::Inf { neg }, _) | (FloatOp::Add | FloatOp::Sub, _, Parts::Inf { neg }) => {
                self.infinity(neg)
            }
            (FloatOp::Mul, Parts::Finite(x), Parts::Finite(y)) => self.rounded(product(x, y), false),
            (FloatOp::Mul, _, _) if self.abs(a) == 0 || self.abs(b) == 0 => self.nan(),
            (FloatOp::Mul, _, _) | (FloatOp::Div, Parts::Inf { .. }, _) => self.infinity(neg),
            (FloatOp::Div, Parts::Finite(x), Parts::Finite(y)) => match (x.sig, y.sig) {
                (0, 0) => self.nan(),
                (_, 0) => self.infinity(neg),
                (0, _) => self.signed(neg, 0),
                _ => {
                    let x = x.raised(127);
                    let quotient = Finite { neg, sig: x.sig / y.sig, exp: x.exp - y.exp };
                    self.rounded(quotient, x.sig % y.sig != 0)
                }
            },
            (FloatOp::Div, _, Parts::Inf { .. }) => self.signed(neg, 0),
            (FloatOp::Rem, Parts::Finite(_), Parts::Inf { .. }) => a,
            (FloatOp::Rem, Parts::Finite(x), Parts::Finite(y)) => self.remainder(a, x, y),
        }
    }

    fn remainder(self, a: u64, x: Finite, y: Finite) -> u64 {
        if y.sig == 0 {
            return self.nan();
        }
        let mut n = x.exp - y.exp;
        if n < 0 {
            // `x` in units of its own last place, which are smaller than `y`'s.
            let Some(y) = y.sig.checked_mul(1u128.checked_shl(n.unsigned_abs()).unwrap_or(0)) else { return a };
            // A shift past the end gives 0: `y` is then far above `x`.
            return if y == 0 { a } else { self.rounded(Finite { sig: x.sig % y, ..x }, false) };
        }
        let mut sig = x.sig % y.sig;
        while n > 0 {
            let step = n.min(64);
            sig = (sig << step) % y.sig;
            n -= step;
        }
        self.rounded(Finite { neg: x.neg, sig, exp: y.exp }, false)
    }

    /// `x + y`, rounded once. Each has at most 106 bits.
    fn sum(self, x: Finite, y: Finite) -> u64 {
        match (x.sig, y.sig) {
            // An exact zero is positive, unless both sides were negative zeros.
            (0, 0) => return self.signed(x.neg && y.neg, 0),
            (0, _) => return self.rounded(y, false),
            (_, 0) => return self.rounded(x, false),
            _ => {}
        }
        // One bit free for a carry. What the smaller one loses below is far below the last place kept: it
        // loses bits only when it is 20 places lower or more, and then the difference keeps 124 bits.
        let (x, y) = (x.raised(126), y.raised(126));
        let (x, y) = if (x.exp, x.sig) < (y.exp, y.sig) { (y, x) } else { (x, y) };
        let shift = (x.exp - y.exp).unsigned_abs();
        let low = y.sig.checked_shr(shift).unwrap_or(0);
        let more = low.checked_shl(shift).unwrap_or(0) != y.sig;
        let sig = if x.neg == y.neg { x.sig + low } else { x.sig - low - u128::from(more) };
        if sig == 0 {
            return 0;
        }
        self.rounded(Finite { sig, ..x }, more)
    }

    /// `a * b + addend`, rounded once.
    pub fn mul_add(self, a: u64, b: u64, addend: u64) -> u64 {
        match (self.parts(a), self.parts(b), self.parts(addend)) {
            (Parts::Finite(x), Parts::Finite(y), Parts::Finite(last)) => self.sum(product(x, y), last),
            (Parts::Finite(_), Parts::Finite(_), _) => self.binary_in_integers(FloatOp::Add, 0, addend),
            // The product is infinite or NaN, with nothing to round.
            _ => self.binary_in_integers(FloatOp::Add, self.binary_in_integers(FloatOp::Mul, a, b), addend),
        }
    }

    pub fn sqrt(self, a: u64) -> u64 {
        let bits = match self {
            FloatType::F32 => u64::from(f32::from_bits(low32(a)).sqrt().to_bits()),
            FloatType::F64 => f64::from_bits(a).sqrt().to_bits(),
            FloatType::F16 | FloatType::Bf16 => self.sqrt_in_integers(a),
        };
        if self.is_nan(bits) { self.nan() } else { bits }
    }

    pub(super) fn sqrt_in_integers(self, a: u64) -> u64 {
        match self.parts(a) {
            Parts::Finite(x) if x.sig == 0 => a,
            Parts::Finite(x) if !x.neg => {
                let mut x = x.raised(126);
                if x.exp % 2 != 0 {
                    x = Finite { sig: x.sig << 1, exp: x.exp - 1, ..x };
                }
                let root = x.sig.isqrt();
                self.rounded(Finite { neg: false, sig: root, exp: x.exp / 2 }, root * root != x.sig)
            }
            Parts::Inf { neg: false } => a,
            _ => self.nan(),
        }
    }

    /// Flips the sign, of a zero and a NaN too: not the same as `0.0 - a`.
    pub fn neg(self, a: u64) -> u64 {
        a ^ self.sign_bit()
    }

    pub fn abs(self, a: u64) -> u64 {
        a & (self.sign_bit() - 1)
    }

    /// IEEE's order, for `==` and `<`: none with a NaN, and the two zeros are equal.
    pub fn order(self, a: u64, b: u64) -> Option<Ordering> {
        if self.is_nan(a) || self.is_nan(b) {
            None
        } else if self.abs(a) == 0 && self.abs(b) == 0 {
            Some(Ordering::Equal)
        } else {
            Some(self.total_order(a, b))
        }
    }

    /// IEEE's `totalOrder`, for sorting: negative NaNs, -inf to -0.0, 0.0 to inf, positive NaNs.
    pub fn total_order(self, a: u64, b: u64) -> Ordering {
        let key = |v| {
            let magnitude = i128::from(self.abs(v));
            if self.is_negative(v) { -magnitude - 1 } else { magnitude }
        };
        key(a).cmp(&key(b))
    }

    /// The nearest float of the type `to`. A NaN becomes `to`'s own.
    pub fn to_float(self, a: u64, to: FloatType) -> u64 {
        match self.parts(a) {
            Parts::Nan => to.nan(),
            Parts::Inf { neg } => to.infinity(neg),
            Parts::Finite(x) => to.rounded(x, false),
        }
    }

    /// The float nearest to an integer.
    pub fn from_int(self, v: i128) -> u64 {
        self.round(v < 0, v.unsigned_abs(), 0, false).0
    }

    /// The integer that is left without the fraction, fitted to the type `to`. A NaN stops whatever `how`
    /// says, and so does an infinity that would wrap: it has no low bits.
    pub fn to_int(self, a: u64, to: IntType, how: Fit) -> Result<u64, Fault> {
        let end = |neg| if neg { i128::MIN } else { i128::MAX };
        let whole = match self.parts(a) {
            Parts::Nan => return Err(Fault::NotANumber),
            Parts::Inf { .. } if how == Fit::Wrap => return Err(Fault::Overflow),
            Parts::Inf { neg } => end(neg),
            // Past 64 the low 64 bits are zeros. Up to there at most 53 bits are shifted, which fits.
            Parts::Finite(x) if x.exp > 64 && how == Fit::Wrap => 0,
            Parts::Finite(x) if x.exp > 64 => end(x.neg),
            Parts::Finite(x) => {
                let sig = if x.exp > 0 { x.sig << x.exp } else { x.sig.checked_shr(x.exp.unsigned_abs()).unwrap_or(0) };
                let sig = i128::try_from(sig).unwrap_or(i128::MAX);
                if x.neg { -sig } else { sig }
            }
        };
        to.fit(whole, how)
    }

    /// Whether the value is an integer, so that [`FloatType::to_int`] drops no fraction.
    pub fn is_whole(self, a: u64) -> bool {
        match self.parts(a) {
            Parts::Finite(x) => x.sig == 0 || x.exp >= 0 || x.sig.trailing_zeros() >= x.exp.unsigned_abs(),
            _ => false,
        }
    }
}

impl Finite {
    /// The same number with `sig` exactly `length` bits long, which must be no shorter than it is.
    fn raised(self, length: u32) -> Finite {
        let by = (length + self.sig.leading_zeros()).saturating_sub(128);
        Finite { sig: self.sig << by, exp: self.exp - by.cast_signed(), ..self }
    }
}

fn product(x: Finite, y: Finite) -> Finite {
    Finite { neg: x.neg != y.neg, sig: x.sig * y.sig, exp: x.exp + y.exp }
}

#[expect(clippy::cast_possible_truncation, reason = "an f32's bits are the low 32")]
fn low32(a: u64) -> u32 {
    a as u32
}

fn native32(op: FloatOp, a: u64, b: u64) -> Option<u64> {
    let (x, y) = (f32::from_bits(low32(a)), f32::from_bits(low32(b)));
    let result = match op {
        FloatOp::Add => x + y,
        FloatOp::Sub => x - y,
        FloatOp::Mul => x * y,
        FloatOp::Div => x / y,
        FloatOp::Rem => return None,
    };
    Some(u64::from(result.to_bits()))
}

fn native64(op: FloatOp, a: u64, b: u64) -> Option<u64> {
    let (x, y) = (f64::from_bits(a), f64::from_bits(b));
    let result = match op {
        FloatOp::Add => x + y,
        FloatOp::Sub => x - y,
        FloatOp::Mul => x * y,
        FloatOp::Div => x / y,
        FloatOp::Rem => return None,
    };
    Some(result.to_bits())
}
