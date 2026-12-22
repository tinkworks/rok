//! Just enough arithmetic on whole numbers of any size to read and print floats exactly.
#![expect(clippy::arithmetic_side_effects, reason = "limbs are multiplied in u128, and lengths are of numbers the caller has kept short")]

use std::cmp::Ordering;

/// The largest power of ten, and of five, that fits a `u64`.
const TENS: u32 = 19;
const FIVES: u32 = 27;

/// A whole number, 64 bits a limb, the lowest first and the highest not zero.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Big(Vec<u64>);

impl Big {
    pub(super) fn new(n: u64) -> Big {
        let mut big = Big(vec![n]);
        big.trim();
        big
    }

    /// Digits from 0 to 9, the highest first.
    pub(super) fn from_digits(digits: &[u8]) -> Big {
        let mut big = Big(Vec::new());
        for chunk in digits.chunks(TENS as usize) {
            let (n, scale) = chunk.iter().fold((0, 1), |(n, scale), &d| (n * 10 + u64::from(d), scale * 10));
            big.mul_add(scale, n);
        }
        big
    }

    fn trim(&mut self) {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }

    pub(super) fn bit_length(&self) -> usize {
        self.0.last().map_or(0, |high| self.0.len() * 64 - high.leading_zeros() as usize)
    }

    /// `self * factor + carry`
    pub(super) fn mul_add(&mut self, factor: u64, mut carry: u64) {
        for limb in &mut self.0 {
            (*limb, carry) = split(u128::from(*limb) * u128::from(factor) + u128::from(carry));
        }
        self.0.push(carry);
        self.trim();
    }

    pub(super) fn mul_pow5(&mut self, power: u32) {
        for step in chunks(power) {
            self.mul_add(5u64.pow(step), 0);
        }
    }

    /// Divides, rounding down, and says whether something was left. Rounding down after each step gives
    /// the same as once at the end.
    pub(super) fn div_pow5(&mut self, power: u32) -> bool {
        let mut left = false;
        for step in chunks(power) {
            let divisor = u128::from(5u64.pow(step));
            let mut rest = 0;
            for limb in self.0.iter_mut().rev() {
                let n = u128::from(rest) << 64 | u128::from(*limb);
                *limb = split(n / divisor).0;
                rest = split(n % divisor).0;
            }
            left |= rest != 0;
            self.trim();
        }
        left
    }

    pub(super) fn shl(&mut self, by: usize) {
        self.mul_add(1 << (by % 64), 0);
        if !self.0.is_empty() {
            self.0.splice(0..0, std::iter::repeat_n(0, by / 64));
        }
    }

    pub(super) fn add(&mut self, other: &Big) {
        self.0.resize(self.0.len().max(other.0.len()) + 1, 0);
        let mut carry = 0;
        for (i, limb) in self.0.iter_mut().enumerate() {
            let sum = u128::from(*limb) + u128::from(other.limb(i)) + u128::from(carry);
            (*limb, carry) = split(sum);
        }
        self.trim();
    }

    /// Takes away `other`, which must not be larger.
    pub(super) fn sub(&mut self, other: &Big) {
        let mut borrow = false;
        for (i, limb) in self.0.iter_mut().enumerate() {
            let (n, under) = limb.overflowing_sub(other.limb(i));
            let (n, under_too) = n.overflowing_sub(u64::from(borrow));
            (*limb, borrow) = (n, under || under_too);
        }
        debug_assert!(!borrow, "took a larger number away");
        self.trim();
    }

    fn limb(&self, i: usize) -> u64 {
        self.0.get(i).copied().unwrap_or(0)
    }

    /// The highest 128 bits, how many lie below them, and whether one of those is set.
    pub(super) fn top(&self) -> (u128, usize, bool) {
        let below = self.bit_length().saturating_sub(128);
        let (limbs, bits) = (below / 64, below % 64);
        let mut top = u128::from(self.limb(limbs)) | u128::from(self.limb(limbs + 1)) << 64;
        let mut more = self.0.iter().take(limbs).any(|&limb| limb != 0);
        if bits > 0 {
            more |= top & ((1 << bits) - 1) != 0;
            top = top >> bits | u128::from(self.limb(limbs + 2)) << (128 - bits);
        }
        (top, below, more)
    }
}

impl PartialOrd for Big {
    fn partial_cmp(&self, other: &Big) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Big {
    fn cmp(&self, other: &Big) -> Ordering {
        self.0.len().cmp(&other.0.len()).then_with(|| self.0.iter().rev().cmp(other.0.iter().rev()))
    }
}

/// `power` in steps that `FIVES` allows.
fn chunks(power: u32) -> impl Iterator<Item = u32> {
    let rest = power % FIVES;
    std::iter::repeat_n(FIVES, (power / FIVES) as usize).chain((rest > 0).then_some(rest))
}

#[expect(clippy::cast_possible_truncation, reason = "the low half and the high half")]
fn split(n: u128) -> (u64, u64) {
    (n as u64, (n >> 64) as u64)
}
