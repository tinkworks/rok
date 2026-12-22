2026-12-22 06:13 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 3.0 to 7.3, commit 211f103c1804 with changes. The median of 5 runs after 1 to warm up, and in brackets the fastest and slowest. Every run's output was compared. A compiler could use up to 16 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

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
| hello | 62.9 ms (62.1 to 63.8) | 66.7 ms (65.9 to 68.0) | 70.4 ms (69.8 to 71.1) | not installed | 2.21 ms (2.13 to 2.30) | not yet: no release build |
| fib | 69.2 ms (68.9 to 71.6) | 87.7 ms (86.8 to 89.0) | 81.8 ms (81.0 to 82.2) | not installed | 2.37 ms (2.13 to 2.43) | not yet: no release build |
| sieve | 70.9 ms (67.6 to 71.5) | 84.9 ms (82.9 to 85.4) | 79.2 ms (77.5 to 81.4) | not installed | 2.42 ms (2.39 to 2.56) | not yet: no release build |
| structs | 67.4 ms (66.1 to 67.7) | 78.7 ms (76.8 to 79.5) | 74.2 ms (73.7 to 77.3) | not installed | 2.40 ms (2.26 to 2.53) | not yet: no release build |
| 10k lines | 229 ms (227 to 233) | 752 ms (749 to 764) | 266 ms (263 to 269) | not installed | 6.88 ms (6.40 to 7.27) | not yet: no release build |
| 100k lines | 1761 ms (1750 to 1767) | 3392 ms (3369 to 3399) | 2114 ms (2092 to 2140) | not installed | 29.8 ms (28.4 to 30.6) | not yet: no release build |

### The same command again, nothing changed

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| hello | 67.6 ms (67.1 to 68.3) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| fib | 76.0 ms (75.7 to 78.2) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| sieve | 71.8 ms (70.8 to 72.8) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| structs | 68.9 ms (68.4 to 69.8) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 10k lines | 115 ms (114 to 117) | not installed | not yet: it keeps nothing between builds | not yet: no release build |
| 100k lines | 580 ms (574 to 593) | not installed | not yet: it keeps nothing between builds | not yet: no release build |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 122 ms (120 to 124) | not installed | 6.60 ms (6.35 to 6.82) | not yet: no release build |
| 100k lines | 598 ms (588 to 616) | not installed | 28.5 ms (27.1 to 29.8) | not yet: no release build |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 125 ms (123 to 127) | not installed | 8.15 ms (7.95 to 8.72) | not yet: no release build |
| 100k lines | 606 ms (596 to 624) | not installed | 31.7 ms (30.2 to 33.4) | not yet: no release build |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.33 ms (1.26 to 1.43) | 1.29 ms (1.26 to 1.50) | 1.33 ms (1.28 to 1.35) | not installed | 1.10 ms (1.09 to 1.12) | not yet: no release build |
| fib | 60.3 ms (58.5 to 60.4) | 27.3 ms (26.6 to 27.7) | 59.1 ms (58.5 to 62.0) | not installed | 41.6 ms (41.2 to 42.4) | not yet: no release build |
| sieve | 314 ms (312 to 323) | 93.5 ms (87.3 to 96.0) | 317 ms (313 to 321) | not installed | 163 ms (160 to 167) | not yet: no release build |
| structs | 43.2 ms (43.1 to 44.5) | 14.6 ms (14.5 to 14.6) | 44.2 ms (44.1 to 44.5) | not installed | 57.0 ms (56.7 to 57.1) | not yet: no release build |
| 10k lines | 1.50 ms (1.44 to 1.52) | 1.41 ms (1.35 to 1.59) | 1.49 ms (1.45 to 1.86) | not installed | 1.23 ms (1.19 to 1.27) | not yet: no release build |
| 100k lines | 2.43 ms (2.36 to 3.36) | 1.52 ms (1.49 to 1.72) | 2.44 ms (2.31 to 2.59) | not installed | 1.80 ms (1.75 to 2.19) | not yet: no release build |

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
| hello | 83.0 MB (82.9 to 83.0) | 87.2 MB (87.1 to 87.2) | 98.8 MB (98.8 to 98.8) | not installed | 3.05 MB (3.03 to 3.05) | not yet: no release build |
| fib | 99.9 MB (99.1 to 100) | 101 MB (101 to 101) | 120 MB (116 to 122) | not installed | 3.08 MB (3.06 to 3.10) | not yet: no release build |
| sieve | 96.2 MB (96.1 to 96.4) | 97.9 MB (97.8 to 98.1) | 115 MB (111 to 115) | not installed | 3.16 MB (3.10 to 3.18) | not yet: no release build |
| structs | 90.7 MB (90.7 to 90.7) | 96.5 MB (96.5 to 96.6) | 109 MB (106 to 109) | not installed | 3.19 MB (3.18 to 3.19) | not yet: no release build |
| 10k lines | 146 MB (146 to 148) | 156 MB (156 to 157) | 142 MB (142 to 142) | not installed | 16.4 MB (16.3 to 16.4) | not yet: no release build |
| 100k lines | 482 MB (482 to 482) | 550 MB (543 to 552) | 445 MB (444 to 448) | not installed | 125 MB (124 to 125) | not yet: no release build |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.61 MB (1.61 to 1.61) | 1.61 MB (1.61 to 1.61) | 1.64 MB (1.64 to 1.64) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| fib | 1.67 MB (1.67 to 1.67) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | 51.4 MB (51.4 to 51.4) | not yet: no release build |
| structs | 1.62 MB (1.62 to 1.62) | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | not installed | 1.44 MB (1.44 to 1.44) | not yet: no release build |
| 10k lines | 2.05 MB (2.05 to 2.05) | 1.70 MB (1.70 to 1.70) | 2.06 MB (2.06 to 2.06) | not installed | 1.61 MB (1.61 to 1.61) | not yet: no release build |
| 100k lines | 5.98 MB (5.98 to 5.98) | 2.46 MB (2.46 to 2.46) | 5.95 MB (5.95 to 5.95) | not installed | 3.46 MB (3.46 to 3.46) | not yet: no release build |
