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
- **Regions open and close** as in the MIR: `if_`, `else_`, `loop_`, `continuing`, `break_`, `continue_`, `return_` and
  `end`. The writer makes the blocks, their merges and their branches.
- **A value is visible until its region ends.** What changes goes in a `local`. So the writer never needs a phi.
- **Numbers are kind, bits and lanes** (choice 2 of the design). Signed or not is in the instruction: SPIR-V allows
  `OpSDiv` on its unsigned type, so `i64` and `u64` are one type and converting between them costs nothing.
- **Float arithmetic is strict** (`NoContraction`), unless the caller uses `relaxed` for that operation.
- **A wrong use is an `Error`**: a wrong type, a value from a closed region, a write to a read-only buffer, code after a
  `break`, a layout Vulkan refuses, a `bool` in a buffer. After an error, drop the function.
- **Ids are handed out in the order of the calls,** so the same calls give the same bytes.
- **`mark` ties code to its source.** The finished module lists byte offsets, as an artifact's source map wants them.

It writes SPIR-V 1.3, which every device with Vulkan 1.1 takes. There are no atomics, `switch`, maths functions, images,
subgroups or 64-bit addresses yet.

## The validator

`validate` reads the words back and checks them without knowing how they were made: the order of the parts, each id
defined once and before its use on every way there, types and layouts, what each memory may hold, and the structure of
regions. It is stricter than SPIR-V, because the writer needs less: no phi, one way out of a condition, no type
declared twice. In debug builds `finish` runs it on every module. `text` prints a module as `spirv-dis --raw-id` does.

**`spirv-val` has checked the same bytes.** `tests/fixtures/spirv/verdicts.txt` lists the four modules and the
mistakes put into them, each with the start of its SHA-256 and the verdict. A test fails when a module's
bytes change, until somebody asks `spirv-val` again:

```bash
ROK_SPIRV_VAL=/path/to/spirv-val cargo nextest run --test spirv --run-ignored only
```

That also compares the two on modules made by random calls and on kernels with random damage: `spirv-val` has to
accept whatever ours accepts. It changes no fixture: when it passes, copy `target/tmp/verdicts.txt` over the old one.

On 2026-12-22, 00:33 UTC, on an Apple M3 Max, that command passed with two versions of SPIRV-Tools: v2022.4, from the
Android NDK r29, and v2026.5, the library inside Homebrew's shaderc 2026.5 behind a small C program, both for
`vulkan1.1`. They agreed with ours on the 4 modules, the 23 mistakes, every module that 1,500 series of random calls gave
(over 900), and the 2,064 of 50,000 damaged kernels that ours accepts. The text of the four modules is byte for byte
what v2022.4's `spirv-dis --raw-id --no-header --no-indent` prints.

## What SPIR-V asks of rok's MIR

Each row is a place where rok's rules and SPIR-V's don't meet by themselves, from the
[SPIR-V](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html) and
[Vulkan](https://docs.vulkan.org/spec/latest/) specifications as of 2026-12-21. The choices are those of
[design.md](design.md#designed-in-now-for-later-goals). **All of it is a proposal**; the ones that a user would notice
are marked *owner*.

### Control flow

| rok | SPIR-V | Proposal |
|---|---|---|
| Nested regions (choice 1) | Every condition and loop names the block where its ways meet again | Fits as it is. The MIR needs nothing more |
| `continue` runs a loop's step, as in `for` | A loop has one `continuing` part. It sees nothing the body made, and can't break or return | The MIR keeps that part as a region of its own, apart from the body |
| `break` or `return` out of a closure, so out of two loops at once (choice 1) | Only the innermost loop can be left. A `return` can leave all | A pass before the GPU back ends sets a flag, breaks, and tests the flag after the inner loop. Metal has no `goto` either, so both use it. An exit in the MIR says how many loops it leaves |
| Code after a `return` is allowed | A block ends at its branch | The MIR drops it, or marks it dead |
| Locals can be declared anywhere | They are all at the function's start, and one in a loop keeps its last value | The MIR says where a local begins, and gives it a value there. No phi: devices do that themselves |
| Recursion | Not allowed, through others neither | The checker refuses it for whatever a `kernel fn` calls |
| `barrier()` (not in the language yet) | Every work item of the group must reach the same one, or the behavior is undefined | The checker allows it only where control flow can't differ between work items. So the MIR has to know which values differ: "uniform" is a property worked out like a type |

### Memory

| rok | SPIR-V | Proposal |
|---|---|---|
| A reference is an address | A pointer is a variable and a path into it. It can't be stored, chosen by a condition, or compared, and one into a buffer can't be passed to a function | In the MIR a place is a base and steps (field, index), never a computed number. Second-class borrows already keep references out of structs. A function that takes or returns one is inlined in a kernel |
| `if c { &a } else { &b }` | Not possible | Refused in a kernel, with an error that says why |
| An address space on each pointer, inferred (choice 3) | Four that matter: buffer, group, function, push constant. It is part of the pointer's type | Fits. A function used with two of them is two instances, so the space is one of the instance's arguments in the cache key |
| A slice is a pointer and a length | A buffer is bound at a multiple of up to 256 bytes, and a device needs to allow only 4 buffers in a kernel | A slice parameter is a binding, a start and a length; the last two are push constants. The runtime binds from the aligned address below. More than 4 slices need a device that has more, or slices that share a buffer |
| A struct can hold a `Box` or `Vec` | A buffer can't hold an address, without a feature (`bufferDeviceAddress`) | *Owner:* a kernel takes numbers, and slices of types with no pointer in them. Anything else is an error at the `kernel fn`. Addresses may come later |
| One layout per type | Offsets and strides are written out for a buffer, and mustn't be for the group's memory or locals. So one rok type is two SPIR-V types | The MIR gives offset, stride, size and alignment for every type, from one layout per target, the CPU's own. The back end makes the second type. Structs are copied field by field: there is no assignment between the two |
| A vector of 3 or 4 | By default its alignment is that of 4 lanes. Any struct of plain numbers in C layout is allowed as it is | rok gives its vector types those alignments on every target, or kernels need `scalarBlockLayout` |
| `bool` is a byte | It has no size, and can't be in a buffer | A byte in memory: load it and compare with 0, store 0 or 1. The MIR keeps "`bool` in memory" and "`bool` as a value" apart |
| `u8`, `u16`, `f16` | A feature each for storing and for computing | Both come from the `Target`'s features. Without the first, reading a byte is a shift and a mask of a word; writing one can't be done safely beside another work item, so it is an error that names the feature |
| `len()` and indices have 64 bits | 64-bit ints are a feature. An index is read as signed: a `u32` from 2^31 on is negative | Check the bounds in 64 bits, or in 32 when the length is known to fit, and index only after that. A binding is at most 4 GiB, so what passes fits in 32 bits for elements of 2 bytes or more |
| Memory always has a value | The group's memory starts with anything | The checker asks for a write first, or the kernel starts with a loop that clears it. Vulkan 1.3 has a feature for it |
| `&mut` is the only way to its data | Two bindings are assumed not to overlap | Fits: the borrow rules promise the same. The runtime must check that two slices of one buffer don't overlap |

### Errors in a kernel

A CPU kernel aborts. **A GPU has nothing like it:** SPIR-V can end a fragment's work item but not a compute one, and a
work item that returns while others wait at a barrier leaves them waiting. So "stop" has to be built from ordinary code.

| rok | SPIR-V | Proposal |
|---|---|---|
| Out of bounds: skipped, and the first one reported with its line (decided) | Undefined. Vulkan's `robustBufferAccess2` skips writes and reads zeros, but reports nothing, and covers no group memory or locals | The MIR has a checked access with a source position, not a compare and a branch to `abort`. The back end writes a condition around it, and in the other branch an atomic compare-and-swap into a small fault buffer that only the first one wins: which check it was, the work item and the index. The host finds the line in the source map. A skipped read gives zero |
| Overflow, division by zero, a shift by the width: "always stop the program" | Overflow wraps. The others are undefined, which makes the whole run undefined | *Owner*, see below. In the MIR they are checked operations with a source position, like the accesses |
| `i64::MIN / -1` | Undefined | Part of the same check |
| `%` on negative numbers | Poison, unless the device has `maintenance8` | Write `a - (a / b) * b`, which is defined after the check |
| A float to an int that has no such value | Undefined | Compare first, always. The MIR's conversion says stop, wrap or clamp, as the language does |

**What a stop does on a GPU is open.** The options:

1. **Report and go on, then stop the program (recommended).** The first fault goes into the fault buffer. The
   work item goes on with a harmless value: the wrapped number, or 0 for a division. When the dispatch is done, the host
   sees the fault and aborts with its line. The rule holds for the program: nothing uses the wrong results. Every loop
   that could then run for ever has to test the fault flag, and other kernels in the same submission still run.
2. **Skip and report, as for an access.** The same code, but the program goes on. Then overflow means something
   else on a GPU than on the CPU.
3. **No checks in kernels.** The fastest, and the opposite of the rule.

What the checks cost is to be measured, on a real kernel, before the choice is final. A multiplication is the dear one:
32 bits need a 64-bit product or `OpUMulExtended`.

### Floats

Strict IEEE is the rule (choice 4). This is how near Vulkan gets:

| rok | Vulkan | Proposal |
|---|---|---|
| Add, subtract, multiply: exact rounding | The same for 32 bits, but in either direction, and not fused only with `NoContraction` | Always `NoContraction`; ask for `RoundingModeRTE` where the device has it |
| NaN, infinity and -0 behave | Only with `SignedZeroInfNanPreserve` | Ask for it. A device without it isn't a target for strict kernels |
| The smallest numbers aren't flushed to 0 | Only with `DenormPreserve`, which a device may lack | *Owner:* document it, or refuse such devices. Proposed: document, and `rok explain` lists what the device keeps |
| Division, square root | Up to 2.5 units in the last place, and more | Document the error. A correct version in rok's own maths can come later, written out in ordinary operations |
| `sin`, `exp` and the like | Error bounds of their own, wide ones | rok's own maths, the same code as on the CPU, so that results agree |
| Fused multiply-add is explicit and always fused | GLSL's `Fma` needn't be fused. `OpFmaKHR` is, but is a new extension | Use `OpFmaKHR` where there is one, else an error. Never the first |
| `!=` is true for NaN | There are two; `OpFUnordNotEqual` is the right one | The writer has only that one |
| "May reorder" is a flag on an operation | `NoContraction` is a mark on an operation | Fits |

### Artifacts

| rok | Vulkan | Proposal |
|---|---|---|
| An artifact is one definition (choice 5), and calls are relocations | A module holds everything the kernel calls. Nothing is linked later | A kernel's artifact is the kernel with its callees. So its cache key (choice 6) needs the hash of every function it reaches, not only its own. The MIR stays cached per definition |
| `Artifact` has a prologue, epilogues, a frame size | None | A new `ArtifactKind::Spirv`, for which `Artifacts::push` asks for bindings and no frame |
| `Binding` is a parameter, a slot and whether it is written | A set, a binding, and push constants with offsets | `Binding` also needs the kind (buffer, or push constant at an offset) and the size of a work group beside it |
| Constant data is an artifact of its own | A module can't point at it | Small arrays become constants in the module; the writer has only numbers and vectors yet |
| `Target.features` (choice 7) | Capabilities, limits, and float rules per width | The bits need names. Limits (push constants from 128 bytes, group memory from 16 KiB, groups from 128 work items) are part of the target too |

**The three that touch the MIR now,** while it is being built: a place is a base and steps, never a number; checked
operations stay one instruction with a source position; and a loop's step is its own region.

## Running and checking it

Nothing here is installed by this repository, and CI has none of it yet.

### `spirv-val` in CI

It is Apache-2.0, from Khronos's [SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools), whose releases hold no
binaries. `ubuntu-latest` is Ubuntu 26.04, which packages version 2026.1. Three ways, each pinned by a SHA-256:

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
