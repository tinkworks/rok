//! `sum` and `dot` in fixed groups (docs/numbers.md) for several group and block sizes, against a strict loop:
//! `cargo bench --bench sums`. On `x86_64` set `RUSTFLAGS="-C target-cpu=x86-64-v3"`, or each fused multiply-add is a
//! function call. See bench/README.md.
//!
//! Checks first that the sizes docs/numbers.md chose give the bits of `src/num/reduce.rs`. Prints nanoseconds for one
//! call, the least of 9 runs on one thread.

#![expect(clippy::cast_precision_loss, reason = "random numbers of 24 bits, and nanoseconds")]

use std::hint::black_box;
use std::time::Instant;

use rok::num::FloatType;

const RUNS: usize = 9;
/// The sizes in docs/numbers.md.
const BLOCK: usize = 2048;

macro_rules! sums {
    ($name:ident, $t:ident, $float:expr, $chosen:literal) => {
        mod $name {
            use super::{BLOCK, FloatType, Instant, RUNS, black_box};

            #[inline(never)]
            fn strict_sum(x: &[$t]) -> $t {
                x.iter().fold(0.0, |sum, v| sum + v)
            }

            #[inline(never)]
            fn strict_dot(x: &[$t], y: &[$t]) -> $t {
                x.iter().zip(y).fold(0.0, |sum, (a, b)| a.mul_add(*b, sum))
            }

            fn fold<const W: usize>(mut sums: [$t; W]) -> $t {
                let mut width = W / 2;
                while width > 0 {
                    for i in 0..width {
                        sums[i] += sums[i + width];
                    }
                    width /= 2;
                }
                sums[0]
            }

            fn sum_block<const W: usize>(x: &[$t]) -> $t {
                let mut sums = [0.0; W];
                let (groups, rest) = x.as_chunks::<W>();
                for group in groups {
                    for i in 0..W {
                        sums[i] += group[i];
                    }
                }
                for (sum, v) in sums.iter_mut().zip(rest) {
                    *sum += v;
                }
                fold(sums)
            }

            /// `FUSED`: the product isn't rounded by itself, as docs/numbers.md has it.
            fn dot_block<const W: usize, const FUSED: bool>(x: &[$t], y: &[$t]) -> $t {
                let step = |sum: $t, a: $t, b: $t| if FUSED { a.mul_add(b, sum) } else { sum + a * b };
                let mut sums = [0.0; W];
                let ((x, x_rest), (y, y_rest)) = (x.as_chunks::<W>(), y.as_chunks::<W>());
                for (x, y) in x.iter().zip(y) {
                    for i in 0..W {
                        sums[i] = step(sums[i], x[i], y[i]);
                    }
                }
                for (sum, (x, y)) in sums.iter_mut().zip(x_rest.iter().zip(y_rest)) {
                    *sum = step(*sum, *x, *y);
                }
                fold(sums)
            }

            /// Adds the answers for `start..end` of each block in pairs, holding one for each level of the tree.
            #[inline(always)]
            fn in_blocks(count: usize, block: usize, answer: impl Fn(usize, usize) -> $t) -> $t {
                let (mut held, mut levels): ([$t; 64], usize) = ([0.0; 64], 0);
                for (number, start) in (0..count).step_by(block).enumerate() {
                    let mut sum = answer(start, count.min(start + block));
                    for _ in 0..number.trailing_ones() {
                        levels -= 1;
                        sum += held[levels];
                    }
                    held[levels] = sum;
                    levels += 1;
                }
                held[..levels].iter().rev().copied().reduce(|right, left| left + right).unwrap_or(0.0) + 0.0
            }

            #[inline(never)]
            fn sum<const W: usize>(x: &[$t], block: usize) -> $t {
                in_blocks(x.len(), block, |start, end| sum_block::<W>(&x[start..end]))
            }

            #[inline(never)]
            fn dot<const W: usize, const FUSED: bool>(x: &[$t], y: &[$t], block: usize) -> $t {
                in_blocks(x.len(), block, |start, end| dot_block::<W, FUSED>(&x[start..end], &y[start..end]))
            }

            /// `f` hides its input in a `black_box`, or the compiler calls it once for all rounds.
            fn time(count: usize, f: impl Fn() -> $t) -> f64 {
                let calls = (4_000_000 / count.max(20)).max(4);
                let run = |_| {
                    let start = Instant::now();
                    for _ in 0..calls {
                        black_box(f());
                    }
                    start.elapsed().as_secs_f64() * 1e9 / calls as f64
                };
                (0..RUNS).map(run).fold(f64::MAX, f64::min)
            }

            fn row<const W: usize>(x: &[$t], y: &[$t], block: usize) {
                let n = x.len();
                let sum = time(n, || sum::<W>(black_box(x), block));
                let fused = time(n, || dot::<W, true>(black_box(x), y, block));
                let rounded = time(n, || dot::<W, false>(black_box(x), y, block));
                println!("W = {W:<2}  blocks of {block:<4} {sum:>12.1} {fused:>12.1} {rounded:>12.1}");
            }

            pub(super) fn run() {
                // xorshift64: the same numbers from -0.5 to 0.5 each time.
                let mut state = 1u64;
                let mut random = || {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 40) as $t / 16_777_216.0 - 0.5
                };
                for n in [3, 100, 10_000, 1_000_000] {
                    let mut list = || (0..n).map(|_| random()).collect::<Vec<$t>>();
                    let (x, y) = (list(), list());
                    let bits = |v: &[$t]| v.iter().map(|v| v.to_bits().into()).collect::<Vec<u64>>();
                    let (x_bits, y_bits) = (bits(&x), bits(&y));
                    let float: FloatType = $float;
                    assert_eq!(float.sum(&x_bits), sum::<$chosen>(&x, BLOCK).to_bits().into());
                    assert_eq!(float.dot(&x_bits, &y_bits), Some(dot::<$chosen, true>(&x, &y, BLOCK).to_bits().into()));

                    let (x, y) = (&x[..], &y[..]);
                    println!("\n{n} {}, ns{:>21} {:>12} {:>12}", stringify!($t), "sum", "dot", "dot, unfused");
                    println!(
                        "strict loop {:>23.1} {:>12.1}",
                        time(n, || strict_sum(black_box(x))),
                        time(n, || strict_dot(black_box(x), y))
                    );
                    for block in [1024, 2048, 4096].into_iter().filter(|&block| n > 1024 || block == BLOCK) {
                        row::<8>(x, y, block);
                        row::<16>(x, y, block);
                        row::<32>(x, y, block);
                        row::<64>(x, y, block);
                    }
                }
            }
        }
    };
}
sums!(singles, f32, FloatType::F32, 32);
sums!(doubles, f64, FloatType::F64, 16);

fn main() {
    println!("{}", std::env::consts::ARCH);
    singles::run();
    doubles::run();
}
