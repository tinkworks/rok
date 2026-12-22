# Benchmarks

## Cache

`cache.rs` times the shared cache (#13, [../docs/cache.md](../docs/cache.md)) on this machine's disk with the results the
engine stores today, `resolve` and `type_check` of each definition: the 100,000-line program's 21,052, and one
function's two. Each run opens the cache and a database anew, as a process does.

2026-12-22, 02:54 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, APFS, 1-minute load 7.8 to 9.0 (other builds
running), rustc 1.100.1, `cargo bench --bench cache` (the release profile). Medians of 31 runs, over three
runs of the benchmark. The files were in the system's memory, not read from the disk itself:

| 100,000 lines | 1 thread | 16 threads |
|---|---|---|
| Check without a cache | 33.7 to 35.6 ms | 15.1 to 15.7 ms |
| Check with an empty cache, and write it | 115.7 to 117.4 ms | 33.9 to 36.8 ms |
| Check with everything in the cache | 116.5 to 118.8 ms | 26.3 to 28.2 ms |

| Each kind alone, 10,526 results, 1 thread | `resolve` | `type_check` |
|---|---|---|
| Make them, without a cache | 4.8 to 4.9 ms | 12.6 to 13.0 ms |
| Make them and put them in an empty cache, in memory | 33.2 to 33.9 ms | 60.1 to 60.9 ms |
| Find them in the cache | 39.0 to 40.0 ms | 66.0 to 66.9 ms |
| Size of an entry | 402 bytes | 1,183 bytes |

| The store alone, 21,052 results of 200 bytes, 1 thread | |
|---|---|
| Put them, in memory | 1.5 ms |
| Write them: one pack | 3.4 to 3.6 ms |
| Open the cache | 39 to 42 µs |
| Get them all | 2.9 to 3.0 ms |

| One function | |
|---|---|
| Check without a cache | 3 µs |
| With an empty cache: open, check, write | 0.25 to 0.52 ms |
| With its results in the cache: open, check | 38 to 79 µs |
| The same, beside the 100,000 lines' results | 47 to 57 µs |
| One lookup there, in a pack not read yet | 0.9 µs |
| Hashing an executable of 1.05 MB to name the compiler | 1.1 ms |

**With today's queries the cache makes a check slower**, and for both kinds of result: finding one takes about 3.8 µs for
`resolve` and 6.3 µs for `type_check`, and making one 0.5 and 1.2 µs. The store's own share is small: getting 21,052
results of 200 bytes takes 3 ms. The rest is the engine naming results, checking entries and reading them.
A result has to cost more than that to make before storing it pays.

**For a tiny program** the cache takes 0.04 to 0.08 ms of hello world's 8 ms when its results are there, and 0.5 ms at
most when they aren't. Naming the compiler takes more, 1.1 ms, and twice that while the engine hashes the executable
too. It grows with the executable.

**In a large cache** a run pays for what it looks up. One compiler's packs of 2 GiB together, the same day at 02:55 UTC,
load 8.0 to 9.1, two runs each of `/usr/bin/time -l <the benchmark's executable> lookups <bytes a result> <misses> <hits>`. The
peak memory is the whole process's, 2.2 MB without a lookup:

| Lookups | Results of 16 KiB | | Results of 200 bytes | |
|---|---|---|---|---|
| 30 misses | 0.26 ms | 2.9 MB | 1.0 to 1.2 ms | 2.7 MB |
| 40 misses | 0.26 ms | 2.9 MB | 11.0 to 11.4 ms | 37 MB |
| 1,000 misses | 1.3 ms | 2.9 MB | 14.3 to 15.0 ms | 38 MB |
| 21,052 misses | 23.5 ms | 3.6 MB | 60 ms | 38 MB |
| 34 hits | 0.44 ms | 2.9 MB | 1.2 to 1.3 ms | 4.5 MB |
| 1,000 hits | 6.6 to 6.9 ms | 3.0 MB | 14.3 to 14.5 ms | 37 MB |
| 21,052 hits, spread over all packs | 133 ms | 3.6 MB | 63 to 67 ms | 38 MB |

Before, every pack was read whole after 32 lookups: 40 misses among results of 16 KiB took 193 ms and 2,157 MB
(2026-12-21, the same machine).

### On Linux

2026-12-22, 15:00 to 15:03 UTC, on a KVM machine of 4 Intel Xeon cores at 2.2 GHz with 3.8 GiB, Linux 6.1, ext4, as root,
1-minute load 1.3 to 2.0, rustc 1.100.1, three runs of `cargo bench --bench cache` (the release profile; "all" is the
machine's 4 threads). Medians of 31 runs, the range over the three. The files were in the system's memory:

| 100,000 lines | 1 thread | 4 threads |
|---|---|---|
| Check without a cache | 127.7 to 132.7 ms | 87.3 to 90.0 ms |
| Check with an empty cache, and write it | 278.4 to 286.9 ms | 154.5 to 155.7 ms |
| Check with everything in the cache | 235.0 to 243.4 ms | 114.9 to 117.5 ms |

| Each kind alone, 10,526 results, 1 thread | `resolve` | `type_check` |
|---|---|---|
| Make them, without a cache | 16.4 to 16.7 ms | 39.6 to 40.2 ms |
| Make them and put them in an empty cache, in memory | 61.6 to 63.8 ms | 116.4 to 119.1 ms |
| Find them in the cache | 66.9 to 68.1 ms | 107.2 to 108.3 ms |
| Size of an entry | 380 bytes | 1,126 bytes |

| The store alone, 21,052 results of 200 bytes, 1 thread | |
|---|---|
| Put them, in memory | 4.8 to 5.1 ms |
| Write them: one pack | 12.4 to 13.2 ms |
| Open the cache | 42 to 46 µs |
| Get them all | 6.6 to 7.1 ms |

| One function | |
|---|---|
| Check without a cache | 25 to 32 µs |
| With an empty cache: open, check, write | 0.30 to 0.33 ms |
| With its results in the cache: open, check | 61 to 70 µs |
| The same, beside the 100,000 lines' results | 68 to 76 µs |
| One lookup there, in a pack not read yet | 1.0 to 1.1 µs |
| Hashing an executable of 1.9 MB to name the compiler | 1.1 to 2.0 ms |

So here too finding a result takes longer than making it: 6.4 against 1.6 µs for `resolve`, 10.3 against 3.8 µs for
`type_check`. This machine is about three times slower than the Mac above at making them.

**Processes at once.** `cargo bench --bench cache -- processes` starts 1, 4 or 16 copies of the benchmark that each check
the 100,000 lines on one thread, at once, on one cache: none, an empty one they all write, or one with everything in it.
Medians of 7, two runs, the same machine and day, 15:03 to 15:05 UTC, 1-minute load 1.3 at the start, 8.7 at the end
(the run's own processes):

| Processes | No cache | Empty cache, all write | Everything in the cache |
|---|---|---|---|
| 1 | 0.19 to 0.22 s | 0.39 to 0.40 s | 0.34 to 0.38 s |
| 4 | 0.22 s | 0.53 to 0.56 s | 0.37 to 0.41 s |
| 16 | 0.87 to 0.88 s | 2.08 to 2.17 s | 1.45 to 1.62 s |

The time is until the last is done. With 16 on 4 cores each takes four times as long, with a cache or without. Writers
of the same results at once each write all of them, under the same name, so the cache ends as one pack of 17 MB, not 16.
A process alone takes longer than a check in the benchmark itself, 50 to 90 ms more without a cache, and 100 to 145 ms more
with one: a new process starts cold.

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

### After an edit

`Tree::update` makes the tree of a text the tree of the edited text ([../docs/syntax.md](../docs/syntax.md), "One item
again"), which the benchmark compares with a full parse. The edit is in one function of the same program: the 2nd
item, the 5,001st or the 10,001st of about 10,500. 2026-12-22, 00:27 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS,
1-minute load 5.6 to 5.8, rustc 1.100.1, `cargo bench --bench parse`, three runs, medians of 200 updates:

| Edit | Near the start | In the middle | Near the end |
|---|---|---|---|
| A digit for another | 49 to 53 µs | 47 to 51 µs | 43 to 50 µs |
| A digit more: every span after it moves | 145 to 158 µs | 98 to 111 µs | 50 to 59 µs |
| Two tokens more: tokens and nodes move too | 618 to 678 µs | 344 to 383 µs | 73 to 81 µs |

A full parse took 4.40 to 4.43 ms in the same runs. What is left when nothing moves is mostly comparing the two
texts, 2.2 MB each, to find the edit. An edit that opens a block comment and doesn't close it still parses the rest
of the file.

## Debug

`debug.rs` measures what the debugger's controller (#14, [../docs/debug.md](../docs/debug.md)) adds to a step, without the
system calls under it. It steps through the linked program of `link.rs`, 9,213 functions with 304,787 lines in one file, in
the tests' fake process. The time spent in that process is taken away, and what a real one would be asked is counted.

2026-12-22, 04:41 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 17 to 20 (other builds
running), rustc 1.100.1, `cargo bench --bench debug`, three runs:

| | Median | 99th percentile | Stops | Breakpoints set | Memory reads |
|---|---|---|---|---|---|
| Step over (20,015) | 0.75 to 0.79 µs | 6.0 to 7.8 µs | 1.00, most 4 | 0.95 | 1.00 |
| Step in (20,000) | 0.75 µs | 1.4 to 1.8 µs | 1.00 | 1.03 | 1.03 |
| Step out (2,046) | 0.71 to 0.75 µs | 2.8 to 3.5 µs | 1.00 | 0.98 | 1.00 |
| 20 frames of the stack | 4.4 to 4.5 µs | 4.5 to 5.7 µs | | | 2.00 |
| A breakpoint, after the first | 8.8 to 9.0 µs | 10.6 to 11.7 µs | | 1.00 | |
| The first breakpoint, once | 2.7 to 2.9 ms | | | | |

**The controller takes about a thousandth of the 1 ms goal,** so the system's part decides. The slowest step over
of two runs took 1.7 and 1.8 ms, and of the busiest run 19 ms. The likely reason for the 1.7 ms is that the first step in a
file finds where its 304,787 lines start. That isn't confirmed.

**The system's part, estimated.** Apple's `debugserver` (Command Line Tools), asked over a local socket about a C program that
calls one small function for ever, 2,000 times each, three rounds, 2026-12-21, 23:59 UTC, same machine, load 9.6 to 12.1, with
a script that isn't in the tree. Medians:

| | |
|---|---|
| An empty question: the socket and `debugserver` alone | 25 to 32 µs |
| Read 16 bytes | 28 to 34 µs |
| Set and clear a breakpoint, two questions | 83 to 92 µs |
| A single step, or a run from a breakpoint to it again | 1.45 to 1.48 ms |
| **What a step over with two ways out asks:** read, set two, run, clear two | 1.90 to 1.94 ms |

So a step through `debugserver` misses the goal. But after each stop it waits up to 1 ms for further exceptions
(`MACH_RCV_TIMEOUT, 1` in LLVM's `MachTask.mm`, at 7e104f1). Without that wait, about 0.9 ms would be left for the step, its six
socket round trips and `debugserver`'s own work included. That is an upper estimate for `debug/os`, which needs neither the
socket nor the wait: **1 ms looks possible, and is not shown.** It also shows why stops matter most: at this price a line that
takes 20 single steps would miss the goal 9 times over even without the wait.

## Format

The same run of `parse.rs` then times `rok fmt` (#26, [docs/fmt.md](../docs/fmt.md)) on the tree of that
program, which comes out as 136,843 lines, and on the tree of what it printed: a file formatted already,
as `rok fmt --check` sees in CI. It formats a string in memory: no file is read or written. The goal is
parsing and formatting together in at most 1.5 times the parse.

2026-12-22, 10:40 UTC, the same Apple M3 Max, macOS, 1-minute load 11.2 before and 12.5 after, rustc 1.100.1,
`cargo bench --bench parse`, one run, on one thread:

| Phase | Min | Median | Median / lex and parse |
|---|---|---|---|
| Lex and parse | 4.39 ms | 4.47 ms | |
| Format the tree | 3.32 ms | 3.39 ms | 0.76 |
| The same with `// é` as a first line | 3.26 ms | 3.38 ms | |
| Lex, parse and format | 7.65 ms | 7.81 ms | 1.75 |
| Format the tree of the formatted text | 2.85 ms | 2.91 ms | 0.64 |

On several threads (`format_on`: `parse_on`, then the items split over as many), the same run:

| Threads | Lex, parse and format, min | Median | Median / lex and parse on as many | On one |
|---|---|---|---|---|
| 1 | 7.66 ms | 7.91 ms | 1.79 | 1.77 |
| 2 | 4.35 ms | 4.49 ms | 1.68 | 1.00 |
| 4 | 2.53 ms | 2.80 ms | 1.76 | 0.63 |
| 8 | 1.76 ms | 1.92 ms | 1.73 | 0.43 |
| 16 | 1.62 ms | 1.88 ms | 1.82 | 0.42 |

**The goal is met on several threads**, which is how the owner reads the speed goals: on two threads both take as long
as the parse on one, and less on more, when that many cores are free. On one thread it is not met, at 1.75 to 1.79,
nor against the parse on as many threads, mostly 1.6 to 1.8. Three runs earlier that day, before main was merged
(00:38 to 00:40 UTC, load 11 to 13), gave 1.75 to 1.86 on one thread and 0.98 to 1.16 on two.

Where the time of one thread goes, by timing each part (load 8 to 23): 0.9 ms to mark the tokens from the
nodes, 1.0 ms to look at the space before each token, and 1.3 ms for the rest: starting lines, printing those that
change, and copying. It is instructions, about 6 a cycle, not cache misses: a 16 KiB text takes about as long a token.
To meet it on one thread would take another 1 ms less.

No line of this program is too wide, so this doesn't time breaking lines. The first version took 16.6 ms (median,
same machine and command, 2026-12-21 20:48 UTC, load 5 to 9), the second 5.6 ms: the space between two tokens
from a table of their kinds, and runs of text that are formatted already copied at once. From there to 3.3 ms:

- A line's tokens are checked without a branch for each, and the line is copied if every gap is right.
- Such a line holds no comment, so comments are looked for only in gaps that aren't right, not in the whole text.
- A line break with its indentation is one 16-byte comparison, also around a line comment.
- The items are found while marking, not by a walk of their own, which took 0.5 ms in cache misses.

Tried and dropped: the tokens and nodes as slices rather than through `kind(i)` and `span(i)`, no faster; one
pass over all tokens that notes the lines without a loop for each, 1.14 ms instead of 0.95.

## rok against rustc

`cargo bench --bench compare` times rok and rustc on seven programs: compile, check, rebuild after an edit, run,
size and memory, on macOS and on Linux, where `rok build` makes no dev builds yet and its rows say so. Programs, method, the
baselines of both, where rok spends its time on Linux, and a proposal for a check in CI: [compare/README.md](compare/README.md).

## Macros

`macros.rs` expands 10,000 macro calls in 2,500 functions, one function at a time, with the engine of
[docs/macros.md](../docs/macros.md) (#30): an `assert`, a `swap` whose variable needs hygiene, a `max` and a loop over
statements. No two calls are the same. 475,832 bytes and 195,001 tokens become 717,776 bytes and 275,000 tokens.

2026-12-22, 12:40 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 21 to 27, rustc 1.100.1,
`cargo bench --bench macros`, three runs of 100 each, on one thread:

| Phase | Min | Median | Median for a call |
|---|---|---|---|
| Parse the program | 1.16 to 1.17 ms | 1.16 to 1.18 ms | 0.12 µs |
| Replace the calls, no cache | 10.74 to 11.01 ms | 11.36 to 11.48 ms | 1.14 to 1.15 µs |
| Replace the calls, cache empty at first | 15.95 to 16.37 ms | 16.83 to 17.62 ms | 1.68 to 1.76 µs |
| Replace the calls, every one in the cache | 7.88 to 8.01 ms | 8.12 to 8.35 ms | 0.81 to 0.84 µs |
| The whole expansion, no cache | 29.48 to 29.73 ms | 31.73 to 32.95 ms | 3.17 to 3.30 µs |
| The whole expansion, every one in the cache | 27.22 to 27.33 ms | 27.88 to 29.53 ms | 2.79 to 2.95 µs |
| Of that, parse the text it makes | 1.96 to 1.99 ms | 1.97 to 2.03 ms | 0.20 µs |

**A cache of what each call became saves 0.2 to 0.5 µs of 3.2**, and costs 0.5 to 0.6 µs where it misses: hashing a call
takes most of the time that matching it does. Not expanding a function that didn't change saves all of it. Two thirds
of the time is after the calls are replaced: which names clash, where parentheses go, and writing the text. None of it
has been tuned.

**The time follows what comes out.** `twice(e)` => `g(e, e)`, nested 14 deep around `0`, is 16,383 calls of `g`. The
same runs, the median of 5 in each:

| Source | Tokens out | Time | For a token |
|---|---|---|---|
| 1 function with 1 call, 112 bytes | 81,924 | 12.8 to 14.2 ms | 0.16 to 0.17 µs |
| 10 functions with 1 call each, 1,120 bytes | 819,240 | 127 to 135 ms | 0.15 to 0.16 µs |
| 60 functions with 1 call each, 6,720 bytes | 4,915,440 | 0.85 to 1.08 s | 0.17 to 0.22 µs |
| 1 function with 10 calls, 1,012 bytes | 327,939, and the error that the limit is reached | 63 to 88 ms | 0.19 to 0.27 µs |
| 1 function with 60 calls, 6,012 bytes | 330,139, and the same error | 65 to 93 ms | 0.20 to 0.28 µs |

The last two are stopped by the limit of 1,048,576 tokens for a definition, which also counts what is expanded again:
4 of the calls fit.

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

### nbody

`nbody.rs` moves the sun and four planets for `n` steps, default 5×10⁶, and prints the energy before and after with every
digit that counts. `nbody.rok` is the same program for the day rok has `f64` (#40): the two must print the same
bytes. rustc uses no fused multiply-add unless asked. Both levels of optimization print
`-0.16907516382854326` and `-0.16908313397888122`.

2026-12-21, 23:46 UTC, the same machine, 1-minute load 20 (other builds running), rustc 1.100.1,
`hyperfine -N --warmup 1 --runs 5`:

| Command | Mean ± σ |
|---|---|
| `rustc -C opt-level=0 nbody.rs -o nbody0`, then `./nbody0` | 2.37 ± 0.20 s |
| `rustc -C opt-level=3 nbody.rs -o nbody3`, then `./nbody3` | 0.172 ± 0.003 s |

## Query

`query.rs` times the query core (#4, [../docs/query.md](../docs/query.md)) on the same 100k-line program:
an edit inside one function body (`f5000`'s, a byte longer or shorter, so every item after it moves), then
a check of every one of the 10,526 definitions, on 1, 4 and 16 threads: its parse, signature, names and types. It
asserts first that an edit parses one definition again, then takes 200 edits after 10 to warm up, and 30 cold
checks after 3.

2026-12-22, 02:48 to 02:50 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 9.5 to 11.2 (other
builds were running), rustc 1.100.1, `cargo bench --bench query` (the release profile). Medians of three runs, in turn
with the version before, which parsed the whole file again after an edit:

| | 1 thread | 4 threads | 16 threads |
|---|---|---|---|
| Edit and check, before | 6.00 to 6.22 ms | 6.07 to 6.54 ms | 6.22 to 6.57 ms |
| Edit and check | 1.27 to 1.59 ms | 1.21 to 1.54 ms | 1.18 to 1.57 ms |
| Of it the check | 0.68 to 0.69 ms | 0.68 to 0.70 ms | 0.66 to 0.69 ms |
| Cold check: set the text, then every query | 30.5 to 32.2 ms | 17.3 to 18.9 ms | 12.1 to 15.0 ms |

**The 20 ms goal for an edit is met** for these stages, on one thread. Bringing the file's tree up to date takes
0.11 ms of an edit, from 4.4 ms for a full parse; cutting it into items takes 0.56 to 0.70 ms, and the check, which finds that
nothing else changed, about as much. Both grow with the number of definitions. An edit starts no thread, so more of them
don't help it or cost it.

With placeholders in place of names and types, a full parse after an edit and an idler machine (2026-12-21, load 4.3 to 6.2), an edit took
5.13 to 5.34 ms and a cold check on one thread 22.4 to 22.6 ms.

Monitoring (#15): the counters are always on. Timing one run in 64 changed the cold check's median on one
thread by −0.4% to +1.9% against timing none, within the noise.

## Check

`check.rs` times name resolution and type checking (#5, [../docs/types.md](../docs/types.md)) on the 100k-line
program: each definition's signature, names and types, once each is parsed. It asserts first that the program has no
error. Apple M3 Max, 2026-12-22, load 2.0 to 2.3, `cargo bench --bench check`, 60 runs of each after 6 to warm up.
Medians of three runs, and the fastest run:

| Threads | 1 | 2 | 4 | 8 | 12 | 16 |
|---|---|---|---|---|---|---|
| Median, ms | 15.0 to 15.3 | 10.2 to 10.6 | 6.0 to 6.1 | 3.5 to 3.6 | 2.5 to 2.6 | 2.3 to 2.4 |
| Fastest, ms | 14.7 | 10.0 | 6.0 | 3.3 | 2.4 | 2.2 |

**The 2 ms goal is not met**: 2.3 to 2.4 ms on 16 threads, and 15 ms on one, about 1.4 µs a definition. More threads
help less and less; what they wait for has not been measured.

- **Hello world**, from its text to a checked result: 2.4 µs.

These are from before borrow checking ([../docs/borrow.md](../docs/borrow.md)), which the benchmark now includes. With it, 2026-12-22,
03:30 to 03:32 UTC, on the same machine, 1-minute load 13 to 15 (other builds running), medians of two runs:

| Threads | 1 | 2 | 4 | 8 | 12 | 16 |
|---|---|---|---|---|---|---|
| All, ms | 23.4 to 24.6 | 17.0 to 18.0 | 8.8 to 9.2 | 5.0 to 5.1 | 4.0 to 4.2 | 3.7 to 4.1 |
| Borrow checking alone, ms | 6.6 to 6.7 | 3.8 to 4.2 | 2.1 to 2.3 | 1.3 | 1.2 | 1.1 to 1.2 |

- **Hello world** then takes 3.1 µs.
- **Two more references in each function**, each made, read once and passed to a call: borrow checking alone takes 11.7 to 12.5 ms on
  one thread, and 7.8 to 8.2 ms with numbers in their place.
- **Many references in one function**, all needed to its end: 100 take 31 µs, 1,000 1.0 ms and 4,000 16 ms, since each access
  looks at all of them. 30,000 that come one after the other take 5.5 ms.
- **Arguments that read what the call changes** (docs/borrow.md, "What arguments may do"). Before and after they were allowed, eight runs of
  each in turn, one thread, medians, 2026-12-22, load 10 to 14: the program as it is takes 6.81 and 6.80 ms. If all of its 9,211 calls have a `&mut` that waits
  while a later argument uses another reference, it is 8.64 and 9.12 ms: 5.1% more, 50 ns a call. Reading through it in the call,
  `f(b, b[0] / 2)`, takes 7.56 ms, and the two lines needed before 7.35 ms. The first is measured by `cargo bench --bench check`, as is the
  reading; the others need the compiler from before, or were a program changed for this.
- **References passed round in a loop**, each to the next, are the worst found: 100 take 7.5 ms and 300 154 ms. 600 are refused
  (`R0309`) after 0.57 s; before there was a limit they took two minutes.

Without borrow checking:

- **Names nobody defines.** Only looking for such a name takes a lock. The worst case is a program that uses nothing
  else: 5,000 functions that each call ten of 20,000 names. Undefined, that takes 20.5 to 20.8 ms on one thread and
  6.8 to 6.9 ms on 8; defined, 12.9 to 13.0 ms and 2.7 to 2.9 ms. The first includes making 50,000 diagnostics.

## Language server

`lsp.rs` times the language server (#27, [../docs/lsp.md](../docs/lsp.md)), as a client sees it over pipes: from before it
writes `didChange` until it has read the diagnostics that the edit leads to, those of names, types and borrows included. The
program is the same 100k-line one, as one file, unless the table says otherwise. An edit puts something into `f5000`'s body or
takes it out, 500 of each kind after 10 to warm up.

2026-12-22, 16:15 to 16:22 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 15.4 to 20.5 (other builds
running), rustc 1.100.1, `cargo bench --bench lsp` (the release profile), three runs:

| | Min | Median | 99% |
|---|---|---|---|
| Edit to diagnostics: a digit | 3.5 to 3.8 ms | 3.9 to 5.3 ms | 4.9 to 7.8 ms |
| Edit to diagnostics: a `{`, which breaks the syntax | 2.8 to 3.0 ms | 4.3 to 4.7 ms | 6.1 to 7.7 ms |
| Edit to diagnostics: a name that nobody defines | 2.8 to 2.9 ms | 4.3 to 4.6 ms | 6.7 to 10.1 ms |
| The program in 486 files: a renamed function, to the error in its caller's file | 1.7 to 1.9 ms | 2.4 to 3.0 ms | 3.8 to 7.2 ms |
| Another parameter type for a function that 10,000 call | 4.7 to 5.9 ms | 6.0 to 11.5 ms | 13.7 to 28.7 ms |
| Another name for it | 5.4 to 6.6 ms | 10.8 to 12.1 ms | 16.3 to 22.2 ms |
| A digit, beside 1,000 unknown names, each close to many of 20,000 | 8.0 to 8.6 ms | 8.7 to 9.4 ms | 12.7 to 24.3 ms |
| Format the file: 36,845 edits, read and parsed by the client | 56 to 59 ms | 58 to 70 ms | 67 to 97 ms |

**The 50 ms goal is met** for every edit here, with all of `rok check`'s errors. Opening the program, its first check
included, takes 31 to 32 ms, once a run.

Memory of the whole process, the client and its copy of the text included, as `ps` reports it: 120 to 123 MiB with the
program open, 121 to 124 MiB after 1,500 edits, 208 to 217 MiB after formatting it 50 times, 223 to 232 MiB after giving a
function 10,000 names in turn, and 233 to 245 MiB after 30,000.

## Monitoring

`monitor.rs` measures what monitoring costs (#15, [../docs/monitor.md](../docs/monitor.md)): a cold check of the same
100k-line program on one thread, with nothing on, nothing again, one query run in 64 timed, the build's record as
well, and all of it with the live view. A round has all five, in an order in which each comes as often after every
other. It prints, for each, the median of the differences to "nothing" in the same round, and a 95% interval by rank.

One check takes about 35 ms, and a build under 50 ms never publishes. So a second build does the check ten times, in
about 350 ms: it makes its file, publishes four times or so, and removes it.

2026-12-22, 02:35 to 02:50 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 8 to 10 (other
builds were running), rustc 1.100.1, `cargo bench --bench monitor`, three runs. The intervals span all three:

| On | One check, 600 rounds: median | 95% intervals | Ten checks, 100 rounds: median | 95% intervals |
|---|---|---|---|---|
| Nothing again | −0.02% to +0.23% | −0.24% to +0.37% | −0.17% to +0.38% | −0.69% to +0.73% |
| One run in 64 timed | +0.15% to +0.50% | −0.05% to +0.71% | +0.02% to +0.34% | −0.32% to +0.52% |
| And the record | +0.15% to +0.45% | −0.05% to +0.68% | +0.03% to +0.38% | −0.44% to +0.64% |
| And the live view | +0.31% to +0.36% | +0.05% to +0.53% | +0.10% to +0.53% | −0.24% to +1.03% |

**A build that doesn't publish pays under 1%.** For one that does, every median is under 0.6%, but "nothing again" differs
nearly as much, and one of the three intervals reaches 1.03%. So under 1% is likely there, not shown.

For a program of one function (2,000 rounds) all of it adds 9.4 to 10.9 µs, nearly all for starting the thread: about 0.1%
of the 8 ms goal for `fib`. Making the file, publishing once and removing it takes 89 to 142 µs, publishing 40 counters
2.6 to 2.8 µs, both on the live view's own thread, and listing one process 24 to 28 µs (medians). Several
threads were not measured, nor the queries' counters, which can't be switched off.

## Code generation

`codegen.rs` times the machine layer of the back end (#6, [../docs/codegen.md](../docs/codegen.md)) on one thread. The
benchmark plays an emitter that knows already what to emit: 9,211 functions, one for each of the 100k-line
program's, with a frame of four slots, eight source marks, loads and stores around checked operations, bounds checks,
branches and a call. That makes 2,906,668 bytes, 727,000 instructions, with 27,632 relocations. Each of 200 runs starts with an empty
store.

2026-12-21, 23:43 to 23:45 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 10 to 24 (other builds
running), rustc 1.100.1, `cargo bench --bench codegen` (the release profile), three runs:

| | Min | Median | Bytes a second | Instructions a second |
|---|---|---|---|---|
| Functions, from names to artifacts | 2.9 to 3.0 ms | 3.1 to 3.2 ms | 0.90 to 0.95 GB | 226 to 237 million |
| The same without prologues and the copy into the store | 2.0 to 2.1 ms | 2.2 ms | 1.33 GB | 333 to 336 million |
| The encoder alone: `add` of registers | 0.58 to 0.61 ms | 0.61 ms | 4.8 GB | 1,190 million |
| The encoder alone: a load with an offset | 0.58 to 0.61 ms | 0.61 ms | 4.8 GB | 1,190 million |
| The encoder alone: `and` with a logical immediate | 1.5 to 1.6 ms | 1.6 ms | 1.8 GB | 460 million |

**The encoder is a small part of the 3 ms goal** for 100k lines, about 0.55 ms for the 2.6 MB expected. **The whole machine layer
is not:** at this speed it needs 2.8 ms for 2.6 MB, so on one thread nearly nothing is left for walking the MIR and giving out registers.
Each thread fills a store of its own, so several threads can share the work; that isn't measured here. In a profile no part
stands out: the largest are the code of failed checks with the functions' names, the copies into the store, and interning names.

It then runs small programs that do one operation 240 million times, plain and checked, the best of 7 runs each, less an
empty loop. docs/codegen.md has the table, from the first run. The other two, at a load up to 24, differ by up to 0.17 ns, but for four
values that were disturbed: a chain of checked i64 multiplications at 3.14 ns, plain ones side by side at 0.99 and checked at 0.55, and a chain of
plain divisions at 2.85.

### The quick back end

`quick.rs` times `quick` (#6), from MIR to artifacts: the 9,211 functions of the 100k-line program, 248,697 operations, which become
2,374,468 bytes of code, 1,899,496 of them without the code of failed checks. Each thread takes an equal part and has a store of its own,
empty at the start of each of 200 runs; starting the threads is in the time.

2026-12-22, 05:14 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 16 to 17 (other builds on every core, so more threads
than four show little), rustc 1.100.1, `cargo bench --bench quick` (the release profile), one run:

| Threads | 1 | 2 | 4 | 8 | 12 | 16 |
|---|---|---|---|---|---|---|
| Median, ms | 6.9 | 3.8 | 2.7 | 2.1 | 1.9 | 3.9 |
| Fastest, ms | 6.6 | 3.4 | 1.9 | 1.7 | 1.3 | 1.4 |

**The goal of 3 ms for 100k lines is met on four threads, and not on one.** One function alone takes 2.0 to 2.2 µs, with a new store.

Then it links and runs programs, the best and the median of ten runs. They are those of `tests/mir` with larger numbers, and the same functions
in Rust: `bodies` is structs in an array, `collatz` divisions by 2. `quick` always checks for overflow. rustc does at `-O0`, and at `-O3` only
with `-C overflow-checks=on`; rok's release builds won't. The same run:

| | quick | `rustc -O0` | `rustc -O3`, with checks | `rustc -O3` |
|---|---|---|---|---|
| `fib(35)` | 41 to 44 ms | 63 to 68 ms | 34 to 37 ms | 28 to 30 ms |
| `sieve(50000000)` | 196 to 222 ms | 612 to 632 ms | 173 to 190 ms | 183 to 200 ms |
| `bodies`, 200,000 turns | 34 to 35 ms | 156 to 157 ms | 28 ms | 13 to 14 ms |
| `collatz(1000000)` | 230 to 232 ms | 467 to 475 ms | 182 ms | 116 to 117 ms |

**Checks and addresses that aren't done twice, and no `sdiv` by a power of two (docs/codegen.md), against c8239d6 before them.** Both in one
program that took them in turn, 300 times to compile and 25 times to run, the same day at 05:10 UTC, 1-minute load 12 to 16, medians:

| | Before | After |
|---|---|---|
| Compile the 100k-line program, one thread | 7.66 ms | 6.85 ms |
| The same, four threads | 2.73 ms | 2.49 ms |
| Its code, without failed checks | 1,825,808 bytes | 1,899,496 bytes |
| `fib(35)` | 39.7 ms, 136 bytes | 39.4 ms, 132 bytes |
| `sieve(50000000)` | 205 ms, 228 bytes | 203 ms, 228 bytes |
| `bodies` | 55.4 ms, 1,484 bytes | 34.5 ms, 1,092 bytes |
| `collatz(1000000)` | 372 ms, 148 bytes | 230 ms, 156 bytes |

The 100k-line program's code grew because it divides by 2 and 4 in every function: a remainder takes four instructions instead of three.

Hello, world takes 0.13 ms at best and 0.14 ms in the middle, from its MIR to a signed file of 165,650 bytes.

### Release builds through Cranelift

`cranelift.rs` builds `fib` and `sieve` of `tests/fixtures` with `rok build --release` (#115,
[../docs/cranelift.md](../docs/cranelift.md)), with rok's own runtime and linker, and times them beside the same functions
in Rust at `-O3`: the fastest and the median of ten runs, after one. Then it times `rok build --release` of hello world
and of `program.rs`'s 100,000 lines, whole processes, against `rustc -O3` of the same in Rust. It needs x86-64 Linux and
rustc; elsewhere it says so and exits with 2.

2026-12-22, 15:44 to 15:53 UTC, a cloud VM with 4 vCPUs of an Intel Xeon at 2.20 GHz and 3.8 GiB, Ubuntu 22.04, 1-minute
load 1.2 to 1.8, rustc 1.100.1, `cargo bench --bench cranelift` (the release profile), three runs:

| | `rok build --release`, median | `rustc -O3`, median | Ratio of medians |
|---|---|---|---|
| `fib(35)` | 114.0 to 120.0 ms | 77.4 to 77.7 ms | 1.47 to 1.54 |
| `sieve(50000000)` | 784.3 to 848.3 ms | 796.5 to 871.5 ms | 0.97 to 1.00 |
| Compiling hello world | 6.2 to 6.6 ms | 180.6 to 200.8 ms | 0.03 |
| Compiling the 100,000 lines | 837 to 916 ms | 27.2 to 28.8 s | 0.03 |

docs/cranelift.md says why `fib` is slower, how rustc is made to compile all of the 100,000 lines, and what Cranelift
costs the build of rok.

## Levenshtein

[levenshtein/](levenshtein/README.md) has one task, the distances of many pairs of strings (#77), in three rows that are never
mixed: plain, bit-parallel and SIMD, each in Rust and C++, the first two also in rok, which can't compile them yet. On an
Apple M3 Max, 2026-12-21, 23:40 UTC, 1-minute load 9 to 13, the plain row on words of 4 to 64 letters takes 386 ms in Rust, 475 ms
in Rust with overflow checks, and 392 ms in C++ (medians of 9). That page has the other rows, the method, the commands
and what decides the speed.

## MIR

`mir.rs` times MIR ([../docs/mir.md](../docs/mir.md)) of the size of the 100k-line program. Lowering doesn't exist yet,
so the program's 9,211 functions are made with the builder, by the calls that lowering their text would come to:
248,697 operations, 27 a function, all of it on one thread. "Walk" is one pass that picks a register for every value and
local, as docs/mir.md says a back end would, and counts instructions instead of writing them.

2026-12-22, 00:29 to 00:30 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 6.6 to 6.8 (other
builds running), rustc 1.100.1, `cargo bench --bench mir` (the release profile), three runs, the medians of 100 passes over the program
and of 10,000 over one function:

| | The whole program | One function |
|---|---|---|
| Build | 2.9 to 3.1 ms | 0.33 µs |
| Walk | 1.0 to 1.1 ms | 0.08 to 0.13 µs |
| Validate (debug builds and tests, and what is read back) | 10.7 to 11.7 ms | |
| Encode and hash | 7.0 to 7.3 ms | |
| Decode and validate | 18.8 to 19.9 ms | |

**It takes 101 bytes a source line in memory,** 10.2 MB, and 22 a line stored. Of an edit's 20 ms, one function's
MIR takes less than a microsecond. Reading a body back takes six times as long as building it, so storing it saves nothing
unless the checks before it cost more. The interpreter runs `fib(20)`, 251,751 steps, in 2.1 to 2.3 ms.

**Filling in type parameters** ([../docs/mir.md](../docs/mir.md#type-parameters)): `reverse<T0>`, 31 operations, for 1,000 structs of 32
bytes, on one thread. 2026-12-22, 16:10 to 16:26 UTC, the same machine and command, 1-minute load 10 to 15, the medians of six runs:

| An instance | Now | [docs/generics.md](../docs/generics.md) hopes for |
|---|---|---|
| Fill it in, its types being known | 0.42 µs | 0.1 µs |
| Find it, name it and fill it in, of 1,000 | 2.5 to 2.6 µs | |
| Its code by `quick` | 1.0 to 1.1 µs | 0.7 to 1.1 µs |

So filling in takes four times what was hoped for, and finding the instances takes more than twice as long as making their code.

## Lowering

`lower.rs` times lowering ([../docs/mir.md](../docs/mir.md)) of the 100k-line program: the `mir` query of all 10,526
definitions, type and borrow checking being done. It makes the 248,697 operations that `mir.rs` makes by hand. Building those alone
took 2.8 ms on one thread in an earlier run, so finding out what to build, and the queries, take about 5.5 ms.

2026-12-22, 02:57 to 02:59 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 7.7 to 8 (other builds
running), rustc 1.100.1, `cargo bench --bench lower` (the release profile), three runs of 60 each:

| Threads | 1 | 2 | 4 | 8 | 16 |
|---|---|---|---|---|---|
| Median, ms | 8.3 to 8.4 | 6.3 to 6.7 | 3.5 to 3.9 | 2.1 to 2.2 | 1.7 to 1.8 |
| Fastest, ms | 7.9 | 5.0 | 3.4 | 1.9 | 1.6 |

- **Hello world**, inside one process: 3.0 to 3.1 µs from its text to its MIR, and 3.4 to 3.5 µs to its output in
  the interpreter (medians of 1000).
- **An edit in one body** of that program, up to all its MIR, on one thread: 7.0 to 7.4 ms. That parses the file, which is
  the whole program, and checks every memo.

## Build

From rok files to a program that runs (#28, #76, [../docs/cli.md](../docs/cli.md)). All on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2,
2026-12-22, rustc 1.100.1, release profile.

**A cold `rok build` of hello world takes 1.9 ms on a quiet machine (1-minute load 1.3 to 2.2), and 2.3 to 2.5 ms beside other builds
(load 9.4 to 12.5).** The goal of 8 ms is met. Most of it is starting a process: `rok --version` and `/usr/bin/true` are below.

Whole processes, medians of 300 runs of each after 20 to warm up, three times (40 runs for the 100k lines; 10 for rustc, once). Quiet: 01:59 to 02:00
UTC. Beside other builds: 03:31 to 03:33 UTC, with the program's time limit and the signals that `rok run` passes on, which the first
don't have:

| Command | Quiet | Beside other builds |
|---|---|---|
| **`rok build hello.rok`, with no `build/` yet** | **1.88 to 1.89 ms** | **2.27 to 2.49 ms** |
| The same again: the program is there | 1.59 to 1.61 ms | 2.04 to 2.18 ms |
| `rok run hello.rok`: built, checked by macOS as a new file, run | 2.91 to 2.98 ms | 3.63 to 3.88 ms |
| `rok check hello.rok` | 1.51 to 1.53 ms | 1.95 to 2.00 ms |
| `rok --version` | 1.45 to 1.46 ms | 1.82 to 1.89 ms |
| `/usr/bin/true` | 0.88 to 0.89 ms | 1.07 to 1.16 ms |
| `build/hello` alone, a later run | 1.03 to 1.05 ms | 1.25 to 1.42 ms |
| `rok build` of the 100k-line program with a `main` | 27.9 to 28.1 ms | 28.7 to 29.6 ms |
| `rustc -C opt-level=0` of hello world in Rust, and running it | 68.9 ms, 1.27 ms | 75.8 ms, 1.63 ms |
| `rustc -C opt-level=3`, and running it | 74.4 ms, 1.26 ms | 81.2 ms, 1.58 ms |

The program has 33,554 bytes, and rustc's 471,736 to 472,264.

**These are from before `rok build` checked borrows.** With it and without it (`3d1419c`), one after the other, 2026-12-22, 05:22 to 05:23 UTC,
beside more builds than above (1-minute load 14.9 to 15.7), medians of the same numbers of runs (4 to warm up for the 100k lines), three times:

| Command | Without | With |
|---|---|---|
| `rok build hello.rok`, with no `build/` yet | 5.65 to 6.00 ms | 5.53 to 6.11 ms: no difference to see |
| `rok build` of the 100k-line program with a `main` | 35.4 to 37.2 ms | 37.9 to 39.5 ms: 2.1 to 2.5 ms more |

Compare the columns, not these with the table above: the machine was busier. On a quiet one it is still to measure.

```bash
cd "$(mktemp -d)" && cp ~/rok/tests/fixtures/hello.rok . # rok is ~/rok/target/release/rok
hyperfine -N --warmup 20 --runs 300 --prepare 'rm -rf build' 'rok build hello.rok'
hyperfine -N --warmup 20 --runs 300 'rok build hello.rok' 'rok run hello.rok' 'rok check hello.rok' 'rok --version'
```

**Inside the process**, `cargo bench --bench build`, 01:56 UTC, 1-minute load 2.6 to 2.9, three runs, medians of 1,000 builds of hello world, 30
of the 100k-line program with a `main`, and 100 edits of it. Each writes its file, and none is run:

| | Hello world | 100k lines, 1 thread | 4 | 8 | 16 | An edit in one body, 16 threads |
|---|---|---|---|---|---|---|
| Parse | 2 µs | 6.8 to 7.2 ms | 6.9 to 7.2 ms | 7.1 to 7.4 ms | 7.0 to 7.2 ms | 4.8 ms |
| Check and lower | 2 µs | 29.8 to 31.9 ms | 13.0 to 13.4 ms | 8.1 to 8.4 ms | 5.7 to 6.0 ms | 2.2 to 2.4 ms |
| Generate | 4 µs | 13.4 to 14.2 ms | 5.0 to 5.1 ms | 2.9 ms | 1.9 to 2.0 ms | 0.15 ms |
| Link | 16 µs | 4.2 to 4.3 ms | 4.1 to 4.2 ms | 4.5 to 4.6 ms | 4.8 ms | 4.1 to 4.2 ms |
| Write | 94 to 97 µs | 0.5 to 0.6 ms | 0.6 ms | 0.6 ms | 0.5 to 0.6 ms | 0.4 to 0.5 ms |
| **All** | **0.12 ms** | 55 to 58 ms | 30 to 31 ms | 23 to 24 ms | 20 to 21 ms | **11.6 to 12.0 ms** |

- **An edit takes 12 ms, all of the program linked again.** The goal for it is 20 ms. It makes one function's code, which a test counts
  (`an_edit_in_one_body_makes_only_that_definitions_code_again`). `Image::patch` would save most of the 4 ms of linking, in a process
  that keeps the image. `rok build` starts anew each time, and has no store of results yet (#13), so a second build of a large
  program costs as much as the first.
- **Since then the functions are sorted by their keys before they are linked,** so that moving one to another file changes no byte. That
  costs about 0.8 ms of this program: "Link" took 4.7 to 5.3 ms without it and 5.6 to 6.2 ms with it, and all of an edit 11.6 to 12.3 ms and
  12.4 to 12.7 ms, in three runs of each in turn on 2026-12-22 at 14:07 UTC, 1-minute load 13 to 14. Comparing the first 16 bytes of
  the names first, as one number, saves about half of that: for an edit "Link" took 5.8 to 6.3 ms before and 5.3 to 5.7 ms with it, in three
  runs of each in turn at 15:30 UTC, load 13 to 14.
- **The whole process takes longer than its parts:** memory that is used for the first time, reading the file, and the start.
  Before 2026-12-22 it also gave all memory back at its end, 9 of 37 ms.
- **Next for a large program**, from a profile of the build on one thread: parsing runs on one thread although `parse_on` can use several
  (5 ms); putting the functions into one store does too, most of what "link" says here, where each thread could fill its own;
  and `Object::new` looks up the names of the 14 functions of the runtime for each function it makes. The largest single costs are
  the lexer, copying memory, allocating and freeing, and looking up names of symbols.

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

**The table of system libraries costs a program that doesn't need it nothing** (#41). 2026-12-22, 00:25 UTC, the same Mac,
1-minute load 12 to 15, this bench built before and after the change and run in turn, three runs each, medians on 8 threads
from one store: 0.79 to 0.88 ms before and 0.79 to 0.95 ms after, in memory. Relocations, the part it changed, took 183 to 184 µs
before and 179 to 181 µs after. The program's only imports are `_write` and `_exit`.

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

## A project's files

`project.rs` times what finding a project's files takes (#108, [../docs/modules.md](../docs/modules.md)): going up to the folder with
`rok.toml`, reading that file, and listing `src/`. The project has 10,000 empty files in 1,000 folders, three levels deep.

2026-12-22, 12:04 UTC, on an Apple M3 Max (16 cores), macOS, APFS, 1-minute load 14.5 to 15.5 (other builds running), rustc 1.100.1,
`cargo bench --bench project`. 100 times, with everything in the system's memory:

| | Minimum | Median | 90th percentile |
|---|---|---|---|
| All of it, on four threads | 9.3 ms | 11.9 ms | 13.7 ms |
| Find the project | 28 µs | 30 µs | 32 µs |
| Read `rok.toml` | 22 µs | 23 µs | 23 µs |
| List the files | 8.9 ms | 11.6 ms | 13.5 ms |
| Ask when each of the 1,000 folders changed, on one thread | 0.9 ms | 1.3 ms | 2.2 ms |

Listing on one thread took 16.7 to 22.6 ms (medians of three rounds), on two 11.7 to 13.7, on four 10.4 to 12.2 and on eight 9.8 to 10.5.
The number of threads was changed by hand for that; the benchmark has no switch for it.

**The first time** took 35 to 119 ms, in five tries: the same project on a disk image that had just been detached and attached again, so that the system
had nothing of it in memory (`cargo bench --bench project -- <folder on the image>`).

So listing takes more than half of the 20 ms that an edit may take, in a project of this size. A cache of what each folder holds, asked for by
the time the folder changed, would need the last row instead: about 10 ms less for each edit.

## What the rules cost

`rules/cost.rs` times, in Rust, what some of the language's rules cost: a check on every addition, float sums in strict
order, and passing a large struct by copy. The owner chose after seeing these numbers (docs/design.md, "The language's
rules so far"). Best of 15, each the mean of 2,000 calls, 2026-12-21, on an Apple M3 Max with rustc 1.100.1:

```bash
rustc -C opt-level=3 -C target-cpu=native -o /tmp/cost bench/rules/cost.rs && /tmp/cost
```

| What | One way | The other |
|---|---|---|
| Sum of 4,096 `i64` | checked at each step: 1,098 ns | wrapping: 264 ns |
| Dot product of 4,096 `f32` | strict order: 2,907 ns | groups of 32: 204 ns |
| Passing a 64 KB struct | by copy: 606 ns | by reference: under 1 ns |

`rules/throws.rs`, `rules/when.rs` (both arm64 only) and `rules/cover.rs` time what a call that can throw, a `when` and the check that it covers every
case cost. The numbers, and what follows from them, are in [docs/cases.md](../docs/cases.md).

### Covering a `when`

The check in the compiler, `src/check/cover.rs`, which also gives a reason for each arm that never runs and the order to test in.
Median of 200, two runs, 2026-12-22, 11:03 UTC, on an Apple M3 Max with rustc 1.100.1, load 13:

```bash
cargo test --release --lib check::cover -- --ignored --nocapture
```

| `when` | Steps | Time |
|---|---|---|
| 10 cases, one arm each; 100; 1,000 | 60; 600; 6,000 | 4.2 µs; 29 to 30 µs; 281 to 287 µs |
| 100 cases with 2 parts, each also with a condition; 1,000 | 1,600; 16,000 | 49 to 50 µs; 480 to 486 µs |
| 10 cases inside each other, 3 deep; 20 deep | 370; 11,641 | 15 to 16 µs; 316 to 319 µs |
| two values of 100 cases, the 100 equal pairs, and `else`; without the `else` | 2,002; 1,600 | 92 µs; 663 to 671 µs |
| 30 parts, each `x \| y` of 3 cases, and `else` | 2,066 | 41 µs |
| made to be hard: 16 `bool`s compared in pairs | 20,066 | 591 to 595 µs |
| the same with 40; 20 parts, each `x(a) \| y(a)` | the limit, 100,000 | 2.7 ms; 3.1 ms |

## Sums

`sums.rs` times `sum` and `dot` in the fixed groups of [docs/numbers.md](../docs/numbers.md) for several group and block sizes,
against a loop in strict order, and first checks that the chosen sizes give the bits of `src/num/reduce.rs`. The numbers, and
what was chosen from them, are in that document. On `x86_64`, where it hasn't been run, set `RUSTFLAGS="-C target-cpu=x86-64-v3"`:

```bash
cargo bench --bench sums
```

## Memory and text

`memory/map.rs` times, in Rust, a map that keeps the order of its entries beside `HashMap`, each with SipHash and with a fast keyed
hash, and what keys that were made to collide cost. `memory/text.rs` times ways to put values into a text, the check for UTF-8,
cutting, and growing a list by 1.5 and by 2. [docs/memory.md](../docs/memory.md) has the results and what was chosen from them.
The allocators compared there are in `spike/memory`, a workspace of its own.

```bash
rustc -C opt-level=3 --edition 2024 -o /tmp/map bench/memory/map.rs && /tmp/map
rustc -C opt-level=3 --edition 2024 -o /tmp/text bench/memory/text.rs && /tmp/text
```
