2026-12-22 06:15 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 5.6 to 7.3, commit 211f103c1804 with changes. The median of 5 runs after 1 to warm up, and in brackets the fastest and slowest. Every run's output was compared. A compiler could use up to 16 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

**The load was high** (over 4 on 16 cores): other work made these times longer and noisier.

- rustc -O0: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O3: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=3`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O0 incremental, LLD: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0 -Clink-arg=-B<sysroot>/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O0 incremental, LLD, Cranelift: `<sysroot>/bin/rustc {src} -o {out} -Zcodegen-backend=cranelift -Clink-arg=-B<sysroot>/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rok: `ROK_CACHE={cache} <rok> build {src} -o {out}`, rok 0.1.0
- rok release: `ROK_CACHE={cache} <rok> build {src} -o {out} --release`, rok 0.1.0

### Cold compile to a runnable file

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 62.9 ms (62.4 to 66.2) | 66.1 ms (64.9 to 66.5) | 69.1 ms (67.9 to 71.7) | not installed | 2.18 ms (2.14 to 2.57) | not yet: no release build |
| fib | 71.0 ms (69.8 to 72.1) | 88.0 ms (86.0 to 88.8) | 80.9 ms (80.6 to 83.1) | not installed | 2.35 ms (2.31 to 2.64) | not yet: no release build |
| sieve | 70.4 ms (68.2 to 74.9) | 84.4 ms (83.2 to 85.5) | 80.2 ms (79.3 to 82.6) | not installed | 2.37 ms (2.27 to 2.55) | not yet: no release build |
| structs | 66.8 ms (65.1 to 68.1) | 79.8 ms (78.5 to 80.3) | 76.0 ms (74.5 to 77.3) | not installed | 2.48 ms (2.35 to 2.54) | not yet: no release build |
| 10k lines | 229 ms (228 to 244) | 756 ms (749 to 761) | 267 ms (263 to 270) | not installed | 7.19 ms (6.49 to 7.53) | not yet: no release build |
| 100k lines | 1772 ms (1750 to 1781) | 3418 ms (3403 to 3502) | 2097 ms (2092 to 2112) | not installed | 28.8 ms (28.1 to 30.0) | not yet: no release build |

### The same command again, nothing changed

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| hello | 68.7 ms (68.0 to 70.2) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| fib | 75.2 ms (74.2 to 76.9) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| sieve | 74.3 ms (72.6 to 77.5) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| structs | 69.7 ms (68.9 to 71.0) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 10k lines | 113 ms (113 to 115) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 100k lines | 579 ms (567 to 594) | not installed | not yet: it keeps nothing between builds | not yet: no release build |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 120 ms (119 to 121) | not installed | 6.29 ms (5.92 to 6.73) | not yet: no release build |
| 100k lines | 601 ms (592 to 619) | not installed | 28.1 ms (27.9 to 29.9) | not yet: no release build |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 123 ms (122 to 124) | not installed | 7.78 ms (7.36 to 8.27) | not yet: no release build |
| 100k lines | 609 ms (600 to 627) | not installed | 31.7 ms (31.2 to 33.6) | not yet: no release build |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.27 ms (1.25 to 1.31) | 1.30 ms (1.25 to 1.32) | 1.30 ms (1.27 to 1.43) | not installed | 1.07 ms (1.06 to 1.10) | not yet: no release build |
| fib | 59.9 ms (59.2 to 61.2) | 27.6 ms (27.2 to 28.8) | 59.3 ms (58.2 to 60.2) | not installed | 41.6 ms (41.2 to 42.0) | not yet: no release build |
| sieve | 321 ms (318 to 323) | 98.5 ms (95.7 to 105) | 321 ms (317 to 323) | not installed | 166 ms (164 to 167) | not yet: no release build |
| structs | 44.2 ms (42.9 to 47.4) | 14.7 ms (14.5 to 14.8) | 44.4 ms (44.2 to 44.7) | not installed | 57.0 ms (53.6 to 57.4) | not yet: no release build |
| 10k lines | 1.43 ms (1.39 to 1.51) | 1.33 ms (1.31 to 1.57) | 1.45 ms (1.42 to 1.48) | not installed | 1.20 ms (1.17 to 1.23) | not yet: no release build |
| 100k lines | 2.37 ms (2.10 to 2.47) | 1.48 ms (1.41 to 1.52) | 2.36 ms (2.13 to 2.39) | not installed | 1.62 ms (1.59 to 1.95) | not yet: no release build |

### File size

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 472 kB | 472 kB | 457 kB | not installed | 33.6 kB | not yet: no release build |
| fib | 497 kB | 491 kB | 481 kB | not installed | 33.6 kB | not yet: no release build |
| sieve | 491 kB | 472 kB | 459 kB | not installed | 33.7 kB | not yet: no release build |
| structs | 490 kB | 472 kB | 458 kB | not installed | 33.6 kB | not yet: no release build |
| 10k lines | 1.03 MB | 555 kB | 1.01 MB | not installed | 254 kB | not yet: no release build |
| 100k lines | 6.18 MB | 1.32 MB | 6.16 MB | not installed | 2.52 MB | not yet: no release build |

### File size, stripped

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 343 kB | 343 kB | 343 kB | not installed | failed: strip: exit status 1: /Library/Developer/CommandLineTools/usr/bin/strip: fatal error: file not in an order that can be processed (symbol table out of place): <work>/out | not yet: no release build |
| fib | 360 kB | 360 kB | 360 kB | not installed | failed: strip: exit status 1: /Library/Developer/CommandLineTools/usr/bin/strip: fatal error: file not in an order that can be processed (symbol table out of place): <work>/out | not yet: no release build |
| sieve | 360 kB | 343 kB | 343 kB | not installed | 33.4 kB | not yet: no release build |
| structs | 360 kB | 343 kB | 343 kB | not installed | failed: strip: exit status 1: /Library/Developer/CommandLineTools/usr/bin/strip: fatal error: file not in an order that can be processed (symbol table out of place): <work>/out | not yet: no release build |
| 10k lines | 841 kB | 426 kB | 841 kB | not installed | failed: strip: exit status 1: /Library/Developer/CommandLineTools/usr/bin/strip: fatal error: file not in an order that can be processed (symbol table out of place): <work>/out | not yet: no release build |
| 100k lines | 5.45 MB | 1.19 MB | 5.45 MB | not installed | failed: strip: exit status 1: /Library/Developer/CommandLineTools/usr/bin/strip: fatal error: file not in an order that can be processed (symbol table out of place): <work>/out | not yet: no release build |

### Peak memory of the compile

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 83.0 MB (82.9 to 83.0) | 87.2 MB (87.1 to 87.2) | 98.9 MB (98.8 to 98.9) | not installed | 3.03 MB (3.03 to 3.03) | not yet: no release build |
| fib | 99.1 MB (99.1 to 99.7) | 101 MB (101 to 102) | 118 MB (117 to 119) | not installed | 3.10 MB (3.08 to 3.10) | not yet: no release build |
| sieve | 96.2 MB (95.8 to 96.2) | 98.0 MB (98.0 to 98.1) | 116 MB (116 to 116) | not installed | 3.11 MB (3.08 to 3.13) | not yet: no release build |
| structs | 90.7 MB (90.7 to 90.7) | 96.5 MB (96.5 to 96.6) | 108 MB (108 to 108) | not installed | 3.19 MB (3.18 to 3.19) | not yet: no release build |
| 10k lines | 146 MB (146 to 146) | 157 MB (156 to 157) | 142 MB (141 to 142) | not installed | 16.3 MB (16.3 to 16.6) | not yet: no release build |
| 100k lines | 482 MB (482 to 482) | 550 MB (541 to 558) | 445 MB (445 to 448) | not installed | 125 MB (125 to 126) | not yet: no release build |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.61 MB (1.61 to 1.61) | 1.61 MB (1.61 to 1.61) | 1.64 MB (1.64 to 1.64) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| fib | 1.67 MB (1.67 to 1.67) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | 51.4 MB (51.4 to 51.4) | not yet: no release build |
| structs | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.62 MB (1.62 to 1.62) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| 10k lines | 2.05 MB (2.05 to 2.05) | 1.70 MB (1.70 to 1.70) | 2.06 MB (2.06 to 2.06) | not installed | 1.61 MB (1.61 to 1.61) | not yet: no release build |
| 100k lines | 5.98 MB (5.98 to 5.98) | 2.46 MB (2.46 to 2.46) | 5.96 MB (5.96 to 5.96) | not installed | 3.46 MB (3.46 to 3.46) | not yet: no release build |
