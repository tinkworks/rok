# rok: the linker

rok writes its executables itself, and changes one function in an executable without linking it again (#7).
A back end (#6) hands over artifacts; `src/link/` places them, fills in addresses, and writes and signs the
file. arm64 macOS only so far. The back end doesn't exist yet: the tests use hand-assembled functions
(`tests/program/`).

## Artifacts (`src/artifact.rs`)

One artifact is the code or constant data of one definition, instance and target. `Artifacts::push` copies it
into flat arrays shared by the build, so a back end reuses its buffers. A store is for one `Target`
(`src/target.rs`), page size included; nothing here or in the linker reads the host. An artifact has:

- **its symbol**, a `SymbolId` into one `Symbols` table. Two definitions, or two instances of one, need two names;
- **bytes** that are position-independent. What depends on an address is a relocation: a call, an address's
  4 KiB page, or the rest of that address. **Only data takes an addend.** A function that was patched may have only
  a branch at its address, so `f + 16` is an error; a function reaches its own labels, a jump table's
  included, by `adr` or a branch. Data can't hold a pointer yet;
- **a source map**: from which byte on the code comes from which offset in which definition. The definition is
  the artifact's own or one that was inlined or fused into it. Offsets count from its start, with no path. It
  doesn't say where an inlined body was called from;
- **the prologue, the epilogues and the frame size**. `Prologue` gives the exact frame, with an example:
  the frame record on top, saved registers below it, then locals. Where the frame isn't up, x29 is the
  caller's and x30 the return address, so a sampler never decodes instructions;
- **the functions it calls**: its call relocations, so the list can't disagree with the code. It marks a
  function that calls through a pointer and one that calls itself. Recursion through others shows only in the
  whole graph;
- **bindings**, for GPU kernels. Machine code has none.

The writer uses the symbol, bytes and relocations. The rest is for the debugger (#14), the monitoring (#15) and
crash tables. Locals for the debugger have no place yet.

**After an edit,** `Artifacts::replace` puts the new artifact in the old one's row. `Image::link` takes the ids to link,
in order: leave one out to remove a definition, insert one to add it.

**Several back-end threads** each fill a `Symbols` and an `Artifacts` of their own, without locks.
`Artifacts::append` then joins them on one thread: it interns the names and gives the new ids. The caller puts the
ids in the definitions' order, so neither the number of threads nor who made what changes the output.

**In the shared cache** (#13) an artifact can't hold a `SymbolId`, which means nothing outside its process. An
entry holds the artifact and a small table of the symbols it names, in order: its own, those it calls or
loads, and those in its source map. Each is an origin and a name. The name is made from the definition's stable
key (path, namespace, name, `nth`; docs/query.md) and a hash of the instance's arguments, or is the system's own.
Relocations and marks hold a place in that table. Loading an entry makes a store of one artifact with that
`Symbols`, and `append` maps it to the build's ids, as it does for a thread's. The entry's format is #13's work;
so far no name is made from a key.

## The file (`src/link/macho.rs`)

| Segment | Holds |
|---|---|
| `__TEXT` | the headers; the functions in the order they were pushed, each on 16 bytes; the spare room, zeros; a stub for each import; constants; `__rok_link` |
| `__DATA_CONST` | a pointer for each import, which the system fills in (chained fixups) |
| `__LINKEDIT` | the fixups, the symbol table, the names, the signature |

- Everything is at the same offset in the file and in memory.
- Imports are functions of libSystem. One that the system doesn't have stops the program from starting.
- Every function has a symbol, so `nm`, `otool` and debuggers name it.
- `__rok_link` says where each function's place is, so a later process can patch the file.
- The signature is ad hoc: SHA-256 of every 4 KiB page, by the `sha2` crate, which uses the processor's SHA-256
  instructions and has portable code without them. The UUID is a hash of those hashes.
- The same artifacts in the same order give the same bytes, with any number of threads. Only the names of what is
  linked or used are written, so names from earlier edits, and the order names came up in, change nothing.

`aarch64.rs` fills in relocations and knows no file format; `macho.rs` is one writer over the artifacts. A
library or an ELF file would be another.

## Patching (`src/link/patch.rs`)

`Image::patch` replaces any number of functions, and constants that don't outgrow their places, all of them or
none. For each:

1. If the new code fits the function's place, it goes there, and the rest of the place is zeroed: zeros trap.
2. If not, it goes to the spare room, with a quarter more than it needs, and its old place becomes a branch to
   it. Every reference keeps using the old place, so no caller changes, however many there are, and the
   function's address stays the same. A call then costs one more branch.
3. Later code goes back to the old place if it fits there, else to the function's room if it fits that, else to
   new room. Room that was left is not used again.

Then the pages that changed are hashed again, once, and the first page, which has the UUID.

**When the spare room runs out** (128 KiB unless the caller asks for more), the patch is refused with
`Relink::NoRoom` and the image is unchanged. So is a patch that adds a function, uses a symbol the file doesn't
have, or grows a constant. The answer is a full link, which places every function afresh with all the room free.

### On disk

**Never write into an executable that exists.** Measured on macOS 26.6.2, 2026-12-21, with two small C programs
of the same size: after one's bytes were written into the other's file while that ran, starting the file again
was killed (exit 137), though `codesign` accepted it. With the old program ended, it ran.

So `write` makes a new file next to the old one and renames it over it. A running program keeps its own file. It
always writes the whole image: after a clone of the old file with only the changes written, macOS took more than twice as
long to start the program, which cost more than the clone saved at any size tried (bench/README.md). It doesn't wait for the disk, so a power failure can
leave a damaged file.

A writer that is killed leaves its draft, `.NAME.PID-N.rok-draft`. The next write of the same output removes drafts
older than a minute.

## Reading

`Image::parse` takes anyone's bytes: what this version of rok didn't write for this target is an error, never a
panic. That covers the tables a patch uses, where no two places may overlap and no two symbols share a name.
`Image::verify` checks every hash.

## Tests

CI has only Linux. There, `tests/emulator/` loads the linked file by its load commands and interprets it, so
the output and exit code are checked for fresh programs and after each of 200 patches, against the source and
against a full link. A pinned hash says the bytes are those of a program that ran on a Mac. The tests that run a
file and ask `codesign --verify --strict` end in `_on_macos`; elsewhere they are ignored: CI's log lists
them as `SKIP`, and `cargo test` prints why. They must pass on a Mac before the pinned hash changes.

## Not yet

- Pointers in constant data (tables of functions or strings), and data that is written to.
- Imports of data, and from other libraries.
- Adding or removing a function by a patch: a full link does it.
- Call-frame tables for crash reporters, from the prologues.
- Code over 128 MiB, which a call can't cross: an error today.
