# rok against rustc

```bash
cargo bench --bench compare
```

times the same programs with rustc and with rok, compares what they print with the right answer, prints a table for each
metric and writes three files to `target/tmp/compare` (`--out` for another folder). It is the one command on macOS and on
Linux: it times what the machine can do, and every row it can't says why ([On Linux](#on-linux)).

- `results.md`: the tables;
- `samples.json`: every sample and each first run apart, with the machine (processor, cores, memory, system, kernel, whether
  it is virtual, the file system it compiles in), load, versions, commands, what each compiler does in that time, commit
  and what a compiler could use;
- `report.json`: the medians, as [perf-report](https://github.com/tinkworks/perf-report) reads them.

After `--`, `--program 10k` and `--tool rok` take only the names that contain the text, `--runs`, `--warmups` and
`--limit` change the method, and `--rok <path>` times another rok than the one cargo built. `--sources <dir>` only writes
the programs there, `<name>.rs`, `<name>.rok` and `<name>.out`, to time them by hand.

**What rok can't do yet, its rows say.** A warm cache: no command uses the cache ([docs/cache.md](../../docs/cache.md)), so an edit
costs a whole build. A kind of build that rok has no back end for on this system (exit code 5,
[docs/cli.md](../../docs/cli.md)), and a release build with a rok that has no `rok build --release`: the harness asks for a
dev build and a release build of `hello` by themselves, and times each kind that works. `rok check` works on every system.

It uses `strip` for the size without symbols, whose rows say "failed" without it, and `/usr/bin/time` for memory, whose rows
say "not installed" without it.

Ctrl-C stops the compiler or program that is running and removes the work folder.

| Exit code | Means |
|---|---|
| 0 | Every number was taken, or its row says "not yet" or "not installed" |
| 1 | Something failed, hung, printed a wrong answer or, as a checker, accepted a type error: its rows say what, the others stand |
| 2 | The command line is wrong |
| 4 | No answer: no such program or compiler, no rustc, or a file that can't be written |

## Programs

| Name | What |
|---|---|
| `hello` | Prints one line (#76). Its run is the start-up time |
| `fib` | [../fib.rs](../fib.rs) of 35, and the same in rok |
| `sieve` | The primes up to 5×10⁷, with a check on every index |
| `structs` | Structs passed and returned by value, and loops over fixed arrays |
| `1k lines`, `10k lines`, `100k lines` | Many small functions from one generator with a fixed seed ([programs.rs](programs.rs)) |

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

`rok build` makes dev builds, whose fair partner is `-O0`. `rok check` checks and makes nothing, whose fair partner is
`rustc --emit=metadata`, what `cargo check` runs: it finds the same kinds of errors, also runs rustc's lints, and
writes the crate's metadata and, for the next check, its incremental cache, with no code and no link. rok writes nothing.
rok checks on several cores and stable rustc's checks run on one, so the times compare what a user waits for, not the work
done. Each result file says in a sentence what each command does in its time. What differs:

- **Checks in the program are the same**: both stop on overflow and on an index out of bounds. `-O3` checks bounds, but not overflow, as
  a rok release build does.
- **Both check borrows,** so that work is in both compiles.
- **Linking.** rustc loads its standard library, generates code from it and starts `cc`, which starts a linker: on macOS the
  system's, on x86-64 Linux rustc's own LLD, its default there (the harness reads which from `rustc --print link-args`, so the
  file says, not this text). rok has only what it needs built in, and links by itself, in its own process, with no system
  linker. Its link is in its time, as rustc's is in rustc's. The checkers link nothing.
- rustc keeps a cache in "incremental", and rok nothing: rok's edits are whole builds.

## Method

3 runs to warm up, then 10, and the median, the fastest, the slowest and the range between them as a share of the median.
[design.md](../../docs/design.md) names 9 runs; 10 are the default here so that no number rests on fewer than 10, even
the short ones. The compilers take turns, so a busy minute falls on all of them, in an order that changes each round: each
comes about as often after each other one.

- **The first run** of all, the first to warm up, is kept apart in `samples.json` (`first`). The table shows it, as "first",
  where it lies outside the range of the runs that count.

- **What a compiler may use:** every core. Of the environment it sees `DEVELOPER_DIR`, `HOME`, `PATH` and `TMPDIR` only, and
  rok also `ROK_CACHE`, a folder that is emptied before each cold compile. A
  build queue, make or cargo puts a jobserver in `MAKEFLAGS` and `CARGO_MAKEFLAGS`, and rustc then starts only as many threads as that
  allows: the first baseline here had such a cap, and its 100k lines at `-O3` took 5.21 and 6.20 s. Each result file says
  what applied.
- **Cold compile:** no output file and an empty cache folder. The system's file cache is warm.
- **The same command again:** the cache is warm and nothing changed.
- **Edit:** a constant in one function in the middle changes, to a new value each time, and the same command runs again with
  its cache. Only for compilers that keep one, and rok. "And its first run" adds the new program's run, which must show the edit.
- **Run:** from before the process starts to its end. Every run's output is compared. A checker's answer is only its
  exit status, so after its times it gets a program with a type error, and one that accepts it has failed.
- **Memory:** three runs of its own under `/usr/bin/time`, which would add to a time.
- **rustc** is started directly. The `rustc` in the path is rustup's, which adds about 10 ms: 87.3 ± 1.2 ms against
  77.3 ± 1.1 for `fib.rs` at `-O0` (`hyperfine -N --warmup 3 --runs 20`, 2026-12-21, 23:22 UTC, load 10).
- **LLD** is the one that comes with rustc. **Cranelift** is rustup's `rustc-codegen-cranelift`, for nightly toolchains only;
  the pinned stable one says "not installed".
- A 1-minute load over a quarter of the cores gives a warning in the results.

## Baseline on a Mac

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

## On Linux

The same command. What this system can't compare, its rows say, and no number stands in for another:

- **`rok build` makes no dev builds on Linux yet** (exit code 5): every row of `rok` says "not yet". rok's ELF writer makes
  arm64 Linux programs, but no command does yet, and on an x86-64 machine they would run only under qemu, whose run times are
  qemu's and not the program's: the harness never times a program under an emulator. The rows of `rok release` have numbers
  where `rok build --release` works (#115), and say "not yet" elsewhere.
- **`rok check` works,** so on Linux rok's compile time is that of checking, beside `rustc check` (`--emit=metadata`), its
  nearest partner. rustc's builds are timed too, for scale: they do more.
- Cranelift for rustc is "not installed" with the pinned stable toolchain, as on the Mac.

### Linux baseline

rok 0.1.0 at commit 850488c with this harness (not committed yet), before release builds (#178), and rustc 1.100.1, on an Intel Xeon at 2.20 GHz (4 cores,
4 GiB, no SHA extensions), a virtual machine, Ubuntu 22.04, Linux 6.1.189, ext4: `cargo bench --bench compare`, 3 runs to warm
up and 10, 2026-12-22, 14:53 to 15:15 UTC, 1-minute load 1.2 to 1.7, read before each program and at the end, over the
warning's 1.0 for 4 cores. This machine idles at about 1. By their times, the other measurements on this page (15:06 to 15:20
UTC) may have overlapped the end of this run, the 100k lines. Every sample: [baseline/xeon-linux-1.json](baseline/xeon-linux-1.json), the
tables: [baseline/xeon-linux-1.md](baseline/xeon-linux-1.md). Medians, and the range as a share of the median:

| | rok check | rustc check | rustc `-O0` | rustc `-O3` | rustc `-O0` incremental, LLD |
|---|---|---|---|---|---|
| Cold, `hello` | **3.47 ms** (18%) | 50.2 ms (30%) | 154 ms (16%) | 170 ms (16%) | 165 ms (32%) |
| Cold, `fib` | **3.31 ms** (14%) | 62.0 ms (29%) | 178 ms (11%) | 261 ms (12%) | 208 ms (19%) |
| Cold, 1k lines | **6.61 ms** (42%) | 98.3 ms (11%) | 230 ms (8%) | 392 ms (10%) | 240 ms (4%) |
| Cold, 10k lines | **30.5 ms** (91%) | 438 ms (9%) | 675 ms (9%) | 1.59 s (12%) | 809 ms (19%) |
| Cold, 100k lines | **192 ms** (37%) | 3.91 s (15%) | 4.76 s (11%) | 12.8 s (10%) | 6.47 s (18%) |
| The same again, 100k lines | not yet: it keeps nothing | 1.01 s (24%) | | | 1.66 s (29%) |
| After an edit of one function, 100k lines | **207 ms** (76%) | 1.37 s (30%) | | | 2.09 s (24%) |
| Peak memory, cold, 100k lines | **101 MB** (0%) | 400 MB (0%) | 469 MB (1%) | 438 MB (0%) | 435 MB (0%) |

- **rok checks in a 14th to a 20th of rustc's time**, on several cores against one, and rustc's cold time includes writing its
  cache: 3.47 against 50.2 ms for `hello`, 192 ms against 3.91 s for 100k lines. An edit costs rok a whole check, 207 ms, and rustc 1.37 s with its incremental cache.
- **Checking is most of rustc's work here:** at 100k lines `rustc check` takes 82% of a `-O0` build's time.
- **This machine is slower than the Mac** by 2 to 3.3 times for rustc (`hello` at `-O0`: 154 against 69.6 to 71.2 ms; 100k
  lines: 4.76 against 1.84 to 1.85 s, and at `-O3` 12.8 against 3.92 to 4.03 s), and by more for
  rok, whose whole cold build of 100k lines took 33 ms there: see below.
- **Times move much more here than on the Mac:** up to 91% between the fastest and slowest of 10 runs of a 30 ms check, on 4
  shared cores of a virtual machine. Peak memory moves by 0 to 4%.

### Where rok spends its time here

`cargo bench --bench build` ([../README.md](../README.md#build)), on the machine above, 2026-12-22, 15:06 UTC, against the
Mac's numbers there. The program is that benchmark's 100k lines, on one thread, and the build makes a macOS program on
both, so the work is the same:

| Phase | Mac | Share | Here | Share | Here against the Mac |
|---|---|---|---|---|---|
| Parse | 6.8 to 7.2 ms | 12% | 22.2 ms | 10% | 3.2x |
| Check and lower | 29.8 to 31.9 ms | 54% | 122 ms | 57% | 4.0x |
| Generate | 13.4 to 14.2 ms | 24% | 30.6 ms | 14% | 2.2x |
| **Link** | 4.2 to 4.3 ms | 7% | **26.1 ms** | **12%** | **6.1x** |
| **Write** | 0.5 to 0.6 ms | 1% | **10.4 ms** | **5%** | **19x** |
| All | 55 to 58 ms | | 213 ms | | 3.8x |

After an edit of one body the gap is wider: link 26.4 and write 7.5 ms of 54.4 here, against 4.1 to 4.2 and 0.4 to 0.5 of
11.6 to 12.0 on the Mac. Two causes, neither in rok's own logic:

- **Link: the code signature is hashed in software.** A macOS program is signed, with a SHA-256 hash of each page. Under
  Valgrind's Callgrind, 70% of the instructions of three links here were in that hashing (`link::sign::hash_pages`), in the
  `sha2` crate's portable code: this processor has no SHA extensions (no `sha_ni` in `/proc/cpuinfo`), and Apple's M3 has
  them, which `sha2` uses. An ELF program for Linux has no signature, so this costs only builds for macOS made on such a
  machine.
- **Write: ext4 flushes a file that is renamed over another.** `link::write` writes a new file and renames it over the old
  program (docs/link.md). ext4's `auto_da_alloc`, on by default, then allocates the new file's blocks and starts writing
  them out at the rename. Writing 3,044,370 bytes and renaming them took 2.16 ms to a new name and 16.9 ms over an existing
  file in ext4 here, and 0.96 and 1.32 ms in tmpfs (medians of 50, a Python script, 2026-12-22, 15:10 UTC). The benchmark
  writes over its last output each time, as every rebuild does; a cold compile in this harness doesn't, as its output was
  removed first.

The rest is 2 to 4 times slower, about what separates this processor from the M3's. Nothing was changed in the compiler.

## Blood

[Blood](https://github.com/anomalyco/blood) has no compiler to time yet. On 2026-12-22 its repository had a README, a
license and a security policy, no releases, and its last push on 2026-12-13; the README says "The full Blood compiler and
standard library source drops next week." Its five command-line tools are released as programs; without the compiler the
same programs can't be written in Blood and built. Its two columns, `blood --dev` and `blood release`, say "not yet: Blood's
compiler is not released" (the Linux baseline above is from before they were added). The owner's decision of 2026-12-21 on #8 says how it is to be compared
once it can: rok's dev builds against `blood --dev` for compile time, and rok's release builds against Blood's release for
run time.

## In CI

Not built, and no required check is added here: that is a decision for later. What #8 asks for is a check that fails when
a target gets more than 10% worse. This is a proposal, with what it rests on.

### How much the same build moves

[noise.sh](noise.sh) runs one command several times and gives the median, the lowest, the highest and the range between
them as a share of the median, for three measures: the time of the whole process, the instructions it executes
(Valgrind's Cachegrind) and the bytes it allocates (Valgrind's DHAT). On GitHub's runners and here, with one build of
rok each, `rok check` of the generated programs: `bench/compare/noise.sh 10 rok check <program>.rok`, three times over (the
programs from `--sources`). GitHub: four `ubuntu-latest` jobs at once (4 cores, 16 GiB, Ubuntu 26.04.1, Linux 7.0.0-1024-azure,
ext4), 2026-12-22, 15:17 to 15:26 UTC, from a throwaway workflow that is never merged
([run 51093105603](https://github.com/tinkworks/rok/actions/runs/51093105603), whose logs expire).
Here: the machine above, between 15:10 and 15:20 UTC, once, with no record kept. The script has
no runs to warm up, so one slow first run makes a range. The largest range of 10 runs:

| | Time | Instructions | Allocated bytes |
|---|---|---|---|
| `hello`, GitHub | 4.4 to 38% | 0% | 0% |
| `hello`, here | 84% | 0% | 0% |
| 10k lines, GitHub | 4.0 to 71% | 0.09 to 0.30% | 0 to 0.42% |
| 10k lines, here | 43% | 0.30% | 0% |
| 100k lines, GitHub | 2.6 to 10% | 0.12 to 0.26% | 0.01 to 1.2% |
| 100k lines, here | 46% | 0% | 0% |

- **The four jobs got four processors:** AMD EPYC 9V45, 9V74 and 7763, and an Intel Xeon Platinum 8573C. The median time of
  `rok check` of 100k lines was 64.6 to 99.4 ms between them, 54% apart; within one job the medians of the three rounds
  were within 2.0%. `cargo bench --bench compare -- --tool check` on the same jobs gave 64.7 to 95.0 ms for it, and 1.75
  to 2.93 s for `rustc check`.
- **Instructions are the same on every runner** to 0.2% (100k lines: medians of 691.5 to 692.7 million), but not on every kind
  of machine: 705.2 million here, 1.8% more, most likely because code picks its own path for the processor at run time. `hello` gave
  541,843 instructions in all 120 runs on GitHub.
- **Allocated bytes** move a little with how the threads take turns, by at most 1.2%; `hello` allocated 85,623 bytes in all
  120 runs. Here `hello` allocated 85,150: another machine, with other paths and another environment, gives other counts.

So a time can't be held to 10% from one run against a stored number: the runner alone moves it by half. Main and the
change have to run in one job, in turn, which is what [perf-report](https://github.com/tinkworks/perf-report) `run` does,
and even then 10 runs range over up to 38% for `hello` and 71% for 10k lines. Instructions move by 0.3% at most within one
kind of machine and by 1.8% between kinds, allocated bytes by 1.2% at most: a limit of 10% stands about 30 times above the
noise of instructions, and 8 times above that of allocations.

### The proposal

1. **A job that is not required**, on pull requests that change `src/**`, `Cargo.lock` or `bench/compare/**`, on `ubuntu-latest`:
   build `rok` at the change and at the main it was merged into, and give each side the programs from `--sources`.
2. **Instructions and allocated bytes are what it holds to 10%**, for `rok check` of `hello`, `fib`, 10k and 100k lines, both
   sides in one job, 3 runs each (counts hardly move, so more say nothing new). The job fails when one is more than 10% above
   main's. These are not time, and miss what Valgrind can't see: threads run one at a time there, and nothing of the disk
   (the 15 ms that ext4 adds to a rewrite, above) or of caches counts. A change that makes rok do more work shows; one that
   makes it wait more doesn't. It costs two release builds of rok on each such pull request, and runs about 50 times slower under
   Valgrind: the jobs measured above, with one build and more runs, took 6 to 10 minutes.
3. **Time is reported beside them and limits nothing:** `perf-report run --wall --main <main> --change <change> -- {}/rok check
   100k-lines.rok`, 8 runs of each side in turn. Its verdict, FASTER, SLOWER, NO REAL DIFFERENCE or CAN'T TELL, goes in the job's
   summary. Once several weeks of the same commit on both sides have never given SLOWER, a time limit can be weighed.
4. **`rok build`'s times on the Mac** are not in it: macOS runners have no Valgrind, and their noise is not measured. On
   x86-64 Linux the same counts could cover `rok build --release`, which came after these measurements.
5. **perf-report is the tool for it**, not a new one. It compares report files ([docs/report.md there](https://github.com/tinkworks/perf-report/blob/main/docs/report.md)),
   and counts and limits for each metric are steps 5 and 6 of its plan: noise.sh's numbers would become such reports, and
   the 10% limit a limit there. Until perf-report has limits, a step of a few lines can compare the two sides' counts.

What others found, as **claims**: GitHub's runners vary by 2.66% (coefficient of variation, 100 runs of each suite), so that
a limit of time needs to be 7% for 1% false alarms ([CodSpeed](https://codspeed.io/blog/benchmarks-in-ci-without-noise),
which sells quieter runners and counts instructions under Valgrind for that reason); and changes down to 4.41% can be found
there for work on one thread ([arXiv 2411.05491](https://arxiv.org/abs/2411.05491)). Those numbers are for runs in one job.
The runners measured here give their processor by chance, which neither covers. Instruction counts for checks in CI are
also what rustc's own [rustc-perf](https://github.com/rust-lang/rustc-perf) compares first, on a quiet machine of its own.
