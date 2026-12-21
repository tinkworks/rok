2026-12-21 23:15 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 6.8 to 10.1, commit e398c1fd71bb with changes. The median of 9 runs after 3 to warm up, and in brackets the fastest and slowest. Every run's output was compared.

**The load was high** (over 4 on 16 cores): other work made these times longer and noisier.

- rustc -O0: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O3: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=3`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O0 incremental, LLD: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0 -Clink-arg=-B<sysroot>/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rustc -O0 incremental, LLD, Cranelift: `<sysroot>/bin/rustc {src} -o {out} -Zcodegen-backend=cranelift -Clink-arg=-B<sysroot>/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25)
- rok: `<rok> build {src} -o {out} --cache {cache}`, rok 0.1.0
- rok release: `<rok> build {src} -o {out} --cache {cache} --release`, rok 0.1.0

### Cold compile to a runnable file

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 71.2 ms (70.5 to 72.6) | 75.5 ms (74.4 to 77.2) | 80.4 ms (79.2 to 81.1) | not installed | not yet | not yet |
| fib | 76.5 ms (71.8 to 80.8) | 94.5 ms (89.9 to 101) | 92.8 ms (86.2 to 104) | not installed | not yet | not yet |
| sieve | 80.5 ms (76.7 to 88.3) | 106 ms (104 to 125) | 94.2 ms (92.1 to 133) | not installed | not yet | not yet |
| structs | 72.0 ms (68.0 to 74.0) | 84.1 ms (80.7 to 86.0) | 79.4 ms (76.2 to 81.8) | not installed | not yet | not yet |
| 10k lines | 246 ms (242 to 281) | 766 ms (756 to 1126) | 285 ms (280 to 293) | not installed | not yet | not yet |
| 100k lines | 1846 ms (1800 to 1989) | 5210 ms (5050 to 6532) | 2191 ms (2146 to 2354) | not installed | not yet | not yet |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 127 ms (124 to 135) | not installed | not yet | not yet |
| 100k lines | 671 ms (627 to 751) | not installed | not yet | not yet |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 130 ms (127 to 138) | not installed | not yet | not yet |
| 100k lines | 688 ms (636 to 770) | not installed | not yet | not yet |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.80 ms (1.49 to 1.97) | 1.74 ms (1.57 to 1.93) | 1.75 ms (1.53 to 1.91) | not installed | not yet | not yet |
| fib | 60.0 ms (59.2 to 61.9) | 27.6 ms (26.7 to 28.0) | 60.6 ms (58.9 to 63.3) | not installed | not yet | not yet |
| sieve | 694 ms (680 to 727) | 118 ms (110 to 132) | 678 ms (667 to 706) | not installed | not yet | not yet |
| structs | 45.3 ms (44.4 to 48.5) | 15.4 ms (14.8 to 16.2) | 45.5 ms (44.3 to 48.0) | not installed | not yet | not yet |
| 10k lines | 1.61 ms (1.54 to 1.70) | 1.48 ms (1.42 to 1.79) | 1.59 ms (1.52 to 1.99) | not installed | not yet | not yet |
| 100k lines | 3.24 ms (2.86 to 3.38) | 1.90 ms (1.77 to 1.99) | 3.18 ms (2.66 to 3.34) | not installed | not yet | not yet |

### File size

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 472 kB | 472 kB | 457 kB | not installed | not yet | not yet |
| fib | 497 kB | 491 kB | 481 kB | not installed | not yet | not yet |
| sieve | 500 kB | 491 kB | 484 kB | not installed | not yet | not yet |
| structs | 490 kB | 472 kB | 458 kB | not installed | not yet | not yet |
| 10k lines | 1.03 MB | 555 kB | 1.01 MB | not installed | not yet | not yet |
| 100k lines | 6.18 MB | 1.32 MB | 6.16 MB | not installed | not yet | not yet |

### File size, stripped

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 343 kB | 343 kB | 343 kB | not installed | not yet | not yet |
| fib | 360 kB | 360 kB | 360 kB | not installed | not yet | not yet |
| sieve | 360 kB | 360 kB | 360 kB | not installed | not yet | not yet |
| structs | 360 kB | 343 kB | 343 kB | not installed | not yet | not yet |
| 10k lines | 841 kB | 426 kB | 841 kB | not installed | not yet | not yet |
| 100k lines | 5.45 MB | 1.19 MB | 5.45 MB | not installed | not yet | not yet |

### Peak memory of the compile

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 82.9 MB (82.9 to 83.0) | 87.0 MB (87.0 to 87.0) | 93.7 MB (93.7 to 93.8) | not installed | not yet | not yet |
| fib | 99.3 MB (99.1 to 99.4) | 101 MB (101 to 102) | 110 MB (110 to 111) | not installed | not yet | not yet |
| sieve | 103 MB (103 to 103) | 105 MB (105 to 105) | 115 MB (115 to 115) | not installed | not yet | not yet |
| structs | 90.6 MB (90.6 to 90.6) | 96.4 MB (96.3 to 96.4) | 102 MB (100 to 102) | not installed | not yet | not yet |
| 10k lines | 137 MB (137 to 137) | 156 MB (156 to 156) | 138 MB (137 to 139) | not installed | not yet | not yet |
| 100k lines | 478 MB (478 to 479) | 486 MB (485 to 494) | 447 MB (447 to 447) | not installed | not yet | not yet |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| fib | 1.69 MB (1.69 to 1.69) | 1.67 MB (1.67 to 1.67) | 1.67 MB (1.67 to 1.67) | not installed | not yet | not yet |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | not yet | not yet |
| structs | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| 10k lines | 2.08 MB (2.08 to 2.08) | 1.72 MB (1.72 to 1.72) | 2.06 MB (2.06 to 2.06) | not installed | not yet | not yet |
| 100k lines | 6.00 MB (6.00 to 6.00) | 2.47 MB (2.47 to 2.47) | 5.96 MB (5.96 to 5.96) | not installed | not yet | not yet |
