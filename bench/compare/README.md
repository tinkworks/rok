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

**rok's rows say "not yet"** while `rok build` answers that it isn't built (exit code 5, [docs/cli.md](../../docs/cli.md)).
From then on it is timed, and what it can't compile is a failure. An option it doesn't have yet ([tools.rs](tools.rs)) is
left out: without `--cache` it keeps nothing, so an edit costs a whole build, and without `--release` the row "rok release"
stays at "not yet".

Ctrl-C stops the compiler or program that is running and removes the work folder.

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
| `fib` | [../fib.rs](../fib.rs) of 35, and the same in rok |
| `sieve` | The primes up to 5×10⁷, with a check on every index |
| `structs` | Structs passed and returned by value, and loops over fixed arrays |
| `10k lines`, `100k lines` | Many small functions from one generator with a fixed seed ([programs.rs](programs.rs)) |

- The rok texts parse and are formatted, which a test checks. Nothing compiles them here yet, so names and types that are
  not decided may still change them.
- `sieve` and `structs` are the same text in both languages, but for printing and getting memory, which a test checks. Both
  `sieve`s start from memory that is zero already, which the system gives without writing it. [../sieve.rs](../sieve.rs), timed
  here before, writes 50 MB of `true` first and would have made rok look better.
- `fib` differs: rok counts in `i64`, for `print_i64`, up to a constant, and Rust in `u64`, up to a number from the command
  line or the same default.
- **`-O0` checks for overflow, and so does rok's dev build**, so those two are the fair pair. `-O3` doesn't, and is rok
  release's.
- The generated programs have the same functions in both languages, all of them called. Rust has them in modules of 50,
  because rustc splits a crate by its modules. **That favors rustc**, in every build of it: with all of them in
  one module, a cold build of the 100k lines took 2.76 s instead of 1.84 at `-O0`, and 21.0 s (18.2 to 25.1) instead of 3.84 at `-O3`
  (`hyperfine -N --warmup 1 --runs 5`, with the environment below, 2026-12-22, 03:57 UTC, load 12 to 16, the machine below). A rebuild after an
  edit took 1.89 to 1.98 s instead of 0.66 to 0.69 (5 edits each, 2026-12-21, 23:21 UTC, load 8 to 10).
- The generator works out what its program must print itself, so no compiler is trusted for it.

## Method

As in [design.md](../../docs/design.md): 3 runs to warm up, then 9, and the median. The compilers take turns, so a busy
minute falls on all of them, in an order that changes each round: each comes as often after each other one.

- **What a compiler may use:** every core. Of the environment it sees `DEVELOPER_DIR`, `HOME`, `PATH` and `TMPDIR` only. A
  build queue, make or cargo puts a jobserver in `MAKEFLAGS` and `CARGO_MAKEFLAGS`, and rustc then starts only as many threads as that
  allows: the first baseline here had such a cap, and its 100k lines at `-O3` took 5.21 and 6.20 s. Each result file says
  what applied.
- **Cold compile:** no output file and an empty cache folder. The system's file cache is warm.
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

rustc 1.100.1 on an Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, `cargo bench --bench compare`, run twice, 2026-12-22 at 03:11
and 03:45 UTC. **The load was high**, 7.5 to 15.6 and 13.2 to 17.1, with other builds running. The harness's changes were not
committed yet: rok's commit was 994cb74. Every sample: [baseline/](baseline/). Medians of the two runs, beside milestone 1's
targets:

| | rustc `-O0` | rustc `-O3` | Incremental, LLD | rok's target | rok |
|---|---|---|---|---|---|
| Cold compile, `hello` | 68.2, 67.6 ms | 72.7, 70.8 ms | 76.0, 75.3 ms | under 8 ms | not yet |
| Cold compile, `fib` | 76.9, 75.7 ms | 93.4, 92.9 ms | 89.9, 88.3 ms | under 8 ms | not yet |
| Cold compile, 100k lines | 1.85, 1.88 s | 4.05, 3.90 s | 2.28, 2.31 s | under 500 ms | not yet |
| Edit to a running binary, 100k lines | | | 661, 679 ms | under 20 ms | not yet |
| Run, `fib` | 59.6, 59.6 ms | 27.7, 27.5 ms | 59.7, 60.0 ms | within 2x of `-O0` | not yet |
| Run, `sieve` | 333, 356 ms | 110, 130 ms | 328, 362 ms | within 2x of `-O0` | not yet |
| Start-up, `hello` | 1.61, 1.50 ms | 1.63, 1.44 ms | 1.52, 1.56 ms | none set | not yet |

**The compiles agree** within 5% between the two runs, and the edits within 5.3%. **Not every run does:** `sieve`'s moved by 7 to
18% and those of 3 ms or less by up to 21%, while `fib` and `structs` stayed within 2%. So at this load a 10% change in `sieve` or in a
start-up time shows nothing. Memory moved by at most 2.5%, and sizes not at all.

**Against the table made by hand** at a load of 1.8 ([../README.md](../README.md)), which stays, because design.md quotes it and it had
no cap on cores: `fib` compiles 7 to 11% faster here, since that table went through rustup's `rustc`, about 10 ms. It runs 2 to 7%
slower here, and the load is the likely reason. The `sieve` there is another text, so the two can't be compared. Repeat this on a quiet
machine before replacing that table.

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
