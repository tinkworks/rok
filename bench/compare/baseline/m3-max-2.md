2026-12-21 23:22 UTC, Apple M3 Max (16 cores, 128 GiB), macOS 26.6.2, 1-minute load 5.7 to 10.1, commit e398c1fd71bb with changes. The median of 9 runs after 3 to warm up, and in brackets the fastest and slowest. Every run's output was compared.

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
| hello | 69.4 ms (65.6 to 88.8) | 71.5 ms (69.4 to 76.2) | 76.0 ms (73.6 to 78.0) | not installed | not yet | not yet |
| fib | 74.9 ms (72.1 to 76.5) | 92.5 ms (90.4 to 96.7) | 87.5 ms (86.3 to 88.4) | not installed | not yet | not yet |
| sieve | 77.2 ms (75.9 to 79.8) | 106 ms (105 to 108) | 91.8 ms (90.5 to 93.9) | not installed | not yet | not yet |
| structs | 71.4 ms (68.9 to 74.3) | 81.4 ms (80.4 to 84.1) | 79.4 ms (76.8 to 92.4) | not installed | not yet | not yet |
| 10k lines | 243 ms (238 to 255) | 776 ms (773 to 793) | 283 ms (280 to 307) | not installed | not yet | not yet |
| 100k lines | 1832 ms (1731 to 1861) | 6198 ms (6032 to 6392) | 2232 ms (2079 to 2425) | not installed | not yet | not yet |

### Compile after editing one function's body

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 129 ms (126 to 132) | not installed | not yet | not yet |
| 100k lines | 642 ms (627 to 722) | not installed | not yet | not yet |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 10k lines | 132 ms (129 to 136) | not installed | not yet | not yet |
| 100k lines | 654 ms (642 to 730) | not installed | not yet | not yet |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.58 ms (1.47 to 2.21) | 1.57 ms (1.43 to 1.80) | 1.58 ms (1.43 to 1.82) | not installed | not yet | not yet |
| fib | 60.1 ms (59.5 to 60.9) | 27.8 ms (27.4 to 28.4) | 59.7 ms (59.3 to 60.7) | not installed | not yet | not yet |
| sieve | 688 ms (676 to 726) | 115 ms (111 to 131) | 665 ms (655 to 689) | not installed | not yet | not yet |
| structs | 44.5 ms (43.5 to 45.4) | 15.0 ms (14.6 to 15.6) | 44.6 ms (44.2 to 45.1) | not installed | not yet | not yet |
| 10k lines | 1.83 ms (1.67 to 2.09) | 1.68 ms (1.51 to 1.87) | 1.71 ms (1.64 to 1.84) | not installed | not yet | not yet |
| 100k lines | 2.58 ms (2.36 to 3.13) | 1.65 ms (1.51 to 1.77) | 2.44 ms (2.33 to 3.00) | not installed | not yet | not yet |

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
| hello | 82.9 MB (82.8 to 82.9) | 87.0 MB (87.0 to 87.0) | 96.0 MB (95.9 to 96.4) | not installed | not yet | not yet |
| fib | 99.0 MB (99.0 to 99.2) | 101 MB (101 to 101) | 114 MB (112 to 114) | not installed | not yet | not yet |
| sieve | 103 MB (102 to 103) | 106 MB (106 to 106) | 117 MB (117 to 119) | not installed | not yet | not yet |
| structs | 90.6 MB (90.6 to 90.8) | 96.4 MB (96.4 to 96.4) | 105 MB (104 to 105) | not installed | not yet | not yet |
| 10k lines | 141 MB (141 to 141) | 156 MB (156 to 156) | 141 MB (141 to 142) | not installed | not yet | not yet |
| 100k lines | 483 MB (482 to 485) | 466 MB (465 to 466) | 447 MB (446 to 448) | not installed | not yet | not yet |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| fib | 1.69 MB (1.69 to 1.69) | 1.67 MB (1.67 to 1.67) | 1.65 MB (1.65 to 1.65) | not installed | not yet | not yet |
| sieve | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | 51.7 MB (51.7 to 51.7) | not installed | not yet | not yet |
| structs | 1.65 MB (1.65 to 1.65) | 1.64 MB (1.64 to 1.64) | 1.64 MB (1.64 to 1.64) | not installed | not yet | not yet |
| 10k lines | 2.06 MB (2.06 to 2.06) | 1.72 MB (1.72 to 1.72) | 2.08 MB (2.08 to 2.08) | not installed | not yet | not yet |
| 100k lines | 6.00 MB (6.00 to 6.00) | 2.47 MB (2.47 to 2.47) | 5.98 MB (5.98 to 5.98) | not installed | not yet | not yet |
