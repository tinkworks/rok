2026-12-22 03:11 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 7.5 to 15.6, commit 994cb74ffe29 with changes. The median of 9 runs after 3 to warm up, and in brackets the fastest and slowest. Every run's output was compared. A compiler could use up to 16 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

**The load was high** (over 4 on 16 cores): other work made these times longer and noisier.

- rustc -O0: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O3: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=3`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O0 incremental, LLD: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0 -Clink-arg=-B<sysroot>/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O0 incremental, LLD, Cranelift: `<sysroot>/bin/rustc {src} -o {out} -Zcodegen-backend=cranelift -Clink-arg=-B<sysroot>/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rok: `<rok> build {src} -o {out}`, rok 0.1.0
- rok release: `<rok> build {src} -o {out} --release`, rok 0.1.0

### Cold compile to a runnable file

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 68.3 ms (66.1 to 69.6) | 72.7 ms (70.7 to 74.4) | 76.0 ms (74.2 to 78.4) | not installed | not yet | not yet |
| fib | 76.9 ms (75.0 to 78.7) | 93.4 ms (90.7 to 97.8) | 89.9 ms (86.3 to 91.5) | not installed | not yet | not yet |
| sieve | 72.9 ms (72.1 to 74.3) | 88.3 ms (86.9 to 88.9) | 83.3 ms (82.2 to 84.9) | not installed | not yet | not yet |
| structs | 70.2 ms (69.5 to 72.0) | 83.0 ms (79.1 to 83.9) | 78.7 ms (76.8 to 80.6) | not installed | not yet | not yet |
| 10k lines | 236 ms (233 to 240) | 773 ms (765 to 776) | 277 ms (272 to 278) | not installed | not yet | not yet |
| 100k lines | 1847 ms (1821 to 1869) | 4053 ms (3690 to 4372) | 2277 ms (2207 to 2313) | not installed | not yet | not yet |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 124 ms (121 to 126) | not installed | not yet | not yet |
| 100k lines | 650 ms (638 to 696) | not installed | not yet | not yet |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 127 ms (124 to 128) | not installed | not yet | not yet |
| 100k lines | 661 ms (646 to 704) | not installed | not yet | not yet |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.61 ms (1.53 to 1.89) | 1.63 ms (1.52 to 1.83) | 1.52 ms (1.47 to 1.80) | not installed | not yet | not yet |
| fib | 59.6 ms (59.1 to 60.3) | 27.7 ms (26.5 to 28.8) | 59.7 ms (59.1 to 60.4) | not installed | not yet | not yet |
| sieve | 333 ms (323 to 339) | 110 ms (99.6 to 119) | 328 ms (325 to 339) | not installed | not yet | not yet |
| structs | 43.9 ms (43.3 to 45.3) | 14.8 ms (14.7 to 15.1) | 44.6 ms (43.8 to 48.6) | not installed | not yet | not yet |
| 10k lines | 1.61 ms (1.48 to 1.71) | 1.51 ms (1.43 to 1.59) | 1.59 ms (1.44 to 1.75) | not installed | not yet | not yet |
| 100k lines | 2.93 ms (2.51 to 3.88) | 1.69 ms (1.49 to 1.82) | 2.89 ms (2.36 to 3.08) | not installed | not yet | not yet |

### File size

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 472 kB | 472 kB | 457 kB | not installed | not yet | not yet |
| fib | 497 kB | 491 kB | 481 kB | not installed | not yet | not yet |
| sieve | 491 kB | 472 kB | 459 kB | not installed | not yet | not yet |
| structs | 490 kB | 472 kB | 458 kB | not installed | not yet | not yet |
| 10k lines | 1.03 MB | 555 kB | 1.01 MB | not installed | not yet | not yet |
| 100k lines | 6.18 MB | 1.32 MB | 6.16 MB | not installed | not yet | not yet |

### File size, stripped

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 343 kB | 343 kB | 343 kB | not installed | not yet | not yet |
| fib | 360 kB | 360 kB | 360 kB | not installed | not yet | not yet |
| sieve | 360 kB | 343 kB | 343 kB | not installed | not yet | not yet |
| structs | 360 kB | 343 kB | 343 kB | not installed | not yet | not yet |
| 10k lines | 841 kB | 426 kB | 841 kB | not installed | not yet | not yet |
| 100k lines | 5.45 MB | 1.19 MB | 5.45 MB | not installed | not yet | not yet |

### Peak memory of the compile

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 83.0 MB (82.9 to 83.0) | 87.1 MB (87.1 to 87.2) | 98.8 MB (98.7 to 98.8) | not installed | not yet | not yet |
| fib | 99.3 MB (99.1 to 99.6) | 102 MB (101 to 102) | 120 MB (118 to 122) | not installed | not yet | not yet |
| sieve | 96.3 MB (96.3 to 96.4) | 98.5 MB (98.2 to 98.5) | 116 MB (115 to 116) | not installed | not yet | not yet |
| structs | 90.8 MB (90.8 to 90.9) | 96.6 MB (96.5 to 96.6) | 109 MB (109 to 109) | not installed | not yet | not yet |
| 10k lines | 145 MB (145 to 146) | 156 MB (156 to 157) | 141 MB (141 to 142) | not installed | not yet | not yet |
| 100k lines | 481 MB (481 to 482) | 546 MB (545 to 548) | 447 MB (444 to 447) | not installed | not yet | not yet |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| fib | 1.69 MB (1.69 to 1.69) | 1.67 MB (1.67 to 1.67) | 1.67 MB (1.67 to 1.67) | not installed | not yet | not yet |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | not yet | not yet |
| structs | 1.65 MB (1.65 to 1.65) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| 10k lines | 2.06 MB (2.06 to 2.06) | 1.72 MB (1.72 to 1.72) | 2.06 MB (2.06 to 2.06) | not installed | not yet | not yet |
| 100k lines | 6.00 MB (6.00 to 6.00) | 2.47 MB (2.47 to 2.47) | 5.96 MB (5.96 to 5.96) | not installed | not yet | not yet |
