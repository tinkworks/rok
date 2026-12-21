//! Integer arithmetic of any width up to 64 bits, on the bits of the numbers.
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "the bits of a number are taken from a wider one"
)]

use super::{BinOp, CmpOp};

/// The bits that a number of this many has.
pub(super) fn mask(bits: u16) -> u64 {
    if bits >= 64 { u64::MAX } else { (1 << bits) - 1 }
}

/// The two words of a value: an address and a length, for a slice or a string.
pub(super) fn words(bits: u128) -> (u64, u64) {
    (bits as u64, (bits >> 64) as u64)
}

pub(super) fn from_words(low: u64, high: u64) -> u128 {
    u128::from(high) << 64 | u128::from(low)
}

/// How an integer type reads its bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Int {
    pub(super) signed: bool,
    /// 1 to 64.
    pub(super) bits: u16,
}

impl Int {
    /// The number these bits are.
    pub(super) fn read(self, bits: u64) -> i128 {
        let bits = bits & mask(self.bits);
        if self.signed && bits >> (self.bits - 1) & 1 == 1 { i128::from((bits | !mask(self.bits)) as i64) } else { i128::from(bits) }
    }

    /// The bits of a number that are kept, and whether they are all of it.
    pub(super) fn write(self, x: i128) -> (u64, bool) {
        let bits = x as u64 & mask(self.bits);
        (bits, self.read(bits) == x)
    }

    /// The bits of the result, and whether it fits. `None` for a division by zero.
    pub(super) fn binary(self, op: BinOp, left: u64, right: u64) -> Option<(u64, bool)> {
        let (a, b) = (self.read(left), self.read(right));
        Some(match op {
            BinOp::Add => self.write(a + b),
            BinOp::Sub => self.write(a - b),
            BinOp::Mul => {
                // Two unsigned 64-bit numbers can give one that doesn't fit an `i128`; its low bits are still right.
                let (product, over) = a.overflowing_mul(b);
                let (bits, fits) = self.write(product);
                (bits, fits && !over)
            }
            BinOp::Div => self.write(a.checked_div(b)?),
            BinOp::Rem => {
                let fits = self.write(a.checked_div(b)?).1;
                (self.write(a % b).0, fits)
            }
            BinOp::And => (left & right, true),
            BinOp::Or => (left | right, true),
            BinOp::Xor => (left ^ right, true),
            BinOp::Shl | BinOp::Shr => return None,
        })
    }

    /// The bits of the nearest number that fits.
    pub(super) fn clamp(self, x: i128) -> u64 {
        let top = if self.signed { mask(self.bits - 1) } else { mask(self.bits) };
        let least = if self.signed { -1 - i128::from(top) } else { 0 };
        self.write(x.clamp(least, i128::from(top))).0
    }

    /// Shifts by `amount`, a number of any type.
    pub(super) fn shift(self, op: BinOp, of: u64, amount: i128) -> (u64, bool) {
        let bits = i128::from(self.bits);
        let by = amount.rem_euclid(bits) as u32;
        let shifted = if op == BinOp::Shl { (self.read(of) as u64) << by } else { (self.read(of) >> by) as u64 };
        (shifted & mask(self.bits), (0..bits).contains(&amount))
    }

    pub(super) fn compare(self, op: CmpOp, left: u64, right: u64) -> bool {
        let (a, b) = (self.read(left), self.read(right));
        match op {
            CmpOp::Eq => a == b,
            CmpOp::Ne => a != b,
            CmpOp::Lt => a < b,
            CmpOp::Le => a <= b,
            CmpOp::Gt => a > b,
            CmpOp::Ge => a >= b,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair of 8-bit numbers, against Rust's own arithmetic.
    #[test]
    fn eight_bit_arithmetic_is_what_rust_does() {
        macro_rules! check {
            ($t:ty, $signed:literal) => {
                let int = Int { signed: $signed, bits: 8 };
                for (x, y) in (0..=u8::MAX).flat_map(|x| (0..=u8::MAX).map(move |y| (x, y))) {
                    let (a, b, l, r) = (x as $t, y as $t, u64::from(x), u64::from(y));
                    let bits = |(v, over): ($t, bool)| (u64::from(v as u8), !over);
                    assert_eq!(int.binary(BinOp::Add, l, r), Some(bits(a.overflowing_add(b))));
                    assert_eq!(int.binary(BinOp::Sub, l, r), Some(bits(a.overflowing_sub(b))));
                    assert_eq!(int.binary(BinOp::Mul, l, r), Some(bits(a.overflowing_mul(b))));
                    assert_eq!(int.binary(BinOp::Div, l, r), (b != 0).then(|| bits(a.overflowing_div(b))));
                    assert_eq!(int.binary(BinOp::Rem, l, r), (b != 0).then(|| bits(a.overflowing_rem(b))));
                    // The amount as a signed number: one below zero wraps, as a large one does.
                    let by = i128::from(y as i8);
                    let (shl, shr) = (a.wrapping_shl(u32::from(y)), a.wrapping_shr(u32::from(y)));
                    assert_eq!(int.shift(BinOp::Shl, l, by), bits((shl, y >= 8)));
                    assert_eq!(int.shift(BinOp::Shr, l, by), bits((shr, y >= 8)));
                    let is = [
                        (CmpOp::Eq, a == b),
                        (CmpOp::Ne, a != b),
                        (CmpOp::Lt, a < b),
                        (CmpOp::Le, a <= b),
                        (CmpOp::Gt, a > b),
                        (CmpOp::Ge, a >= b),
                    ];
                    assert!(is.iter().all(|&(op, want)| int.compare(op, l, r) == want));
                }
            };
        }
        let (i, u) = (Int { signed: true, bits: 8 }, Int { signed: false, bits: 8 });
        for x in -400..400 {
            assert_eq!(i.clamp(x), u64::from(x.clamp(-128, 127) as u8));
            assert_eq!(u.clamp(x), u64::from(x.clamp(0, 255) as u8));
        }
        check!(u8, false);
        check!(i8, true);
    }

    #[test]
    fn the_widest_numbers_wrap_where_they_should() {
        let (i, u) = (Int { signed: true, bits: 64 }, Int { signed: false, bits: 64 });
        let min = i64::MIN as u64;
        assert_eq!(i.binary(BinOp::Div, min, u64::MAX), Some((min, false)));
        assert_eq!(i.binary(BinOp::Rem, min, u64::MAX), Some((0, false)));
        assert_eq!(u.binary(BinOp::Mul, u64::MAX, u64::MAX), Some((1, false)));
        assert_eq!(u.binary(BinOp::Mul, u64::MAX, 1), Some((u64::MAX, true)));
        assert_eq!(u.binary(BinOp::Sub, 0, 1), Some((u64::MAX, false)));
        assert_eq!(i.shift(BinOp::Shr, min, 63), (u64::MAX, true));
        assert_eq!(i.shift(BinOp::Shl, 1, 64), (1, false));
    }
}
