# rok: SPIR-V

rok's second GPU back end is for Vulkan, which takes kernels as SPIR-V modules (#47; the order is in
[design.md](design.md)). What exists is the layer below it, `src/codegen/spirv/`: a typed writer, a reader, a
validator and a text form. rok can't write a kernel yet, so nothing calls the writer but tests, which build
kernels by hand. **[What SPIR-V asks of rok's MIR](#what-spir-v-asks-of-roks-mir)** is what we learned from that.

## The writer

A back end walks a function once and calls the writer for each thing it finds. The kernels in
[`tests/kernels/`](../tests/kernels/mod.rs) show it: two buffers added up, a search that leaves its loop early, and
a sum that a work group shares.

- **A `Module` holds one kernel** and the functions it calls. It declares each capability, type and constant once,
  when it is first used. A capability the device wasn't said to have is an error.
- **Regions open and close:** `if_`, `else_`, `loop_`, `break_`, `continue_`, `return_` and `end` are the
  [MIR's](mir.md), but that `break_` and `continue_` take the innermost loop only. `continuing` is SPIR-V's own: code that
  runs after each turn, which the MIR has no region for and no back end has to use. The writer makes the blocks, their
  merges and their branches.
- **A value is visible until its region ends.** What changes goes in a `local`. So the writer never needs a phi.
- **Numbers are kind, bits and lanes** (choice 2 of the design). Signed or not is in the instruction: SPIR-V allows
  `OpSDiv` on its unsigned type, so `i64` and `u64` are one type and converting between them costs nothing.
- **Float arithmetic is strict** (`NoContraction`), unless the caller uses `relaxed` for that operation.
- **A wrong use is an `Error`**: a wrong type, a value from a closed region, a write to a read-only buffer, code after a
  `break`, a layout Vulkan refuses, a `bool` in a buffer, a constant index past an array's end, or more of something than
  SPIR-V's own limits allow (its section 2.17), such as 1,023 regions in each other. After an error, drop the function.
- **Ids are handed out in the order of the calls,** so the same calls give the same bytes.
- **`mark` ties code to its source.** The finished module lists byte offsets, as an artifact's source map wants them.

It writes SPIR-V 1.3, which every device with Vulkan 1.1 takes. There are no atomics, `switch`, maths functions, images,
subgroups or 64-bit addresses yet.

## The validator

`validate` reads the words back and checks them without knowing how they were made: the order of the parts, each id
defined once and before its use on every way there, types and layouts, what each memory may hold, and the structure of
regions, and SPIR-V's limits. It is meant to be stricter than SPIR-V, because the writer needs less: no phi, one way out of a
condition, no type declared twice, blocks in the order they run. Its time grows with the module's length. In debug builds `finish` runs it on every module. `text` prints a module as `spirv-dis --raw-id` does.

**`spirv-val` has checked the same bytes.** `tests/fixtures/spirv/verdicts.txt` lists the four kernels, one module as large
as the limits allow, and the mistakes put into them, each with the start of its SHA-256 and the verdict. A test fails when a
module's bytes change, until somebody asks `spirv-val` again. It takes minutes, more than `cargo nextest` lets a test have:

```bash
ROK_SPIRV_VAL=/path/to/spirv-val cargo test --test spirv spirv_val_agrees -- --ignored --nocapture
```

That also compares the two on modules made by random calls, and on those and the kernels with one to three random changes:
`spirv-val` has to accept whatever ours accepts. It changes no fixture: when it passes, copy `target/tmp/verdicts.txt`
over the old one.

RESULTS

## What SPIR-V asks of rok's MIR

Each row is a place where rok's rules and SPIR-V's don't meet by themselves, from the
[SPIR-V](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html) and
[Vulkan](https://docs.vulkan.org/spec/latest/) specifications as of 2026-12-21. The choices are those of
[design.md](design.md#designed-in-now-for-later-goals), and the MIR is [mir.md](mir.md)'s, as it is on `main`. Each row says
where it stands:

- **met**: the MIR has it already;
- **back end**: the MIR needs nothing, and the back end does the work;
- **open**: the MIR or the checker lacks something, named in the row. What to do is a proposal unless it says decided.

### Control flow

| MIR | SPIR-V | |
|---|---|---|
| `if`, `else`, `loop` are nested regions (choice 1) | Every condition and loop names the block where its ways meet again | **Met** |
| `loop` with `continue '0`, which goes to the loop's start. There is no region for a step | A loop has a `continuing` part, which may be empty | **Met.** `continue_`, and `end` makes an empty part. A `while` is `loop_`, then its `break '0 unless` |
| `break '0 unless %c` | No such branch out of a loop alone | **Back end:** `%c` turned round with `LogicalNot`, `if_`, `break_`, `end` |
| `break` and `continue` name their loop, any one around them | Only the innermost loop can be left or go on | **Back end.** The name is enough: the back end compares it with its stack of loops. For an outer one it sets a flag, breaks, and tests the flag after each `end` on the way out. Metal has no `goto` either, so both back ends need this once |
| `exit 1` and `on_exit`, a closure's `break` or `return` | A function gives one number or vector, and a call has one way back | **Back end,** where the closure is inlined, and a kernel can require that. The inlined body is a loop of one turn, and an exit is a flag and a `break_` |
| `if`s nest as deep as an `else if` chain is long, 100,000 in a test | 1,023 regions in each other, at most | **Back end:** `else { if … }` in a chain is written flat, as a loop of one turn in which each arm ends with a `break_`. An arm that leaves an outer loop then needs the flag above. Until that is written, the writer's `TooLarge` is an error for the user |
| Nothing comes after code that never goes on | A block ends at its branch | **Met** |
| `live` and `dead` say when a local begins and ends, and nothing reads one that may hold nothing | All locals are at the function's start, and one in a loop keeps its last value | **Met:** `local` when `live` comes, and `dead` is nothing. No phi is needed |
| A value is used once, in its region | It may be used until its region ends | **Met** |
| A function can call itself | Not allowed, through others neither | **Open:** the checker refuses it for whatever a `kernel fn` calls. `Body::callees` has what it needs |
| No barrier yet | Every work item of the group must reach the same one, or the behavior is undefined | **Open:** an operation, and a check that control flow there can't differ between work items. Which values differ can be worked out from the MIR as it is |

### Memory

| rok and its MIR | SPIR-V | |
|---|---|---|
| A place is a local and steps from it, never a number | A pointer is a variable and a path into it | **Met:** the steps are those of `access` |
| `ref p` gives a reference, which a local can hold | A pointer can't be stored, chosen by a condition or compared, and one into a buffer can't be passed to a function | **Back end,** with one rule that is **open:** the back end keeps, for each reference, the place it stands for, and uses that place instead. So in a kernel each local that holds a reference is written once, by one `ref`: `if c { &a } else { &b }` is an error that says why. Functions that take or return references are inlined |
| Every reference type has an address space, and `ref` takes it over from the place (choice 3) | Four matter: buffer, group, function, push constant. It is part of the pointer's type | **Met** within a body. **Open:** a function called with references into two spaces is two bodies, and an `Instance` has no place for that yet. Inlining avoids it |
| A slice is a pointer and a length | A buffer is bound at a multiple of up to 256 bytes, and a device needs to allow only 4 buffers in a kernel | **Back end** and runtime: a binding, a start and a length; the last two are push constants. The runtime binds from the aligned address below. More than 4 slices need a device that has more, or slices that share a buffer |
| **A kernel takes numbers and slices only** (decided) | A buffer can't hold an address, without a feature | **Open:** the checker refuses other parameters, and slices of anything with a reference or heap type in it |
| No size or offset is in the MIR. `Layouts::new(body, target)` gives them | Offsets and strides are written out for a buffer, and mustn't be for the group's memory or locals | **Met:** they come from `Layouts`. The back end makes two SPIR-V types of one rok type where both are needed |
| `copy`, `make` and `fill` work on whole structs and arrays | Nothing assigns between a type with offsets and one without | **Back end:** number by number, or in a loop for a long array |
| A vector of 3 or 4 | By default its alignment is that of 4 lanes. A struct of plain numbers in C layout is allowed as it is | **Open,** for `Layouts` when vectors come: those alignments on every target, or kernels need `scalarBlockLayout` |
| `bool` is a byte in memory | It has no size, and can't be in a buffer | **Back end:** `load` compares the byte with 0, and a write stores 0 or 1. The type and the place's address space say when |
| `u8`, `u16`, `f16`, when the checker has them | A feature each for storing and for computing | **Open:** names for both in `Target.features`. Without the first, writing a byte can't be done safely beside another work item, so it is an error that names the feature |
| `len` and `bounds` give a `u64` | 64-bit ints are a feature. An index is read as signed: a `u32` from 2^31 on is negative | **Back end:** the comparison is made in 64 bits, and in 32 only when the length is known to fit. A device without 64-bit ints isn't a target at first |
| A constant index past a fixed array's end is refused | Allowed, and undefined when it runs | **Met,** and the writer and `validate` refuse it too |
| Memory always has a value | The group's memory starts with anything | **Open,** with the group's memory itself: a write first, or a loop at the kernel's start that clears it. Vulkan 1.3 has a feature for it |
| `&mut` is the only way to its data | Two bindings are assumed not to overlap | **Met** by the borrow rules. The runtime must check that two slices of one buffer don't overlap |

### Errors in a kernel

**The owner's rule** (2026-12-21): "don't check in release builds for maximum throughput, but do check and be able to step
through debugger". In the table, that it covers division and conversion too, which stop a CPU's release build, is our reading
of it. One thing is still open: whether a release kernel checks its bounds waits for a measurement,
"Measure first, then decide", which #46 takes on Metal. On a CPU a kernel follows the rules for any function.

| | A dev build's kernel | A release build's kernel |
|---|---|---|
| Overflow | Checked | Wraps, as `OpIAdd`, `OpISub` and `OpIMul` do |
| A shift by the width or more | Checked | The remainder, as in the MIR: `amount & (bits - 1)`. SPIR-V alone gives poison |
| Dividing by zero | Checked | Not checked, but see below |
| `checked_convert` | Checked | Keeps the low bits |
| Index out of bounds | Checked | **Not decided** |

**Unchecked mustn't mean undefined.** The MIR promises that a wrapping operation never is, and in SPIR-V one undefined
operation makes the whole run undefined. Dividing by zero, and the smallest int by -1, are. *Proposed:* a release kernel
divides by 1 in both cases, a comparison and an `OpSelect` that report nothing. For the smallest int by -1 that
is just what wrapping gives, for `div` as for `rem`. On a CPU, dividing by zero stops a release build too; in a
kernel it would give the number itself. `rem` of negative numbers is written `a - (a / b) * b`, since `OpSRem` gives poison
for them unless the device has `maintenance8`. A float that fits no int is undefined as well, so it needs a comparison in
both builds.

**A dev build's checks have nothing to stop with.** SPIR-V can end a fragment's work item but not a compute one, and a work
item that returns while others wait at a barrier leaves them waiting. *Proposed:*

- A check that fails writes to a small fault buffer, by an atomic compare-and-swap that only the first one wins: which
  check it was, the work item, and the numbers. The work item goes on with a number that does no harm: the wrapped result, or
  0 for an index. When the dispatch is done, the host sees the fault and stops the program with its line.
- **That fits the MIR as it is.** `checked_` operations are one instruction each, with their node. `bounds` is an operation of its
  own, and here it may be: it gives 0 instead of the bad index, so the access after it is inside. It needs a buffer to have
  room for one element even when its slice is empty, which the runtime can see to. The write to element 0 is wrong, but the
  program stops.
- Every loop that could then run for ever tests the fault flag.
- **Stepping** is done on the CPU: a `kernel fn` is ordinary rok, and the fault buffer names the work item to run there, with
  its group if it uses barriers. Stepping on the device itself isn't proposed.

**What a release build's bounds could be,** and what each needs:

| | SPIR-V | MIR |
|---|---|---|
| No check | Undefined out of bounds. Vulkan's `robustBufferAccess` keeps such an access inside the buffer's memory, but not the group's or a local's | Nothing: `bounds` gives its index on |
| The access is skipped, and a read gives 0 | A condition around the access. `robustBufferAccess2` does it for buffers, where the device has it, and reports nothing | **Not there.** The access has lost its `bounds` once the index is in a local, as in `a[i] += 1`; mir.md lists it under "Not yet". The place has to say that its index may be out of bounds |
| The index is moved inside | One minimum: `min(i, len - 1)` | Nothing: `bounds` gives the smaller one |

So the MIR has to change only if the choice is to skip.

### Floats

Strict IEEE is the rule (choice 4). The MIR has no floats yet. This is how near Vulkan gets:

| rok | Vulkan | Proposal |
|---|---|---|
| Add, subtract, multiply: exact rounding | The same for 32 bits, but in either direction, and not fused only with `NoContraction` | Always `NoContraction`; ask for `RoundingModeRTE` where the device has it |
| NaN, infinity and -0 behave | Only with `SignedZeroInfNanPreserve` | Ask for it. A device without it isn't a target for strict kernels |
| The smallest numbers aren't flushed to 0 | Only with `DenormPreserve`, which a device may lack | Document it. A device that lacks it is still a target |
| Division, square root | Up to 2.5 units in the last place, and more | Document the error. A correct version in rok's own maths can come later, written out in ordinary operations |
| `sin`, `exp` and the like | Error bounds of their own, wide ones | rok's own maths, the same code as on the CPU, so that results agree |
| Fused multiply-add is explicit and always fused | GLSL's `Fma` needn't be fused. `OpFmaKHR` is, but is a new extension | Use `OpFmaKHR` where there is one, else an error. Never the first |
| `!=` is true for NaN | There are two; `OpFUnordNotEqual` is the right one | The writer has only that one |
| "May reorder" is a flag on an operation | `NoContraction` is a mark on an operation | Fits |

### Artifacts

| rok | Vulkan | Proposal |
|---|---|---|
| An artifact is one definition (choice 5), and calls are relocations | A module holds everything the kernel calls. Nothing is linked later | A kernel's artifact is the kernel with its callees. So its cache key (choice 6) needs the hash of every function it reaches, not only its own. The MIR stays cached per definition, and `Body::callees` says what to follow |
| `Artifact` has a prologue, epilogues, a frame size | None | A new `ArtifactKind::Spirv`, for which `Artifacts::push` asks for bindings and no frame |
| `Binding` is a parameter, a slot and whether it is written | A set, a binding, and push constants with offsets | `Binding` also needs the kind (buffer, or push constant at an offset) and the size of a work group beside it |
| Constant data is an artifact of its own | A module can't point at it | Small arrays become constants in the module; the writer has only numbers and vectors yet |
| `Target.features` (choice 7) | Capabilities, limits, and float rules per width | The bits need names. Limits (push constants from 128 bytes, group memory from 16 KiB, groups from 128 work items) are part of the target too |

**What is left to ask of the MIR:** nothing that has to change before a first kernel. A mark for a skipped access, if the
measurement leads there; a barrier, the group's memory and which work item this is, as operations and types of their own; and
an address space in `Instance`, if functions with references aren't inlined.

## Running and checking it

Nothing here is installed by this repository, and CI has none of it yet.

### `spirv-val` in CI

It is Apache-2.0, from Khronos's [SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools), whose releases hold no
binaries. **Decided: a tinkworks release of it**, built from a tag, in the shape of repo-rules and lock-rules. `ci/tools.txt`
and `ci/tools.sha256` pin its version and SHA-256, and `scripts/pinned-binary.sh` fetches it, for macOS too. It
needs a small repository with a release workflow, which doesn't exist yet. Ubuntu's own package and a build in the job were the
other two ways.

Until then `verdicts.txt` keeps the answers. When it runs in CI, that file and its test can go.

### A Vulkan device

| | On a Mac | In CI, on Linux |
|---|---|---|
| Driver | [MoltenVK](https://github.com/KhronosGroup/MoltenVK) 1.4.2, on Metal. Needs macOS 12 | lavapipe, Mesa's Vulkan on the CPU |
| License | Apache-2.0 | MIT, with LLVM under Apache-2.0 with exceptions |
| Size | `MoltenVK-macos.tar`, 59.6 MB | [gfx-rs/ci-build](https://github.com/gfx-rs/ci-build)'s `mesa-26.2.6-linux-x86_64.tar.xz`, 8.2 MB. Ubuntu's `mesa-vulkan-drivers` is 18.9 MB, before LLVM and the X11 libraries it needs |
| SHA-256 | `f95765a6229cb7b915990a2890ce12ebe36a730b021545d3d52ae69ce4c4024e` | `334ebc6c9ca5c5659f36536e987fe64d741cef750b64a17080a27b4646257460` |

Both are GitHub releases, so a pin is a version and that hash. A test loads the driver by its path, so neither the
Vulkan loader nor an SDK is needed on a Mac; on Linux the driver's own library can be loaded the same way, which is
still to be tried.

**What a test needs besides:** calls into a C library, so `unsafe`, which this repository forbids. Two ways: a small
program of its own outside the crate, or rok's own Vulkan runtime (the second half of #47), written in rok. Until one
exists, running stays by hand. lavapipe shows that results are right, not that they are fast, and it is one more reader
of SPIR-V, not a GPU: real devices need a machine of their own.

**The three kernels have run once, by hand.** On 2026-12-22, 00:26 UTC, on an Apple M3 Max with macOS 26.6.2, a throwaway
program gave `add`, `find` and `sum` to a MoltenVK that was on the machine already (1.2.7, Vulkan 1.2). All
three gave what the same sums on the CPU give, `add` bit for bit on 150 pairs of `f32`. That program isn't in the
repository. The device said of itself:

| | |
|---|---|
| Keeps for `f32` | NaN, infinity and -0: yes. The smallest numbers: no. Rounding to even on request: no |
| Has | `i8`, `i16`, `i64` and `f16`, bytes in buffers, `scalarBlockLayout`, `bufferDeviceAddress`. No `f64`, no `robustBufferAccess2` |
| Limits | 31 buffers in a kernel, bound at multiples of 16 bytes; 4,096 bytes of push constants; 32 KiB of group memory; 1,024 work items in a group |

So on this driver a kernel can't ask for all of IEEE's rules, and there is no `f64` at all.
