# Benchmarks

## Parse

`parse.rs` times rok's lexer and parser (#3) on a generated program of exactly 100,000 lines: small
functions in the milestone-1 subset that each call the one before, every eighth item a struct. It
checks first that the program parses without an error and prints back byte for byte, then takes 200
runs of each phase after 10 to warm up.

2026-12-21, 21:43 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 4.8 to 5.1 (other
builds on the machine), rustc 1.100.1, `cargo bench --bench parse` (the release profile), three runs each,
alternating with the lexer before (main at e980204) built in another folder:

| Phase | Min | Median | Before: median |
|---|---|---|---|
| Lex: 2,178,202 bytes to 735,548 tokens | 1.98 to 2.02 ms | 2.06 to 2.09 ms | 2.39 to 2.40 ms |
| Lex and parse: the tree of 556,600 nodes | 3.83 to 3.88 ms | 3.95 to 4.02 ms | 4.30 to 4.37 ms |

**The 2 ms goal is not met**: 4.0 ms, about 40 ns a line or 550 MB/s, from 7.2 ms. Each step, on the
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
| Lexer: spans from a mask of token starts and one of ends, byte classes the compiler vectorizes | 3.96 ms (2.07) | 4.8 |

Tried and dropped: a branch-free step on the old byte-by-byte loop took 8.6 ms, because each token then
waited on the loads of the one before; a table for binary operators changed nothing (4.20 ms).

The byte classes are safe code: a loop of comparisons, and one that packs 16 bytes to 16 bits, which the
compiler turns into `cmeq` and `addp` on aarch64 and `pcmpeqb` and `pmovmskb` on `x86_64`. That depends on
how they are written (src/syntax/lexer.rs says what breaks it), so look at the machine code after a change
there.

The program above has no shift, float or block comment. 256 KiB of one line or piece repeated, `lex` alone,
the same day at 21:43 UTC, load 4.8, medians of 200 runs, by a probe that is not committed:

| Text | Before | Now |
|---|---|---|
| A shift a line | 0.35 ms | 0.29 ms |
| A float a line | 0.36 ms | 0.34 ms |
| A block comment after each line | 0.36 ms | 0.30 ms |
| Only block comments | 0.44 ms | 0.30 ms |
| Only line comments | 0.16 ms | 0.14 to 0.16 ms |
| Lines of three floats | 0.55 ms | 0.56 ms |
| `1.5 ` | 0.62 ms | 0.68 ms |
| `é $ `, two errors | 0.84 ms | 1.09 ms |
| Only spaces | 0.03 ms | 0.06 ms |

The parser is about 1.9 ms by subtraction, mostly on branches it can't predict, so no lexer alone reaches
2 ms: what is left is parsing parts of the text on several cores (recovery ends any open block at `fn` or
`struct`, docs/syntax.md). The lexer carries nothing across a gap between two tokens that a piece starting
there would need.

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
