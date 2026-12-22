2026-12-22 14:53 UTC, Intel(R) Xeon(R) Processor @ 2.20GHz (4 cores, 4 GiB), Ubuntu 22.04 LTS (Linux 6.1.189, a virtual machine), file system ext4, 1-minute load 1.2 to 1.7, commit 850488ceea01 with changes. The median of 10 runs after 3 to warm up, and in brackets the fastest, the slowest and the range between them as a share of the median. "First" is the first run of all, the first to warm up, where it lies outside that range. Every run's output was compared. A compiler could use up to 4 cores, no jobserver; of the environment it saw DEVELOPER_DIR, HOME, PATH, TMPDIR.

**The load was high** (over 1 on 4 cores): other work made these times longer and noisier.

- rustc check: `<sysroot>/bin/rustc {src} -o {out} --emit=metadata -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25). It reads and parses the program, and checks its names, types and borrows, and writes the crate's metadata, as `cargo check` does: no code and no link.
- rustc -O0: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0`, rustc 1.100.1 (20ddd0171 2026-11-25). It reads and parses the program, and checks its names, types and borrows, then generates code with LLVM at `opt-level=0`, in parallel units, and links it with the standard library through `cc`, which starts rustc's own LLD.
- rustc -O3: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=3`, rustc 1.100.1 (20ddd0171 2026-11-25). It reads and parses the program, and checks its names, types and borrows, then generates code with LLVM at `opt-level=3`, in parallel units, and links it with the standard library through `cc`, which starts rustc's own LLD.
- rustc -O0 incremental, LLD: `<sysroot>/bin/rustc {src} -o {out} -Copt-level=0 -Clink-arg=-B<sysroot>/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25). It reads and parses the program, and checks its names, types and borrows, then generates code with LLVM at `opt-level=0`, keeps what it can reuse, and links it with the standard library through `cc`, which starts rustc's own LLD.
- rustc -O0 incremental, LLD, Cranelift: `<sysroot>/bin/rustc {src} -o {out} -Zcodegen-backend=cranelift -Clink-arg=-B<sysroot>/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld -Clink-arg=-fuse-ld=lld -Cincremental={cache}`, rustc 1.100.1 (20ddd0171 2026-11-25). It reads and parses the program, and checks its names, types and borrows, then generates code with Cranelift, keeps what it can reuse, and links it with the standard library through `cc`, which starts rustc's own LLD.
- rok check: `ROK_CACHE={cache} <rok> check {src}`, rok 0.1.0. It reads and parses the program, and checks its names, types and borrows: no code and no link.
- rok: `ROK_CACHE={cache} <rok> build {src} -o {out}`, rok 0.1.0. It reads and parses the program, and checks its names, types and borrows, then generates code with its `quick` back end and links it by itself in the same process, with its own few runtime functions: no system linker and no standard library.
- rok release: `ROK_CACHE={cache} <rok> build {src} -o {out} --release`, rok 0.1.0. It reads and parses the program, and checks its names, types and borrows, then generates optimized code and links it by itself in the same process, with its own few runtime functions: no system linker and no standard library.

### Cold compile to a runnable file, or a cold check for the checkers

| Program | rustc check | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok check | rok | rok release |
|---|---|---|---|---|---|---|---|---|
| hello | 50.2 ms (40.0 to 55.2, 30%); first 55.4 | 154 ms (141 to 166, 16%) | 170 ms (151 to 178, 16%); first 182 | 165 ms (128 to 181, 32%); first 186 | not installed | 3.47 ms (3.15 to 3.77, 18%); first 4.11 | not yet: no back end for this system | not yet: no back end for this system |
| fib | 62.0 ms (51.8 to 69.9, 29%); first 73.5 | 178 ms (166 to 185, 11%); first 187 | 261 ms (242 to 273, 12%); first 274 | 208 ms (182 to 221, 19%); first 232 | not installed | 3.31 ms (3.18 to 3.65, 14%); first 3.71 | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 63.3 ms (60.8 to 69.7, 14%); first 60.1 | 177 ms (174 to 185, 7%); first 162 | 237 ms (190 to 259, 29%) | 204 ms (161 to 209, 23%) | not installed | 3.55 ms (2.44 to 4.42, 56%) | not yet: no back end for this system | not yet: no back end for this system |
| structs | 65.2 ms (63.4 to 65.4, 3%); first 67.6 | 166 ms (163 to 169, 4%); first 171 | 239 ms (234 to 242, 3%); first 251 | 181 ms (177 to 186, 5%); first 190 | not installed | 3.76 ms (3.66 to 3.89, 6%); first 3.90 | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 98.3 ms (94.4 to 106, 11%) | 230 ms (220 to 239, 8%) | 392 ms (361 to 401, 10%) | 240 ms (235 to 244, 4%) | not installed | 6.61 ms (6.50 to 9.24, 42%) | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 438 ms (415 to 455, 9%) | 675 ms (655 to 716, 9%); first 642 | 1586 ms (1542 to 1725, 12%); first 1511 | 809 ms (751 to 901, 19%) | not installed | 30.5 ms (16.3 to 44.0, 91%) | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 3914 ms (3698 to 4299, 15%); first 4553 | 4756 ms (4649 to 5186, 11%); first 5238 | 12781 ms (12361 to 13658, 10%) | 6470 ms (6233 to 7390, 18%) | not installed | 192 ms (162 to 233, 37%) | not yet: no back end for this system | not yet: no back end for this system |

### The same command again, nothing changed

| Program | rustc check | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok check | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 43.3 ms (31.8 to 47.2, 36%); first 61.8 | 147 ms (136 to 163, 19%) | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |
| fib | 45.8 ms (44.9 to 47.7, 6%); first 52.7 | 155 ms (151 to 163, 7%); first 166 | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 47.5 ms (41.9 to 48.1, 13%) | 156 ms (154 to 158, 2%); first 159 | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |
| structs | 48.0 ms (43.9 to 48.4, 9%); first 49.1 | 150 ms (139 to 154, 10%) | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 58.0 ms (56.2 to 59.0, 5%) | 167 ms (165 to 174, 5%) | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 164 ms (156 to 185, 17%) | 325 ms (284 to 363, 24%) | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 1013 ms (980 to 1228, 24%) | 1662 ms (1624 to 2110, 29%) | not installed | not yet: it keeps nothing between builds | not yet: no back end for this system | not yet: no back end for this system |

### Compile after editing one function's body

| Program | rustc check | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok check | rok | rok release |
|---|---|---|---|---|---|---|
| 1k lines | 67.6 ms (62.0 to 73.9, 18%) | 209 ms (197 to 223, 12%) | not installed | 6.68 ms (6.13 to 6.98, 13%) | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 170 ms (159 to 177, 10%) | 367 ms (342 to 380, 11%); first 432 | not installed | 30.6 ms (21.6 to 32.7, 36%); first 39.3 | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 1367 ms (1239 to 1655, 30%); first 1238 | 2091 ms (1867 to 2374, 24%) | not installed | 207 ms (155 to 311, 76%) | not yet: no back end for this system | not yet: no back end for this system |

### The same, and the new program's first run to its end

| Program | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|
| 1k lines | 211 ms (200 to 225, 12%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 370 ms (345 to 383, 11%); first 436 | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 2100 ms (1876 to 2384, 24%) | not installed | not yet: no back end for this system | not yet: no back end for this system |

### Run (for `hello`, this is start-up)

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 1.94 ms (1.88 to 2.18, 15%); first 2.18 | 1.95 ms (1.90 to 2.11, 11%); first 2.20 | 1.98 ms (1.87 to 2.14, 14%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| fib | 147 ms (103 to 160, 38%) | 44.1 ms (31.3 to 77.5, 105%) | 137 ms (105 to 159, 40%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 1230 ms (1143 to 1384, 20%) | 642 ms (592 to 701, 17%) | 1212 ms (1145 to 1347, 17%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| structs | 210 ms (168 to 243, 36%) | 25.5 ms (24.4 to 67.0, 167%) | 217 ms (167 to 224, 26%); first 167 | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 2.00 ms (1.93 to 2.29, 18%); first 2.32 | 1.95 ms (1.87 to 2.15, 14%) | 1.98 ms (1.91 to 2.09, 9%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 2.63 ms (2.47 to 2.75, 10%); first 1.36 | 2.11 ms (1.58 to 2.35, 36%); first 2.57 | 2.71 ms (2.56 to 2.86, 11%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 6.95 ms (3.83 to 7.42, 52%) | 2.72 ms (1.59 to 2.80, 44%) | 7.12 ms (3.72 to 7.40, 52%); first 14.7 | not installed | not yet: no back end for this system | not yet: no back end for this system |

### File size

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 4.49 MB | 4.49 MB | 4.49 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| fib | 4.51 MB | 4.50 MB | 4.51 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 4.50 MB | 4.49 MB | 4.50 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| structs | 4.50 MB | 4.49 MB | 4.50 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 4.53 MB | 4.49 MB | 4.53 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 5.04 MB | 4.59 MB | 5.04 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 10.2 MB | 5.60 MB | 10.2 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |

### File size, stripped

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 337 kB | 337 kB | 337 kB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| fib | 346 kB | 340 kB | 346 kB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 342 kB | 338 kB | 342 kB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| structs | 341 kB | 339 kB | 341 kB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 367 kB | 338 kB | 367 kB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 817 kB | 437 kB | 817 kB | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 5.34 MB | 1.44 MB | 5.34 MB | not installed | not yet: no back end for this system | not yet: no back end for this system |

### Peak memory of the compile

| Program | rustc check | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok check | rok | rok release |
|---|---|---|---|---|---|---|---|---|
| hello | 73.4 MB (73.3 to 73.4, 0%) | 87.0 MB (86.9 to 87.0, 0%) | 87.9 MB (87.8 to 89.4, 2%) | 97.9 MB (97.4 to 98.2, 1%) | not installed | 4.28 MB (4.26 to 4.33, 2%) | not yet: no back end for this system | not yet: no back end for this system |
| fib | 91.4 MB (91.3 to 91.4, 0%) | 111 MB (111 to 111, 0%) | 113 MB (113 to 113, 0%) | 124 MB (124 to 124, 0%) | not installed | 4.33 MB (4.27 to 4.36, 2%) | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 86.6 MB (86.5 to 86.7, 0%) | 106 MB (106 to 106, 0%) | 108 MB (108 to 109, 0%) | 119 MB (119 to 119, 1%) | not installed | 4.35 MB (4.27 to 4.36, 2%) | not yet: no back end for this system | not yet: no back end for this system |
| structs | 85.0 MB (85.0 to 85.1, 0%) | 96.4 MB (96.4 to 96.5, 0%) | 98.4 MB (97.6 to 99.2, 2%) | 108 MB (108 to 109, 0%) | not installed | 4.38 MB (4.32 to 4.48, 4%) | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 86.3 MB (86.3 to 86.4, 0%) | 98.4 MB (98.3 to 98.6, 0%) | 98.9 MB (98.8 to 99.0, 0%) | 111 MB (111 to 111, 0%) | not installed | 5.17 MB (5.16 to 5.18, 0%) | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 115 MB (115 to 116, 0%) | 143 MB (143 to 144, 1%) | 154 MB (154 to 154, 0%) | 145 MB (145 to 146, 0%) | not installed | 13.9 MB (13.8 to 13.9, 1%) | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 400 MB (400 to 400, 0%) | 469 MB (466 to 470, 1%) | 438 MB (437 to 438, 0%) | 435 MB (435 to 436, 0%) | not installed | 101 MB (101 to 101, 0%) | not yet: no back end for this system | not yet: no back end for this system |

### Peak memory of the run

| Program | rustc -O0 | rustc -O3 | rustc -O0 incremental, LLD | rustc -O0 incremental, LLD, Cranelift | rok | rok release |
|---|---|---|---|---|---|---|
| hello | 2.08 MB (2.08 to 2.08, 0%) | 2.09 MB (2.08 to 2.09, 1%) | 2.08 MB (2.06 to 2.09, 1%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| fib | 2.09 MB (2.08 to 2.09, 1%) | 2.08 MB (2.07 to 2.09, 1%) | 2.08 MB (2.08 to 2.09, 0%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| sieve | 52.0 MB (52.0 to 52.0, 0%) | 51.9 MB (51.9 to 51.9, 0%) | 52.0 MB (52.0 to 52.0, 0%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| structs | 2.08 MB (2.06 to 2.09, 1%) | 2.09 MB (2.08 to 2.09, 0%) | 2.08 MB (2.07 to 2.09, 1%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 1k lines | 2.09 MB (2.09 to 2.11, 1%) | 2.08 MB (2.07 to 2.08, 0%) | 2.09 MB (2.08 to 2.10, 1%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 10k lines | 2.54 MB (2.51 to 2.56, 2%) | 2.18 MB (2.17 to 2.19, 1%) | 2.51 MB (2.50 to 2.53, 1%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
| 100k lines | 6.71 MB (6.67 to 6.73, 1%) | 3.16 MB (3.15 to 3.18, 1%) | 6.67 MB (6.66 to 6.70, 1%) | not installed | not yet: no back end for this system | not yet: no back end for this system |
