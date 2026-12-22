//! Floats as text: reading a decimal or hexadecimal literal, rounded once and correctly, and printing the
//! fewest digits that read back as the same number.

use super::FloatType;
use super::big::Big;

/// Past this many digits only "is there more" can matter: a number halfway between two `f64`s, where the
/// rounding turns, has at most 768, one more than an `f64` itself, and the other types' have fewer.
const MAX_DIGITS: usize = 800;

/// Beyond 10^±400 every type gives infinity or zero.
const MAX_MAGNITUDE: i64 = 400;

/// Exponents stop counting here. Larger than the length of any text, so no zeros can make up for it.
const MAX_EXPONENT: i64 = 1 << 60;

/// A float literal's value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Literal {
    pub bits: u64,
    /// The type has exactly the number that was written, so nothing was rounded.
    pub exact: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LiteralError {
    /// Not a float literal.
    Malformed,
    /// It would round to infinity.
    TooLarge,
    /// It isn't zero, but would round to it.
    TooSmall,
}

/// What a text says, before it is rounded to a type.
enum Number {
    /// Digits from 0 to 9, the first not 0, times `10^exp`.
    Decimal { digits: Vec<u8>, exp: i64 },
    /// `sig * 2^exp`, or if `more` a little above it.
    Hex { sig: u128, exp: i64, more: bool },
}

impl FloatType {
    /// Reads a literal without its suffix: `1`, `1.5`, `1_000.5e-3` or `0x1.8p-3`. The sign isn't part
    /// of it, and the result is rounded straight to this type, never through a wider one.
    pub fn literal(self, text: &str) -> Result<Literal, LiteralError> {
        let number = scan(text.as_bytes()).ok_or(LiteralError::Malformed)?;
        let (bits, exact) = number.round(self);
        if self.is_infinite(bits) {
            Err(LiteralError::TooLarge)
        } else if bits == 0 && !exact {
            Err(LiteralError::TooSmall)
        } else {
            Ok(Literal { bits, exact })
        }
    }

    /// Reads what [`FloatType::text`] prints, and literals with or without a minus sign. What is too large
    /// becomes infinity and what is too small zero, as in IEEE.
    pub fn parse(self, text: &str) -> Option<u64> {
        let (neg, text) = text.strip_prefix('-').map_or((false, text), |rest| (true, rest));
        let bits = match text {
            "NaN" if !neg => self.nan(),
            "inf" => self.infinity(false),
            _ => scan(text.as_bytes())?.round(self).0,
        };
        Some(if neg { self.neg(bits) } else { bits })
    }

    #[expect(clippy::arithmetic_side_effects, reason = "the point is within 400 of 0, as the exponent of a float is")]
    /// The shortest text that reads back as the same number, and of those the nearest to it. Laid out as
    /// Rust's `{:?}` does: `1.0`, `0.0001`, `1.5e-5`, `1e16`, `-0.0`, `inf`, `NaN`.
    pub fn text(self, bits: u64) -> String {
        if self.is_nan(bits) {
            return "NaN".to_owned();
        }
        let sign = if self.is_negative(bits) { "-" } else { "" };
        let magnitude = self.abs(bits);
        if self.is_infinite(bits) {
            return format!("{sign}inf");
        }
        if magnitude == 0 {
            return format!("{sign}0.0");
        }
        let (digits, point) = self.shortest(magnitude);
        let zeros = |n: i32| "0".repeat(usize::try_from(n).unwrap_or(0));
        let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
        if !(-3..=16).contains(&point) {
            let (first, rest) = digits.split_at(1);
            let dot = if rest.is_empty() { "" } else { "." };
            format!("{sign}{first}{dot}{rest}e{}", point - 1)
        } else if point <= 0 {
            format!("{sign}0.{}{digits}", zeros(-point))
        } else if point >= count {
            format!("{sign}{digits}{}.0", zeros(point - count))
        } else {
            let (whole, fraction) = digits.split_at(usize::try_from(point).unwrap_or(0));
            format!("{sign}{whole}.{fraction}")
        }
    }

    /// The digits and where the point is: `0.digits * 10^point`. The magnitude is finite and not zero.
    ///
    /// Steele and White's method ("How to Print Floating-Point Numbers Accurately", 1990) in whole numbers:
    /// digits come from `rest / scale` until what is left is inside the interval that reads back as this
    /// number. `below` and `above` are the distances to that interval's ends.
    #[expect(clippy::arithmetic_side_effects, reason = "the exponent is a float's, so within 1100 of 0")]
    fn shortest(self, magnitude: u64) -> (String, i32) {
        let (sig, exp) = self.significand(magnitude);
        // A power of two is nearer to the float below it, unless the exponent can't get smaller.
        let uneven = sig == 1 << (self.precision() - 1) && exp > self.min_exponent();
        let extra = usize::from(uneven);
        let (up, down) = (exp.max(0).unsigned_abs() as usize, exp.min(0).unsigned_abs() as usize);

        let (mut rest, mut scale, mut below) = (Big::new(sig), Big::new(1), Big::new(1));
        rest.shl(up + 1 + extra);
        scale.shl(down + 1 + extra);
        below.shl(up);
        let mut above = below.clone();
        above.shl(extra);

        // Never above the right point, and at most one below: 0.30103 is just over log10(2).
        let length = 64 - sig.leading_zeros().cast_signed();
        let mut point = ((length + exp - 1) * 30103).div_euclid(100_000);
        if point >= 0 {
            scale.mul_pow5(point.unsigned_abs());
            scale.shl(point.unsigned_abs() as usize);
        } else {
            for n in [&mut rest, &mut below, &mut above] {
                n.mul_pow5(point.unsigned_abs());
                n.shl(point.unsigned_abs() as usize);
            }
        }

        // A tie reads as the even one, so an even number's interval has its ends.
        let even = sig % 2 == 0;
        let reaches = |n: &Big, end: &Big| n > end || even && n == end;
        let passes = |rest: &Big, above: &Big, scale: &Big| {
            let mut sum = rest.clone();
            sum.add(above);
            reaches(&sum, scale)
        };
        // The interval of a number with almost no precision left can reach a power of ten that is further
        // away than a digit below it: 9.2e-41 in `bf16` is `9e-41`, not `1e-40`.
        let nearer_ten = |rest: &Big, scale: &Big| {
            let (mut rest, mut scale) = (rest.clone(), scale.clone());
            rest.mul_add(20, 0);
            scale.mul_add(19, 0);
            rest >= scale
        };
        while passes(&rest, &above, &scale) && nearer_ten(&rest, &scale) {
            scale.mul_add(10, 0);
            point += 1;
        }

        let mut digits = String::new();
        loop {
            for n in [&mut rest, &mut below, &mut above] {
                n.mul_add(10, 0);
            }
            let mut digit = b'0';
            while rest >= scale {
                rest.sub(&scale);
                digit += 1;
            }
            let (low, high) = (reaches(&below, &rest), passes(&rest, &above, &scale));
            if !low && !high {
                digits.push(char::from(digit));
                continue;
            }
            rest.mul_add(2, 0);
            // Halfway goes up, as in Rust. Never past 9: the digit before would have ended it.
            let up = high && (!low || rest >= scale);
            digits.push(char::from(if up { digit + 1 } else { digit }));
            return (digits, point);
        }
    }
}

impl Number {
    /// The nearest float, and whether it is this number.
    fn round(&self, to: FloatType) -> (u64, bool) {
        let limit = |exp: i64| i32::try_from(exp.clamp(-100_000, 100_000)).unwrap_or(0);
        match self {
            Number::Hex { sig, exp, more } => to.round(false, *sig, limit(*exp), *more),
            Number::Decimal { digits, .. } if digits.is_empty() => (0, true),
            Number::Decimal { digits, exp } => {
                let point = exp.saturating_add(i64::try_from(digits.len()).unwrap_or(i64::MAX));
                if point.abs() > MAX_MAGNITUDE {
                    return to.round(false, 1, limit(point.saturating_mul(10)), false);
                }
                let exp = limit(*exp);
                let mut n = Big::from_digits(digits);
                let mut twos = exp;
                let mut left = false;
                if exp >= 0 {
                    n.mul_pow5(exp.unsigned_abs());
                } else {
                    // Enough bits that at least 66 are left after dividing: 7/3 is over log2(5).
                    let power = exp.unsigned_abs();
                    let shift = (power as usize).saturating_mul(7).div_euclid(3).saturating_add(68).saturating_sub(n.bit_length());
                    n.shl(shift);
                    left = n.div_pow5(power);
                    twos = twos.saturating_sub(i32::try_from(shift).unwrap_or(0));
                }
                let (top, below, more) = n.top();
                to.round(false, top, twos.saturating_add(i32::try_from(below).unwrap_or(0)), more || left)
            }
        }
    }
}

fn scan(text: &[u8]) -> Option<Number> {
    match text {
        [b'0', b'x', rest @ ..] => scan_hex(rest),
        _ => scan_decimal(text),
    }
}

/// Takes digits and `_` off the front of `text`, a digit first.
fn take_digits<'a>(text: &mut &'a [u8], is_digit: fn(&u8) -> bool) -> Option<&'a [u8]> {
    text.first().filter(|b| is_digit(b))?;
    let end = text.iter().position(|b| !is_digit(b) && *b != b'_').unwrap_or(text.len());
    let (digits, rest) = text.split_at(end);
    *text = rest;
    Some(digits)
}

/// The digits before the point and after it.
fn take_number<'a>(text: &mut &'a [u8], is_digit: fn(&u8) -> bool) -> Option<(&'a [u8], &'a [u8])> {
    let whole = take_digits(text, is_digit)?;
    let Some(rest) = text.strip_prefix(b".") else { return Some((whole, b"")) };
    *text = rest;
    Some((whole, take_digits(text, is_digit)?))
}

/// All of `text` as an exponent: an optional sign, then digits.
fn exponent(text: &[u8]) -> Option<i64> {
    let (neg, mut text) = match text {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, text),
    };
    let digits = take_digits(&mut text, u8::is_ascii_digit)?;
    if !text.is_empty() {
        return None;
    }
    let size = digits
        .iter()
        .filter(|b| **b != b'_')
        .fold(0i64, |n, b| n.saturating_mul(10).saturating_add(i64::from(b.saturating_sub(b'0'))).min(MAX_EXPONENT));
    Some(if neg { size.saturating_neg() } else { size })
}

fn scan_decimal(mut text: &[u8]) -> Option<Number> {
    let (whole, fraction) = take_number(&mut text, u8::is_ascii_digit)?;
    let mut exp = match text {
        [] => 0,
        [b'e' | b'E', rest @ ..] => exponent(rest)?,
        _ => return None,
    };
    let mut digits = Vec::new();
    let mut more = false;
    for (part, step) in [(whole, 0), (fraction, 1)] {
        for b in part.iter().filter(|b| **b != b'_') {
            let digit = b.saturating_sub(b'0');
            exp = exp.saturating_sub(step);
            if digits.len() == MAX_DIGITS {
                more |= digit != 0;
                exp = exp.saturating_add(1);
            } else if digit != 0 || !digits.is_empty() {
                digits.push(digit);
            }
        }
    }
    if more {
        digits.push(1);
        exp = exp.saturating_sub(1);
    }
    Some(Number::Decimal { digits, exp })
}

/// The exponent, a power of two, is required: without it `0x1` is an integer.
fn scan_hex(mut text: &[u8]) -> Option<Number> {
    let (whole, fraction) = take_number(&mut text, u8::is_ascii_hexdigit)?;
    let [b'p' | b'P', rest @ ..] = text else { return None };
    let mut exp = exponent(rest)?;
    let (mut sig, mut more) = (0u128, false);
    for (part, step) in [(whole, 0), (fraction, 4)] {
        for digit in part.iter().filter_map(|b| char::from(*b).to_digit(16)) {
            exp = exp.saturating_sub(step);
            if sig >> 124 == 0 {
                sig = sig << 4 | u128::from(digit);
            } else {
                more |= digit != 0;
                exp = exp.saturating_add(4);
            }
        }
    }
    Some(Number::Hex { sig, exp, more })
}
