# rok against rustc

```bash
cargo bench --bench compare
```

times the same programs with rustc and with rok, compares what they print with the right answer, prints a table for each
metric and writes three files to `target/tmp/compare` (`--out` for another folder):

- `results.md`: the tables;
- `samples.json`: every sample, with the machine, load, versions, commands and commit;
- `report.json`: the medians, as [perf-report](https://github.com/tinkworks/perf-report) reads them.

After `--`, `--program 10k` and `--tool rok` take only the names that contain the text, and `--runs`, `--warmups` and
`--limit` change the method.

**rok's rows say "not yet"**: there is no `rok build`. Its command line in [tools.rs](tools.rs) is a guess, to correct there
when #6 lands. Once `rok build` exists it is tried, and what it can't compile is a failure.

| Exit code | Means |
|---|---|
| 0 | Every number was taken, or its row says "not yet" or "not installed" |
| 1 | Something failed, hung or printed a wrong answer: its rows say what, the others stand |
| 2 | The command line is wrong |
| 4 | No answer: no such program or compiler, no rustc, or a file that can't be written |

## Programs

| Name | What |
|---|---|
| `hello` | Prints one line (#76). Its run is the start-up time |
| `fib`, `sieve` | [../fib.rs](../fib.rs) of 35 and [../sieve.rs](../sieve.rs) of 5×10⁷, and the same in rok |
| `structs` | Structs passed and returned by value, and loops over fixed arrays |
| `10k lines`, `100k lines` | Many small functions from one generator with a fixed seed ([programs.rs](programs.rs)) |

- The rok texts parse and are formatted, which a test checks. They can't be compiled yet, so names and types that are not
  decided, such as what indexes an array, may still change them.
- rok's `fib` counts in `i64`, for `print_i64`, and Rust's in `u64`. rok's `sieve` marks composites and Rust's marks primes,
  because `alloc_array` is taken to give zeros. The Rust ones read their size from the command line, or take the same default.
- The generated programs have the same functions in both languages, all of them called. Rust has them in modules of 50,
  because rustc splits a crate by its modules: with all of them in one, a rebuild after an edit took 1.89 to 1.98 s instead
  of 0.66 to 0.69 (5 edits each, 2026-12-21, 23:21 UTC, load 8 to 10, the 100k-line program and the machine below).
- The generator works out what its program must print itself, so no compiler is trusted for it.

## Method

As in [design.md](../../docs/design.md): 3 runs to warm up, then 9, and the median. The compilers take turns, so a busy
minute falls on all of them.

- **Cold compile:** no output file and an empty cache folder. The system's file cache is warm.
- **Edit:** a constant in one function in the middle changes, to a new value each time, and the same command runs again with
  its cache. Only for compilers that keep one. "And its first run" adds the new program's run, which must show the edit.
- **Run:** from before the process starts to its end. Every run's output is compared.
- **Memory:** three runs of its own under `/usr/bin/time`, which would add to a time.
- **rustc** is started directly. The `rustc` in the path is rustup's, which adds about 10 ms: 87.3 ± 1.2 ms against
  77.3 ± 1.1 for `fib.rs` at `-O0` (`hyperfine -N --warmup 3 --runs 20`, 2026-12-21, 23:22 UTC, load 10).
- **LLD** is the one that comes with rustc. **Cranelift** is rustup's `rustc-codegen-cranelift`, for nightly toolchains only;
  the pinned stable one says "not installed".
- A 1-minute load over a quarter of the cores gives a warning in the results.

## Baseline

rustc 1.100.1 on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, `cargo bench --bench compare`, run twice on 2026-12-21, at
23:15 and 23:22 UTC, with 4 and 5 cores granted by the build queue. **The load was high**, 5.7 to 10.1, from other builds. The
harness was not committed yet: rok's commit was e398c1f. Every sample: [baseline/](baseline/). Medians of the two runs, beside milestone 1's targets:

| | rustc `-O0` | rustc `-O3` | Incremental, LLD | rok's target | rok |
|---|---|---|---|---|---|
| Cold compile, `hello` | 71.2, 69.4 ms | 75.5, 71.5 ms | 80.4, 76.0 ms | under 8 ms | not yet |
| Cold compile, `fib` | 76.5, 74.9 ms | 94.5, 92.6 ms | 92.8, 87.5 ms | under 8 ms | not yet |
| Cold compile, 100k lines | 1.85, 1.83 s | 5.21, 6.20 s | 2.19, 2.23 s | under 500 ms | not yet |
| Edit to a running binary, 100k lines | | | 688, 654 ms | under 20 ms | not yet |
| Run, `fib` | 60.0, 60.1 ms | 27.6, 27.8 ms | 60.6, 59.7 ms | within 2x of `-O0` | not yet |
| Run, `sieve` | 694, 688 ms | 118, 115 ms | 678, 665 ms | within 2x of `-O0` | not yet |
| Start-up, `hello` | 1.80, 1.58 ms | 1.74, 1.57 ms | 1.75, 1.58 ms | none set | not yet |

Between the two runs, the medians of the runs of about 2 ms moved by 8 to 23%, the 100k-line `-O3` compile by 19%, and every other
time by less than 6%. Memory and sizes moved by at most 4.1%. So at this load a 10% change in a start-up time shows nothing.

**Against the table made by hand** at a load of 1.8 ([../README.md](../README.md)), which stays, because the numbers don't agree
and design.md quotes it:

- Compiles are 6 to 12% faster here (`fib` at `-O0`: 85.1 ms there). That table went through rustup's `rustc`, about 10 ms.
- Runs are 3 to 16% slower here, `sieve` at `-O3` the most (101.9 ms there). The load is the likely reason. Repeat this on a
  quiet machine before replacing that table.

## In CI

Not built. What it would take to fail a pull request that makes a metric more than 10% worse (#8):

1. When rok can compile these programs, a job builds the harness at main and at the change, and runs them **in turn, 8 times
   each**, on one runner: `--tool rok --warmups 1 --runs 3 --out <side>-<n>`. perf-report needs 8 runs of each side to decide
   about 112 metrics, as many as rustc gives now; fewer metrics need fewer.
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
