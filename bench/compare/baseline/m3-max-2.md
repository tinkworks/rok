2026-12-22 10:39 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 11.1 to 12.1, commit 781229534737 with changes. The median of 5 runs after 1 to warm up, and in brackets the fastest and slowest. Every run's output was compared. A compiler could use up to 16 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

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
| hello | 71.2 ms (69.2 to 72.3) | 74.5 ms (71.7 to 74.7) | 77.3 ms (76.5 to 78.7) | not installed | 2.72 ms (2.55 to 2.79) | not yet: no release build |
| fib | 77.9 ms (75.9 to 79.9) | 94.4 ms (92.9 to 94.9) | 88.4 ms (87.3 to 91.7) | not installed | 2.70 ms (2.50 to 2.74) | not yet: no release build |
| sieve | 73.0 ms (72.5 to 73.9) | 87.7 ms (86.0 to 89.2) | 83.2 ms (82.8 to 85.2) | not installed | 2.58 ms (2.48 to 2.73) | not yet: no release build |
| structs | 74.3 ms (72.2 to 75.6) | 91.2 ms (86.1 to 100) | 83.1 ms (80.4 to 85.1) | not installed | 2.48 ms (2.30 to 2.60) | not yet: no release build |
| 10k lines | 253 ms (244 to 257) | 814 ms (801 to 841) | 293 ms (287 to 304) | not installed | 6.94 ms (6.42 to 7.31) | not yet: no release build |
| 100k lines | 1844 ms (1836 to 1892) | 3915 ms (3908 to 4016) | 2319 ms (2275 to 2405) | not installed | 33.5 ms (31.0 to 34.8) | not yet: no release build |

### The same command again, nothing changed

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| hello | 74.3 ms (73.7 to 75.0) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| fib | 83.5 ms (79.9 to 83.9) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| sieve | 79.9 ms (77.8 to 94.5) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| structs | 77.9 ms (76.6 to 90.6) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 10k lines | 121 ms (120 to 122) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 100k lines | 641 ms (628 to 665) | not installed | not yet: it keeps nothing between builds | not yet: no release build |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 131 ms (128 to 147) | not installed | 7.22 ms (6.88 to 7.67) | not yet: no release build |
| 100k lines | 665 ms (664 to 674) | not installed | 34.9 ms (33.3 to 35.4) | not yet: no release build |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 134 ms (132 to 150) | not installed | 8.81 ms (8.54 to 9.94) | not yet: no release build |
| 100k lines | 680 ms (679 to 683) | not installed | 38.2 ms (36.5 to 38.4) | not yet: no release build |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.54 ms (1.36 to 1.69) | 1.55 ms (1.44 to 1.78) | 1.60 ms (1.44 to 1.74) | not installed | 1.30 ms (1.24 to 1.70) | not yet: no release build |
| fib | 60.3 ms (59.6 to 61.2) | 27.7 ms (27.3 to 29.1) | 59.9 ms (59.9 to 61.3) | not installed | 43.3 ms (42.6 to 44.3) | not yet: no release build |
| sieve | 341 ms (330 to 343) | 115 ms (104 to 121) | 337 ms (324 to 344) | not installed | 183 ms (179 to 184) | not yet: no release build |
| structs | 45.0 ms (43.9 to 47.4) | 15.1 ms (15.1 to 15.3) | 45.3 ms (44.9 to 46.9) | not installed | 56.5 ms (53.8 to 57.4) | not yet: no release build |
| 10k lines | 1.85 ms (1.65 to 2.06) | 1.67 ms (1.64 to 1.82) | 1.83 ms (1.79 to 1.97) | not installed | 1.59 ms (1.48 to 1.70) | not yet: no release build |
| 100k lines | 3.25 ms (2.97 to 3.57) | 1.98 ms (1.71 to 2.03) | 3.26 ms (2.87 to 3.52) | not installed | 2.30 ms (2.28 to 2.83) | not yet: no release build |

### File size

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 472 kB | 472 kB | 457 kB | not installed | 33.6 kB | not yet: no release build |
| fib | 497 kB | 491 kB | 481 kB | not installed | 33.6 kB | not yet: no release build |
| sieve | 491 kB | 472 kB | 459 kB | not installed | 33.7 kB | not yet: no release build |
| structs | 490 kB | 472 kB | 458 kB | not installed | 33.6 kB | not yet: no release build |
| 10k lines | 1.03 MB | 555 kB | 1.01 MB | not installed | 254 kB | not yet: no release build |
| 100k lines | 6.18 MB | 1.32 MB | 6.16 MB | not installed | 2.47 MB | not yet: no release build |

### File size, stripped

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 343 kB | 343 kB | 343 kB | not installed | known defect: Apple's strip refuses the file, "symbol table out of place" | not yet: no release build |
| fib | 360 kB | 360 kB | 360 kB | not installed | known defect: Apple's strip refuses the file, "symbol table out of place" | not yet: no release build |
| sieve | 360 kB | 343 kB | 343 kB | not installed | 33.4 kB | not yet: no release build |
| structs | 360 kB | 343 kB | 343 kB | not installed | known defect: Apple's strip refuses the file, "symbol table out of place" | not yet: no release build |
| 10k lines | 841 kB | 426 kB | 841 kB | not installed | known defect: Apple's strip refuses the file, "symbol table out of place" | not yet: no release build |
| 100k lines | 5.45 MB | 1.19 MB | 5.45 MB | not installed | known defect: Apple's strip refuses the file, "symbol table out of place" | not yet: no release build |

### Peak memory of the compile

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 83.0 MB (82.8 to 83.0) | 87.1 MB (87.1 to 87.2) | 97.5 MB (97.1 to 97.6) | not installed | 3.15 MB (3.13 to 3.15) | not yet: no release build |
| fib | 99.1 MB (99.1 to 99.2) | 102 MB (102 to 102) | 117 MB (116 to 118) | not installed | 3.16 MB (3.13 to 3.16) | not yet: no release build |
| sieve | 96.3 MB (96.3 to 96.4) | 98.2 MB (97.9 to 98.5) | 112 MB (111 to 113) | not installed | 3.26 MB (3.24 to 3.26) | not yet: no release build |
| structs | 90.7 MB (89.9 to 90.8) | 96.5 MB (96.5 to 96.5) | 107 MB (103 to 108) | not installed | 3.28 MB (3.26 to 3.29) | not yet: no release build |
| 10k lines | 143 MB (141 to 146) | 157 MB (156 to 157) | 141 MB (141 to 142) | not installed | 16.9 MB (16.8 to 16.9) | not yet: no release build |
| 100k lines | 483 MB (480 to 485) | 549 MB (547 to 550) | 447 MB (446 to 448) | not installed | 130 MB (129 to 131) | not yet: no release build |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.61 MB (1.61 to 1.61) | 1.61 MB (1.61 to 1.61) | 1.64 MB (1.64 to 1.64) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| fib | 1.67 MB (1.67 to 1.67) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | 51.4 MB (51.4 to 51.4) | not yet: no release build |
| structs | 1.62 MB (1.62 to 1.62) | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | not installed | 1.43 MB (1.43 to 1.43) | not yet: no release build |
| 10k lines | 2.05 MB (2.05 to 2.05) | 1.70 MB (1.70 to 1.70) | 2.06 MB (2.06 to 2.06) | not installed | 1.61 MB (1.61 to 1.61) | not yet: no release build |
| 100k lines | 5.96 MB (5.96 to 5.96) | 2.46 MB (2.46 to 2.46) | 5.95 MB (5.95 to 5.95) | not installed | 3.42 MB (3.42 to 3.42) | not yet: no release build |
