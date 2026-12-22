# rok: the linker

rok writes its executables itself, and changes functions in an executable without linking it again (#7).
A back end (#6) hands over artifacts; `src/link/` places them, fills in addresses, and writes and signs the
file: for arm64 macOS, and for x86-64 and arm64 Linux ([below](#linux-the-elf-file-srclinkelfrs)). The back ends are in
[codegen.md](codegen.md), arm64 for dev builds, and [cranelift.md](cranelift.md), x86-64 for release builds. The
linker's own tests use hand-assembled functions (`tests/program/`).

## Artifacts (`src/artifact.rs`)

One artifact is the code or constant data of one definition, instance and target. It is kept in a store,
`Artifacts`: flat arrays, the names its artifacts use, and one `Target` (`src/target.rs`), page size included.
Nothing here or in the linker reads the host. An artifact has:

- **its symbol**, a `SymbolId` of its store;
- **bytes** that are position-independent. What depends on an address is a relocation. **Only data takes an
  addend:** a function that was patched may have only a branch at its address, so `f + 16` is an error. Data
  can't hold a pointer yet;
- **a source map**: from which byte on the code comes from which offset in which definition, its own or one that
  was inlined or fused into it. It holds no path, and doesn't say where an inlined body was called from;
- **the prologue, the epilogues and the frame size**. `push` refuses a function without a frame, or whose frame
  can't hold what it says is saved;
- **the functions it calls**: its call relocations, so the list can't disagree with the code. It marks a
  function that calls through a pointer and one that calls itself. Recursion through others shows only in the
  whole graph;
- **bindings**, for GPU kernels. Machine code has none.

The writer uses the symbol, bytes and relocations. The rest is for the debugger (#14), the monitoring (#15) and
crash tables. Locals for the debugger have no place yet.

**Several stores make one program.** Each back-end thread fills its own, without locks, and `Image::link` and
`Image::patch` take them all, uncopied. A name means the same definition in every store. The ids to link come in
the order of the definitions' keys (folder, namespace, name; docs/query.md), so neither the number of threads, nor who made
what, nor the files the definitions are in change the output.

**An id belongs to one store,** and says which. Any other store refuses it, so code can't call what another store
has under the same number.

**After an edit,** either list the new artifact's id instead of the old one's, or put it in the old one's row with
`Artifacts::replace`. Leave an id out to remove a definition, insert one to add it.

**In the shared cache** (#13) an artifact can't hold a `SymbolId`, which means nothing outside its process. An
entry holds the artifact and a small table of the symbols it names: its own, those it calls or loads, and those in
its source map. Each is an origin and a name. Relocations and marks hold a place in that table. Loading an
entry interns those names in the loading thread's store, and pushes the artifact with the ids that gives. The entry's
format is #13's work.

## For a back end's author (#6)

1. Each thread makes one `Artifacts::new(target)`. For each function, `intern` its own name and those it uses, then
   `push`. Buffers are copied, so reuse them.
2. **Names.** A name is one definition and instance, and the same in every build, because a patch finds the old
   code by it. Make it from the definition's stable key (folder, namespace, name, `nth`; docs/query.md) and, once
   there are generics, a hash of the instance's arguments. A C function has its own name, with `_` in front.
3. **Constants.** `constant(bytes, align)` names them by content and alignment, so equal strings are in the file
   once, whichever threads made them. Use `align` 1 for a string, and at least the load's size for what is loaded.
   List a constant's id after its function's, every time: the linker keeps the first.
4. **Relocations.** A call or tail call is `bl` or `b` with `Call`. An address is `adrp` with `Page`, then `add` or a
   load or store with `PageOffset`: same target, same addend. A function reaches its own labels and jump tables by
   `adr` and branches, without a relocation, and its own start by one. On x86-64 the offset is that of a 32-bit field:
   `Call` is the displacement of `call`, `jmp` or `jcc`, and data is `[rip + disp32]` with `PcRel32`, whose addend
   counts from the field itself, as ELF's `R_X86_64_PC32`: -4 when the field ends the instruction.
5. **Hello world:** `mov x0, #1`; `adrp x1` with `Page`; `add x1, x1` with `PageOffset`; the length in x2; `bl` with
   `Call` to `_write`. `Program::print` in `tests/program/` is this.
6. **Every function has a frame,** as `Prologue` shows: the owner's decision for frame pointers has no exception for
   small functions or the runtime. `frame_size` is the whole distance, a multiple of 16. A frame larger than a page
   of memory touches each page from the top down in its prologue, so that a stack that is full always stops
   at the guard page.
7. **Epilogues:** one for each return or tail call, in order, from after x29 and x30 are restored to after the `ret` or
   `b`. None on a path that ends in a panic.
8. **The source map** starts at code 0, in order. Set `calls_indirectly` for a `blr`, or a `br` to a function.
9. **Registers.** Calls follow Apple's C convention, between rok's functions too. A call may lose x0 to x17, x30, v0
   to v7, v16 to v31, the upper halves of v8 to v15, and the flags. The stubs of imports use x16, and x17 is kept for
   the linker as well, so neither carries a value into a function. x18 is the system's: never touch it.
10. **Bounds checks:** compare, branch to a block after the function's last return, and call the panic function there. If that
    call is the last instruction, its return address is the next function's: look a return address up at one
    instruction less.
11. **System libraries** other than libSystem's functions: see "Imports" below. `Artifacts::import` gives the id for a library's path and a name. Call
    a function with `Call`. Load any import's address with `adrp` and `PointerPage`, then an 8-byte `ldr` and
    `PointerPageOffset`: the only way to data, and to learn whether a weak import is there.
12. `Image::link` all ids, in the order of the definitions' keys. After an edit, `Image::patch` with the changed ids and `write`; on
    `Relink`, link all.

**The runtime** is a few functions the compiler adds as artifacts of its own, only those a program uses, linked after the
program's: `src/codegen/arm64/runtime.rs`, described in [codegen.md](codegen.md), and for x86-64 Linux
`src/codegen/cranelift/runtime.rs`, in [cranelift.md](cranelift.md#the-runtime). They need no second language, no file and no
change to the linker.

## The file (`src/link/macho.rs`)

| Segment | Holds |
|---|---|
| `__TEXT` | the headers; the functions in the order they are listed, each on 16 bytes; the spare room, zeros; a stub for each imported function; constants; `__rok_link` |
| `__DATA_CONST` | a pointer for each import, which the system fills in (chained fixups) |
| `__LINKEDIT` | the fixups, the symbol table, the indirect symbols, the names, the signature |

- Everything is at the same offset in the file and in memory.
- Imports are functions of libSystem, unless the caller's table says otherwise. One that the system doesn't have
  stops the program from starting.
- Every function has a symbol, so `nm`, `otool` and debuggers name it.
- `__rok_link` says where each function's place is, so a later process can patch the file.
- The signature is ad hoc: SHA-256 of every 4 KiB page, by the `sha2` crate, which uses the processor's SHA-256
  instructions and has portable code without them. The UUID is a hash of those hashes.
- The same artifacts in the same order give the same bytes, with any number of threads and stores. Only the names of what is
  linked or used are written, so names from earlier edits, and the order names came up in, change nothing.

### Apple's tools

`strip` and `install_name_tool` refuse a file ("not in an order that can be processed") unless the parts of `__LINKEDIT` come in the order of
the table above, each starting where the one before ends, with the signature on the next multiple of 16 and at the file's end. The rule
is in `checkout.c` of Apple's [cctools](https://github.com/apple-oss-distributions/cctools). So the fixups end with zeros up to a multiple of 8,
which the symbols need (#157). Without them it depended on the length of the imports' names whether `strip` took a program.

Tried on 2026-12-22 on macOS 26.6.2 with the Command Line Tools, on `hello` of `bench/compare`; plain `strip` also on its other programs:

| Tool | Result |
|---|---|
| `strip`, `strip -x`, `strip -S` | Accepted. It signs the result anew, ad hoc, and that runs |
| `codesign`: verify, `--force --sign -`, `--remove-signature` and sign again | Accepted, and the result runs |
| `nm`, `otool -l`, `otool -tV`, `dyld_info`, `size`, `vtool -show-build` | Accepted |
| `lipo -info`, `-create`, `-thin` | Accepted. The fat file runs, and what `-thin` takes out again is the same bytes |
| `lldb` | Stops at `main` by name, shows the stack and disassembles |
| `dsymutil` | Accepted, with the warning that there are no debug symbols |
| `install_name_tool -change` | Accepted for a shorter path. It signs the result anew, and that runs |
| `install_name_tool -add_rpath` | Refused: rok leaves no room after the load commands |

- **A stripped program can't be patched:** a patch finds functions by name, so `Image::parse` refuses what `strip` or `strip -x` made.
  `strip -S` leaves the names in.
- **With entitlements** `strip` only warns, and leaves a signature that no longer matches, which `codesign --verify` refuses. Sign it again:
  `codesign --force --sign - --preserve-metadata=entitlements FILE`.

### Imports (`src/link/libraries.rs`)

**An import is a library and a name.** `Artifacts::import` takes both and gives a symbol. `Origin::System` alone means
libSystem. So a program always says which library it means: the same name in two libraries is two symbols, and both can be in one
program, next to a function of rok's with that name.

`Image::link_with` takes a `System`: a table of libraries, and entitlements. The table, `Libraries`, has a library's
install name and its two versions, and for each of its symbols the name, whether it is a function or data, and the first
system version that has it.

- **It may list a whole SDK.** Tried on 2026-12-21 with the 328 public frameworks of the macOS 27.0 SDK, read from their `.tbd` files:
  214 names are in more than one of them. A link looks up only the imports in use.
  Unused lines and the table's order change nothing in the file. The same line twice is fine; one library's name listed
  in two ways is an error.
- **An import that isn't listed** is an error of the link, `NotListed`. Only for libSystem it is taken for a function; if it
  isn't one, the program doesn't start, and the system names the symbol.
- **Load commands:** libSystem first, always as version 1.0.0, then the other libraries in use in the order of their
  paths. At most 240: the format has one byte for the number.
- **Weak imports:** a symbol that came after the target's oldest system is weak. On a system without it the program starts,
  and its pointer is 0. Calling it then crashes, so the compiler has to ask for a check first. A library of which only
  weak symbols are in use may be missing too.
- **A missing library or symbol** that isn't weak stops the program before its first instruction, by SIGABRT, with a
  message that names it (`Library not loaded: …`, `Symbol not found: …`). The linker can't warn: macOS keeps its libraries in
  one cache, not as files, and the linker never reads the host.
- **A library that is only looked up by name while running,** such as one for its Objective-C classes, isn't loaded unless
  a symbol of it is used. A class is a data symbol, `_OBJC_CLASS_$_NAME`.
- **Data** has a pointer and no stub. A call of it is an error.

**In rok a program declares what it uses** (the owner's decision, 2026-12-21; docs/design.md):

```text
extern framework "Metal" {
    fn …
}
```

Each function in the block is an import: the block's library and the function's name. A tool may write such blocks from
Apple's SDK later. For the compiler that means:

- `import` for each use, and one `Libraries::add` for each block. Two files may declare the same function; if they
  differ in kind or system version, `add` refuses, and that is a compile error.
- **From a framework's name to its path:** `/System/Library/Frameworks/NAME.framework/NAME`. The SDK's own names have
  `Versions/A/` in them, or `C` for AppKit, but on macOS 26.6.2 a program linked to AppKit by the short path started as well (2026-12-21). Always
  use one of the two: they are two libraries to the linker.
- **Versions** aren't in the block. 1.0.0 does: a program that asked for version 9999 of AppKit, or 0, started too.
- **Still open in the syntax:** how a block says that a symbol came with a later system, data symbols, and libraries that aren't
  frameworks. Using a symbol newer than the oldest supported system without a check should be a compile error.

### Entitlements (`src/link/entitlements.rs`)

What a program asks to be allowed, such as `com.apple.security.hypervisor`. The values are true or false, integers, texts
and lists of texts. With any, the signature is what `codesign` writes for the same values, given as the property list that `plutil` writes, byte for byte except
the pages' hashes: empty requirements, the XML form, the DER form, an empty certificate blob, and in the code directory seven slots
before the pages', with the hashes of the first three. Without any it is as before: one blob, no such slots.

- It is not marked as made by a linker then, so `codesign` replaces it only when told to (`--force`): the entitlements
  would be lost.
- An ad-hoc signature can't carry every entitlement. macOS 26.6.2 kills a program (SIGKILL, no message) that has a restricted
  one, or one with a name it doesn't know, and does the same to one that `codesign` signed. Those need Apple's certificate. The
  linker doesn't know which they are.
- They aren't in the image's UUID, which names the code.

`aarch64.rs` fills in relocations and knows no file format; `macho.rs` and `elf.rs` are writers over the
artifacts. A library would be another.

## Linux: the ELF file (`src/link/elf.rs`)

`link::elf::link` writes a static executable for x86-64 or arm64 Linux from the same artifacts, and gives its
bytes. There is no C library and no dynamic loader, so there are no imports: a relocation to a symbol of the
system's is `Undefined`. `Image` is the Mach-O writer's, so nothing patches, parses or writes an ELF file yet.

| Segment | Flags | Holds |
|---|---|---|
| first | R | the ELF header, the program headers, the build ID's note |
| second | R E | the functions in the order they are listed, each on 16 bytes; the spare room. Between functions and in the spare room, `int3` (0xcc) on x86-64 and zeros (`udf`) on arm64, so code that runs off its end stops: on x86-64 zeros are `add [rax], al`, which writes to memory |
| third | R | constants, left out when all of them are empty and none asks for an alignment over 16 |

The file ends with `.symtab`, `.strtab` and the section headers, which aren't loaded.

- **It loads anywhere.** It is `ET_DYN` without an interpreter (a static PIE): every address in the code is relative,
  so nothing needs fixing up, and Linux picks a random base (`load_elf_binary` in `fs/binfmt_elf.c`).
- **Everything is at the same offset in the file and in memory**, as in the Mach-O file. Each segment starts on a page
  of the target's `page_size`: 4 KiB on x86-64, and 64 KiB on arm64, the largest page arm64 Linux has and the
  `max-page-size` of GNU ld and lld there. The cost is up to two pages of zeros: a hello world is 140 KB on x86-64
  and 263 KB on arm64, 128 KiB of which is the spare room.
- **Code is never writable, and the stack isn't executable:** `PT_GNU_STACK` asks for read and write. No segment
  is writable, as artifacts have no data that is written to.
- **An empty constant** that asks for an alignment over 16 takes 16 bytes, so that its address is inside the segment. Any other
  empty one takes none: its address can be the end of a segment.
- **The entry** is where the system jumps, with the stack pointer at the argument count and the arguments above it.
  Nothing calls it, so it must not return: a runtime's start function calls `main` and ends the program with the
  system call `exit_group`. A release build's is `rok.rt.start` ([cranelift.md](cranelift.md#the-runtime)); the tests
  of `tests/elf.rs` write their own.
- **The build ID** (`NT_GNU_BUILD_ID`, 20 bytes, as GNU ld writes) is BLAKE3 of each 64 KiB of the file with the ID
  zero, then of those hashes. Nothing checks it, and SHA-256 took 13 times as long without the processor's SHA
  instructions: 29.5 ms against 2.2 ms for the 100,000 functions below, on x86-64 with one thread.
- **Every function and constant has a symbol**, local, with its size, so `objdump`, `perf` and debuggers name it.
  As in the Mach-O file, only the names of what is linked are written.
- The same artifacts in the same order give the same bytes, with any number of threads and stores. A test pins
  their hash.

**Relocations.** arm64 uses `aarch64.rs`, as the Mach-O file does, with no import's pointer, and refuses `PcRel32`. On
x86-64 `x86_64.rs` reads the offset as that of the 32-bit field, and takes `Call` for the displacement of `call`,
`jmp` or `jcc` from the field's end, with no addend, and `PcRel32` for that of `[rip + disp32]`: the target, which
must be data, plus the addend minus the field's address. It refuses arm64's kinds, checks the byte before the field
(the opcode, or a ModRM byte that means `[rip + disp32]`), and refuses a field that the artifact's own bytes cut short.

**Measured.** Linking the 100,000 functions of `tests/elf.rs`: 100,005 artifacts with 100,004 relocations on x86-64 and 100,005 on arm64, each
function calling the one before. The Mach-O writer links the same arm64 code, so the two can be compared.
2026-12-22, 03:51 to 03:53 UTC, on a 4-CPU Intel Xeon at 2.20 GHz without SHA instructions, Ubuntu 22.04,
1-minute load 1.6 to 1.9, rustc 1.100.1, `cargo test --release --test elf -- --ignored --nocapture`, three runs of
the median of 50 links, in memory:

| Writer, threads | ELF x86-64, 1 | ELF x86-64, 4 | ELF arm64, 1 | ELF arm64, 4 | Mach-O arm64, 1 | Mach-O arm64, 4 |
|---|---|---|---|---|---|---|
| Names | 0.18 to 0.19 ms | 0.19 to 0.20 ms | 0.18 to 0.19 ms | 0.19 to 0.20 ms | 0.20 ms | 0.27 to 0.29 ms |
| Layout | 3.8 to 3.9 ms | 3.9 to 4.0 ms | 4.1 ms | 4.2 to 4.3 ms | 5.3 to 5.6 ms | 8.0 to 8.3 ms |
| Headers, code and symbols | 3.6 ms | 3.7 ms | 3.7 to 3.8 ms | 3.8 to 3.9 ms | 4.5 to 4.6 ms | 6.4 to 7.1 ms |
| Relocations | 1.9 ms | 1.9 to 2.0 ms | 1.9 ms | 1.9 to 2.0 ms | 2.0 ms | 3.0 to 3.1 ms |
| Build ID; Mach-O: signing | 2.2 to 2.3 ms | 2.0 to 2.1 ms | 2.9 ms | 2.5 to 2.6 ms | 42 to 43 ms | 33 to 34 ms |
| Reading the tables back | none | none | none | none | 1.4 ms | 2.4 to 2.5 ms |
| **All** | 11.7 to 11.8 ms | 11.8 to 12.0 ms | 12.8 to 12.9 ms | 12.8 ms | 56 ms | 54 to 55 ms |

The files are 5.7 MB on x86-64 and 7.4 MB on arm64. A relocation costs 19 to 20 ns on this machine with either writer, and 3.3 ns
on an Apple M3 Max (bench/README.md). On this machine the Mach-O writer is 4.4 times as slow, nearly all
of it in SHA-256 for the signature, which macOS requires. More threads barely help on this machine. The rest
grows with the functions.

**Not yet:** writable data, which artifacts can't hold; patching an ELF file; call-frame tables (`.eh_frame`) and
debug information; and a `Target` for Linux in `src/target.rs` (`link::elf::X86_64_LINUX` and `AARCH64_LINUX` stand in
for them). The x86-64 code it links comes from Cranelift in release builds, and is hand-assembled in `tests/elf.rs`.

**In CI** the `rust` job runs the programs of `tests/elf.rs` for both processors: x86-64 by itself, arm64 under
`qemu-aarch64`, from Ubuntu's package `qemu-user`. That is an emulator of the processor and of Linux's system calls, with a loader of its own, so no
arm64 kernel has loaded these files there. With `ROK_ELF_RUNS=all`, which CI sets when it installs the emulator, a program that can't be run is
a failure. Elsewhere it is skipped, which the test says on stderr. A pull request that changes no path of `[check.elf]` in `ci-verdict.toml` goes
without the emulator, and so without the arm64 runs; every run on main has it.

## Patching (`src/link/patch.rs`)

`Image::patch` replaces any number of functions, and constants that don't outgrow their places, all of them or
none. For each:

1. If the new code fits the function's place, it goes there, and the rest of the place is zeroed: zeros trap on arm64, the only processor patched so far.
2. If not, it goes to the spare room, with a quarter more than it needs, and its old place becomes a branch to
   it. Every reference keeps using the old place, so no caller changes, however many there are, and the
   function's address stays the same. A call then costs one more branch.
3. Later code goes back to the old place if it fits there, else to the function's room if it fits that, else to
   new room. Room that was left is not used again.

Then the pages that changed are hashed again, once, and the first page, which has the UUID.

**When the spare room runs out** (128 KiB unless the caller asks for more), the patch is refused with
`Relink::NoRoom` and the image is unchanged. So is a patch that adds a function, uses a symbol the file doesn't
have, or grows a constant. The answer is a full link, which places every function afresh with all the room free.

- **A changed string literal always needs a full link.** A constant is named by its content, so the new text is a new symbol.
  `Artifacts::replace` refuses a row that `constant` made, for the same reason.
- **Imports:** patched code may call or load any import, by library and name, that the file has already, whichever function used it before. A
  new one needs a full link. So does a change to the table or the entitlements, which a patch doesn't see: the caller has to
  link then.

### On disk

**Never write into an executable that exists.** Measured on macOS 26.6.2, 2026-12-21, with two small C programs
of the same size: after one's bytes were written into the other's file while that ran, starting the file again
was killed (exit 137), though `codesign` accepted it. With the old program ended, it ran.

So `write` makes a new file next to the old one and renames it over it. A running program keeps its own file. It
always writes the whole image: after a clone of the old file with only the changes written, macOS took more than twice as
long to start the program, which cost more than the clone saved at any size tried (bench/README.md). It doesn't wait for the disk, so a power failure can
leave a damaged file.

The new file is a draft, `.NAME.N.rok-draft`, with the first `N` that is free. It is always created, never opened, so a
file or link planted under that name is not written through. A writer locks its draft until it is renamed. One that is killed
leaves it unlocked, and the next write of the same output removes it: it tries the first 8 names, and doesn't
list the folder.

## Reading

`Image::parse` takes anyone's bytes: what this version of rok didn't write for this target is an error, never a
panic. That covers the tables a patch uses, where no two places may overlap and no two symbols share a name.
`Image::verify` checks every hash.

## Tests

On Linux, `tests/emulator/` loads the linked file by its load commands and interprets it, so
the output and exit code are checked for fresh programs and after each of 200 patches, against the source and
against a full link. A pinned hash says the bytes are those of a program that ran on a Mac. The tests that run a
file and ask `codesign --verify --strict` end in `_on_macos`; elsewhere they are ignored: CI's log lists
them as `SKIP`, and `cargo test` prints why. CI's `macos` job runs them on Apple silicon when a path in
`ci-verdict.toml` or a file with such a test changes, and fails if fewer ran than there are. They must pass on a Mac before the pinned hash changes.

**`strip`:** `tests/strip/` links 500 random programs, about half with an odd number of imported variables, and checks on any host that the
parts of `__LINKEDIT` are where `strip` looks for them. On a Mac it strips 30 others and three made from rok sources, two of them from
`bench/compare`, which must then pass `codesign` and run.

**Imports and entitlements:** `tests/macho/` reads the tables without the linker's code. What it reads is compared with
`tests/fixtures/imports.txt`, which `otool` and `dyld_info` printed on a Mac, and the two forms of the entitlements with the hashes of
what `codesign` wrote there. On a Mac the tests ask the three tools again, and `plutil` writes the property list for `codesign`. They also run programs that use
CoreFoundation and Metal, and one that asks the system which entitlements it has.

## Not yet

- Pointers in constant data (tables of functions or strings), and data that is written to.
- Loading a library of which no symbol is used, and libraries of the user's own next to the program.
- Adding or removing a function by a patch: a full link does it.
- Call-frame tables for crash reporters, from the prologues.
- Code over 128 MiB, which a call can't cross: an error today.
