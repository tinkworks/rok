# Levenshtein distance

One task in three rows, each a different algorithm, in Rust, in C++ and, once rok can compile them, in rok (#77).
**Rows are never compared as if they were languages:** the algorithm changes the time by up to 27 times here, the language
by at most 4%.

## The task

Print one checksum of the distances of a fixed list of pairs: the sum, over pairs counted from 1, of the pair's number
times its distance, added up over a number of rounds. A wrong distance changes it, and so do two that trade places.

- **Distance:** the least number of bytes to insert, delete or replace to turn one string into the other. Bytes, not
  characters: these strings are ASCII, where the two are the same.
- **Letters:** `a` to `z`, evenly, from Park and Miller's generator (`x = x * 48271 % 2147483647`, seed 42), which no
  language needs wrapping arithmetic for.
- **Pairs:** in the first, third and so on, two unrelated strings, each of a length drawn evenly from the set's range.
  In the others, the second string is an edited copy of the first: of ten letters, on average, one is replaced, one gets
  a new letter before it and one is left out.

| Set | Pairs | Lengths | Cells of the table, one round | The longest shorter string |
|---|---|---|---|---|
| `words` | 8,192 | 4 to 64 (a copy: up to 74) | 10,676,520 | 64 |
| `long` | 32 | 1,000 to 4,000 | 198,800,248 | 3,812 |

What every program must print:

| Row | `words` | `long` |
|---|---|---|
| Plain | 50 rounds: `40893191600` | 3 rounds: `2581491` |
| Bit-parallel | 500 rounds: `408931916000` | 100 rounds: `86049700` |
| SIMD | 1000 rounds: `817863832000` | no such row yet |

A round is the same work in every row: 817,863,832 for `words`, 860,497 for `long`.

## The rows

- **Plain** (`plain.*`): the usual table, one cell at a time, keeping two rows of 32-bit numbers, the shorter string
  along the row. No early exit, and no trimming of what the strings have in common.
- **Bit-parallel** (`myers.*`): Myers' algorithm, 64 cells at a time in ordinary integers. A shorter string of more than 64
  bytes takes several blocks (Hyyrö's form).
- **SIMD** (`simd.*`): the same algorithm for eight pairs at once, one 64-bit lane each, after a counting sort by the longer
  string's length. For `words` only: it has one block per pair. On this machine a vector holds two lanes.
- **Metal**, later (#42). Its time must include sending the work and getting the answer back, and it must say how many
  pairs one submission holds.

No program allocates memory for a pair. Each is one file that a harness can compile alone and run without arguments
for `words`; `long` is an argument, a second one sets the rounds, and `check` compares the program with a slow
reference, for first strings of every length up to 200 (64 for SIMD) and alphabets of 1, 2, 26 and 159 bytes.

## What makes such comparisons misleading

Issue #77 quotes a chart of this benchmark whose post doesn't show the method. What can go wrong, and what is done here:

| Trap | Here |
|---|---|
| **Different algorithms** under one name | A row has one algorithm, written the same way in each language, and is named beside every number |
| **Tiny inputs:** the time is start-up and noise | A run takes 0.4 to 0.7 s |
| **Process start and input counted in** | They are, but `words 0` (no rounds) times them alone: 5 ms, at most 1.4% of a run |
| **Only random strings,** which share little, so a branch on "equal" is easy to predict | Half of the pairs are edited copies |
| **One length:** a win on 8 letters says nothing about 4,000 | Two sets, never added together |
| **Allocation in the timed function:** it measures `malloc` | Buffers are made once |
| **Unchecked against checked arithmetic** | Rust is timed with overflow checks too, as rok has them in dev builds |
| **An answer nobody checks** | One checksum for all languages, and `check` |

## Measured

2026-12-21, 23:40 to 23:43 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 9 to 15 (other builds
running). One core. 3 runs to warm up, then 9, the programs of a row in turn; median (min to max), in ms, of the whole
process.

- **Rust:** rustc 1.100.1 (20ddd0171 2026-11-25), `-C opt-level=3`; "checked" adds `-C overflow-checks=on`. No `unsafe`.
- **C++:** Apple clang 21.0.0 (clang-2100.3.34.2), `-std=c++20 -O3`.

| Row, set | Rust | Rust, checked | C++ | Rust, per pair |
|---|---|---|---|---|
| Plain, `words`, 50 rounds | 386 (380 to 390) | 475 (474 to 481) | 392 (390 to 394) | 0.93 µs |
| Plain, `long`, 3 rounds | 514 (509 to 558) | 513 (510 to 521) | 513 (507 to 611) | 5.3 ms |
| Bit-parallel, `words`, 500 rounds | 613 (610 to 627) | 615 (611 to 637) | 636 (633 to 648) | 0.15 µs |
| Bit-parallel, `long`, 100 rounds | 635 (622 to 715) | 626 (622 to 1015) | 629 (626 to 1045) | 0.20 ms |
| SIMD, `words`, 1000 rounds | 653 (634 to 765) | 684 (678 to 712) | 672 (656 to 1171) | 0.08 µs |

**Rows differ in rounds:** compare "per pair". Bit-parallel is 6 times faster than plain on `words` and 27 times on `long`.
SIMD only halves that again: a vector has two lanes here, and the table of positions is filled, read and cleared one byte
at a time. clang left a first version, plain loops over arrays, on scalars, so the C++ one uses clang's vector types; rustc
vectorized the loops.

### What decides the plain row's speed

**One chain of instructions.** Each cell needs the cell to its left, so an add, a compare and a select must follow each
other for every cell, whatever else the processor can do at the same time. That is why nothing is vectorized, in either
language, and why Rust and C++ take the same time. There is no branch on "equal" in these loops: it is a compare and a
conditional add. On `long`, overflow checks cost nothing: three more branches a cell, never taken, beside the chain. On
`words`, where a row has 28 cells on average, they cost 23%; probably the processor overlaps the end of one row with the
start of the next, and longer loops leave it less room. **Bounds checks are the larger risk,** together with overflow checks. The
Rust program cuts both rows to the shorter string's length first, which lets rustc prove every index of the inner loop. The same
program changed in one place, same machine and method, 23:42 to 23:43 UTC, load 12 to 13:

| Rust, plain | `words` | `long` | `words`, checked | `long`, checked |
|---|---|---|---|---|
| As it is | 386 | 514 | 475 | 513 |
| Without the two lines that cut the rows | 489 | 508 | 777 | 841 |
| `if cur[j] < best { cur[j] + 1 } else { best }` for the last minimum | 326 | 348 | 358 | 379 |
| `if` equal, the diagonal cell, else 1 + the least of three | 520 | 332 | 618 | 603 |

(The last two rows' checked times are from 23:36 to 23:39 UTC, load 7 to 10.)

For rok, whose bounds are always checked, and overflow in dev builds:

1. **Compare a release build with "Rust", and a build that checks overflow with "Rust, checked".** The price of the
   checks here is 0 to 23% if the compiler proves the bounds, and 1.6 to 2 times if it
   doesn't. Proving `j < len` in such a loop also proves that `j + 1` can't overflow.
2. **A checked add inside an `if` can't become a conditional add,** because it may stop the program. `plain.rok`, turned
   into Rust line by line and compiled with overflow checks, took 954 ms on `words`: its inner loop kept a real branch on
   "equal", and read the left cell back from memory instead of keeping it in a register.
3. **The minimum has a shorter form.** `min(left + 1, best)` is `left + 1` if `left < best`, else `best`: one step less in the chain,
   and 16 to 32% faster. Neither rustc nor clang finds it. It is the kind of difference that can look like a
   language's, so every program here keeps the usual form.

## The rok programs

`plain.rok` and `myers.rok` parse and are formatted, but rok can't compile them yet: they need #6, and `u8` and `i32` from
#40. Turned into Rust by a script (indexes cast, `alloc_array` a `Vec`), both print the right checksums for both sets. They have
no `check`: comparing with a reference waits for `rok test`.

What they had to work around, or assume:

| Missing | Used instead |
|---|---|
| Adding with wrap-around (`+%` is the design's example, and doesn't parse yet) | `add_wrapping`, six operations instead of one: replace it before timing `myers.rok` |
| Part of a slice (`text[a..b]`) | The whole text, with a start and a length: more parameters, and bounds that are harder to prove |
| Keeping or swapping `&mut` in variables (not in milestone 1) | The two rows take turns as arguments of `next_row`. Rust's version needs a named lifetime for its swap |
| Program arguments | Constants in `main`; `long` is an edit of one line |
| Constants (`const`) | Numbers written where they are used |
| Struct fields that hold a slice (not in milestone 1) | Up to eight parameters |
| `min` and a number from a `bool` | A function, and `if` |
| `for`, and a loop over a slice | `while`: every index is checked unless the compiler proves its range |
| Byte literals (`b'a'`) | `97` |

**Assumed, not decided:** `alloc_array` gives zeros and takes its element type from the `let`; `.len()` and indexes are `i64`; `<<`
drops the bits it shifts out, though overflow stops a dev build elsewhere (Myers' algorithm needs that); the number of bits to
shift by may be an `i64` when the value is a `u64`; a `u8` becomes an `i64` by itself in `let byte: i64 = text[k];`.

## Reproduce

In this folder; binaries are not committed. `long` in place of `words` gives the other set.

```bash
out=$(mktemp -d)
for row in plain myers simd; do
  rustc -C opt-level=3 $row.rs -o $out/$row-rust
  rustc -C opt-level=3 -C overflow-checks=on $row.rs -o $out/$row-checked
  clang++ -std=c++20 -O3 $row.cpp -o $out/$row-cpp
  for p in rust checked cpp; do $out/$row-$p check; done
done
# One row, its programs in turn: 3 rounds to warm up, then 9, the median.
python3 - words $out/plain-rust $out/plain-checked $out/plain-cpp <<'PY'
import statistics, subprocess, sys, time
times = {p: [] for p in sys.argv[2:]}
for _ in range(12):
    for p in times:
        start = time.perf_counter()
        out = subprocess.run([p, sys.argv[1]], capture_output=True, check=True).stdout
        times[p].append((time.perf_counter() - start) * 1e3)
        print(end=f"{out.decode().strip()} ")
print()
for p, t in times.items():
    print(f"{statistics.median(t[3:]):.0f} ms ({min(t[3:]):.0f} to {max(t[3:]):.0f})  {p}")
PY
```

The harness in `bench/compare/` (#8) is to time rok's programs beside these.
