# rok: numbers

The number types are `i8` to `i64`, `u8` to `u64`, `f16`, `bf16`, `f32` and `f64` (#40). `src/num/` computes with them
in integers of its own, so constants and compile-time functions give the same bits on any machine. No other part of
the compiler uses it yet: the type checker, the interpreter and the back ends are to.

Each rule below is marked:

- **Owner**: decided by the owner on 2026-12-21.
- **Ours**: chosen here as the usual or most cautious rule. The owner can change it.
- **Open**: for the owner to answer. The choices are listed, the recommended one first, and `src/num/` does that one
  unless the text says otherwise.

## Integers

| | Dev build, interpreter, `rok test` | Release build | Who |
|---|---|---|---|
| `+`, `-`, `*`, `-x` past the type's ends | stops | wraps | owner |
| dividing by zero, with `/` or `%` | stops | stops | owner |
| `i64::MIN / -1`, and so for each signed type | stops | stops | owner |
| `i64::MIN % -1` | stops | stops | ours: as `/` |
| a shift by the type's width or more | stops | uses the count's low bits | owner; the release build's rule is ours |
| a shift by a negative amount | stops | uses the count's low bits | ours: as too wide a shift |

- **Owner:** `+%` wraps in every build. Which other operators have such a form is **open**; recommended: `+%`, `-%`,
  `*%`, and no more until a program needs one.
- **In a GPU kernel's release build nothing in this table stops,** and a failed conversion doesn't either: that they
  aren't checked is the **owner's**, and [gpu.md](gpu.md) has the numbers that come out. This document is about the CPU.
- **Ours: `<<` drops the bits that it shifts out,** without a stop, as in Rust: a shift moves bits.
- **Ours: the low bits of a wide shift's count.** Release builds don't check, so the count is masked: that is what
  arm64 and x86 do for 32 and 64 bits, and it is never undefined. For `i8` and `i16` it costs an instruction.
- **Ours: a literal that its type can't hold is an error,** such as `300` as a `u8`. The minus sign is counted first, so
  `-128` is an `i8`; `0xFF` isn't one.

## Floats

- **Owner: a loop over floats is strict.** Every operation is IEEE 754's, in the order written, rounded to the nearest
  and ties to even, with subnormal numbers. A fused multiply-add happens only where the program asks for one, by itself
  or by calling a function defined with it, such as `dot`.
- **Owner: rok's own `sum` and `dot` add in fixed groups,** with the same answer on every machine, and a loop can opt
  in: the next section.
- **Owner: dividing a float by zero gives infinity.** `0.0 / 0.0` is NaN, as IEEE says.
- **Ours: NaN is IEEE's.** It equals nothing, itself included, and `<`, `<=`, `>`, `>=` with one are false, so
  `!(a < b)` isn't `a >= b`. This is what processors and GPUs do.
- **Ours: which NaN an operation gives is not specified,** nor its sign, as in Rust. arm64 and x86 differ, and always
  giving the same one costs instructions on both: arm64 too passes an operand's payload on unless a mode is set.
  In the compiler it is always the positive quiet NaN without a payload, so output stays deterministic. Tests of
  compiled against interpreted code must take any two NaNs as equal.
- **Ours: -0.0** is a value of its own, as in IEEE: it equals `0.0`, prints as `-0.0`, and `1.0 / -0.0` is -inf. `-x`
  flips the sign, so it isn't `0.0 - x`, which gives `0.0` for `0.0`.
- **Open: sorting floats.** (a) `sort` uses IEEE's `totalOrder`: -inf to -0.0, 0.0 to inf, then NaN (a NaN with its
  sign set comes first). It never stops and gives one answer; (b) as in Rust, floats don't sort until the program
  names an order. Either way floats aren't keys of a map.
- **Open: `%` on floats.** (a) As Rust's and C's `fmod`: exact, with the left side's sign; (b) leave it out. Neither
  arm64 nor x86_64's SSE and AVX has an instruction for it, so it is a call that takes longer the further apart the two
  numbers are. x86_64 does have one in the old x87 unit: `FPREM` gives this exact remainder, run in a loop.
- **Open: the names** of the fused multiply-add and the square root. (a) `a.mul_add(b, c)` and `x.sqrt()`, as in Rust
  and `bench/nbody.rok`; (b) functions, `fma(a, b, c)` and `sqrt(x)`, as in C and GPU languages.

## `sum` and `dot`

That they add in fixed groups is the **owner's**; the definition is **ours**. It can't change once programs depend on
their answers. `FloatType::sum` and `FloatType::dot` in `src/num/reduce.rs` are the reference that every back
end is tested against.

| Elements | Added in | Running sums, W |
|---|---|---|
| `f64` | `f64` | 16 |
| `f32` | `f32` | 32 |
| `f16`, `bf16` | `f32` | 32 |

1. **Blocks.** The elements are cut, from the first, into blocks of 2048. The last may be shorter.
2. **Running sums.** A block has W of them, each starting at zero. Its element `i`, counted from 0, is added to
   number `i mod W`, in order. In `dot` it is `fma(a[i], b[i], sum)`: the product isn't rounded by itself.
3. **Folding.** The upper half of the running sums is added to the lower half, `s[j] + s[j + W/2]`, and again with half
   as many, until one is left: the block's sum.
4. **Blocks in pairs.** The first block's sum is added to the second's, the third's to the fourth's, and so on. One
   left over moves up as it is. This repeats until one is left.
5. **The end.** For `f16` and `bf16` the result is rounded to that type. Then, for every type, 0.0 is added to it.

What follows from it:

- **The rest** needs no rule of its own. A last group shorter than W goes into the first running sums. The others stay
  zero, so a vector loop can fill it up with zeros.
- **-0.0 is never the answer,** because of the last step: for no elements, or only `-0.0`, it is `0.0`, and so
  it is for a negative `dot` that rounds to zero in `f16` or `bf16`. As
  `x + 0.0` is `x` for all other numbers, no zero's sign on the way can matter, so a back end may start from either
  zero and skip the running sums that a short list never fills.
- **The last step for the small types:** a processor that can't add in `f16` or `bf16` may instead replace the bits
  `0x8000` by 0 after rounding. That is a few instructions more for each call than adding 0.0 in `f32` before
  rounding, and none for each element.
- **NaN:** if an element or a product is one, or if both infinities meet, the answer is NaN; which one is not
  specified. A running sum can also overflow to infinity where the exact total would fit, and two of them with opposite
  signs then give NaN. A strict loop has the first problem too.
- **It isn't the strict loop's answer.** `[1e16, 1.0, -1e16]` has the sum 1.0 here, since the first meets the third
  first, and 0.0 in a loop. The error is usually smaller: an `f32` goes through at most 64 + 5 + log2(blocks) additions,
  not one for each element.
- **Threads and GPUs** can split the work at blocks, or anywhere in step 4's tree, without changing the answer.
- `dot` of two lists with different lengths stops the program (**ours**).

**Why these sizes.** arm64 adds four `f32` at once, AVX2 eight and AVX-512 sixteen, so 32 is a whole number of vectors
on all of them, and several, because an addition takes a few cycles and the next to the same sum has to wait.
Nanoseconds for a million `f32` and for a million `f64` in memory, on one core:

| | `f32` sum | `f32` dot | `f64` sum | `f64` dot |
|---|---|---|---|---|
| Strict loop | 729,042 | 1,010,552 | 756,896 | 1,094,292 |
| W = 8 | 74,313 | 108,083 | 93,656 | 152,292 |
| W = 16 | 43,323 | 75,261 | **83,396** | **150,344** |
| W = 32 | **41,490** | **73,521** | 83,552 | 146,573 |
| W = 64 | 40,094 | 75,906 | 88,604 | 162,594 |

- For 10,000 elements, which fit in the cache, the chosen W takes 270 ns against the loop's 7,393 (`f32` sum) and 1,328
  against 10,878 (`f64` dot). For three elements, 8.3 ns against 2.7 (`f32` sum).
- Blocks of 1024, 2048 and 4096 are within 10% of each other for the chosen W. 2048 `f64`s are 16 KiB, so a block of
  each side of a `dot` fits in the first cache.
- With W = 32, `f32`'s `dot` took 73,521 ns fused and 73,146 with a product rounded by itself, so fusing costs nothing
  here.
- Measured on an Apple M3 Max on 2026-12-22, 10:51 UTC, 1-minute load 12.6 (other builds running), rustc 1.100.1, with
  `cargo bench --bench sums`: plain loops over arrays of W, the best of 9 runs. **x86_64 hasn't been measured.**
  AVX2 has room for more running sums than these four vectors, so measure there before the first release fixes W.

**Why `f32` for the two small types.** In `bf16` a running sum of ones stops at 256, where 256 + 1 rounds back to 256.
In `f32` every `f16` and `bf16` and every product of two `f16`s is exact.

**On each machine:**

- **arm64** has the vectors and the fused multiply-add in every processor.
- **x86_64** has a fused multiply-add from AVX2's generation on (`x86-64-v3`). Without one `dot` gives the same
  answer through a function, slowly. **Open: the baseline for x86_64.** (a) `x86-64-v3`, for processors since 2013;
  (b) the oldest one, with a check at run time that chooses between two versions of `dot`.
- **A GPU** gives the same answer if its addition and fused multiply-add are IEEE's. Metal's are, in its safe maths
  mode, except that they take subnormal `f32`s as zero: on the same M3 Max with macOS 26.6.2, 4 million random `f32`
  additions and fused multiply-adds had no wrong bit where no subnormal number was involved, and where one was, 1,444 of
  15,831 additions and 4,145 of 23,488 fused ones were wrong. Other GPUs weren't tried. Metal has no `f64`, so there it
  is an error that names the type.
- **Open: subnormal `f32`s on such a GPU,** numbers below about 1.2e-38. (a) Name it as the one exception to "the same
  on every machine"; (b) treat them as zero in `sum` and `dot` everywhere, which costs the CPUs time; (c) compute in
  integers on the GPU, many times slower.

**Open: how a loop opts in,** and what it then gives. (a) It marks the loop, and its running sums are grouped as above
by the number of the iteration, so the answer is still the same on every machine and in dev and release builds; (b) the
mark allows any order, as "may reorder" in [design.md](design.md) reads, and the answer depends on the back end. (a) is
safer and as fast for a plain sum; it can't be used for a loop that doesn't count its iterations.

**Open: what `sum` of `f16`s gives.** (a) An `f16`, like every other operation, so a total past 65,504 is infinite; (b)
an `f32`, which loses nothing.

## Conversions

**Owner:** rok converts by itself only when no value can be lost. Anything else is written out:

| | A number the type can't hold | Who |
|---|---|---|
| `u64(x)` | stops the program, in every build | owner |
| `u64.wrap(x)` | keeps the low bits | owner |
| `u64.clamp(x)` | takes the nearest number the type has | owner |

`Scalar::converts_without_loss` says which conversions happen by themselves. A test converts values there and back for
every pair, all of them for the types of 8 and 16 bits:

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

From a float to an integer:

- **Owner: `i64(1.9)` stops.** `round`, `floor` and `trunc` say how, as in `i64(x.floor())`. NaN, the infinities and
  numbers past the type's ends stop too.
- **Ours: `round` takes halves away from zero,** as Rust's and C's do: 2.5 becomes 3.0 and -2.5 becomes -3.0. There is
  `ceil` beside `floor`. All four give a float.
- **Open: `i64.clamp(x)` for a fraction or a NaN.** (a) Stop for both: clamping is about the type's ends, and no integer
  is nearest to a NaN; (b) drop the fraction and make NaN 0, as Rust's `as` and arm64's instruction do, and as a kernel,
  which can't stop, would need. Stopping can be relaxed later.
- **Open: `i64.wrap(x)` for a float.** (a) An error in the type checker, for nobody means it; (b) the low bits of a
  whole number. `to_int` can do (b).

To a float:

- **Owner: `f32(0.1)` rounds to the nearest,** and stops if the number is too big to fit.
- **Ours:** "too big" is what would round to infinity, from an integer as well: `f16(100000)` stops. An infinity or a
  NaN stays one, and a number too small becomes 0. `f32.clamp(x)` gives the largest finite number instead of stopping.
  `f32.wrap(x)` is an error in the type checker: a float has no low bits to keep. `Scalar::convert` gives infinity for
  it, which is IEEE's own conversion.
- `f64` to `f16` goes in one step. Through `f32` it would round twice, which can give another number.

## Literals

- **Ours: `let x: f64 = 1;` is allowed** if the type has exactly that number, which is the conversion rule applied to a
  literal. So `16777217` isn't an `f32`.
- **Open: the type of `1.5`** when nothing else says. (a) `f64`, as `let x = 1` is an `i64`; (b) `f32`, as GPU code
  prefers. Where the type is known, as in `let x: f16 = 0.1`, the literal is rounded once, straight to that type.
- **Open: a decimal literal too large or too small for its type,** such as `1e400`, or `1e-400`, which would be 0. (a)
  An error for both; (b) an error for the first and 0 for the second, as `f32(x)` does. Ordinary rounding, as of `0.1`,
  is no error.
- **Open: exponents and hexadecimal floats.** `src/num/` reads `1.5e-3` and `0x1.8p-3`, with `_` between
  digits. The lexer doesn't yet: `1.5e-3` is `1.5e`, `-`, `3` to it. (a) Add decimal exponents, needed for
  ordinary numeric code, and keep hexadecimal ones for later, when one that would be rounded is an error, since they are
  written to be exact; (b) add both now.

## Text

**Ours:** `FloatType::text` prints the fewest digits that read back as the same number, and of those the nearest: `0.1`,
`1.0`, `1.5e-5`. For `f32` and `f64` that is what Rust's `{:?}` prints, so a program's output can be compared with
rustc's byte for byte. It always looks like a float, and turns to an exponent below 0.0001 and from 1e16 on.

The digits are those of the number's own type: the `f16` nearest to a tenth prints as `0.1`, though as an `f64`
the same number is `0.0999755859375`.

## What isn't left to the host

`src/num/` uses no float operation of the machine it runs on, not even `+`. Rust promises the IEEE result of `+ - * /`
and `sqrt` for `f32` and `f64`, but only in the processor's default mode. When rok is a library, the program around it
may have set its thread to flush subnormal numbers to zero or to round another way: with arm64's flush mode on, half of
2^-1022 gives 0, where the right answer is the subnormal 2^-1023. Rust doesn't promise at all which NaN comes out, and
`mul_add` and `%` call the platform's C library on some hosts.

**Compiled programs** use the processor, in the default mode. A rok library called on a thread in another mode gets that
mode's answers, unless the runtime sets the mode on the way in (**open**, for the runtime, #15; recommended: leave it
and say so, since setting it costs time on every call).

**Owner: `sin`, `exp`, `pow` and the like are rok's own by default,** and a program can choose the vendor's instead. The
vendors' results differ between machines and versions. rok's own aren't written yet and aren't here. **Ours:** a
constant is always computed with rok's own, so in a program that chose the vendor's, `sin(0.5)` as a constant and at run
time may differ in the last digits. The same choice for `sum` and `dot` gives up the answer defined above.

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
- The type on each operation, and on integer ones what happens when the result doesn't fit (`Fit`). A release build
  turns `Stop` into `Wrap` for `+`, `-`, `*`, `-x`, `<<` and `>>`, and leaves it on `/`, `%` and conversions.
- A negation of its own (not `0 - x`), the fused multiply-add and the square root as operations, and the "may reorder"
  flag. No pass may merge `a * b + c`, or reorder without the flag.
- One conversion operation with both types and a `Fit`, and `trunc`, `floor`, `ceil` and `round` as operations
  (`Whole`).
- Six comparisons, each its own operation. With NaN, `!(a < b)` isn't `a >= b`, so a branch must not be turned round
  by swapping the operator.

**A back end:** on a processor without `f16` or `bf16` arithmetic, `+ - * / %` and the square root can be computed in
`f32` and rounded: a test checks that this gives the same bits. A fused multiply-add can't, not even in `f64`; the test
`a_fused_multiply_add_rounds_once` has a `bf16` example. What a back end can't emit is an error that names the type.

## Tests

`src/num/tests.rs`, from fixed seeds:

- integers against Rust's `checked_`, `wrapping_` and `saturating_` functions: every pair of 8-bit values, random
  wider ones;
- `f32` and `f64` against Rust's own: arithmetic, `sqrt`, `mul_add`, order, conversions, `trunc`, `floor`, `ceil` and
  `round`, reading and printing;
- `sum` and `dot` against a program with the processor's floats that splits the blocks as threads would, for lengths
  around every boundary; and with zeros, infinities and NaNs;
- `f16`, `bf16` and `f32` against `f64` rounded once more, which is safe for one operation because 53 >= 2p + 2. For the
  fused multiply-add it isn't, so there the sum in `f64` is rounded to odd first;
- all 65,536 values of `f16` and `bf16`: converted, printed and read back, with no shorter or nearer text; and
  the number halfway to the next one, and a hair to each side, both converted and read from its exact digits.

`cargo test --release --lib a_million_random_numbers -- --ignored` runs 20 million rounds of each float check, and 5
million of the integers and of text: 79 s on an Apple M3 Max on 2026-12-22, 02:52 UTC, rustc 1.100.1, 1-minute load 13
(other builds running).

Run once on 2026-12-21, outside the repository and before `+ - * /` and `sqrt` of `f32` and `f64` were computed in
integers only, against two crates: every `f32` that isn't a NaN narrowed as the `half` crate 2.7.1 does, and 5 million
random rounds of `+ - * / %` and the fused multiply-add for each type gave the results of `rustc_apfloat` 0.2.3, a port
of LLVM's.

Published vectors: five cases for the fused multiply-add from Rust's libm (`libm/src/math/fma.rs` in
compiler-builtins, MIT) and four hard decimals from Rust's core library (`coretests/tests/num/dec2flt/parse.rs`, MIT or
Apache-2.0). No larger published set is used yet; Berkeley TestFloat is the obvious one to add.
