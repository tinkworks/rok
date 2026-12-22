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

`validate` reads the words back, without knowing how they were made. It takes what the writer writes and little else, so it
refuses many modules that are valid: those with a phi, with the same struct declared twice, or with blocks in another
order than they run. It checks:

- the parts and their order, and that each id is defined once, and before its use on every way there;
- the types that instructions take and give, how a buffer's content is laid out, and what each memory may hold;
- that branches keep to the structure of regions, that no function calls itself, and that none calls the kernel;
- the capabilities and extensions, and that the kernel lists its inputs, one for each built-in value;
- SPIR-V's own limits (its section 2.17) for what the writer uses: ids below 4,194,303, 65,535 variables outside functions and
  524,287 in one, 255 parameters, 255 steps of an access, 16,383 fields, 255 structs and 1,023 regions in each other, and
  a name of 65,535 bytes. The writer gives an error, `TooLarge`, for more than any of these.

**It doesn't check,** and a module that it accepts can still fail for one of these:

- **the device's limits:** the size of a work group, of its memory and of push constants, how many buffers, and which float rule it
  keeps for which width. The writer doesn't know them either;
- **what goes wrong only when it runs:** an index past the end that isn't a constant, dividing by zero, too wide a shift, a float
  that fits no int, memory read before it is written, two items writing to one place, a barrier that not every item of the
  group reaches, and a loop without end;
- **rules that nobody has noticed are missing.** It is code of our own, and `spirv-val` is the judge: next section.

Its time grows with the module's length. In debug builds `finish` runs it on every module. `text` prints a module as
`spirv-dis --raw-id` does.

| | 40,000 | 160,000 |
|---|---|---|
| `continue`s in one loop | 38 ms | 184 ms |
| Empty functions, and as many constants | 32 ms | 137 ms |
| Loops after each other | 112 ms | 530 ms |

An Apple M3 Max, 2026-12-22, 11:33 UTC, 15-minute load 15, once each, in a release build, with a throwaway test that wrote these modules.

### Compared with `spirv-val`

`tests/fixtures/spirv/verdicts.txt` lists the four kernels, a module as large as four of the limits allow, and the mistakes put
into them, each with the start of its SHA-256 and the verdict that `spirv-val` has to give. A test fails when a module's
bytes change, until somebody asks `spirv-val` again. That takes minutes, more than `cargo nextest` lets a test have:

```bash
ROK_SPIRV_VAL=/path/to/spirv-val cargo test --release --test spirv spirv_val_agrees -- --ignored --nocapture
```

It also compares the two on modules made by random calls, and on those and the kernels with one to three random changes:
`spirv-val` has to accept whatever ours accepts. It changes no fixture: when it passes, copy `target/tmp/verdicts.txt`
over the old one.

On 2026-12-22, from 11:40 to 11:49 UTC, on an Apple M3 Max with a 1-minute load of 12 to 18 from other builds, against
SPIRV-Tools 2026.5, the library inside Homebrew's shaderc 2026.5 behind a small C program, for `vulkan1.1`:

- That command passed: the 5 modules, the 30 mistakes, more than 900 modules of random calls, and 15,613 different damaged modules
  that ours accepts, out of 2 million tries.
- With other random numbers and 8 million tries, 39,837 more, and none that `spirv-val` refuses.

Version 2022.4, from the Android NDK r29, was asked about the 35 fixed modules only. It agrees but for "two inputs for one built-in
value", a rule that it doesn't have. The text of the four kernels is byte for byte what its
`spirv-dis --raw-id --no-header --no-indent` prints.

`spirv-val` itself is slow on deep modules: 1,022 loops in each other weren't done after 15 s, so that depth was compared only for
conditions with a loop at every eighth, and for 512 loops, each in the last one's `continuing` part.

## What SPIR-V asks of rok's MIR

Each row is a place where rok's rules and SPIR-V's don't meet by themselves, from the
[SPIR-V](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html) and
[Vulkan](https://docs.vulkan.org/spec/latest/) specifications as of 2026-12-21. The choices are those of
[design.md](design.md#designed-in-now-for-later-goals), the MIR is [mir.md](mir.md)'s, and what a kernel is and does when
something goes wrong is [gpu.md](gpu.md)'s, whose rules are cited by number. None of the three is repeated here in full. Each
row says where it stands:

- **met**: the MIR has it already;
- **back end**: the MIR needs nothing, and the back end does the work;
- **checker**: gpu.md has the rule that keeps it out of a kernel, and the check isn't built yet;
- **open**: something is missing or not decided, named in the row. What to do is our proposal.

### Control flow

| MIR | SPIR-V | |
|---|---|---|
| `if`, `else`, `loop` are nested regions (choice 1) | Every condition and loop names the block where its ways meet again | **Met** |
| `loop` with `continue '0`, which goes to the loop's start. There is no region for a step | A loop has a `continuing` part, which may be empty | **Met.** `continue_`, and `end` makes an empty part. A `while` is `loop_`, then its `break '0 unless` |
| `break '0 unless %c` | No such branch out of a loop alone | **Back end:** `%c` turned round with `LogicalNot`, `if_`, `break_`, `end` |
| `break` and `continue` name their loop, any one around them | Only the innermost loop can be left or go on | **Back end.** The name is enough: the back end compares it with its stack of loops. For an outer one it sets a flag, breaks, and tests the flag after each `end` on the way out. Metal has no `goto` either, so both back ends need this once |
| `exit 1` and `on_exit`, a closure's `break` or `return`, and later `throw` | A call has one way back | **Back end,** where the function with the exits is inlined, and a kernel can require that. The inlined body is a loop of one turn, and an exit is a flag and a `break_` |
| `if`s nest as deep as an `else if` chain is long, 100,000 in a test | 1,023 regions in each other, at most | **Back end:** `else { if … }` in a chain is written flat, as a loop of one turn in which each arm ends with a `break_`. An arm that leaves an outer loop then needs the flag above. Until that is written, the writer's `TooLarge` is an error for the user |
| Nothing comes after code that never goes on | A block ends at its branch | **Met** |
| `live` and `dead` say when a local begins and ends, and nothing reads one that may hold nothing | All locals are at the function's start, and one in a loop keeps its last value | **Met:** `local` when `live` comes, and `dead` is nothing. No phi is needed |
| A value is used once, in its region | It may be used until its region ends | **Met** |
| A function can call itself | Not allowed, through others neither | **Checker:** rule 7. `Body::callees` has what it needs |
| No barrier | Every work item of the group must reach the same one, or the behavior is undefined | **Nothing to do at first:** kernels have none. gpu.md's proposal for groups, `group.each`, has no `barrier()` for the program to call, so the compiler puts them where every item comes by |

### Memory

| rok and its MIR | SPIR-V | |
|---|---|---|
| A place is a local and steps from it, never a number | A pointer is a variable and a path into it | **Met:** the steps are those of `access` |
| `ref p` gives a reference, which a local can hold | A pointer can't be stored, chosen by a condition or compared, and one into a buffer can't be passed to a function | **Back end,** which keeps, for each reference, the place it stands for, and uses that place instead. Functions that take or return references are inlined. **Checker:** rule 10 refuses a reference that a condition chooses |
| Every reference type has an address space, and `ref` takes it over from the place (choice 3) | Four matter: buffer, group, function, push constant. It is part of the pointer's type | **Met** within a body. **Open:** a function called with references into two spaces is two bodies, and an `Instance` has no place for that yet. Inlining avoids it |
| The first parameter is the item's number, an `i64` | `GlobalInvocationId`, three numbers of 32 bits. A device needs to allow only 65,535 groups in each direction, of 128 items | **Back end** and runtime: more items than that are spread over a second direction, and the kernel puts its number together. Its group's size rarely divides `over`, so an item past the end returns at once |
| `x: &[f32]` is a pointer and a length | A buffer is bound at a multiple of up to 256 bytes, and a device needs to allow only 4 buffers in a kernel | **Back end** and runtime: a binding, and the length as a push constant. `ArrayLength` can't give it, since a buffer may have spare elements (rule 18). The notes below take one of the 4 |
| `y: &mut f32` or `&mut [f32; 16]`, the item's own part of a buffer (rule 4) | | **Back end:** the place that this reference stands for is the buffer and `at` times the part's length |
| Parameters are numbers, `bool`s, slices and the item's part (rule 3) | A buffer can't hold an address, without a feature | **Checker:** rule 3 |
| No size or offset is in the MIR. `Layouts::new(body, target)` gives them | Offsets and strides are written out for a buffer, and mustn't be for the group's memory or locals | **Met:** they come from `Layouts`. The back end makes two SPIR-V types of one rok type where both are needed |
| `copy`, `make` and `fill` work on whole structs and arrays | Nothing assigns between a type with offsets and one without | **Back end:** number by number, or in a loop for a long array |
| A vector of 3 or 4 | By default its alignment is that of 4 lanes. A struct of plain numbers in C layout is allowed as it is | **Open,** for `Layouts` when vectors come: those alignments on every target, as gpu.md asks for Metal, or kernels need `scalarBlockLayout` |
| `bool` is a byte in memory | It has no size, and can't be in a buffer | **Back end:** `load` compares the byte with 0, and a write stores 0 or 1. The type and the place's address space say when |
| `u8`, `u16`, `f16`, when the checker has them | A feature each for storing and for computing | **Open:** names for both in `Target.features`. Without the first, writing a byte can't be done safely beside another work item, so it is an error that names the feature |
| `len` and `bounds` give a `u64` | 64-bit ints are a feature. An index is read as signed: a `u32` from 2^31 on is negative | **Back end:** 32 bits where the check before the start found that every number fits (gpu.md, "How positions are checked"), else 64. A device without 64-bit ints isn't a target at first |
| A constant index past a fixed array's end is refused | Allowed, and undefined when it runs | **Met,** and the writer and `validate` refuse it too |
| Memory always has a value | The group's memory starts with anything | **Open,** with the group's memory itself: a write first, or a loop at the kernel's start that clears it. Vulkan 1.3 has a feature for it |
| `&mut` is the only way to its data | Two bindings are assumed not to overlap | **Met** by the borrow rules, since `run` takes whole buffers |

### Errors in a kernel

What happens is in gpu.md's rules 16 to 19. The owner's part of it, of 2026-12-21 and 2026-12-22: a dev build
checks everything the CPU does. A release build checks positions, and the program stops and names the line when it next waits; overflow
wraps; dividing by zero and conversions aren't checked, "for maximum throughput". Which numbers come out instead is our choice, made there. gpu.md doesn't
name an int that doesn't fit another int type yet; the nearest one is this page's proposal.

**Unchecked mustn't mean undefined.** In SPIR-V one undefined operation makes the whole run undefined, and each of these
is undefined, or not what rok says, if it is written as one instruction. So a back end writes, in both builds:

| | The number that comes out | In SPIR-V | Noted in |
|---|---|---|---|
| Overflow | the wrapped one | `IAdd`, `ISub`, `IMul`, `SNegate` as they are | dev builds |
| A shift by the width or more | by the count's low bits | `amount & (bits - 1)` first | dev builds |
| Dividing by zero, `/` and `%` | 0 | `d` is 1 where `b` is 0, by `Select`; then `a / d`, and a second `Select` that puts 0. `%` is `a - (a / d) * d`, which is 0 already | dev builds |
| The smallest int by -1 | itself, and 0 for `%` | `d` is 1 here too, and nothing else is needed | dev builds |
| A float that fits no int | the nearest that fits, and 0 for NaN | The float is moved between the int's ends, and NaN to 0, before `ConvertFToS`, for that is where it is undefined: a comparison and a `Select` each | dev builds |
| `checked_convert` of an int that doesn't fit | the nearest that fits | The same on the int, without NaN, then `SConvert` or `UConvert` | dev builds |
| `bounds i, n` past the end | the nearest index | A comparison and a `Select` for each end | both builds |

- `%` isn't `SRem`, which gives an undefined number for negative ones unless the device has `maintenance8`.
- **Checking a multiplication** costs the most: in 32 bits by doing it in 64, in 64 bits by dividing back or in halves. Only a
  dev build does.

**The notes.** SPIR-V can't stop a compute kernel's program, only return from one item. So each check has a `u32` in one buffer more, which
the runtime sets to the largest one. An item keeps the first check that failed in a local. On its way out it lowers that check's
number to its own, with `OpAtomicUMin`, which every Vulkan device has for 32 bits in a buffer. The host finds the lowest item in
it (rule 19). **The writer has no atomics yet,** so it can't write a note.

- **That fits the MIR as it is.** `checked_` operations are one instruction each, with their node, which is what the check's
  number stands for. `bounds` is an operation of its own, and here it may be: it gives an index that is right, so the access after it is
  inside. mir.md lists a skipped access under "Not yet"; with the nearest index nobody needs it.
- An empty slice has no nearest index. The runtime binds it to memory with room for an element (rule 18), and the index is 0.
- A loop that isn't a plain count also tests that local, or it might never end (rule 18).
- **Stepping** is done on the CPU, which runs the item again.

Vulkan's `robustBufferAccess` isn't a way to do this: it reports nothing, and doesn't cover the group's memory or a local.

### Floats

The rules are the CPU's ([numbers.md](numbers.md), and gpu.md's rules 20 to 24). The MIR has no floats yet. This is how near Vulkan
gets, and the last column is our proposal:

| rok | Vulkan | Proposal |
|---|---|---|
| Add, subtract, multiply: exact rounding | The same for 32 bits, but in either direction, and not fused only with `NoContraction` | Always `NoContraction`; ask for `RoundingModeRTE` where the device has it |
| NaN, infinity and -0 behave | Only with `SignedZeroInfNanPreserve` | Ask for it. A device without it isn't a target for strict kernels |
| The smallest numbers aren't flushed to 0 | Only with `DenormPreserve`, which a device may lack | Ask for it where there is one. Without it Vulkan is where Metal is, and numbers.md asks the owner what to say then |
| Division, square root | Up to 2.5 units in the last place, and more | Metal gave the CPU's bits here on the one GPU tried and Vulkan promises none, so rok's own, written out in ordinary operations, or a documented error. To be measured first |
| `sin`, `exp` and the like | Error bounds of their own, wide ones | rok's own, the same code as on the CPU (the owner's rule), so that results agree |
| Fused multiply-add is explicit and always fused | GLSL's `Fma` needn't be fused. `OpFmaKHR` is, but is a new extension | Use `OpFmaKHR` where there is one, else an error. Never the first. `dot` and the matrix multiply are defined with it |
| `!=` is true for NaN | There are two; `OpFUnordNotEqual` is the right one | The writer has only that one |
| "May reorder" is a flag on an operation | `NoContraction` is a mark on an operation | Fits |

### Artifacts

| rok | Vulkan | Proposal |
|---|---|---|
| An artifact is one definition (choice 5), and calls are relocations | A module holds everything the kernel calls. Nothing is linked later | As for Metal: a kernel's artifact is the kernel with its callees, and its cache key (choice 6) has the hash of each. The MIR stays cached per definition, and `Body::callees` says what to follow |
| A kernel has forms: dev, unchecked, checked with 32-bit or 64-bit positions | A module each | The form is in the key, as for Metal |
| `Artifact` has a prologue, epilogues, a frame size | None | A new `ArtifactKind::Spirv`, for which `Artifacts::push` asks for bindings and no frame |
| `Binding` is a parameter, a slot and whether it is written | A set, a binding, and push constants with offsets | `Binding` also needs the kind (buffer, or push constant at an offset) and the size of a work group beside it |
| Constant data is an artifact of its own | A module can't point at it | Small arrays become constants in the module; the writer has only numbers and vectors yet |
| `Target.features` (choice 7) | Capabilities, limits, and float rules per width | The bits need names. Limits (push constants from 128 bytes, group memory from 16 KiB, groups from 128 work items) are part of the target too |

**What is left to ask of the MIR:** floats, which it lacks for every back end, and nothing else before a first kernel. Later, with
groups: their memory and which item of the group this is. And an address space in `Instance`, if functions with references aren't inlined.

## Running and checking it

Nothing here is installed by this repository, and CI has none of it yet.

### `spirv-val` in CI

It is Apache-2.0, from Khronos's [SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools), whose releases hold no
binaries. `ubuntu-latest` is Ubuntu 26.04, which packages version 2026.1. **Open, for the owner:** three ways,
each pinned by a SHA-256:

| Way | Size | For and against |
|---|---|---|
| Ubuntu's package `spirv-tools_2026.1-1_amd64.deb`, `24e972ed4f2e92ada6f64b32ff40550fda02038385656736af871ca3dcb2b867` | 2.9 MB | Nothing to build. Unpacked with `dpkg-deb -x`, not installed. `scripts/pinned-binary.sh` can't fetch it: it knows GitHub releases of one shape. Ubuntu removes old versions, so the address must be one that keeps them |
| A tinkworks release of `spirv-val`, built from a tag, in the shape of repo-rules and lock-rules | not measured | **Recommended.** `ci/tools.txt` and `ci/tools.sha256` pin it and the same script fetches it, for macOS too. It needs a small repository with a release workflow, and bumps |
| Built in the job from a pinned commit, and cached | not measured | Nothing to host, but C++ and CMake in a job that has neither |

Until then `verdicts.txt` keeps the answers. When it runs in CI, that file and its test can go.

### A Vulkan device

| | On a Mac | In CI, on Linux |
|---|---|---|
| Driver | [MoltenVK](https://github.com/KhronosGroup/MoltenVK) 1.4.2, on Metal. Needs macOS 12 | lavapipe, Mesa's Vulkan on the CPU |
| License | Apache-2.0 | MIT, with LLVM under Apache-2.0 with exceptions |
| Size | `MoltenVK-macos.tar`, 59.6 MB | [gfx-rs/ci-build](https://github.com/gfx-rs/ci-build)'s `build31`, `mesa-26.2.6-linux-x86_64.tar.xz`, 8.2 MB. Ubuntu's `mesa-vulkan-drivers` is 18.9 MB, before LLVM and the X11 libraries it needs |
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
