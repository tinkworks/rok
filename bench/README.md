# Benchmarks

## Cache

`cache.rs` times the shared cache (#13, [../docs/cache.md](../docs/cache.md)) on this machine's disk with the results the
engine stores today, `resolve` and `type_check` of each definition: the 100,000-line program's 21,052, and one
function's two. Each run opens the cache and a database anew, as a process does.

2026-12-21, 23:59 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, APFS, 1-minute load 9.5 to 11.1 (other builds
running), rustc 1.100.1, `cargo bench --bench cache` (the release profile). Medians of 31 runs, over three
runs of the benchmark. The files were in the system's memory, not read from the disk itself:

| 100,000 lines | 1 thread | 16 threads |
|---|---|---|
| Check without a cache | 24.6 to 25.4 ms | 12.3 to 13.3 ms |
| Check with an empty cache, and write it | 52.2 to 52.7 ms | 20.6 to 21.0 ms |
| Check with everything in the cache | 58.7 to 59.8 ms | 15.9 to 17.0 ms |

| The store alone, 21,052 results of 200 bytes, 1 thread | |
|---|---|
| Put them, in memory | 1.6 to 1.7 ms |
| Write them: one pack | 3.8 to 4.1 ms |
| Open the cache | 47 to 54 µs |
| Get them all | 3.1 to 3.2 ms |

| One function | |
|---|---|
| Check without a cache | 3 µs |
| With an empty cache: open, check, write | 0.24 to 0.39 ms |
| With its results in the cache: open, check | 38 to 66 µs |
| The same, beside the 100,000 lines' results | 50 to 54 µs |
| One lookup there, in a pack not read yet | 0.9 to 1.0 µs |
| Hashing an executable of 0.8 MB to name the compiler | 0.83 to 0.86 ms |

**With today's queries the cache makes a check slower.** They are placeholders that cost less than finding their results.
Of the 34 ms a full cache adds on one thread, the store's own share is about 3 ms; the rest is the engine naming results and
checking entries, about 1.5 µs a result. Real type checking and code generation have to cost more than that for each
result before storing it pays.

**For a tiny program** the cache takes 0.05 ms of hello world's 8 ms when its results are there, and 0.4 ms at
most when they aren't. Naming the compiler takes more, 0.8 ms, and twice that while the engine hashes the executable
too. It grows with the executable.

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

**On one thread the 2 ms goal is not met**: 4.2 ms, about 42 ns a line or 520 MB/s, from 7.2 ms. Each step, on the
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
compiler. Under 2 ms on one thread would need about 6 cycles a token for both.

### On several threads

`parse_on` parses the same program in pieces ([../docs/syntax.md](../docs/syntax.md), "In pieces") and joins
them into the tree that one thread gives, which the benchmark checks for each count. 2026-12-21, 22:35 UTC, on an
Apple M3 Max (12 performance and 4 efficiency cores, 128 GiB), macOS, 12 cores granted by the build queue,
1-minute load 5.8 to 6.1, rustc 1.100.1, `cargo bench --bench parse`, three runs, 200 parses each:

| Threads | Min | Median |
|---|---|---|
| 1, before this change | 4.14 to 4.18 ms | 4.38 to 4.43 ms |
| 1 | 4.11 to 4.13 ms | 4.34 to 4.41 ms |
| 2 | 2.52 to 2.53 ms | 2.62 to 2.64 ms |
| 3 | 1.81 to 1.82 ms | 1.91 to 1.92 ms |
| 4 | 1.49 to 1.50 ms | 1.56 to 1.57 ms |
| 6 | 1.18 to 1.19 ms | 1.22 to 1.24 ms |
| 8 | 1.01 to 1.03 ms | 1.06 to 1.08 ms |
| 12 | 0.89 to 0.91 ms | 0.96 to 1.35 ms |
| 16 | 0.85 to 0.86 ms | 0.89 to 0.92 ms |

**The 2 ms goal is met with 3 threads or more, when that many cores are free, and not with one or two.** From 8
threads on little is gained: joining takes about 0.45 ms on the caller's thread and starting 15 threads 0.13 ms.
When the cores are busy a thread waits for one: at a load near 28 the median on 2 threads was 6.3 ms in one run,
worse than on one, though the minimum was 2.7 ms.

Each piece is at least 32 KiB, so a second thread starts at 64 KiB. Medians around that size, for the program cut
at an item's end just below it:

| Text | One thread | Up to 2 | Up to 16 |
|---|---|---|---|
| 32 KiB | 66 to 67 µs | 66 to 67 µs | 66 to 67 µs |
| 64 KiB | 132 to 132 µs | 130 to 133 µs | 128 to 132 µs |
| 96 KiB | 195 to 198 µs | 135 to 173 µs | 133 to 140 µs |
| 128 KiB | 261 to 263 µs | 172 to 175 µs | 137 to 214 µs |
| 256 KiB | 523 to 536 µs | 332 to 341 µs | 195 to 357 µs |
| 512 KiB | 1060 to 1064 µs | 648 to 662 µs | 320 to 412 µs |

With pieces of 4 KiB allowed, a 16 KiB text took 48 µs on two threads instead of 34, a 32 KiB one 74 instead of 69,
and a 48 KiB one 86 instead of 103 (one run): that is why the least is 32 KiB. On one thread the parser is as fast
as before: texts of 1, 8, 32 and 60 KiB and the whole program, timed in turn with the version before, differ by
under 1% at the median.

Tried and dropped: joining on every thread instead of the caller's, which took 0.24 to 0.29 ms instead of 0.43 to
0.50 for arrays of this size, but needs memory filled with zeros first, and so nodes and spans stored as bare numbers.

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
a check that asks every stage that exists, for every one of the 10,526 definitions, on 1, 4 and 16 threads.
The stages after each definition's signature are still placeholders. It asserts first that an edit parses one
definition again, then takes 200 edits after 10 to warm up, and 30 cold checks after 3.

2026-12-21, 22:58 to 23:00 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 6.9 to 10.5
(other builds running),
rustc 1.100.1, `cargo bench --bench query` (the release profile). Medians of three runs, each taken in turn
with one of the commit before (9c8caea), which had one thread:

| | Before | 1 thread | 4 threads | 16 threads |
|---|---|---|---|---|
| Edit and check | 5.16 to 5.46 ms | 5.24 to 5.86 ms | 5.26 to 5.68 ms | 5.31 to 5.90 ms |
| Cold check: set the text, then every query | 19.4 to 20.3 ms | 21.2 to 22.0 ms | 12.6 to 13.6 ms | 9.0 to 10.5 ms |

**The 20 ms goal for an edit is met** for the stages that exist, on one thread. Of an edit, parsing the file takes
4.3 ms, finding its items and comparing their text 0.4 ms, and checking the other 10,525 definitions' memos
0.6 ms; the one definition's own queries take microseconds. An edit starts no thread, so more of them don't
help it or cost it: the medians differ by noise, and the fastest edits took 5.00 to 5.26 ms on any number
(4.89 to 4.91 before).

**A cold check on one thread is 1.2 to 2.6 ms slower than before.** It runs one more query for each definition, its
signature, and hashes each one's tokens where it hashed its text. On more threads, what doesn't get faster
is parsing the one file and finding its items, about 7 ms; a program of several files parses them in parallel.

Monitoring (#15): the counters are always on. Timing one run in 64 changed the cold check's median on one
thread by −0.4% to +1.3% against timing none, within the noise.

## Levenshtein

[levenshtein/](levenshtein/README.md) has one task, the distances of many pairs of strings (#77), in three rows that are never
mixed: plain, bit-parallel and SIMD, each in Rust and C++, the first two also in rok, which can't compile them yet. On an
Apple M3 Max, 2026-12-21, 23:40 UTC, 1-minute load 9 to 13, the plain row on words of 4 to 64 letters takes 386 ms in Rust, 475 ms
in Rust with overflow checks, and 392 ms in C++ (medians of 9). That page has the other rows, the method, the commands
and what decides the speed.

## Link

`link.rs` times rok's linker (#7, [../docs/link.md](../docs/link.md)). There is no back end yet, so its functions
are hand-assembled, at about the size the back end should reach for the 100k-line program: 9,211 functions, one
for each of that program's, of 58 to 82 instructions, each with a call to the one before, three to a panic function
and one constant loaded. That is 9,219 artifacts of 2,585,770 bytes with 55,272 relocations, and a file of 3,270,706
bytes. It takes 200 links and 200 edits of each kind, after 10 to warm up. Each edit patches one function, writes
the file and runs it twice; a run calls every function.

2026-12-21, 22:48 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 6.1 to 6.8 (other builds
running), rustc 1.100.1, `cargo bench --bench link` (the release profile), three runs, medians:

| Full link, threads and stores | 1 and 1 | 2 and 1 | 4 and 1 | 8 and 1 | 8 and 8 |
|---|---|---|---|---|---|
| Names the stores share | 4 µs | 4 µs | 4 µs | 4 µs | 56 to 57 µs |
| Layout, with the imports in use | 0.15 ms | 0.15 ms | 0.15 ms | 0.15 ms | 0.16 to 0.17 ms |
| Headers, code and symbols | 0.14 to 0.15 ms | 0.14 ms | 0.14 to 0.15 ms | 0.15 to 0.16 ms | 0.15 to 0.16 ms |
| Relocations | 0.18 ms | 0.18 ms | 0.18 ms | 0.18 ms | 0.18 ms |
| Signing | 1.3 ms | 0.70 ms | 0.38 to 0.39 ms | 0.27 to 0.30 ms | 0.29 to 0.31 ms |
| Reading the tables back | 0.04 ms | 0.04 ms | 0.04 ms | 0.04 ms | 0.04 to 0.05 ms |
| **All, in memory** | 1.8 ms | 1.2 ms | 0.91 to 0.92 ms | 0.82 to 0.84 ms | 0.90 to 0.91 ms |
| File write and rename | 0.45 to 0.49 ms | 0.44 to 0.61 ms | 0.44 to 0.49 ms | 0.43 to 0.51 ms | 0.45 to 0.48 ms |
| **With the file** | 2.3 ms | 1.7 to 1.8 ms | 1.4 ms | 1.3 ms | 1.4 ms |

| Edit of one function | It fits its place | It lives in the spare room |
|---|---|---|
| Patch in memory, signing included | 21 µs | 21 to 25 µs |
| File write and rename | 0.62 to 0.67 ms | 0.60 to 0.77 ms |
| First run, to its end | 3.5 to 3.6 ms | 3.5 to 3.9 ms |
| **Edit to output**, all three | 4.1 to 4.3 ms | 4.1 to 4.7 ms |
| A second run | 2.1 ms | 2.1 to 2.7 ms |

**The 1 ms goal is met in memory from 4 threads on, and missed with the file:** 1.3 ms on 8 threads, 1.4 ms out of 8
stores. Hashing 3.2 MB on one core takes longer than the goal alone, at about 2.5 GB/s with the processor's SHA-256
instructions. Only the signing uses the threads. Relocations cost 3.3 ns each: the price of position-independent
code, kept. Next, if it matters: copying and relocating on the threads too, or comparing each page with the last
link's and hashing only those that changed.

**Linking straight from the 8 stores** of 8 back-end threads takes 0.07 to 0.09 ms more than from one. Joining them into
one first, as an earlier version did, took 1.0 to 1.1 ms (22:26 UTC, load 7.5 to 9.4). The ids that make this safe name
their store, which made relocations 4 bytes larger: a link from one store took 0.78 to 0.79 ms in memory before.

The first patch of an image takes 0.41 to 0.43 ms in memory, because it indexes the names. A process that starts from the
file reads and parses it first, in 0.13 to 0.14 ms. In a folder that holds 10,000 other files, writing the output takes
0.44 to 0.47 ms, as in an empty one.

**Why a patch writes the whole file.** macOS checks a new file when it first runs. A file cloned from the old one with
only the changes written was slower to start than one written whole. The same edit both ways, in turn, 100 times
(30 for the larger file), three rounds, medians, 22:05 UTC, 1-minute load 12 to 19, with a program that is no longer in
the tree, since only the faster way was kept:

| | Clone and changes | Whole file |
|---|---|---|
| 3.3 MB: write | 0.73 to 1.1 ms | 0.49 to 0.64 ms |
| 3.3 MB: first run | 7.2 to 8.3 ms | 3.1 to 3.5 ms |
| 3.3 MB: edit to output | 8.1 to 9.5 ms | 3.6 to 4.1 ms |
| 31 MB: write | 2.1 to 2.3 ms | 4.5 to 4.7 ms |
| 31 MB: first run | 59 to 62 ms | 21 to 23 ms |
| 31 MB: edit to output | 62 to 65 ms | 26 to 28 ms |

A second run took the same time either way: about 2 ms, and 17 ms for the larger file.
