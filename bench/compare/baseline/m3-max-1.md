2026-12-22 10:37 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 10.2 to 11.7, commit 781229534737 with changes. The median of 5 runs after 1 to warm up, and in brackets the fastest and slowest. Every run's output was compared. A compiler could use up to 16 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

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
| hello | 69.6 ms (68.9 to 70.6) | 73.5 ms (71.2 to 74.9) | 76.7 ms (76.1 to 77.4) | not installed | 2.67 ms (2.42 to 2.74) | not yet: no release build |
| fib | 75.2 ms (73.9 to 77.3) | 93.3 ms (92.6 to 94.2) | 87.7 ms (86.9 to 88.9) | not installed | 2.42 ms (2.36 to 2.60) | not yet: no release build |
| sieve | 74.3 ms (73.8 to 76.6) | 88.8 ms (85.5 to 91.4) | 83.4 ms (82.5 to 85.2) | not installed | 2.59 ms (2.42 to 2.69) | not yet: no release build |
| structs | 71.1 ms (69.9 to 73.3) | 83.0 ms (82.4 to 84.1) | 78.6 ms (76.4 to 81.7) | not installed | 2.61 ms (2.53 to 2.66) | not yet: no release build |
| 10k lines | 253 ms (245 to 254) | 785 ms (776 to 803) | 293 ms (288 to 299) | not installed | 7.35 ms (7.02 to 7.66) | not yet: no release build |
| 100k lines | 1849 ms (1809 to 1950) | 4030 ms (3640 to 4176) | 2244 ms (2198 to 2285) | not installed | 33.1 ms (32.9 to 44.1) | not yet: no release build |

### The same command again, nothing changed

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| hello | 74.4 ms (73.1 to 75.9) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| fib | 80.6 ms (79.2 to 80.8) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| sieve | 75.9 ms (74.9 to 77.3) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| structs | 74.3 ms (74.0 to 76.6) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 10k lines | 124 ms (122 to 128) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 100k lines | 647 ms (636 to 694) | not installed | not yet: it keeps nothing between builds | not yet: no release build |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 127 ms (126 to 130) | not installed | 6.95 ms (6.54 to 7.17) | not yet: no release build |
| 100k lines | 672 ms (647 to 685) | not installed | 35.4 ms (32.5 to 39.4) | not yet: no release build |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 131 ms (129 to 133) | not installed | 8.59 ms (8.13 to 8.89) | not yet: no release build |
| 100k lines | 682 ms (656 to 786) | not installed | 38.9 ms (35.8 to 43.0) | not yet: no release build |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.52 ms (1.36 to 1.68) | 1.58 ms (1.46 to 1.67) | 1.57 ms (1.41 to 1.91) | not installed | 1.30 ms (1.20 to 1.38) | not yet: no release build |
| fib | 60.5 ms (59.3 to 62.0) | 27.6 ms (26.9 to 27.9) | 60.3 ms (59.6 to 61.2) | not installed | 43.0 ms (42.2 to 43.2) | not yet: no release build |
| sieve | 334 ms (325 to 337) | 108 ms (103 to 109) | 331 ms (325 to 342) | not installed | 175 ms (172 to 182) | not yet: no release build |
| structs | 44.2 ms (44.2 to 45.3) | 15.3 ms (15.3 to 15.4) | 45.2 ms (44.9 to 45.4) | not installed | 57.5 ms (56.9 to 57.6) | not yet: no release build |
| 10k lines | 1.71 ms (1.53 to 1.94) | 1.59 ms (1.58 to 1.69) | 1.60 ms (1.49 to 1.84) | not installed | 1.52 ms (1.29 to 1.57) | not yet: no release build |
| 100k lines | 3.22 ms (2.26 to 3.35) | 1.80 ms (1.59 to 1.95) | 2.76 ms (2.53 to 3.40) | not installed | 2.04 ms (1.75 to 2.81) | not yet: no release build |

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
| hello | 82.9 MB (82.8 to 83.4) | 87.1 MB (87.1 to 87.2) | 97.7 MB (97.4 to 98.4) | not installed | 3.15 MB (3.13 to 3.16) | not yet: no release build |
| fib | 99.3 MB (99.1 to 99.7) | 102 MB (102 to 102) | 115 MB (109 to 116) | not installed | 3.15 MB (3.13 to 3.16) | not yet: no release build |
| sieve | 96.5 MB (96.4 to 96.5) | 98.5 MB (98.2 to 98.6) | 112 MB (111 to 114) | not installed | 3.26 MB (3.23 to 3.28) | not yet: no release build |
| structs | 90.8 MB (90.6 to 90.9) | 96.5 MB (96.5 to 96.5) | 105 MB (103 to 106) | not installed | 3.26 MB (3.24 to 3.26) | not yet: no release build |
| 10k lines | 143 MB (143 to 144) | 156 MB (156 to 156) | 140 MB (139 to 143) | not installed | 17.1 MB (16.1 to 17.2) | not yet: no release build |
| 100k lines | 481 MB (481 to 482) | 549 MB (541 to 551) | 447 MB (446 to 448) | not installed | 129 MB (129 to 131) | not yet: no release build |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.61 MB (1.61 to 1.61) | 1.61 MB (1.61 to 1.61) | 1.64 MB (1.64 to 1.64) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| fib | 1.65 MB (1.65 to 1.65) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | 51.4 MB (51.4 to 51.4) | not yet: no release build |
| structs | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.62 MB (1.62 to 1.62) | not installed | 1.43 MB (1.43 to 1.43) | not yet: no release build |
| 10k lines | 2.06 MB (2.06 to 2.06) | 1.70 MB (1.70 to 1.70) | 2.05 MB (2.05 to 2.05) | not installed | 1.61 MB (1.61 to 1.61) | not yet: no release build |
| 100k lines | 5.98 MB (5.98 to 5.98) | 2.46 MB (2.46 to 2.46) | 5.96 MB (5.96 to 5.96) | not installed | 3.42 MB (3.42 to 3.42) | not yet: no release build |
