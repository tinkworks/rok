# Benchmarks

## Parse

`parse.rs` times rok's lexer and parser (#3) on a generated program of exactly 100,000 lines: small
functions in the milestone-1 subset that each call the one before, every eighth item a struct. It
checks first that the program parses without an error and prints back byte for byte, then takes 200
runs of each phase after 10 to warm up.

2026-12-21, 16:41 UTC, on an Apple M3 Max (16 cores, 128 GiB), macOS, 1-minute load 4.5 (other
builds running), rustc 1.100.1, `cargo bench --bench parse` (the release profile):

| Phase | Min | Median |
|---|---|---|
| Lex: 2,178,202 bytes to 1,265,829 tokens | 4.08 ms | 4.33 ms |
| Lex and parse: the tree of 556,600 nodes | 7.07 ms | 7.16 ms |

**The 2 ms goal is not met**: 7.2 ms, about 72 ns a line or 300 MB/s. The lexer is 60% of it. With
the tokens not stored, the lexer alone took 3.5 ms in a probe on the same machine: the time is in
deciding, token by token, what the next byte starts, not in writing the arrays. Half the tokens are
whitespace, kept as tokens so that the tree is lossless. The parser takes the other 2.9 ms. What
might close the gap, not tried yet: classifying bytes many at a time with SIMD before splitting, and
leaving whitespace out of the token array and finding it again between tokens.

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
