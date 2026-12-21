# Benchmarks

## Parse

`parse.rs` times rok's lexer and parser (#3) on a generated program of exactly 100,000 lines: small
functions in the milestone-1 subset that each call the one before, every eighth item a struct. It
checks first that the program parses without an error and prints back byte for byte, then takes 200
runs of each phase after 10 to warm up.

2026-12-21, 20:46 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 4.1 to 4.5 (other
builds on the machine), rustc 1.100.1, `cargo bench --bench parse` (the release profile), three runs each,
alternating with the commit before (#25) built in another folder:

| Phase | Min | Median | Before: median |
|---|---|---|---|
| Lex: 2,178,202 bytes to 735,548 tokens | 1.68 to 1.70 ms | 1.69 to 1.75 ms | 2.43 to 2.50 ms |
| Lex and parse: the tree of 556,600 nodes | 3.55 to 3.62 ms | 3.59 to 3.69 ms | 4.33 to 4.40 ms |

**The 2 ms goal is not met**: 3.6 ms, about 36 ns a line or 600 MB/s, from 7.2 ms. Each step, on the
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
| Again at 19:49 UTC, before #3's SIMD lexer | 4.18 ms (2.33) | 2.8 |
| Byte classes with NEON (`src/syntax/lexer/simd.rs`); spans from a mask of token starts and one of ends | 3.94 ms (2.12) | not taken |
| Spans written by one `extend` a block, kinds in a second pass over them | 3.54 ms (1.70) | not taken |
| The two passes in their own functions | 3.54 ms (1.66) | not taken |

Tried and dropped: a branch-free step on the old byte-by-byte loop took 8.6 ms, because each token then
waited on the loads of the one before; a table for binary operators changed nothing (4.20 ms). Classifying
each block inside the token loop instead of in a pass before it, so that the vector unit works beside the
integer one, took 3.60 ms (1.77): the loop is bound by how many instructions it issues, not by waiting.

Where the time goes, from 20:00 to 20:30 UTC the same day (the lexer's passes timed apart by a probe that is not
committed; instruction counts read from the disassembly; cycles at 4 GHz):

- **Byte classes, 0.22 ms.** Four masks a block of 64 bytes (word, whitespace, single-byte punctuation,
  newline) by two 64-byte table lookups a vector and a shift-and-insert movemask, about 90 instructions a
  block. Each `vqtbl4q_u8` costs about a cycle (dropping half of them saved 0.04 ms).
- **Tokens, 1.43 ms**, about 8 cycles and 37 instructions a token: 16 to write a span from the two masks,
  21 to find its kind (an 8-byte load, the table of first two bytes, the keyword hash). Joining two-byte
  punctuation and dropping line comments, a few bytes a block looked at one by one, costs nothing that
  shows: the bench is no faster without it.
- **Parser, about 1.9 ms**, mostly on branches it can't predict.

Under 2 ms would need about 6 cycles a token for lexer and parser together. The lexer could still lose
a few instructions a token (kinds by vector lookup, words checked for keywords only when they could be
one), but the parser alone is near the goal: what is left is items parsed in parallel (recovery ends any
open block at `fn` or `struct`, docs/syntax.md) or a parser with fewer unpredictable branches.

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
