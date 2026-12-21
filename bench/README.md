# Benchmarks

## Parse

`parse.rs` times rok's lexer and parser (#3) on a generated program of exactly 100,000 lines: small
functions in the milestone-1 subset that each call the one before, every eighth item a struct. It
checks first that the program parses without an error and prints back byte for byte, then takes 200
runs of each phase after 10 to warm up.

2026-12-21, 18:41 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 1.6, rustc 1.100.1,
`cargo bench --bench parse` (the release profile), three runs:

| Phase | Min | Median |
|---|---|---|
| Lex: 2,178,202 bytes to 735,548 tokens | 2.31 to 2.37 ms | 2.32 to 2.38 ms |
| Lex and parse: the tree of 556,600 nodes | 4.11 to 4.18 ms | 4.18 to 4.21 ms |

**The 2 ms goal is not met**: 4.2 ms, about 42 ns a line or 520 MB/s, from 7.2 ms. Each step, on the
same machine the same day, `cargo bench --bench parse`, median of lex and parse (of lex alone):

| Change | Median | Load |
|---|---|---|
| Before (#10) | 7.20 ms (3.96) | 2.6 |
| Trivia out of the token array: the gaps between tokens' spans, so the parser no longer skips it | 6.50 ms (4.31) | 2.4 |
| Word and whitespace masks 64 bytes at a time, tokens from a mask of first bytes, keywords by table | 6.18 ms (3.97) | 2.2 |
| Parser: no overflow flag per node, no `Vec` per `if` | 6.28 ms (3.88) | 2.0 |
| One 8-byte load a token: a table of the first two bytes, keywords by a perfect hash | 5.18 ms (3.03) | 1.8 |
| Parser: a node per token reserved | 5.17 ms (3.01) | 1.5 |
| Parser: the cursor and `finish` inlined | 4.86 ms (3.04) | 1.4 |
| Lexer: ordinary tokens skip the trivia and resume checks | 4.33 ms (2.51) | 1.6 |
| A token's start and end in one array of spans | 4.22 ms (2.40) | 1.7 |

Tried and dropped: a branch-free step on the old byte-by-byte loop took 8.6 ms, because each token then
waited on the loads of the one before; a table for binary operators changed nothing (4.20 ms).

What is left: building the masks takes 0.25 ms; the lexer spends about 2.1 ms, some 50 instructions a
token, and the parser about 1.8 ms, mostly on branches it can't predict. Without `unsafe` (AGENTS.md)
there are no SIMD loads, and `std::simd` is nightly only; the masks are already vectorized by the
compiler. Under 2 ms would need about 6 cycles a token for both, so it takes either items parsed in
parallel (recovery ends any open block at `fn` or `struct`, docs/syntax.md) or SIMD in the lexer.

## rustc baseline

Two small programs, timed with rustc so that rok's first milestone has a number to beat. The compiled
binaries are not committed: build them with the commands below.

- `fib.rs`: naive recursive `fib(n)`, default 35.
- `sieve.rs`: sieve of Eratosthenes up to `n`, default 5×10⁷.

### Measured

2026-12-21, 14:17 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 1.8. rustc 1.100.1
(20ddd0171 2026-11-25), LLVM back end. Each line is `hyperfine -N --warmup 2 --runs 10`, run from this
folder.

**Compile:**

| Command | Mean ± σ |
|---|---|
| `rustc -C opt-level=0 fib.rs -o fib0` | 85.1 ± 1.8 ms |
| `rustc -C opt-level=3 fib.rs -o fib3` | 100.6 ± 1.4 ms |
| `rustc -C opt-level=0 sieve.rs -o sieve0` | 86.7 ± 0.9 ms |
| `rustc -C opt-level=3 sieve.rs -o sieve3` | 114.0 ± 0.8 ms |

**Run:**

| Command | Mean ± σ |
|---|---|
| `./fib0 35` | 58.3 ± 1.3 ms |
| `./fib3 35` | 25.9 ± 0.3 ms |
| `./sieve0 50000000` | 655.3 ± 21.9 ms |
| `./sieve3 50000000` | 101.9 ± 2.9 ms |

The binaries are about 490 to 497 KB. Even at `-O0`, rustc takes about 85 ms for a five-line program:
loading std's metadata, generating std's glue and calling the system linker. Cranelift was not timed,
because no `rustc_codegen_cranelift` was installed on that machine. No Blood baseline exists yet: its
compiler has not been released (see [../docs/inspiration.md](../docs/inspiration.md)).

### Reproduce

```bash
hyperfine -N --warmup 2 --runs 10 \
  'rustc -C opt-level=0 fib.rs -o fib0' 'rustc -C opt-level=3 fib.rs -o fib3' \
  'rustc -C opt-level=0 sieve.rs -o sieve0' 'rustc -C opt-level=3 sieve.rs -o sieve3'
hyperfine -N --warmup 2 --runs 10 './fib0 35' './fib3 35' './sieve0 50000000' './sieve3 50000000'
```

## Query

`query.rs` times the query core (#4, [../docs/query.md](../docs/query.md)) on the same 100k-line program:
an edit inside one function body (`f5000`'s, a byte longer or shorter, so every item after it moves), then
a check that asks every stage that exists, for every one of the 10,526 definitions. The stages after
each definition's parse are still placeholders. It asserts first that an edit parses one definition
again, then takes 200 edits after 10 to warm up, and 30 cold checks with and without timing.

2026-12-21, 21:15 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 3.9 to 6.2 (other
builds running), rustc 1.100.1, `cargo bench --bench query` (the release profile), three runs:

| | Min | Median |
|---|---|---|
| Edit and check | 4.89 to 5.20 ms | 4.93 to 5.33 ms |
| Cold check: set the text, then every query | 18.1 to 19.6 ms | 18.2 to 20.2 ms |

**The 20 ms goal is met** for the stages that exist. Of an edit, on average over 200, re-parsing the file
takes 4.2 to 4.4 ms, as in the parse benchmark (4.16 to 4.41 ms in between these runs), and finding its items
and comparing their text 0.4 to 0.7 ms; the one definition's parse and its placeholders take microseconds,
and checking the other 10,525 definitions' memos the rest. The first edit after the cold check is slower: its
parse took 4.9 ms or more, so timing that one alone overstates the step.

Before BLAKE3, with a weak hash of every text (20:58 UTC, load 2.5 to 2.8, three runs), the edit's median
was 5.87 to 5.94 ms and the cold check's 13.8 to 14.3 ms. The edit is faster because it compares texts
instead of hashing the file. The cold check is slower because it hashes each definition's text, and three
placeholder stages for each: without the stages' hashes its median was 16.4 to 16.6 ms (one run, load 13),
and real stages won't have them.

Monitoring (#15): the counters are always on. Timing one run in 64 changed the cold check's median by
−0.2% to +0.1% against timing none, and the edit's by 0.0% to +0.6%, within the noise.

## Link

`link.rs` times rok's linker (#7, [../docs/link.md](../docs/link.md)). There is no back end yet, so its functions
are hand-assembled, at about the size the back end should reach for the 100k-line program: 9,211 functions, one
for each of that program's, of 58 to 82 instructions, each with a call to the one before, three to a panic function
and one constant loaded. That is 9,219 artifacts of 2,585,766 bytes with 55,272 relocations, and a file of 3,270,706
bytes. It runs the program first, fresh and patched, and then takes 200 links and patches after 10 to warm up.

2026-12-21, 21:44 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 3.9 to 4.1 (other builds
running), rustc 1.100.1, `cargo bench --bench link` (the release profile), three runs, medians:

| Full link | 1 thread | 2 | 4 | 8 |
|---|---|---|---|---|
| Layout | 35 to 36 µs | 35 µs | 34 to 35 µs | 36 to 38 µs |
| Headers, code and symbols | 138 to 142 µs | 140 to 141 µs | 139 to 141 µs | 152 to 154 µs |
| Relocations | 137 to 138 µs | 137 µs | 137 µs | 137 µs |
| Signing | 1.3 ms | 0.70 ms | 0.38 ms | 0.26 to 0.29 ms |
| Reading the tables back | 41 to 42 µs | 42 µs | 43 µs | 43 µs |
| **All, in memory** | 1.6 to 1.7 ms | 1.1 ms | 0.74 ms | 0.63 to 0.66 ms |
| File write and rename | 0.33 to 0.35 ms | 0.33 to 0.35 ms | 0.33 to 0.35 ms | 0.35 ms |
| **With the file** | 2.0 ms | 1.4 ms | 1.1 ms | 1.0 ms |

| Patch of one function | In memory | File | Both |
|---|---|---|---|
| It fits its place | 18 µs | 0.32 to 0.34 ms | 0.33 to 0.36 ms |
| It lives in the spare room | 18 to 19 µs | 0.50 to 0.53 ms | 0.52 to 0.55 ms |

**The 1 ms goal is met in memory from 4 threads on; with the file it takes 8, and only just** (medians of 1.0 ms).
Hashing 3.2 MB on one core takes longer than the goal alone, at about 2.5 GB/s with the processor's SHA-256
instructions. Only the signing uses the threads. Relocations cost 2.5 ns each, 14% of 1 ms: the price of
position-independent code, kept. Next, if it matters: copying and relocating on the threads too, or comparing each
page with the last link's and hashing only those that changed.

The first patch of an image takes 0.45 to 0.50 ms in memory, because it indexes the names. A process that starts
from the file reads and parses it first, in 0.13 ms.

macOS checks a new file when it first runs. That run took 3.5 to 3.9 ms for the linked program and 5.5 to 10.4 ms for
the patched one, once 33 ms, against 2.1 to 2.2 ms for a second run (one sample each). This counts against the
20 ms goal for an edit, and the linker can't change it.
