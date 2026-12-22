//! rok's own `sum` and `dot`: in fixed groups, so that they are fast and give the same answer on every
//! machine. docs/numbers.md has the definition and the reasons for the two sizes.

use super::{FloatOp, FloatType};

/// The elements of a block. The blocks' answers are added in pairs.
pub(super) const BLOCK: usize = 2048;

impl FloatType {
    /// The running sums in a block: 128 bytes of them, in the type that adds.
    pub fn lanes(self) -> usize {
        if self == FloatType::F64 { 16 } else { 32 }
    }

    /// The type that `sum` and `dot` add in. A running sum of ones in `bf16` would stop at 256.
    fn adds_in(self) -> FloatType {
        if self == FloatType::F64 { FloatType::F64 } else { FloatType::F32 }
    }

    pub fn sum(self, values: &[u64]) -> u64 {
        let wide = self.adds_in();
        self.in_groups(values.len(), |i, sum| wide.binary(FloatOp::Add, sum, self.to_float(values[i], wide)))
    }

    /// The sum of the products, each added with one rounding. `None` if the lengths differ.
    pub fn dot(self, a: &[u64], b: &[u64]) -> Option<u64> {
        let wide = self.adds_in();
        let term = |values: &[u64], i: usize| self.to_float(values[i], wide);
        (a.len() == b.len()).then(|| self.in_groups(a.len(), |i, sum| wide.mul_add(term(a, i), term(b, i), sum)))
    }

    /// `step` adds the element with this index to a running sum.
    fn in_groups(self, count: usize, step: impl Fn(usize, u64) -> u64) -> u64 {
        let wide = self.adds_in();
        let add = |a, b| wide.binary(FloatOp::Add, a, b);
        let elements: Vec<usize> = (0..count).collect();
        let block = |elements: &[usize]| {
            let mut lanes = vec![0; self.lanes()];
            for group in elements.chunks(self.lanes()) {
                for (lane, &i) in lanes.iter_mut().zip(group) {
                    *lane = step(i, *lane);
                }
            }
            while lanes.len() > 1 {
                let high = lanes.split_off(lanes.len() / 2);
                lanes = lanes.iter().zip(&high).map(|(&low, &high)| add(low, high)).collect();
            }
            lanes[0]
        };
        let mut sums: Vec<u64> = elements.chunks(BLOCK).map(block).collect();
        while sums.len() > 1 {
            sums = sums.chunks(2).map(|pair| pair.iter().copied().reduce(add).unwrap_or(0)).collect();
        }
        // Last, because rounding can give -0.0 too: 0.0 is added, so that no zero's sign on the way can matter.
        let sum = wide.to_float(sums.first().copied().unwrap_or(0), self);
        self.binary(FloatOp::Add, sum, 0)
    }
}
