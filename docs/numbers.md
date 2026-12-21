# rok: numbers

The number types are `i8` to `i64`, `u8` to `u64`, `f16`, `bf16`, `f32` and `f64` (#40). `src/num/` computes with them
in integers of its own where the host could differ, so constants and compile-time functions give the same bits on any
machine. No other part of the compiler uses it yet: the type checker, the interpreter and the back ends are to.

Each rule below is marked **decided** (by the owner, 2026-12-21) or **open**. An open one lists the
choices, the recommended one first; `src/num/` does what is recommended unless the text says otherwise.

## Integers

- **Decided: overflow always stops the program**, in every build. So do a division by zero, `i64::MIN / -1` and a
  shift by the type's width or more. Code that wants to wrap says so with its own operator, such as `+%`.
- Clamping (`Fit::Clamp`) takes the nearest value the type has. Its spelling is open, as `+%`'s exact set is.
  Division by zero stops in every form.
- **Open: `i64::MIN % -1`.** Its answer, 0, fits. (a) Stop, as `/` does and as in Rust; (b) 0. Stopping now
  can be relaxed later. The wrapping and clamping forms give 0.
- **Open: bits shifted out by `<<`.** (a) Lost without a stop, as in Rust: a shift moves bits; (b) a stop, as an
  overflow.
- **Open: a literal that its type can't hold,** such as `300` as a `u8` or `200` as an `i8`. (a) An error, with the
  minus sign counted first, so `-128` is an `i8` and `0xFF` isn't; (b) let hex and binary literals set the sign bit.

## Floats

- **Decided: strict IEEE 754**, rounded to the nearest and ties to even, with subnormal numbers. A fused multiply-add
  happens only where the program asks for one, and "may reorder" is a flag on one operation (design.md).
- **Open: dividing a float by zero.** (a) Infinity, or NaN for `0.0 / 0.0`, as IEEE says and GPUs do; (b) a stop, as
  for integers. A stop would cost a check on each division and can't be had in a kernel.
- **Open: NaN and `==`, `<`.** (a) IEEE: NaN equals nothing, itself included, and `<`, `<=`, `>`, `>=` with one are
  false, so `!(a < b)` isn't `a >= b`; (b) one total order for every operator. (b) would differ from the hardware's
  comparison and from every GPU.
- **Open: sorting floats.** (a) `sort` uses IEEE's `totalOrder`: -inf to -0.0, 0.0 to inf, then NaN (a NaN with its
  sign set comes first). It never stops and gives one answer; (b) as in Rust, floats don't sort until the program
  names an order. Either way floats aren't keys of a map.
- **Open: which NaN.** (a) The sign and payload of a NaN that an operation gives are not specified, as in Rust: arm64
  and x86 differ; (b) always the same one, which costs instructions on x86. In the compiler it is always the
  positive quiet NaN without a payload, so output stays deterministic. Tests of compiled against interpreted code must
  take any two NaNs as equal, unless (b) is chosen.
- **-0.0** is a value of its own: it equals `0.0`, prints as `-0.0`, and `1.0 / -0.0` is -inf. `-x` flips the
  sign, so it isn't `0.0 - x`, which gives `0.0` for `0.0`. This follows from IEEE.
- **Open: `%` on floats.** (a) As Rust's and C's `fmod`: exact, with the left side's sign; (b) leave it out, since no
  processor rok targets first has an instruction for it.
- **Open: the names** of the fused multiply-add and the square root. `bench/nbody.rok` writes `x.sqrt()`, like
  `items.len()`; `a.mul_add(b, c)` would match it.

## Conversions

**Decided:** rok converts by itself only when no value can be lost. Anything else is written out and says whether to
stop, wrap or clamp; `u64(x)` stops if `x` doesn't fit.

`Scalar::converts_without_loss` says which do. A test converts values there and back for every pair, all of them
for the types of 8 and 16 bits:

| From | To, by itself |
|---|---|
| `i8` | `i16`, `i32`, `i64`, and all four floats |
| `i16` | `i32`, `i64`, `f32`, `f64` |
| `i32` | `i64`, `f64` |
| `i64`, `u64` | nothing |
| `u8` | `u16`, `u32`, `u64`, `i16`, `i32`, `i64`, and all four floats |
| `u16` | `u32`, `u64`, `i32`, `i64`, `f32`, `f64` |
| `u32` | `u64`, `i64`, `f64` |
| `f16`, `bf16` | `f32`, `f64`; neither to the other |
| `f32` | `f64` |

- **Open: `i64(x)` for a float `x`.** NaN, the infinities and numbers past the type's ends stop. For a fraction:
  (a) drop it, toward zero, as Rust, C and Go do; (b) stop, so that `1.5` needs `i64(x.trunc())`. (b) is the
  strict reading of the decision. `to_int` drops it, and `is_whole` lets a caller do (b).
- **Open: clamping a NaN to an integer.** (a) Stop: no integer is nearest to it; (b) 0, as Rust's `as` and arm64's
  instruction do, and a kernel, which can't stop, would need. Wrapping a float to an integer is best left out of the
  language: nobody means it. `to_int` can, for the finite ones.
- **Open: `f32(x)` for an `f64`, or for an `i64`.** (a) Round to the nearest, and to infinity past the end: a float
  type means rounding, and stopping whenever a bit is lost would stop for almost every number; (b) also stop when
  a finite number becomes infinite.
- `f64` to `f16` goes in one step. Through `f32` it would round twice, which can give another number.

## Literals

- **Open: the type of `1.5`** when nothing else says. (a) `f64`, as `let x = 1` is an `i64`; (b) `f32`, as GPU code
  prefers. Where the type is known, as in `let x: f16 = 0.1`, the literal is rounded once, straight to that type.
- **Open: an integer literal where a float is wanted,** `let x: f64 = 1`. (a) Allowed if the type has exactly that number,
  which is the conversion rule applied to a literal, so `16777217` isn't an `f32`; (b) an error that suggests `1.0`,
  as in Rust.
- **Open: a decimal literal too large or too small for its type,** such as `1e400`, or `1e-400`, which would be 0.
  (a) An error for both; (b) infinity and 0. Ordinary rounding, as of `0.1`, is no error.
- **Open: exponents and hexadecimal floats.** `src/num/` reads `1.5e-3` and `0x1.8p-3`, with `_` between
  digits. The lexer doesn't yet: `1.5e-3` is `1.5e`, `-`, `3` to it. Recommended: add decimal exponents, needed for
  ordinary numeric code; keep hexadecimal ones for later; and make a hexadecimal one that would be rounded an error, since
  they are written to be exact.

## Text

`FloatType::text` prints the fewest digits that read back as the same number, and of those the nearest: `0.1`, `1.0`,
`1.5e-5`. For `f32` and `f64` that is what Rust's `{:?}` prints, so a program's output can be compared with rustc's
byte for byte. **Open:** (a) this layout, which always looks like a float and turns to an exponent below
0.0001 and from 1e16 on; (b) Rust's `{}`, which prints `1` for `1.0` and never an exponent.

The digits are those of the number's own type: the `f16` nearest to a tenth prints as `0.1`, though as an `f64`
the same number is `0.0999755859375`.

## What isn't left to the host

Rust promises the IEEE result of `+ - * /` and `sqrt` for `f32` and `f64`, so those are used. It doesn't promise, and
`src/num/` doesn't use:

- the sign and payload of a NaN: every NaN result is replaced by the one above;
- `mul_add` and `%`, which call the platform's C library or a copy of it on some hosts: computed in integers;
- `sin`, `exp`, `pow` and the like: they are not here at all. Their results differ between libraries, so
  constants and compiled programs would disagree until rok has its own.

## What the compiler needs next

**The type checker** (`src/check`):

- A scalar type as data: `num::Scalar`, or a kind (signed, unsigned, float, brain float) with bits and lanes that maps
  to it. `f16` and `bf16` have the same width, so the kind must tell them apart. `Scalar::from_name` finds a
  type by its name.
- The table above, from `Scalar::converts_without_loss`, and each automatic conversion written into the MIR.
- An integer literal's range from `IntType::fit` with `Fit::Stop`, after the minus sign; a float's
  bits from `FloatType::literal`, given the literal without its suffix and the type it is to have.

**The MIR:**

- Constants as a type and its bits in a `u64`. Two float constants are the same if their bits are: with `==`, 0.0 would
  be merged with -0.0.
- The type on each operation, and on integer ones what happens when the result doesn't fit (`Fit`).
- A negation of its own (not `0 - x`), the fused multiply-add and the square root as operations, and the "may reorder"
  flag. No pass may merge `a * b + c`, or reorder without the flag.
- One conversion operation with both types and a `Fit`.
- Six comparisons, each its own operation. With NaN, `!(a < b)` isn't `a >= b`, so a branch must not be turned round
  by swapping the operator.

**A back end:** on a processor without `f16` or `bf16` arithmetic, `+ - * / %` and the square root can be computed in `f32`
and rounded: a test checks that this gives the same bits. A fused multiply-add can't, not even in `f64`; the test
`a_fused_multiply_add_rounds_once` has a `bf16` example. What a back end can't emit is an error that names the type.

## Tests

`src/num/tests.rs`, from fixed seeds:

- integers against Rust's `checked_`, `wrapping_` and `saturating_` functions: every pair of 8-bit values, random
  wider ones;
- the versions in integers against Rust's `f32` and `f64`: arithmetic, `sqrt`, `mul_add`, order, conversions, reading
  and printing;
- `f16`, `bf16` and `f32` against `f64` rounded once more, which is safe for one operation because 53 >= 2p + 2. For the
  fused multiply-add it isn't, so there the sum in `f64` is rounded to odd first;
- all 65,536 values of `f16` and `bf16`: converted, printed and read back, with no shorter or nearer text; and
  the number halfway to the next one, and a hair to each side, both converted and read from its exact digits.

`cargo test --release --lib a_million_random_numbers -- --ignored` runs 20 million rounds of each float check, and 5
million of the integers and of text: 74 s on an Apple M3 Max on 2026-12-21, 23:53 UTC, rustc 1.100.1, 1-minute load 9 at
its end and higher before (other builds running).

Also run once that day, outside the repository, against two crates: every `f32` that isn't a NaN narrowed as the `half`
crate 2.7.1 does, and 5 million random rounds of `+ - * / %` and the fused multiply-add for each type gave the results of
`rustc_apfloat` 0.2.3, a port of LLVM's.

Published vectors: five cases for the fused multiply-add from Rust's libm (`libm/src/math/fma.rs` in
compiler-builtins, MIT) and four hard decimals from Rust's core library (`coretests/tests/num/dec2flt/parse.rs`, MIT or
Apache-2.0). No larger published set is used yet; Berkeley TestFloat is the obvious one to add.
