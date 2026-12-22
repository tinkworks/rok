# rok against rustc

```bash
cargo bench --bench compare
```

times the same programs with rustc and with rok, compares what they print with the right answer, prints a table for each
metric and writes three files to `target/tmp/compare` (`--out` for another folder):

- `results.md`: the tables;
- `samples.json`: every sample, with the machine, load, versions, commands, commit and what a compiler could use;
- `report.json`: the medians, as [perf-report](https://github.com/tinkworks/perf-report) reads them.

After `--`, `--program 10k` and `--tool rok` take only the names that contain the text, `--runs`, `--warmups` and
`--limit` change the method, and `--rok <path>` times another rok than the one cargo built.

**What rok can't do yet, its rows say.** A warm cache: no command uses the cache ([docs/cache.md](../../docs/cache.md)), so an edit
costs a whole build. A release build: `rok build` has no `--release`. Both rows fill themselves once rok can. Its size
stripped: Apple's `strip` refuses all its files but `sieve`'s ("symbol table out of place"). Those rows say "known defect", and that
one refusal doesn't make the run fail; any other failure of `strip` does.
Where rok has no back end (exit code 5, [docs/cli.md](../../docs/cli.md)), all its rows say so.

Ctrl-C stops the compiler or program that is running and removes the work folder.

| Exit code | Means |
|---|---|
| 0 | Every number was taken, or its row says "not yet", "not installed" or "known defect" |
| 1 | Something failed, hung or printed a wrong answer: its rows say what, the others stand |
| 2 | The command line is wrong |
| 4 | No answer: no such program or compiler, no rustc, or a file that can't be written |

## Programs

| Name | What |
|---|---|
| `hello` | Prints one line (#76). Its run is the start-up time |
| `fib` | [../fib.rs](../fib.rs) of 35, and the same in rok |
| `sieve` | The primes up to 5×10⁷, with a check on every index |
| `structs` | Structs passed and returned by value, and loops over fixed arrays |
| `10k lines`, `100k lines` | Many small functions from one generator with a fixed seed ([programs.rs](programs.rs)) |

- The rok texts are formatted, which a test checks.
- `sieve` and `structs` are the same text in both languages, but for printing and getting memory, which a test checks. Both
  `sieve`s start from memory that is zero already, which the system gives without writing it. [../sieve.rs](../sieve.rs), timed
  here before, writes 50 MB of `true` first and would have made rok look better.
- `fib` differs: rok counts in `i64`, for `print_i64`, up to a constant, and Rust in `u64`, up to a number from the command
  line or the same default.
- The generated programs have the same functions in both languages, all of them called. Rust has them in modules of 50,
  because rustc splits a crate by its modules. **That favors rustc**, in every build of it: with all of them in
  one module, a cold build of the 100k lines took 2.76 s instead of 1.84 at `-O0`, and 21.0 s (18.2 to 25.1) instead of 3.84 at `-O3`
  (`hyperfine -N --warmup 1 --runs 5`, with the environment below, 2026-12-22, 03:57 UTC, load 12 to 16, the machine below). A rebuild after an
  edit took 1.89 to 1.98 s instead of 0.66 to 0.69 (5 edits each, 2026-12-21, 23:21 UTC, load 8 to 10).
- The generator works out what its program must print itself, so no compiler is trusted for it.

## Is it the same work?

`rok build` makes dev builds, whose fair partner is `-O0`. What differs:

- **Checks in the program are the same**: both stop on overflow and on an index out of bounds. `-O3` checks bounds, but not overflow, as
  a rok release build will.
- **Both check borrows,** so that work is in both compiles.
- rustc loads its standard library, generates code from it and starts the system's linker or LLD. rok has only what it needs
  built in, and links by itself.
- rustc keeps a cache in "incremental", and rok nothing: rok's edits are whole builds.

## Method

As in [design.md](../../docs/design.md): 3 runs to warm up, then 9, and the median. The compilers take turns, so a busy
minute falls on all of them, in an order that changes each round: each comes about as often after each other one.

- **What a compiler may use:** every core. Of the environment it sees `DEVELOPER_DIR`, `HOME`, `PATH` and `TMPDIR` only, and
  rok also `ROK_CACHE`, a folder that is emptied before each cold compile. A
  build queue, make or cargo puts a jobserver in `MAKEFLAGS` and `CARGO_MAKEFLAGS`, and rustc then starts only as many threads as that
  allows: the first baseline here had such a cap, and its 100k lines at `-O3` took 5.21 and 6.20 s. Each result file says
  what applied.
- **Cold compile:** no output file and an empty cache folder. The system's file cache is warm.
- **The same command again:** the cache is warm and nothing changed.
- **Edit:** a constant in one function in the middle changes, to a new value each time, and the same command runs again with
  its cache. Only for compilers that keep one, and rok. "And its first run" adds the new program's run, which must show the edit.
- **Run:** from before the process starts to its end. Every run's output is compared.
- **Memory:** three runs of its own under `/usr/bin/time`, which would add to a time.
- **rustc** is started directly. The `rustc` in the path is rustup's, which adds about 10 ms: 87.3 ± 1.2 ms against
  77.3 ± 1.1 for `fib.rs` at `-O0` (`hyperfine -N --warmup 3 --runs 20`, 2026-12-21, 23:22 UTC, load 10).
- **LLD** is the one that comes with rustc. **Cranelift** is rustup's `rustc-codegen-cranelift`, for nightly toolchains only;
  the pinned stable one says "not installed".
- A 1-minute load over a quarter of the cores gives a warning in the results.

## Baseline

rok 0.1.0 at commit 7812295 (with changes to this harness, not committed yet) and rustc 1.100.1, on an Apple M3 Max (16 cores, 128 GiB),
macOS 26.6.2: `cargo bench --bench compare -- --warmups 1 --runs 5`, run twice, 2026-12-22 at 10:37 and 10:39 UTC. **The load was high**, 10.2 to
12.1, with other builds running. Every sample: [baseline/](baseline/). Medians of the two runs, beside milestone 1's targets:

| | rok, dev build | Target | rustc `-O0` | rustc `-O3` | rustc `-O0` incremental, LLD |
|---|---|---|---|---|---|
| Cold compile, `hello` | **2.67, 2.72 ms** | under 8 ms | 69.6, 71.2 ms | 73.5, 74.5 ms | 76.7, 77.3 ms |
| Cold compile, `fib` | **2.42, 2.70 ms** | under 8 ms | 75.2, 77.9 ms | 93.3, 94.4 ms | 87.7, 88.4 ms |
| Cold compile, `sieve` | **2.59, 2.58 ms** | none set | 74.2, 73.0 ms | 88.8, 87.7 ms | 83.4, 83.2 ms |
| Cold compile, 10k lines | **7.35, 6.94 ms** | none set | 253, 253 ms | 785, 814 ms | 293, 293 ms |
| Cold compile, 100k lines | **33.1, 33.5 ms** | under 500 ms | 1.85, 1.84 s | 4.03, 3.92 s | 2.24, 2.32 s |
| The same again, warm cache, 100k lines | not yet: it keeps nothing | none set | | | 647, 641 ms |
| Edit to a running binary, 100k lines | **38.9, 38.2 ms** | under 20 ms: **missed** | | | 682, 680 ms |
| Run, `fib` | **43.0, 43.2 ms** | within 2x of `-O0` | 60.5, 60.3 ms | 27.6, 27.7 ms | 60.3, 59.9 ms |
| Run, `sieve` | **175, 183 ms** | within 2x of `-O0` | 334, 341 ms | 108, 115 ms | 331, 337 ms |
| Run, `structs` | **57.5, 56.5 ms** | none set | 44.2, 45.0 ms | 15.3, 15.1 ms | 45.2, 45.2 ms |
| Start-up, `hello` | **1.30, 1.30 ms** | none set | 1.52, 1.54 ms | 1.58, 1.55 ms | 1.57, 1.60 ms |
| File size, `hello` | **33.6 kB** | none set | 472 kB | 472 kB | 457 kB |
| File size, 100k lines | **2.47 MB** | none set | 6.18 MB | 1.32 MB | 6.16 MB |

**The runs agree** within 7%, with these exceptions: rok's compile of `fib` moved by 11%, rustc's of `structs` at `-O3` by 10%, and runs under 4 ms by up to
18%. `structs` is the one program that runs slower than at `-O0`, by 25 to 30%.

**Load matters.** Two runs the same day at 06:13 and 06:15 UTC, at a load of 3.0 to 7.3, were faster on both sides. rustc took 62.9 ms for `hello`, 1.76 and
1.77 s for 100k lines and 606 and 609 ms for the edit; rok, at commit 211f103 and so without borrow checking, 2.21 and 2.18 ms, 29.8 and 28.8 ms, and 31.7 ms.

**Against the table made by hand** at a load of 1.8 ([../README.md](../README.md)), which stays, because design.md quotes it: `fib` compiles in 6 to 12%
less time here, since that table went through rustup's `rustc`, about 10 ms. It runs 3 to 7% slower here, and the load is
the likely reason. The `sieve` there is another text, so the two can't be compared.

## In CI

Not built. What it would take to fail a pull request that makes a metric more than 10% worse (#8):

1. A job builds the harness at main and at the change, and runs them **in turn, 8 times
   each**, on one runner: `--tool rok --warmups 1 --runs 3 --out <side>-<n>`. perf-report needs 8 runs of each side to decide
   about 112 metrics, and a full run gives 153 now; fewer metrics need fewer.
2. `perf-report compare --main main-*/report.json --change change-*/report.json` says which metrics are really slower.
3. The job fails on one that is slower by more than 10%. **perf-report can't do that yet**: it calls a change from 2% on
   and always exits 0. Limits for each metric are the last step of its plan, and the CI step waits for them.

A committed baseline is no use there: it is from another kind of machine, which perf-report refuses to compare.

**The noise on a GitHub runner is not measured for these programs.** Others' numbers, **claims**: 2.66% (coefficient of
variation, 100 runs of each suite) on GitHub's runners, so that a limit needs to be 7% for 1% false alarms
([CodSpeed](https://codspeed.io/blog/benchmarks-in-ci-without-noise), which sells quieter ones); and changes down to 4.41% can be
found there, for work on one thread ([arXiv 2411.05491](https://arxiv.org/abs/2411.05491)). By those, 10% is within reach
for compiles and long runs. Start-up times of 2 ms are likelier to be too noisy. Before the step is switched on, run it
with the same commit on both sides, on several days: nothing may be called slower. Sizes don't depend on the runner's load.
