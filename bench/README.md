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

2026-12-21, 21:59 to 22:01 UTC, the same Apple M3 Max, macOS, 1-minute load 2.3 at the start and 26 at the
end (other builds started during the second run), rustc 1.100.1, `cargo bench --bench parse`, three runs:

| Phase | Min | Median | Median / lex and parse |
|---|---|---|---|
| Lex and parse | 4.17 to 4.18 ms | 4.23 to 4.39 ms | |
| Format the tree | 5.58 to 5.71 ms | 5.74 to 5.83 ms | 1.31 to 1.38 |
| Lex, parse and format | 9.86 to 10.38 ms | 10.00 to 12.42 ms | 2.37 to 2.83 |
| Format the tree of the formatted text | 5.36 to 5.48 ms | 5.52 to 5.68 ms | 1.20 to 1.31 |

**The goal is not met**: together they take about 2.4 times the parse (2.83 is the run with the other builds).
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
a check of every one of the 10,526 definitions, on 1, 4 and 16 threads: its parse, signature, names and types. It
asserts first that an edit parses one definition again, then takes 200 edits after 10 to warm up, and 30 cold
checks after 3.

2026-12-21, 23:29 to 23:32 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 5.9 to 10.6 (other
builds were running), rustc 1.100.1, `cargo bench --bench query` (the release profile). Medians of three runs:

| | 1 thread | 4 threads | 16 threads |
|---|---|---|---|
| Edit and check | 5.74 to 6.30 ms | 5.57 to 6.17 ms | 5.81 to 6.17 ms |
| Of it the check | 0.78 to 0.86 ms | 0.73 to 0.94 ms | 0.71 to 0.90 ms |
| Cold check: set the text, then every query | 26.7 to 28.1 ms | 15.1 to 15.4 ms | 11.2 to 12.4 ms |

**The 20 ms goal for an edit is met** for the stages that exist, on one thread. Parsing the file takes most of an
edit (4.2 to 4.4 ms); the one definition's own queries, type check included, take a few microseconds, and the
rest of the check finds that nothing else changed. An edit starts no thread, so more of them don't help it or cost it.

With placeholders in place of names and types, and an idler machine (load 4.3 to 6.2, the same day), an edit took
5.13 to 5.34 ms and a cold check on one thread 22.4 to 22.6 ms.

Monitoring (#15): the counters are always on. Timing one run in 64 changed the cold check's median on one
thread by −0.4% to +1.9% against timing none, within the noise.

## Check

`check.rs` times name resolution and type checking (#5, [../docs/types.md](../docs/types.md)) on the 100k-line
program: each definition's signature, names and types, once each is parsed. It asserts first that the program has no
error. The same machine, times, load and rustc as under Query, `cargo bench --bench check`, 60 runs of each after 6 to
warm up. Medians of three runs, and the fastest run:

| Threads | 1 | 2 | 4 | 8 | 12 | 16 |
|---|---|---|---|---|---|---|
| Median, ms | 13.9 to 14.1 | 9.4 to 9.6 | 5.2 to 5.3 | 3.2 to 4.0 | 2.9 to 3.2 | 2.4 to 2.7 |
| Fastest, ms | 13.2 | 9.1 | 4.9 | 3.0 | 2.4 | 2.1 |

**The 2 ms goal is not met**: 2.4 to 2.7 ms on 16 threads, and 14 ms on one, about 1.3 µs a definition. More threads
help less and less; what they wait for has not been measured.

- **Hello world**, from its text to a checked result: 2.6 to 2.7 µs.
- **Names nobody defines.** Only looking for such a name takes a lock. The worst case is a program that uses nothing
  else: 5,000 functions that each call ten of 20,000 names. Undefined, that takes 22.8 to 23.8 ms on one thread and
  8.1 to 10.4 ms on 8; defined, 16.6 to 18.4 ms and 3.3 to 4.5 ms. The first includes making 50,000 diagnostics.
