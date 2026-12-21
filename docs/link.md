# rok: the linker

rok writes its executables itself, and changes one function in an executable without linking it again (#7).
A back end (#6) hands over artifacts; `src/link/` places them, fills in addresses, and writes and signs the
file. arm64 macOS only so far. The back end doesn't exist yet: the tests use hand-assembled functions
(`tests/program/`).

## Artifacts (`src/artifact.rs`)

One artifact is the code or constant data of one definition, instance and target. `Artifacts::push` copies it
into flat arrays shared by the build, so a back end reuses its buffers. It has:

- **its symbol**, a `SymbolId` into one `Symbols` table. Like `DefId`, an id means nothing outside the process:
  a stored artifact must write names (#13);
- **bytes** that are position-independent. What depends on an address is a relocation: a call, an address's
  4 KiB page, or the rest of that address. Data can't hold a pointer yet;
- **a source map** of (code offset, source offset) pairs, both from the definition's start, and no path;
- **the prologue** (where the frame pointer is set, where it ends, the registers saved) and **the frame size**;
- **the functions it calls**: its call relocations, so the list can't disagree with the code. It marks a
  function that calls through a pointer and one that calls itself. Recursion through others shows only in the
  whole graph;
- **bindings**, for GPU kernels. Machine code has none.

The writer uses the symbol, bytes and relocations. The rest is for the debugger (#14), the monitoring (#15) and
crash tables. `Target` (`src/target.rs`) says what it is all made for, page size included; nothing in either
file, or in the linker, reads the host.

## The file (`src/link/macho.rs`)

| Segment | Holds |
|---|---|
| `__TEXT` | the headers; the functions in the order they were pushed, each on 16 bytes; the spare room, zeros; a stub for each import; constants; `__rok_link` |
| `__DATA_CONST` | a pointer for each import, which the system fills in (chained fixups) |
| `__LINKEDIT` | the fixups, the symbol table, the names, the signature |

- Everything is at the same offset in the file and in memory.
- Imports are functions of libSystem. All that were interned are bound, used or not, so a patch may start to
  use one. One that the system doesn't have stops the program from starting.
- Every function has a symbol, so `nm`, `otool` and debuggers name it.
- `__rok_link` says where each function's place is, so a later process can patch the file.
- The signature is ad hoc: SHA-256 of every 4 KiB page, by the `sha2` crate, which uses the processor's SHA-256
  instructions and has portable code without them. The UUID is a hash of those hashes.
- The same input gives the same bytes, with any number of threads.

`aarch64.rs` fills in relocations and knows no file format; `macho.rs` is one writer over the artifacts. A
library or an ELF file would be another.

## Patching (`src/link/patch.rs`)

`Image::patch` replaces one function, or one constant of no greater size:

1. If the new code fits the function's place, it goes there, and the rest of the place is zeroed: zeros trap.
2. If not, it goes to the spare room, with a quarter more than it needs, and its old place becomes a branch to
   it. Every reference keeps using the old place, so no caller changes, however many there are, and the
   function's address stays the same. A call then costs one more branch.
3. Later code goes back to the old place if it fits there, else to the function's room if it fits that, else to
   new room. Room that was left is not used again.
4. The pages that changed are hashed again, and the first page, which has the UUID.

**When the spare room runs out** (128 KiB unless the caller asks for more), the patch is refused with
`Relink::NoRoom` and the image is unchanged. So is a patch that uses a symbol the file doesn't have, or grows a
constant. The answer is a full link, which places every function afresh with all the room free.

### On disk

**Never write into an executable that exists.** Measured on macOS 26.6.2, 2026-12-21, with two small C programs
of the same size: after one's bytes were written into the other's file while that ran, starting the file again
was killed (exit 137), though `codesign` accepted it. With the old program ended, it ran.

So `write` and `write_patch` make a new file next to the old one and rename it over it. A running program keeps
its own file. `write_patch` copies the old file, which on APFS clones it without copying data, and writes only
the changed bytes. It first checks the copy's UUID and size: if the file is not the one that was patched, it
writes everything. Neither waits for the disk, so a power failure can leave a damaged file.

## Reading

`Image::parse` takes anyone's bytes: what this version of rok didn't write for this target is an error, never a
panic. `Image::verify` checks every hash.

## Tests

CI has only Linux. There, `tests/emulator/` loads the linked file by its load commands and interprets it, so
the output and exit code are checked for fresh programs and after each of 200 patches, against the source and
against a full link. A pinned hash says the bytes are those of a program that ran on a Mac. The tests that run a
file and ask `codesign --verify --strict` end in `_on_macos`; elsewhere they are ignored: CI's log lists
them as `SKIP`, and `cargo test` prints why. They must pass on a Mac before the pinned hash changes.

## Not yet

- Pointers in constant data (tables of functions or strings), and data that is written to.
- Imports of data, and from other libraries.
- Adding or removing a function by a patch.
- Call-frame tables for crash reporters, from the prologues.
- Code over 128 MiB, which a call can't cross: an error today.
