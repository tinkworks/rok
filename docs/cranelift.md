# rok: release builds through Cranelift

The second back end (#115): optimized machine code from a function's [MIR](mir.md), for release builds. `quick`
([codegen.md](codegen.md)) writes arm64 in one pass for dev builds; this one hands the function to
[Cranelift](https://cranelift.dev/), which allocates registers and optimizes, and writes x86-64. It is the back end of
`rok build --release` and `rok run --release`, on x86-64 Linux ([cli.md](cli.md)), whose programs rok's ELF writer
links ([link.md](link.md#linux-the-elf-file-srclinkelfrs)) with a runtime of its own: no system linker and no C library.

```rust
let mut back = Cranelift::new(&store)?;                        // one for each thread, with its own store
let made = back.function(&mut store, &mut symbols, def, &body)?;  // as `Quick::function`
// made.id is the artifact, and made.constants those it refers to, to link after it
let bytes = executable(Parts { functions, name, main, number }, threads)?;  // a whole program, as `rok build --release`
```

## Why Cranelift, and how it is used

Three ways to use it were compared, from its documentation ([cranelift-codegen](https://docs.rs/cranelift-codegen/0.139.0),
[cranelift-frontend](https://docs.rs/cranelift-frontend/0.139.0)) and the two large users of it:

| Way | Used by | Fits rok? |
|---|---|---|
| `cranelift-codegen` and `cranelift-frontend`: a function in, its bytes and relocations out | [Wasmtime](https://github.com/bytecodealliance/wasmtime), which has its own object format | **Yes.** rok has its own artifacts and linker, so it needs exactly the bytes and the relocations by name |
| `cranelift-module` and `cranelift-object`, which write a whole object file | [rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift), which hands it to the system linker | No: two more crates and `object`, and a file that rok's linker would have to read back |
| `cranelift-jit`, which writes into executable memory | JIT compilers | No: it needs `unsafe`, which rok forbids |

So rok uses the first two crates only, version 0.139, with `default-features = false`: the `x86` back end and
`core`. Cranelift is the usual choice for a fast second tier in Rust: rustc's own Cranelift back end exists for faster
debug builds, and Wasmtime uses it for its optimizing tier. LLVM gives faster code and takes far longer to compile and
to build; it isn't a crate rok could add without C++.

**What it costs** in dependencies: 29 crates in `Cargo.lock`, five of them only to build `cranelift-codegen` (Cranelift's own, `regalloc2`, `gimli`, `hashbrown`, `smallvec` and a few
more), under `Apache-2.0 WITH LLVM-exception`, MIT or Apache-2.0, and `foldhash` under `Zlib`, which `deny.toml` allows for them
(the owner, 2026-12-22). And two versions of `hashbrown`: Cranelift 0.129 to 0.139 all need `gimli` 0.33, which
needs `hashbrown` 0.16, and `regalloc2`, which needs 0.17, so `deny.toml` skips the older one.

## What it makes

`src/codegen/cranelift/`. It walks the body once, forward, as [mir.md](mir.md) says a back end does, and builds Cranelift's
IR with `cranelift-frontend`, which finds the SSA form.

| File | Holds |
|---|---|
| `mod.rs` | `Cranelift`: a body in, an artifact in the store out; the target, the settings, relocations and the frame |
| `shape.rs` | how a type's values are kept, and how one function of rok calls another. No other file knows |
| `emit.rs` | the walk: values, locals, regions, calls and the runtime |
| `place.rs` | places as addresses, and whatever is no value: copies, `make`, `fill` |
| `number.rs` | arithmetic, conversions, and the checks that stop the program |
| `runtime.rs` | the functions the compiler adds to a program ([below](#the-runtime)) |
| `program.rs` | a whole program: its functions on several threads, the runtime, and the ELF writer |

- **A local** that is a value and that nothing refers to is a Cranelift variable, or two for a slice or a string. Any
  other, a struct or an array, or one that is `addressed`, has a slot in the frame from its `live` on. A parameter in
  memory is where the caller put it.
- **A value** is Cranelift's value: it is used once, in the region it was made in, so its definition is always before
  its use. The result of a call of a function with exits is read from memory where it is used.
- **Regions become blocks** as they open: `if` branches to its region and to its `else` or the block after;
  `loop` jumps to a block of its own, which its end and `continue` jump back to; `break` leaves for the block
  after. After a jump or a return, what follows until the region ends goes to a block that nothing jumps to, which
  Cranelift leaves out. Nothing recurses over regions.
- **Calls:** a value goes in its registers, and a struct or array as the address of a copy that the callee may change.
  A result in memory is written where a hidden first argument points; the caller passes the local itself when
  nothing refers to it. A function with exits returns which way it left in 32 bits, 0 for returning, and what an exit
  carries goes where a hidden argument of its own points; the caller switches on that number to the `on_exit`
  regions. Calls are by Cranelift's `SystemV` convention, so the frames are the system's.
- **Copies** up to 64 bytes are loads and stores of 8 bytes; longer ones a loop. Two places of one type are the same or
  apart, so a copy forward is right.
- **Every function has a frame,** as `Artifact` asks: `preserve_frame_pointers` is on. A frame larger than a page
  touches each page (`enable_probestack`, inline), as [link.md](link.md) asks. A frame holds at most 1 GiB,
  Cranelift's limit: a function whose locals need more has no code, and the error says its frame is too large. A copy
  from or to a part more than 2 GiB into a value is refused as too large, as an offset can't reach it.

### Numbers and checks

This is the back end of release builds, so it follows the owner's rules for them ([design.md](design.md#the-languages-rules-so-far)):

- **Overflow wraps:** `checked_` and `wrapping_` `add`, `sub`, `mul` and `neg` are the same instruction.
- **A shift takes its count modulo the type's width**, which is what Cranelift's shifts do, for a count of any type.
- **What has no answer stops in every build:** dividing by zero (both forms), the smallest number divided by -1 in the
  `checked_` form (`div` and `rem`), with a reason of its own, `bounds`, and `checked_convert`. `BinOp::in_release`
  says which operations stay checked, and this back end asks it. In the `wrapping_` form, the smallest number by -1
  gives itself and a remainder of 0, and the divisor is made 1 there so that the instruction can't trap.
- `alloc_array` stops for a length below 0 or one whose bytes don't fit in an `i64`, and when the runtime has no
  memory.
- No float operation exists in MIR yet. When one does, Cranelift keeps its order: it doesn't reassociate floats.
- Operations are emitted in the MIR's order, and Cranelift moves no call, store or check past another: evaluation stays
  left to right.

A check that fails branches to a cold block after the function, one for each kind and node, which calls the runtime's
`rok.rt.panic.*` with the definition's name and the node, as `quick`'s do, and then traps.

### The runtime

The code calls `rok.rt.print`, `rok.rt.print_i64`, `rok.rt.alloc_array` and five of the `rok.rt.panic.*`: `bounds`, `divide`,
`divide_overflow`, `convert` and `memory`, with the arguments of [codegen.md](codegen.md#the-runtime) in the System V
registers. `runtime.rs` makes them for x86-64 Linux, as `quick`'s arm64 runtime is made, with the same names, texts and
ends: written here, and no C, no assembler and no file of machine code. All but two are Cranelift's IR, compiled with the
program. The two are bytes in `runtime.rs`, each instruction with its assembly beside it, as Cranelift can make neither:

| Symbol | Made by | Does |
|---|---|---|
| `rok.rt.start` | bytes | the entry, which Linux jumps to with no caller: a frame record of zeros, then a call of `rok.rt.run` |
| `rok.rt.run` | IR | calls `main` and ends the program with `exit_group`: 0, or the number `main` returns, or stops at `main`'s node if that is no exit code (0 to 255), as a dev build does |
| `rok.rt.syscall` | bytes | a system call: the number and up to six arguments, moved from the System V registers to Linux's, then `syscall` |
| `rok.rt.write` | IR | writes until all is out. A write that a signal interrupts (`-EINTR`) is tried again, one of a part goes on with the rest, and one of nothing or an error fails |
| `rok.rt.print`, `.print_i64`, `.write_i64`, `.write_failed` | IR | as arm64's: output that can't be written ends the program with a message and exit code 74 |
| `rok.rt.alloc_array` | IR | `mmap` of private, anonymous pages, at least one byte; 0 when the size is over 64 bits or Linux refuses |
| `rok.rt.panic`, `rok.rt.panic.*` | IR | `panic: MESSAGE at node N of NAME` on the error output, then `int3`: the program ends by `SIGTRAP`, as `brk` ends a dev build's, so `rok run` exits with 133 and says where |

Only those a program uses are made: `Cranelift::runtime` follows the calls of what it made, as arm64's `Used` does, and
`rok.rt.start`, `rok.rt.run` and `rok.rt.syscall` are in every program. Their texts are constants, named by their
content like a program's. The tests run each kind of end, and change what a write gives with `strace` (`tests/cranelift.rs`).

### A whole program

`executable` compiles the functions on up to the threads it is given, each with its own store and back end; a thread takes
the next function that nobody has taken. The artifacts are then listed in the order the functions were given, each
followed by its constants, the runtime last, and linked from all the stores at once. As the linker's bytes depend only on
the artifacts and their order ([link.md](link.md)), **the program is the same bytes on any number of threads**, which a
test checks with 1, 2, 3, 8 and 64. `rok build --release` gives the functions in the order of their keys, as a dev build links them,
so moving a definition to another file changes no byte, and starts a thread for each 64 functions, at most 8 and at
most as many as there are processors.

`rok.rt.debug` is never called: a function with a `debug` is refused (`Error::Debug`), since no release build may have one
([capabilities.md](capabilities.md), rule 7).

## The artifact

`Cranelift::function` pushes the same `Artifact` as `quick`: the code, its relocations by symbol, the source map by
node, the prologue and the frame size. Each call is a `Call` relocation, so `Artifact::calls` lists the callees.

- **A reference to data** is `PcRel32`: on x86-64 a string's address is `lea` with a 32-bit field that holds the
  target plus the addend minus the field's address (ELF's `R_X86_64_PC32`, which is what Cranelift's `X86PCRel4` is), so
  the addend is -4 when the field ends the instruction. The linker refuses it on arm64.
- **`Call` on x86-64** is the 32-bit field of a `call`, at `offset`, which counts from the field's end: the linker
  writes the target minus the field's address minus 4 (`R_X86_64_PLT32` with an addend of -4), and the relocation's
  addend is 0.

What the artifact still can't express, and is not changed here:

- **`Prologue::saved`** is 0: its bits are arm64's register pairs, and nothing says which x86-64 registers were saved.
  `frame_at` is after `push rbp; mov rbp, rsp`, and `end` after the last instruction that stores a register.
  Both come from what Cranelift tells an unwinder.
- **`epilogues`** is empty: Cranelift doesn't say where they are. The artifact reads that as "never returns".
- **The target.** `target.rs` has no x86-64 Linux constant, so `cranelift::X86_64_LINUX` is the ELF writer's. Which
  processor features a release build may assume isn't chosen: it is Cranelift's baseline, SSE2.

## Tests

- `src/codegen/cranelift/tests.rs`: what the artifact holds (calls and data by symbol, prologue, source map), what is
  refused, and 300 programs of `src/mir/sample.rs` here and in the interpreter. `runtime.rs` has its own: what is made
  for what is used, and the frames of the two functions of bytes.
- `tests/cranelift.rs`: every program of `tests/mir`, a rok program with structs, arrays and slices, and `fib` and
  `sieve` of `tests/fixtures` with smaller numbers; each kind of stop, the smallest number by -1 included; what wraps;
  60 programs of `tests/trouble`, which aim at what is hard for a back end; the same bytes on any number of threads;
  what `main` returns; and writes that a signal interrupts, of a part, of nothing and that fail.
- `tests/cli.rs`: `rok build --release` and `rok run --release` of the programs a dev build is tested with, a stop and
  where it is, a symlink in the way, the same bytes whatever file a definition is in, and the refusal elsewhere, which
  the macOS job runs.

Each program runs here and in the interpreter, and they have to print the same and stop at the same node for the
same reason. A release build wraps where the interpreter stops, so the interpreter runs the program with `checked_`
`add`, `sub`, `mul`, `neg`, `shl` and `shr` made `wrapping_`. Each is built as `rok build --release` builds it, with
rok's runtime and ELF writer, and runs as an executable of its own. These tests need x86-64 Linux; the writes need
`strace` too, which CI installs with the emulator (`[check.elf]` in `ci-verdict.toml`) and elsewhere is skipped with a
word on stderr.

`[profile.dev.package]` optimizes `cranelift-codegen`, `cranelift-frontend` and `regalloc2` in test builds, as for
`blake3` and `sha2`: unoptimized, they made the tests about ten times slower.

## How fast the code is

2026-12-22, 15:44 to 15:53 UTC, on a cloud VM with 4 vCPUs of an Intel Xeon at 2.20 GHz and 3.8 GiB, Ubuntu 22.04
(Linux 6.1), 1-minute load 1.2 to 1.8, rustc 1.100.1, `cargo bench --bench cranelift`
([bench](../bench/README.md#release-builds-through-cranelift)), three runs of ten after one. The programs are `fib` and
`sieve` of `tests/fixtures`, built by `rok build --release` with rok's runtime and linker, and the same functions in Rust
as `bench/quick.rs` has them:

| | `rok build --release`, median | `rustc -O3`, median | Ratio of medians |
|---|---|---|---|
| `fib(35)` | 114.0 to 120.0 ms | 77.4 to 77.7 ms | 1.47 to 1.54 |
| `sieve(50000000)` | 784.3 to 848.3 ms | 796.5 to 871.5 ms | 0.97 to 1.00 |

**The sieve is within the 10% that #115 asks for in all three runs; `fib` is not**, at about 1.5 times rustc's time, as
before rok had its own runtime and linker (1.51 to 1.54, linked by `cc`, on 2026-12-22 at 04:17 UTC). The fastest runs
of `fib` varied from 73 to 82 ms on this VM, so compare the medians. Where it is slower and why, from the code each
makes (`objdump -d`):

- **`fib`: LLVM turns one of the two recursive calls into a loop** and adds the results as it goes, so it makes about
  half the calls. Cranelift makes both, as written: its code is the plain one, with two callee-saved registers stored
  and the frame set up even when `n < 2` returns at once. Cranelift has no such transformation and no shrink-wrapping
  of the prologue. Inlining in rok, or a pass over the MIR that turns a recursive tail into a loop, would close it. What the
  saved registers and the frame pointer cost wasn't measured.
- **`sieve`** is bound by memory here: 50 MB of `bool`s on a VM. In the inner loop Cranelift checks the bound on each
  step, with the length worked out again each time (`len _1` is `n + 1` in a register, as `lea`); LLVM proves the
  index in bounds. Hoisting the length, or a `bounds` left out where the loop's condition proves it, would remove that.

**What misses the goal:** `fib`, a recursive call in its tail. Of the two improvements named below, neither is tried
here: inlining small functions belongs in rok's MIR (`src/mir/`, `src/lower/`), which others are changing, and the
length out of the inner loop is for the sieve, which is within 10% already. Neither was measured.

### How fast it compiles

The same runs, whole processes, the fastest and the median of 30 after one for rok, and of 3 after one for rustc:

| | `rok build --release` | bytes | `rustc -O3` | bytes |
|---|---|---|---|---|
| hello world | 2.6 to 4.0 ms, median 6.2 to 6.6 ms | 9,264 | 180.0 to 188.0 ms, median 180.6 to 200.8 ms | 4,492,328 |
| The 100,000 lines of `bench/program.rs` | 816 to 864 ms, median 837 to 916 ms | 3,700,104 | 26.2 to 28.3 s, median 27.2 to 28.8 s | 4,500,024 |

`main` of the 100,000 lines calls the last of its 9,211 functions, which calls the one before, and so on, so that
rustc compiles all of them too; rustc 1.100.1 overflows its stack on that chain, and gets 1 GiB (`RUST_MIN_STACK`).
rok compiles the functions on 4 threads, rustc mostly on one. Of hello world's 6 ms, `rok check hello.rok` takes 3.5 ms
(the median of 300, 15:53 UTC, load 1.2 to 1.5), and the program runs in 0.7 ms.

### What Cranelift costs rok

The design asks that a program that never needs a release build doesn't pay for Cranelift. It sits behind the Cargo
feature `cranelift`, on by default (an open choice, below). Measured the same day on the same VM, 15:21 to 15:31 UTC,
load 0.9 to 3.1: `cargo build --locked --release --bin rok -j4` in a new target folder, with the feature and with
`--no-default-features`; then again after `touch src/fmt.rs`; and `rok --version`, 1,000 runs of each in turn after 50,
three times (a Python loop of `posix_spawn` and `waitpid`, as this machine's `hyperfine` 1.12 has no `-N`):

| | With `cranelift` | Without |
|---|---|---|
| Release build from nothing | 3 min 10 s | 1 min 24 s |
| Release build after `touch src/fmt.rs` | 2 min 19 s | 1 min 20 s |
| Release binary | 7,617,512 bytes | 2,826,528 bytes |
| `rok --version`: fastest; median | 1.37 to 2.61 ms; 2.86 to 2.88 ms | 1.25 to 1.83 ms; 2.71 to 2.72 ms |

So **the binary is 4.8 MB larger, a release build of rok after an edit takes about a minute more**, and **starting
`rok` takes about 0.16 ms more**, on every command, release or not, though the code of Cranelift is never run unless a
release build is asked for. Why it costs that much wasn't looked into. A `rok` without the feature says that it has no
release builds, with exit code 5.

**Open, the owner's choice:** whether Cranelift is behind a feature at all, and what it is called. It is built as
recommended here: an optional dependency behind `cranelift`, on by default, so that `rok` has release builds where it
can make them, and `--no-default-features` saves the minute and the 4.8 MB. The 0.16 ms at start stays in a `rok` built
with it; only a separate executable for release builds, which `rok` starts when it needs one, would remove that, at
the cost of a process for each release build. Recommended: keep the feature; not a second executable, unless 0.16 ms
turns out to matter.

## What comes next

- Levenshtein (#115 asks for it in both kinds of build): `bench/levenshtein/plain.rok` needs `i32`, which rok has no type
  for yet, so it can't be built in either.
- arm64: Cranelift writes it too, so macOS can have release builds; `RelocKind` already has arm64's kinds, and the
  runtime would need arm64's system calls and macOS's C library.
- Inlining small functions, and a loop's invariant length hoisted out of its `bounds`: Cranelift does neither, and `fib`
  needs the first to reach rustc.
- Which processor features a release build may assume, and `.eh_frame` for debuggers and profilers.
