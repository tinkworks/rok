//! The numbers against Rust's own, and the small floats against `f64` rounded once.
//!
//! The tests named `a_million` run by hand, in the release profile:
//! `cargo test --release a_million -- --ignored`.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    reason = "Rust's `as` is what these tests compare with"
)]
#![expect(clippy::float_cmp, clippy::many_single_char_names, reason = "exact on purpose, and `a * b + c` reads best so")]

use super::{Fault, Fit, FloatOp, FloatType, IntOp, IntType, LiteralError, Scalar, Whole};
use crate::testgen::Rng;
use FloatType::{Bf16, F16, F32, F64};

const FLOATS: [FloatType; 4] = [F16, Bf16, F32, F64];
const FLOAT_OPS: [FloatOp; 5] = [FloatOp::Add, FloatOp::Sub, FloatOp::Mul, FloatOp::Div, FloatOp::Rem];
const FITS: [Fit; 3] = [Fit::Stop, Fit::Wrap, Fit::Clamp];

/// Random bits of a float type. Often two exponents are close or at an end, and often most of the
/// fraction is zeros or ones, where rounding goes wrong.
fn float_bits(rng: &mut Rng, t: FloatType) -> u64 {
    let stored = t.precision() - 1;
    let width = t.bits() - 1 - stored;
    let field_end = (1u64 << width) - 1;
    let field = match rng.below(4) {
        0 => rng.next() & field_end,
        1 => [0, 1, 2, field_end - 1, field_end][rng.below(5)],
        _ => field_end / 2 - 6 + rng.next() % 12,
    };
    let ones = (1u64 << stored) - 1;
    let fraction = match rng.below(4) {
        0 => 0,
        1 => ones << rng.below(stored as usize + 1),
        2 => ones >> rng.below(stored as usize + 1),
        _ => rng.next(),
    } & ones;
    (rng.next() & 1) << (t.bits() - 1) | field << stored | fraction
}

fn canonical(t: FloatType, bits: u64) -> u64 {
    if t.is_nan(bits) { t.nan() } else { bits }
}

fn as_f64(t: FloatType, bits: u64) -> f64 {
    f64::from_bits(t.to_float(bits, F64))
}

// --- integers

macro_rules! check_int {
    ($t:ty, $ty:expr, $a:expr, $b:expr) => {{
        let (a, b, ty): ($t, $t, IntType) = ($a, $b, $ty);
        let (x, y) = (ty.fit(a as i128, Fit::Stop).unwrap(), ty.fit(b as i128, Fit::Stop).unwrap());
        assert_eq!(ty.value(x), a as i128);
        let get = |op, how| ty.binary(op, x, y, how).map(|bits| ty.value(bits) as $t);
        let zero = b == 0;
        for (op, checked, wrapped, clamped) in [
            (IntOp::Add, a.checked_add(b), a.wrapping_add(b), a.saturating_add(b)),
            (IntOp::Sub, a.checked_sub(b), a.wrapping_sub(b), a.saturating_sub(b)),
            (IntOp::Mul, a.checked_mul(b), a.wrapping_mul(b), a.saturating_mul(b)),
            (IntOp::Div, a.checked_div(b), if zero { 0 } else { a.wrapping_div(b) }, if zero { 0 } else { a.saturating_div(b) }),
            (IntOp::Rem, a.checked_rem(b), if zero { 0 } else { a.wrapping_rem(b) }, if zero { 0 } else { a.wrapping_rem(b) }),
        ] {
            if zero && matches!(op, IntOp::Div | IntOp::Rem) {
                assert!(FITS.iter().all(|&how| get(op, how) == Err(Fault::DivideByZero)));
                continue;
            }
            assert_eq!(get(op, Fit::Stop), checked.ok_or(Fault::Overflow), "{a} {op:?} {b}");
            assert_eq!(get(op, Fit::Wrap), Ok(wrapped), "{a} {op:?} {b}");
            assert_eq!(get(op, Fit::Clamp), Ok(clamped), "{a} {op:?} {b}");
        }
        assert_eq!(ty.neg(x, Fit::Stop).ok().map(|n| ty.value(n) as $t), a.checked_neg());
        assert_eq!(ty.neg(x, Fit::Wrap).map(|n| ty.value(n) as $t), Ok(a.wrapping_neg()));
        assert_eq!(ty.value(ty.not(x)) as $t, !a);
        assert_eq!(ty.order(x, y), a.cmp(&b));
        let by = b as i128 % 80;
        let amount = u32::try_from(by).unwrap_or(u32::MAX);
        assert_eq!(ty.shl(x, by, Fit::Stop).ok().map(|n| ty.value(n) as $t), a.checked_shl(amount));
        assert_eq!(ty.shr(x, by, Fit::Stop).ok().map(|n| ty.value(n) as $t), a.checked_shr(amount));
        assert_eq!(ty.shl(x, by, Fit::Wrap).map(|n| ty.value(n) as $t), Ok(a.wrapping_shl(by as u32)));
        assert_eq!(ty.shr(x, by, Fit::Wrap).map(|n| ty.value(n) as $t), Ok(a.wrapping_shr(by as u32)));
    }};
}

/// Random bits with a random number of them kept, so that small and large numbers both come up.
fn int_bits(rng: &mut Rng) -> u64 {
    let v = (rng.next() as i64 >> rng.below(64)) as u64;
    if rng.chance(10) { v ^ i64::MAX as u64 } else { v }
}

fn check_ints(rng: &mut Rng, count: usize) {
    for _ in 0..count {
        let (a, b) = (int_bits(rng), int_bits(rng));
        check_int!(i16, IntType::I16, a as i16, b as i16);
        check_int!(u16, IntType::U16, a as u16, b as u16);
        check_int!(i32, IntType::I32, a as i32, b as i32);
        check_int!(u32, IntType::U32, a as u32, b as u32);
        check_int!(i64, IntType::I64, a as i64, b as i64);
        check_int!(u64, IntType::U64, a, b);
    }
}

#[test]
fn every_pair_of_8_bit_integers_is_as_in_rust() {
    for a in 0..=u8::MAX {
        for b in 0..=u8::MAX {
            check_int!(u8, IntType::U8, a, b);
            check_int!(i8, IntType::I8, a as i8, b as i8);
        }
    }
}

#[test]
fn wider_integers_are_as_in_rust() {
    check_ints(&mut Rng(1), 20_000);
    for a in [i64::MIN, -1, 0, 1, i64::MAX] {
        for b in [i64::MIN, -1, 0, 1, i64::MAX] {
            check_int!(i64, IntType::I64, a, b);
            check_int!(u64, IntType::U64, a as u64, b as u64);
        }
    }
}

// --- floats

/// `f32` and `f64` against Rust's operations, which are the processor's.
fn check_wide_floats(rng: &mut Rng, count: usize) {
    for _ in 0..count {
        let (a, b, c) = (float_bits(rng, F64), float_bits(rng, F64), float_bits(rng, F64));
        let (x, y, z) = (f64::from_bits(a), f64::from_bits(b), f64::from_bits(c));
        for (op, want) in FLOAT_OPS.into_iter().zip([x + y, x - y, x * y, x / y, x % y]) {
            let want = canonical(F64, want.to_bits());
            assert_eq!(F64.binary(op, a, b), want, "{x:e} {op:?} {y:e}");
        }
        assert_eq!(F64.sqrt(a), canonical(F64, x.sqrt().to_bits()), "sqrt {x:e}");
        assert_eq!(F64.mul_add(a, b, c), canonical(F64, x.mul_add(y, z).to_bits()), "{x:e} * {y:e} + {z:e}");
        assert_eq!(F64.order(a, b), x.partial_cmp(&y));
        assert_eq!(F64.total_order(a, b), x.total_cmp(&y));

        let (a, b, c) = (float_bits(rng, F32), float_bits(rng, F32), float_bits(rng, F32));
        let [x, y, z] = [a, b, c].map(|v| f32::from_bits(v as u32));
        for (op, want) in FLOAT_OPS.into_iter().zip([x + y, x - y, x * y, x / y, x % y]) {
            let want = canonical(F32, want.to_bits() as u64);
            assert_eq!(F32.binary(op, a, b), want, "{x:e} {op:?} {y:e}");
        }
        assert_eq!(F32.sqrt(a), canonical(F32, x.sqrt().to_bits() as u64), "sqrt {x:e}");
        assert_eq!(F32.mul_add(a, b, c), canonical(F32, x.mul_add(y, z).to_bits() as u64), "{x:e} * {y:e} + {z:e}");
        assert_eq!(F32.order(a, b), x.partial_cmp(&y));
        assert_eq!(F32.total_order(a, b), x.total_cmp(&y));
    }
}

#[test]
fn wide_floats_are_as_in_rust() {
    check_wide_floats(&mut Rng(2), 50_000);
}

/// `x * y + z` in `f64`, for numbers whose product is exact there, rounded to odd: if anything was lost,
/// the last bit is 1. Rounding that once more, to a type with two bits less or fewer, is as good as rounding
/// the exact sum (Boldo and Melquiond, "Emulation of a FMA and Correctly Rounded Sums", 2008).
fn mul_add_to_odd(x: f64, y: f64, z: f64) -> f64 {
    let product = x * y;
    let sum = product + z;
    if !sum.is_finite() {
        return sum;
    }
    // Knuth's exact error of a sum.
    let part = sum - product;
    let lost = (product - (sum - part)) + (z - part);
    if lost == 0.0 || sum.to_bits() & 1 == 1 {
        sum
    } else if (lost > 0.0) == (sum > 0.0) {
        f64::from_bits(sum.to_bits() + 1)
    } else {
        f64::from_bits(sum.to_bits() - 1)
    }
}

/// Computing one `+ - * /` or square root in `f64` and rounding that to a type of precision `p` is the same
/// as rounding once, because 53 >= 2p + 2 and the exponents of `f64` reach further (Figueroa, "When is
/// double rounding innocuous?", 1995). For a fused multiply-add it isn't: see `mul_add_to_odd`.
fn check_small(t: FloatType, a: u64, b: u64, c: u64) {
    let (x, y, z) = (as_f64(t, a), as_f64(t, b), as_f64(t, c));
    let narrow = |v: f64| F64.to_float(v.to_bits(), t);
    for (op, want) in FLOAT_OPS.into_iter().zip([x + y, x - y, x * y, x / y, x % y]) {
        assert_eq!(t.binary(op, a, b), narrow(want), "{t:?}: {x:e} {op:?} {y:e}");
    }
    // `f32` is wide enough for the two small ones too, which is how a back end without them can compute.
    if t != F32 {
        let [x, y] = [a, b].map(|v| f32::from_bits(t.to_float(v, F32) as u32));
        for (op, want) in FLOAT_OPS.into_iter().zip([x + y, x - y, x * y, x / y, x % y]) {
            assert_eq!(t.binary(op, a, b), F32.to_float(want.to_bits() as u64, t), "{t:?} in f32: {x:e} {op:?} {y:e}");
        }
        assert_eq!(t.sqrt(a), F32.to_float(x.sqrt().to_bits() as u64, t));
    }
    assert_eq!(t.mul_add(a, b, c), narrow(mul_add_to_odd(x, y, z)), "{t:?}: {x:e} * {y:e} + {z:e}");
    assert_eq!(t.order(a, b), x.partial_cmp(&y));
}

fn check_small_floats(rng: &mut Rng, count: usize) {
    for _ in 0..count {
        for t in [F16, Bf16, F32] {
            let (a, b, c) = (float_bits(rng, t), float_bits(rng, t), float_bits(rng, t));
            check_small(t, a, b, c);
        }
    }
}

#[test]
fn small_floats_are_f64_rounded_once() {
    check_small_floats(&mut Rng(3), 50_000);
    // Every value once on each side.
    let mut rng = Rng(4);
    for t in [F16, Bf16] {
        for a in 0..=0xFFFF {
            let (b, c) = (float_bits(&mut rng, t), float_bits(&mut rng, t));
            check_small(t, a, b, c);
            check_small(t, b, a, c);
            assert_eq!(t.sqrt(a), F64.to_float(as_f64(t, a).sqrt().to_bits(), t));
        }
    }
}

fn close(t: FloatType, text: &str) -> u64 {
    t.parse(text).unwrap()
}

#[test]
fn a_fused_multiply_add_rounds_once() {
    // The product is halfway between two floats and the addend, however small, decides. In `f64` the addend
    // is lost, and rounding again gives the wrong answer: why `bf16` can't go through `f64`.
    let (a, b, c) = (close(Bf16, "0x1.02p0"), close(Bf16, "0x1.80p0"), close(Bf16, "-0x1p-100"));
    let through_f64 = as_f64(Bf16, a) * as_f64(Bf16, b) + as_f64(Bf16, c);
    assert_eq!(F64.to_float(through_f64.to_bits(), Bf16), close(Bf16, "0x1.84p0"));
    assert_eq!(Bf16.mul_add(a, b, c), close(Bf16, "0x1.82p0"));
    assert_eq!(Bf16.mul_add(a, b, Bf16.neg(c)), close(Bf16, "0x1.84p0"));

    for t in FLOATS {
        let one = t.from_int(1);
        let least = 1;
        let zero = 0;
        let most = t.infinity(false) - 1;
        let minus = |v| t.neg(v);
        // The product's error, which `a * b - a * b` loses.
        let next = one + 1;
        let square = t.binary(FloatOp::Mul, next, next);
        assert_ne!(t.mul_add(next, next, minus(square)), zero, "{t:?}");
        // The product alone is too large, the sum isn't.
        assert_eq!(t.mul_add(most, t.from_int(2), minus(most)), most);
        assert_eq!(t.mul_add(most, most, one), t.infinity(false));
        assert_eq!(t.mul_add(most, one, minus(most)), zero);
        // A result too small keeps the sign of the exact one, and next to a number it changes nothing.
        assert_eq!(t.mul_add(least, least, zero), zero);
        assert_eq!(t.mul_add(least, minus(least), zero), minus(zero));
        assert_eq!(t.mul_add(least, least, one), one);
        assert_eq!(t.mul_add(least, least, minus(zero)), zero);
        assert_eq!(t.mul_add(one, minus(zero), minus(zero)), minus(zero));
        assert_eq!(t.mul_add(t.infinity(false), zero, one), t.nan());
        assert_eq!(t.mul_add(t.infinity(false), one, t.infinity(true)), t.nan());
        assert_eq!(t.mul_add(one, one, t.infinity(true)), t.infinity(true));
    }

    // From the tests of Rust's libm (compiler-builtins, libm/src/math/fma.rs), MIT license.
    assert_eq!(F32.mul_add(1_266_679_807, 1_300_234_242, 1_115_553_792), 1_501_560_833);
    for (a, b, c, want) in [
        (
            -0.000_000_000_000_000_222_044_604_925_031_3,
            -0.000_000_000_000_000_222_044_604_925_031_3,
            -0.000_000_000_000_000_222_044_604_925_031_3,
            -0.000_000_000_000_000_222_044_604_925_031_26,
        ),
        (-0.992, -0.992, -0.992, -0.007_936_000_000_000_007),
        (-(1.0 - f64::EPSILON), f64::MIN, f64::MIN, -3_991_680_619_069_439e277),
        (1.110_223_024_625_156_5e-16, -9.812_526_705_433_188e-305, 1.0894e-320, 0.0),
    ] {
        let [a, b, c, want] = [a, b, c, want].map(f64::to_bits);
        assert_eq!(F64.mul_add(a, b, c), want);
    }
}

#[test]
fn special_values_follow_ieee() {
    for t in FLOATS {
        let (one, inf, nan) = (t.from_int(1), t.infinity(false), t.nan());
        let minus_zero = t.neg(0);
        assert_eq!(t.binary(FloatOp::Div, one, 0), inf);
        assert_eq!(t.binary(FloatOp::Div, one, minus_zero), t.infinity(true));
        assert_eq!(t.binary(FloatOp::Div, 0, 0), nan);
        assert_eq!(t.binary(FloatOp::Rem, one, 0), nan);
        assert_eq!(t.binary(FloatOp::Sub, inf, inf), nan);
        assert_eq!(t.binary(FloatOp::Sub, one, one), 0);
        assert_eq!(t.binary(FloatOp::Sub, 0, 0), 0);
        assert_eq!(t.neg(0), minus_zero);
        assert_eq!(t.sqrt(minus_zero), minus_zero);
        assert_eq!(t.order(0, minus_zero), Some(std::cmp::Ordering::Equal));
        assert_eq!(t.order(nan, nan), None);
        assert!(t.total_order(minus_zero, 0).is_lt() && t.total_order(inf, nan).is_lt());
        // A NaN that came in with a payload goes out as the one NaN.
        assert_eq!(t.binary(FloatOp::Add, t.neg(nan) | 1, one), nan);
    }
}

// --- conversions

#[test]
fn every_small_float_converts() {
    for t in [F16, Bf16] {
        let stored = t.precision() - 1;
        for bits in 0..=0xFFFF_u64 {
            if t.is_nan(bits) {
                assert!(f64::from_bits(t.to_float(bits, F64)).is_nan());
                continue;
            }
            // The value from the format's definition, in f64.
            let (field, fraction) = (bits >> stored & ((1 << t.exponent_bits()) - 1), bits & ((1 << stored) - 1));
            let bias = (1 << (t.exponent_bits() - 1)) - 1;
            let size = if field == (1 << t.exponent_bits()) - 1 {
                f64::INFINITY
            } else if field == 0 {
                fraction as f64 * 2f64.powi(1 - bias - stored as i32)
            } else {
                (fraction | 1 << stored) as f64 * 2f64.powi(field as i32 - bias - stored as i32)
            };
            let value = if bits >> 15 == 1 { -size } else { size };
            assert_eq!(as_f64(t, bits).to_bits(), value.to_bits(), "{t:?} {bits:#x}");
            // bf16 is an f32 without its low half.
            if t == Bf16 {
                assert_eq!(t.to_float(bits, F32), bits << 16);
            }
            assert_eq!(F32.to_float(t.to_float(bits, F32), t), bits);
            assert_eq!(F64.to_float(value.to_bits(), t), bits);
            assert_eq!(t.is_whole(bits), value.is_finite() && value.fract() == 0.0);

            // Halfway to the next one up the even one wins, and a hair to either side decides.
            if value.is_finite() && bits >> 15 == 0 {
                let next = bits + 1;
                let above = if t.is_infinite(next) { size + (size - as_f64(t, bits - 1)) } else { as_f64(t, next) };
                let half = f64::midpoint(value, above);
                let narrow = |v: f64| F64.to_float(v.to_bits(), t);
                assert_eq!(narrow(half), if bits % 2 == 0 { bits } else { next });
                assert_eq!((narrow(half.next_down()), narrow(half.next_up())), (bits, next));
                // The same turn when reading: Rust prints a float's exact digits if asked for enough.
                let digits = format!("{half:.160}");
                assert_eq!(t.parse(&digits), Some(narrow(half)));
                assert_eq!(t.parse(&format!("{digits}{}1", "0".repeat(900))), Some(next));
                let below = format!("{:.200}", half.next_down());
                assert_eq!(t.parse(&below), Some(bits));
            }
        }
    }
}

fn check_conversions(rng: &mut Rng, count: usize) {
    for _ in 0..count {
        let wide = float_bits(rng, F64);
        let x = f64::from_bits(wide);
        let single = float_bits(rng, F32);
        let y = f32::from_bits(single as u32);
        assert_eq!(F64.to_float(wide, F32), canonical(F32, (x as f32).to_bits() as u64));
        assert_eq!(F32.to_float(single, F64), canonical(F64, (y as f64).to_bits()));

        let n = int_bits(rng);
        assert_eq!(F64.from_int(n as i64 as i128), (n as i64 as f64).to_bits());
        assert_eq!(F64.from_int(n as i128), (n as f64).to_bits());
        assert_eq!(F32.from_int(n as i64 as i128), (n as i64 as f32).to_bits() as u64);
        assert_eq!(F32.from_int(n as i128), (n as f32).to_bits() as u64);

        let x = if rng.chance(50) { n as i64 as f64 / 8.0 } else { x };
        for (how, want) in [(Whole::Trunc, x.trunc()), (Whole::Floor, x.floor()), (Whole::Ceil, x.ceil()), (Whole::Round, x.round())] {
            assert_eq!(F64.whole(x.to_bits(), how), canonical(F64, want.to_bits()), "{x:e} {how:?}");
        }
        assert_eq!(F64.is_whole(x.to_bits()), x.is_finite() && x.fract() == 0.0);
        if x.is_finite() && x.fract() != 0.0 {
            assert!(FITS.iter().all(|&how| F64.to_int(x.to_bits(), IntType::I64, how) == Err(Fault::Fraction)));
        }

        // Rust's `as` clamps, and its casts between integers wrap.
        let x = x.trunc();
        for (to, clamped) in [
            (IntType::I8, x as i8 as i128),
            (IntType::U16, x as u16 as i128),
            (IntType::I32, x as i32 as i128),
            (IntType::I64, x as i64 as i128),
            (IntType::U64, x as u64 as i128),
        ] {
            let got = |how| F64.to_int(x.to_bits(), to, how).map(|bits| to.value(bits));
            if x.is_nan() {
                assert!(FITS.iter().all(|&how| got(how) == Err(Fault::NotANumber)));
                continue;
            }
            assert_eq!(got(Fit::Clamp), Ok(clamped), "{x:e} to {to:?}");
            let fits = x == clamped as f64 && clamped as f64 as i128 == clamped;
            assert_eq!(got(Fit::Stop), if fits { Ok(clamped) } else { Err(Fault::Overflow) }, "{x:e} to {to:?}");
            if x.abs() < 1e38 {
                assert_eq!(got(Fit::Wrap), Ok(to.value(x as i128 as u64)), "{x:e} to {to:?}");
            }
        }
    }
}

#[test]
fn conversions_are_as_in_rust() {
    check_conversions(&mut Rng(5), 50_000);
    let wraps = |x: f64| F64.to_int(x.to_bits(), IntType::U8, Fit::Wrap);
    assert_eq!((wraps(-1.0), wraps(1e300), wraps(f64::INFINITY)), (Ok(255), Ok(0), Err(Fault::Overflow)));
}

/// `f32(0.1)` rounds, and a number too large for the type stops. An infinity isn't too large.
#[test]
fn a_float_conversion_rounds_and_stops_past_the_end() {
    let convert = |x: f64, to, how| Scalar::Float(F64).convert(x.to_bits(), Scalar::Float(to), how);
    for how in FITS {
        assert_eq!(convert(0.1, F32, how), Ok(0.1f32.to_bits() as u64));
        assert_eq!(convert(-1e-300, F32, how), Ok(F32.neg(0)));
        assert_eq!(convert(f64::NEG_INFINITY, F32, how), Ok(F32.infinity(true)));
        assert_eq!(convert(f64::NAN, F32, how), Ok(F32.nan()));
        // The last that rounds down to the largest.
        assert_eq!(convert(65519.99, F16, how), Ok(F16.largest(false)));
    }
    assert_eq!(convert(65520.0, F16, Fit::Stop), Err(Fault::Overflow));
    assert_eq!(convert(-65520.0, F16, Fit::Clamp), Ok(F16.largest(true)));
    assert_eq!(convert(-65520.0, F16, Fit::Wrap), Ok(F16.infinity(true)));
    let from_int = |x: i64, how| Scalar::Int(IntType::I64).convert(x as u64, Scalar::Float(F16), how);
    assert_eq!(from_int(100_000, Fit::Stop), Err(Fault::Overflow));
    assert_eq!(from_int(-100_000, Fit::Clamp), Ok(F16.largest(true)));
}

/// What `converts_without_loss` says, against converting there and back: every value of a type of 8 or 16
/// bits, and the ends and random values of the others.
#[test]
fn a_conversion_is_lossless_when_every_value_comes_back() {
    let mut rng = Rng(6);
    for &from in Scalar::ALL {
        let mask = u64::MAX >> (64 - from.bits());
        let mut values: Vec<u64> = (0..=0xFFFF).map(|v| v & mask).collect();
        values.extend((0..5_000).map(|_| rng.next() & mask));
        values.extend((0..64).flat_map(|n| [mask >> n, !(mask >> n) & mask]));
        for &to in Scalar::ALL {
            let returns = |&v: &u64| {
                matches!((from, to), (Scalar::Float(t), _) if t.is_nan(v) && matches!(to, Scalar::Float(_)))
                    || from.convert(v, to, Fit::Stop).and_then(|there| to.convert(there, from, Fit::Stop)) == Ok(v)
            };
            assert_eq!(from.converts_without_loss(to), values.iter().all(returns), "{from:?} to {to:?}");
        }
    }
    let lossless = |a, b| Scalar::from_name(a).unwrap().converts_without_loss(Scalar::from_name(b).unwrap());
    assert!(lossless("i32", "f64") && lossless("u8", "bf16") && lossless("bf16", "f32"));
    assert!(!lossless("i64", "f64") && !lossless("f16", "bf16") && !lossless("bf16", "f16"));
}

// --- sums

macro_rules! native_sums {
    ($name:ident, $t:ty, $lanes:literal) => {
        /// The definition in docs/numbers.md as a program would compute it, with the processor's floats: `sum` of
        /// one slice, `dot` of two. It splits the blocks from the top down, as threads would, and starts from
        /// -0.0, which must not matter.
        fn $name(a: &[$t], b: Option<&[$t]>) -> $t {
            fn blocks(a: &[$t], b: Option<&[$t]>) -> $t {
                if a.len() > super::reduce::BLOCK {
                    let half = a.len().div_ceil(super::reduce::BLOCK).next_power_of_two() / 2 * super::reduce::BLOCK;
                    let ((a, c), b) = (a.split_at(half), b.map(|b| b.split_at(half)));
                    return blocks(a, b.map(|b| b.0)) + blocks(c, b.map(|b| b.1));
                }
                let mut lanes = [-0.0; $lanes];
                for (i, &x) in a.iter().enumerate() {
                    let lane: &mut $t = &mut lanes[i % $lanes];
                    *lane = b.map_or(*lane + x, |b| x.mul_add(b[i], *lane));
                }
                let mut width = $lanes / 2;
                while width > 0 {
                    for i in 0..width {
                        lanes[i] += lanes[i + width];
                    }
                    width /= 2;
                }
                lanes[0]
            }
            blocks(a, b) + 0.0
        }
    };
}
native_sums!(native_sums32, f32, 32);
native_sums!(native_sums64, f64, 16);

const LENGTHS: [usize; 18] = [0, 1, 2, 3, 15, 17, 31, 32, 33, 64, 65, 100, 2047, 2048, 2049, 6144, 10_000, 14_337];

#[test]
fn sums_in_groups_are_what_the_processor_gives() {
    let mut rng = Rng(8);
    for n in LENGTHS {
        // Close to one another, so that every addition rounds; and then any numbers at all.
        for wild in [false, true] {
            let mut list = |t: FloatType| -> Vec<u64> {
                let mut one = || {
                    if wild {
                        float_bits(&mut rng, t)
                    } else {
                        t.binary(FloatOp::Div, t.from_int(int_bits(&mut rng) as i32 as i128), t.from_int(3))
                    }
                };
                (0..n).map(|_| one()).collect()
            };
            let (a, b) = (list(F64), list(F64));
            let [x, y] = [&a, &b].map(|v| v.iter().map(|&v| f64::from_bits(v)).collect::<Vec<_>>());
            assert_eq!(F64.sum(&a), canonical(F64, native_sums64(&x, None).to_bits()), "f64, {n}");
            assert_eq!(F64.dot(&a, &b), Some(canonical(F64, native_sums64(&x, Some(&y)).to_bits())), "f64, {n}");
            for t in [F16, Bf16, F32] {
                let (a, b) = (list(t), list(t));
                let [x, y] = [&a, &b].map(|v| v.iter().map(|&v| f32::from_bits(t.to_float(v, F32) as u32)).collect::<Vec<_>>());
                let narrow = |v: f32| F32.to_float(v.to_bits() as u64, t);
                assert_eq!(t.sum(&a), narrow(native_sums32(&x, None)), "{t:?}, {n}");
                assert_eq!(t.dot(&a, &b), Some(narrow(native_sums32(&x, Some(&y)))), "{t:?}, {n}");
            }
        }
    }
}

#[test]
fn sums_of_zeros_infinities_and_nans() {
    for t in FLOATS {
        let (one, inf, nan, minus_zero) = (t.from_int(1), t.infinity(false), t.nan(), t.neg(0));
        assert_eq!((t.sum(&[]), t.dot(&[], &[])), (0, Some(0)));
        assert_eq!(t.dot(&[one], &[]), None);
        for n in [1, 64, 5_000] {
            assert_eq!(t.sum(&vec![minus_zero; n]), 0);
            assert_eq!(t.dot(&vec![1; n], &vec![minus_zero; n]), Some(0));
        }
        assert_eq!(t.sum(&[one, inf]), inf);
        assert_eq!(t.sum(&[inf, t.neg(inf)]), nan);
        assert_eq!(t.sum(&[one, t.neg(nan) | 1]), nan);
        assert_eq!(t.dot(&[inf, one], &[0, one]), Some(nan));
        // Far past where a running sum of ones in `bf16` stops.
        assert_eq!(t.sum(&vec![one; 5_000]), t.from_int(5_000));
    }
    // The negative product is a number in `f32` and rounds to zero in the small type.
    assert_eq!((F16.dot(&[0x0001], &[0x8001]), Bf16.dot(&[0x1c80], &[0x9c80])), (Some(0), Some(0)));
    // With few elements the first and third meet before the second.
    assert_eq!(F64.sum(&[1e16, 1.0, -1e16].map(f64::to_bits)), 1f64.to_bits());
    // Two ones are lost one at a time in 1e16's running sum. A block after it adds them to each other first.
    let with_ones_at = |first: usize| {
        let mut values = vec![0; first + 17];
        (values[0], values[first], values[first + 16]) = (1e16f64.to_bits(), 1f64.to_bits(), 1f64.to_bits());
        f64::from_bits(F64.sum(&values))
    };
    assert_eq!((with_ones_at(2016), with_ones_at(2048)), (1e16, 1e16 + 2.0));
    // An `f16` or `bf16` total too large on the way fits at the end.
    let large = F16.largest(false);
    assert_eq!(F16.sum(&[large, large, F16.neg(large)]), large);
}

// --- text

fn check_text(rng: &mut Rng, count: usize) {
    for _ in 0..count {
        let bits = float_bits(rng, F64);
        let x = f64::from_bits(bits);
        let text = F64.text(bits);
        assert_eq!(text, format!("{x:?}"));
        assert_eq!(F64.parse(&text), Some(canonical(F64, bits)));
        let single = float_bits(rng, F32);
        let y = f32::from_bits(single as u32);
        let text = F32.text(single);
        assert_eq!(text, format!("{y:?}"));
        assert_eq!(F32.parse(&text), Some(canonical(F32, single)));

        // Digits and an exponent at random, or an `f64`'s own digits cut or extended: near a float or near
        // the middle of two.
        let text = if rng.chance(50) {
            let digits: String = (0..=rng.below(30)).map(|_| char::from(b'0' + (rng.next() % 10) as u8)).collect();
            format!("{digits}.{}e{}", rng.next(), rng.below(700) as i32 - 360)
        } else if x.is_finite() {
            format!("{:.*e}", rng.below(60), f64::midpoint(y as f64, f32::from_bits(single as u32 ^ 1) as f64))
                .replace("inf", "1")
                .replace("NaN", "1")
        } else {
            continue;
        };
        assert_eq!(F64.parse(&text), Some(text.parse::<f64>().unwrap().to_bits()), "{text}");
        assert_eq!(F32.parse(&text), Some(text.parse::<f32>().unwrap().to_bits() as u64), "{text}");
    }
}

#[test]
fn text_is_as_in_rust() {
    check_text(&mut Rng(7), 20_000);
}

/// Each reads back, no text with a digit less does, and none with as many is nearer.
#[test]
fn every_small_float_prints_the_shortest_text() {
    for t in [F16, Bf16] {
        for bits in 0..=0xFFFF_u64 {
            let text = t.text(bits);
            assert_eq!(t.parse(&text), Some(if t.is_nan(bits) { t.nan() } else { bits }), "{t:?} {bits:#x} {text}");
            if bits == 0 || bits >= t.infinity(false) {
                continue;
            }
            let value = as_f64(t, bits);
            // The exact digits: `d.ddd…e-n`.
            let exact = format!("{value:.120e}");
            let (digits, exp) = exact.split_once('e').unwrap();
            let digits = digits.replace('.', "");
            let exp: i32 = exp.parse().unwrap();
            let around = |count: usize| {
                let low: u64 = digits[..count].parse().unwrap();
                [low, low + 1].map(|n| format!("{n}e{}", exp + 1 - count as i32))
            };
            let mantissa = text.split('e').next().unwrap();
            let count = mantissa.replace('.', "").trim_matches('0').len();
            if count > 1 {
                assert!(around(count - 1).iter().all(|n| t.parse(n) != Some(bits)), "{t:?} {bits:#x} {text}");
            }
            let distance = |n: &str| (n.parse::<f64>().unwrap() - value).abs();
            for other in around(count).iter().filter(|n| t.parse(n) == Some(bits)) {
                assert!(distance(&text) <= distance(other) * (1.0 + 1e-9), "{t:?} {bits:#x}: {other} is nearer than {text}");
            }
        }
    }
    assert_eq!((F16.text(1), F16.text(F16.infinity(false) - 1)), ("6e-8".to_owned(), "65500.0".to_owned()));
    assert_eq!((Bf16.text(1), Bf16.text(Bf16.infinity(false) - 1)), ("9e-41".to_owned(), "3.39e38".to_owned()));
}

#[test]
fn literals_say_what_was_lost() {
    let read = |t: FloatType, text| t.literal(text).map(|l| (t.text(l.bits), l.exact));
    let ok = |text: &str, exact| Ok((text.to_owned(), exact));
    assert_eq!(read(F64, "1.5"), ok("1.5", true));
    assert_eq!(read(F64, "0.1"), ok("0.1", false));
    assert_eq!(read(F16, "0.1"), ok("0.1", false));
    assert_eq!(read(F64, "1_000.2_5e-0_1"), ok("100.025", false));
    assert_eq!(read(F32, "16777217"), ok("16777216.0", false));
    assert_eq!(read(F64, "16777217"), ok("16777217.0", true));
    assert_eq!(read(F64, "0.000e99999999999999999999"), ok("0.0", true));
    assert_eq!(read(F64, "0x1.8p1"), ok("3.0", true));
    assert_eq!(read(F64, "0xA_B.Cp0"), ok("171.75", true));
    assert_eq!(read(F16, "0x1.ffcp15"), ok("65500.0", true));
    assert_eq!(read(F16, "0x1.002p0"), ok("1.0", false));
    assert_eq!(read(F16, "0x1.0020000000000000000000000000000000000000001p0"), ok("1.001", false));

    // The turn from the largest number to infinity, and from the smallest to zero.
    assert_eq!(read(F16, "65519.99"), ok("65500.0", false));
    assert_eq!(read(F16, "65520"), Err(LiteralError::TooLarge));
    assert_eq!(read(F64, "1e400"), Err(LiteralError::TooLarge));
    assert_eq!(read(F64, "1e99999999999999999999"), Err(LiteralError::TooLarge));
    assert_eq!(read(F64, "0x1p1024"), Err(LiteralError::TooLarge));
    assert_eq!(read(F64, "2.4703282292062328e-324"), ok("5e-324", false));
    assert_eq!(read(F64, "2.4703282292062327e-324"), Err(LiteralError::TooSmall));
    assert_eq!(read(F64, "1e-99999999999999999999"), Err(LiteralError::TooSmall));
    assert_eq!((F64.parse("-1e400"), F64.parse("-1e-400")), (Some(F64.infinity(true)), Some(F64.neg(0))));

    for bad in [
        "", ".", ".5", "1.", "1._5", "_1", "1e", "1e+", "1e_5", "1.5f32", "-1", "+1", "inf", "NaN", "0x", "0x1", "0x1.8", "0x.8p0", "0x1p",
        "0xgp1", "1 ", "1.5.5", "1e5.0", "é",
    ] {
        assert_eq!(F64.literal(bad), Err(LiteralError::Malformed), "{bad:?}");
    }
}

/// From the tests of Rust's core library (coretests, `num/dec2flt/parse.rs`), MIT or Apache-2.0 license.
#[test]
fn reads_the_hard_cases_of_rusts_tests() {
    for (bits, text) in [
        (0x3fd5_5555_5555_5555, "0.33333333333333333333333333333333333333333333333333333333333333333333333"),
        (0x0175_2a64_e34b_a0d3, "1234567890123456789012345678901234567890e-340"),
        (0x0006_c9a1_4359_0c14, "94393431193180696942841837085033647913224148539854e-358"),
        (0, "2.47032822920623272e-324"),
    ] {
        assert_eq!(F64.parse(text), Some(bits));
    }
    let digits = "0.".to_owned() + &"3".repeat(5_000);
    assert_eq!(F64.parse(&digits), Some(0x3fd5_5555_5555_5555));
}

// --- bench/nbody

#[test]
fn nbody_in_rok_parses_and_has_the_numbers_of_the_rust_one() {
    let rok = include_str!("../../bench/nbody.rok");
    let rust = include_str!("../../bench/nbody.rs");
    assert_eq!(crate::syntax::parse(rok).unwrap().diagnostics(), []);
    assert_eq!(crate::fmt::format(rok).unwrap(), rok);
    // Read by this module from the one and by Rust from the other, in the order of the text.
    let floats = |text: &str| -> Vec<String> {
        let tokens = crate::syntax::lex(text).unwrap();
        let spans = (0..tokens.len()).filter(|&i| tokens.kind(i) == crate::syntax::Kind::Float).map(|i| tokens.span(i));
        spans.map(|span| text[span.start as usize..span.end as usize].to_owned()).collect()
    };
    let read: Vec<u64> = floats(rok).iter().map(|text| F64.literal(text).unwrap().bits).collect();
    let want: Vec<u64> = floats(rust).iter().map(|text| text.parse::<f64>().unwrap().to_bits()).collect();
    assert_eq!(read, want);
    assert!(read.len() > 40, "only {} numbers", read.len());
}

// --- by hand

#[test]
#[ignore = "seconds in release, minutes in debug"]
fn a_million_random_numbers() {
    let seed = 40;
    check_ints(&mut Rng(seed), 5_000_000);
    check_wide_floats(&mut Rng(seed + 1), 20_000_000);
    check_small_floats(&mut Rng(seed + 2), 20_000_000);
    check_conversions(&mut Rng(seed + 3), 20_000_000);
    check_text(&mut Rng(seed + 4), 5_000_000);
}
