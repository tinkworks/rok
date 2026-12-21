# rustc baseline

Two small programs, timed with rustc so that rok's first milestone has a number to beat. The compiled
binaries are not committed: build them with the commands below.

- `fib.rs`: naive recursive `fib(n)`, default 35.
- `sieve.rs`: sieve of Eratosthenes up to `n`, default 5×10⁷.

## Measured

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

## Reproduce

```bash
hyperfine -N --warmup 2 --runs 10 \
  'rustc -C opt-level=0 fib.rs -o fib0' 'rustc -C opt-level=3 fib.rs -o fib3' \
  'rustc -C opt-level=0 sieve.rs -o sieve0' 'rustc -C opt-level=3 sieve.rs -o sieve3'
hyperfine -N --warmup 2 --runs 10 './fib0 35' './fib3 35' './sieve0 50000000' './sieve3 50000000'
```
