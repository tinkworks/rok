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

## Format

The same run of `parse.rs` then times `rok fmt` (#26, [docs/fmt.md](../docs/fmt.md)) on the tree of that
program, which comes out as 136,843 lines, and on the tree of what it printed: a file formatted already,
as `rok fmt --check` sees in CI. It formats a string in memory: no file is read or written. The goal is
parsing and formatting together in at most 1.5 times the parse.

2026-12-21, 22:39 to 22:41 UTC, the same Apple M3 Max, macOS, 1-minute load 5, rustc 1.100.1, `cargo bench --bench parse`, three runs:

| Phase | Min | Median | Median / lex and parse |
|---|---|---|---|
| Lex and parse | 4.11 to 4.15 ms | 4.37 to 4.43 ms | |
| Format the tree | 5.20 to 5.34 ms | 5.62 to 5.68 ms | 1.27 to 1.30 |
| The same with `// é` as a first line | 5.27 to 5.49 ms | 5.56 to 5.64 ms | |
| Lex, parse and format | 9.58 to 9.89 ms | 9.98 to 10.04 ms | 2.26 to 2.30 |
| Format the tree of the formatted text | 5.00 to 5.06 ms | 5.32 to 5.34 ms | 1.20 to 1.21 |

One character that isn't ASCII used to make the whole format a quarter slower (median 7.15 to 7.30 ms against
5.64 to 5.69 ms, three runs the same day at 22:31 UTC, load 16 to 21): every token's characters were counted.

**The goal is not met**: together they take about 2.3 times the parse.
Formatting alone would have to take half the time of the parse, and takes 1.3 times as long.

No line of this program is too wide, so this doesn't time breaking lines. The first version took 16.6 ms (median,
same machine and command, 2026-12-21 20:48 UTC, load 5 to 9). What made the difference: the space between two
tokens from a table of their kinds; runs of text that are formatted already copied at once, line breaks
included; comments found by a search for `//` and `/*` rather than gap by gap; and a line that fits as it is
printed without looking for the lists and operators in it.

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
