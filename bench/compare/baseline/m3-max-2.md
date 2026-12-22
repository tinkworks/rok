2026-12-22 03:45 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 13.2 to 17.1, commit 994cb74ffe29 with changes. The median of 9 runs after 3 to warm up, and in brackets the fastest and slowest. Every run's output was compared. A compiler could use up to 16 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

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
| hello | 67.6 ms (66.5 to 72.4) | 70.8 ms (69.9 to 74.6) | 75.3 ms (74.5 to 77.7) | not installed | not yet | not yet |
| fib | 75.7 ms (74.6 to 77.9) | 92.9 ms (90.1 to 104) | 88.3 ms (87.3 to 101) | not installed | not yet | not yet |
| sieve | 76.5 ms (75.2 to 77.1) | 92.1 ms (89.0 to 112) | 87.2 ms (84.7 to 91.4) | not installed | not yet | not yet |
| structs | 72.5 ms (70.9 to 73.8) | 84.4 ms (82.7 to 86.2) | 80.5 ms (79.0 to 83.4) | not installed | not yet | not yet |
| 10k lines | 248 ms (241 to 252) | 786 ms (774 to 830) | 289 ms (281 to 301) | not installed | not yet | not yet |
| 100k lines | 1882 ms (1845 to 20136) | 3898 ms (3671 to 4707) | 2310 ms (2245 to 2640) | not installed | not yet | not yet |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 131 ms (128 to 138) | not installed | not yet | not yet |
| 100k lines | 664 ms (639 to 677) | not installed | not yet | not yet |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 134 ms (131 to 141) | not installed | not yet | not yet |
| 100k lines | 679 ms (648 to 685) | not installed | not yet | not yet |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.50 ms (1.42 to 1.74) | 1.43 ms (1.37 to 1.66) | 1.56 ms (1.44 to 1.73) | not installed | not yet | not yet |
| fib | 59.6 ms (59.2 to 60.5) | 27.5 ms (26.6 to 29.6) | 60.0 ms (59.1 to 61.3) | not installed | not yet | not yet |
| sieve | 356 ms (340 to 375) | 130 ms (111 to 143) | 362 ms (347 to 370) | not installed | not yet | not yet |
| structs | 44.3 ms (44.0 to 49.5) | 15.1 ms (14.8 to 15.5) | 44.9 ms (44.5 to 47.3) | not installed | not yet | not yet |
| 10k lines | 1.87 ms (1.65 to 2.17) | 1.67 ms (1.57 to 1.85) | 1.92 ms (1.74 to 3.10) | not installed | not yet | not yet |
| 100k lines | 3.31 ms (2.94 to 3.60) | 1.84 ms (1.63 to 1.93) | 3.26 ms (2.59 to 3.50) | not installed | not yet | not yet |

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
| hello | 82.9 MB (82.9 to 83.0) | 87.1 MB (87.1 to 87.2) | 98.6 MB (98.1 to 98.9) | not installed | not yet | not yet |
| fib | 99.1 MB (99.1 to 99.3) | 102 MB (102 to 102) | 117 MB (115 to 117) | not installed | not yet | not yet |
| sieve | 96.3 MB (96.2 to 96.5) | 98.5 MB (98.5 to 99.0) | 115 MB (113 to 115) | not installed | not yet | not yet |
| structs | 90.7 MB (90.7 to 90.7) | 96.5 MB (96.5 to 96.5) | 109 MB (108 to 109) | not installed | not yet | not yet |
| 10k lines | 144 MB (144 to 145) | 156 MB (156 to 156) | 141 MB (141 to 141) | not installed | not yet | not yet |
| 100k lines | 481 MB (481 to 485) | 550 MB (543 to 551) | 448 MB (448 to 451) | not installed | not yet | not yet |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| fib | 1.69 MB (1.69 to 1.69) | 1.67 MB (1.67 to 1.67) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | not yet | not yet |
| structs | 1.65 MB (1.65 to 1.65) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| 10k lines | 2.08 MB (2.08 to 2.08) | 1.72 MB (1.72 to 1.72) | 2.06 MB (2.06 to 2.06) | not installed | not yet | not yet |
| 100k lines | 6.00 MB (6.00 to 6.00) | 2.47 MB (2.47 to 2.47) | 5.98 MB (5.98 to 5.98) | not installed | not yet | not yet |
