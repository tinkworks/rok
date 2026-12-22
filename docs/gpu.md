# rok: the GPU

How a `kernel fn` is written, started, checked and debugged, and the layer under it: buffers, a queue, compiled kernels, and a
stand-in for tests (#42, #43, #46, #49). A design: nothing of it is built in rok. What it costs was measured with kernels written
in Metal by hand, in `spike/gpu/`, which rok's crate and CI don't build.

Rules are marked **owner** (decided, in [design.md](design.md)), **ours** (chosen here; can still change), **refusal** (an error
now that can be allowed later without breaking a program) or **open** (a question at the end; the text follows our
recommendation).

```rok
kernel fn saxpy(at: i64, a: f32, x: &[f32], y: &mut f32) {      // one item: `y` is its own element
    *y += a * x[at];
}

fn add_scaled(x: &[f32], y: &mut [f32]) needs Gpu fails GpuError {
    let from = Gpu.buffer(x)?;                                  // copied to memory that the GPU can use
    let mut to = Gpu.buffer(y)?;
    saxpy.run(over: y.len(), 2.0, &from, &mut to);              // one item for each element
    to.read(y)?;                                                // waits for the GPU
}
```

## The answer on checks

**In the six kernels tried, checked positions cost the GPU 0 to 3%, if a check is made once for a loop and not at each step.** The
dear cases are loops where that isn't possible. GPU time against the same kernel without any check, in 32 bits:

| | No check | 1: before the start, CPU's time | 2: once in each item | 3: at each step, 32 bits | 3: at each step, 64 bits | A dev build |
|---|---|---|---|---|---|---|
| Matrix multiply, as written below, 512² | 261 µs | 53 ns | 1.01 | 1.52 | 4.43 | 6.5 |
| In tiles of 4 by 4, 1024² (*) | 593 µs | 125 ns | 1.03 | 0.97 | 1.42 | 2.0 |
| With Metal's 8 by 8 matrices, 1024² (*) | 342 µs | 127 ns | 1.01 | 1.05 | 1.51 | 2.3 |
| `saxpy`, 4 million | 166 µs | 2.5 ns | 1.00 | 1.00 | 1.00 | 1.0 |
| Sparse matrix by a vector, 4 million entries | 295 µs | not possible | 0.98 | 0.95 | 0.95 | 0.9 |
| Mean of 5 by 5 neighbors, 1536² | 173 µs | 32 ns | 1.02 | 1.03 | 3.01 | 3.8 |

(*) rok can't write these two until an item's part can be a tile of a matrix and items can work together (step 9 below).

A release build takes the first way that is possible ([how](#how-positions-are-checked)):

1. **Before the start.** The CPU works out the last position that the whole kernel can ask for. If that is inside, the kernel that
   runs has no checks at all, so on the GPU it *is* the first column, and nothing is left to measure there.
2. **Once in each item.** The item does the same sum for its own loop before the loop starts. If it is right, the loop runs
   without checks and in 32 bits. This is right for any size of number, for the sum is made in 64 bits.
3. **At each step,** if the item's sum says no. That happens when a condition inside the loop is what makes a position right, as
   in `if k > 0 { x[k - 1] }`, or when a slice is longer than 2,147,483,647, or when something is wrong. **Positions have 32 bits
   here if the CPU found that every number on the way fits, else 64.** The table's columns are for *every* item being refused.

- **Most of the last price is the width, not the check:** 64 bits without any check cost 3.1 for the multiply and 2.6 for the
  neighbors.
- **A position that comes from data,** such as the columns of the sparse matrix, is checked at each step in every way. That cost
  nothing measurable there.
- In way 3 a wrong position is replaced by the nearest right one, and the item reports the first check that failed when it ends.
  **If a wrong read has to give 0 instead,** it is 1.82 for the multiply and 1.48 for the 8 by 8 matrices in 32 bits, and 4.72 and
  1.93 in 64.
- A ratio below 1 is how the code happened to be laid out, not a gain to count on. A dev build here has 64-bit positions, a branch
  at each access, and overflow checks on positions.
- Apple's own checker (`MTL_SHADER_VALIDATION=1`) made the kernels without checks 2.2 to 8.5 times slower.
- **Without a check, a write past the end silently changed the next buffer** (two put side by side in one heap).

An Apple M3 Max, macOS 26.6.2, 2026-12-22, 04:27 to 04:28 UTC, 1-minute load 20 to 22 from other builds. `build/gpu checks`: the
median of 40 runs by the GPU's own clock, forms taking turns, and of three such runs. Their ratios were within 0.1 of each other,
but for the neighbors in 64 bits and the dev build: within 0.35. The sparse product without checks took 291 to 514 µs. Every form
with rok's settings for maths gave the same bits, but for `saxpy`, which adds to its own result and wasn't compared. **Only this
GPU was measured.** `build/gpu range` is the CPU's part, written by hand in Swift: the best of 9 rounds of a million. For each of
the five kernels it was compared with every position asked for in 663 to 1,103 small cases, right and wrong ones, and was right in
all. The head of `spike/gpu/main.swift` says how to build it.

## Rules

### What a kernel is

1. **`kernel fn` marks an ordinary function** (*owner*). Called by its name it runs one item on the CPU:
   `saxpy(5, 2.0, &x, &mut y[5])`. So a test, the debugger and `rok fmt` need nothing new.
2. **The first parameter is the item's number,** an `i64` from 0. A kernel that doesn't use it writes `_at`. *Ours.* Rows and
   columns come from `/` and `%`; a pair of numbers can follow (*refusal*).
3. **The others are numbers, `bool`s, `&[T]` and the item's own part of a result** (rule 4). `T` is a number, a vector or a struct
   of them, without a reference or memory of its own. *Ours, agreed for #43.* A struct of numbers as a parameter is a *refusal*.
4. **An item writes only its own part** (*open 2*). The type says what that is, and `run` cuts the buffer accordingly:

   | Parameter | Item `at` gets | `run` wants a buffer of |
   |---|---|---|
   | `y: &mut f32` | element `at` | `over` elements |
   | `y: &mut [f32; 16]` | elements `16 * at` to `16 * at + 15` | `16 * over` |
   | `y: &mut [f32]` | an equal share | any multiple of `over` |

   Two items can't touch the same element, and nobody reads what another writes. So a kernel has no data races (*owner*: the
   compiler refuses them), gives the same answer in any order, and one item can be run again by itself. A buffer of the wrong
   length stops the program at the `run`.
5. **It gives back nothing.** `-> f32` is a *refusal*.
6. **It lists nothing and can't fail:** no `needs` (*owner*), no `fails` (*refusal*). What it calls may fail if that is handled in
   place.
7. **Neither it nor anything it calls may allocate or call itself** (*owner* for the first, *ours* for the second: Vulkan can't,
   and on Metal the depth is limited). `String`, `Vec`, `Box`, stored closures and calls through a trait's table are refused with
   it. Closures that are only passed down are fine.
8. **`debug(x)` is refused in a kernel** (*refusal*): a million items would each write a line. The error points to replaying one
   item.
9. **A type that the GPU lacks** is an error only when the kernel is built for that GPU: Metal has no `f64`. On the CPU it works.
10. **References are parameters and locals, never chosen by a condition,** as `if c { &a } else { &b }` (*refusal*; Vulkan can't).

A plain matrix multiply:

```rok
kernel fn multiply(at: i64, n: i64, a: &[f32], b: &[f32], c: &mut f32) {
    let row = at / n;
    let column = at % n;
    let mut sum = 0.0f32;
    let mut k = 0;
    while k < n {
        sum = a[row * n + k].mul_add(b[k * n + column], sum);
        k += 1;
    }
    *c = sum;
}
```

### Starting one

11. **Each kernel has a second function, `run`,** whose signature follows from its own: the item's number becomes `over: i64`,
    `&[T]` becomes `&Buffer<T>`, and a part becomes `&mut Buffer<T>`. It needs `Gpu`. No body is read to check a call. *Open 3.*
    `over` is at most 4,294,967,295, since items are counted in 32 bits on a GPU; more stops the program. *Ours.*
12. **`run` reads as if the kernel had finished when it returns** (*open 3*). In fact it writes the work down and goes on. `read`,
    `host`, `host_mut`, `write` and the end of the program wait: `write` and `host_mut` too, for the GPU may still be reading what
    they change. Kernels run in the order of the `run`s, on one queue for all tasks; the runtime may overlap two that share no
    buffer that either changes. **One thing shows:** if a kernel goes wrong in a release build, whatever the program printed or
    wrote to a file between the `run` and the next wait has happened, and a program that never reads hears of it at its end.
13. **Buffers.** *Ours.*

    | | |
    |---|---|
    | `Gpu.buffer(&items)?`, `Gpu.zeros<f32>(n)?` | makes one: owned, moved, dropped like a `Vec` |
    | `b.read(&mut items)?`, `b.write(&items)?` | copies out or in |
    | `b.host()?`, `b.host_mut()?` | the content as a slice on the CPU. No copy where the memory is shared, as on every Apple chip |

    `host()` is a reference that comes from the buffer. So while the slice is needed, giving the buffer to a kernel that changes
    it is the ordinary error `R0306`, and no new borrow rule is needed. A buffer dropped while the GPU uses it is given back when
    the GPU is done.
14. **Tasks.** A task that waits for the GPU lets others run (#57). A buffer goes to another task by the usual rules.
15. **What can fail** is `enum GpuError { NoDevice, NoMemory, Lost }`. `run` itself never does: a GPU that was lost, or that the
    system stopped because a kernel ran for too long, shows at the next wait that can fail, and every buffer's content is gone
    then.

### When something goes wrong in a kernel

A GPU can't stop a program. So the kernel makes a note, and the program stops when it sees it.

16. **Dev builds check everything that the CPU does,** and the program stops at the `run`, with the line in the kernel, the item,
    and the values (*owner*: "check and be able to step through debugger").
17. **Release builds** (*owner*: "don't check in release builds for maximum throughput", bounds measured first):

    | | Release build | Who |
    |---|---|---|
    | A position out of bounds | noted; the program stops when it next waits (rule 12) | *open 1* |
    | Overflow | wraps | owner |
    | Dividing by zero, or the smallest number by -1 | noted, and the program stops as above | *open 1*, second part |
    | A shift by the width or more | the count's low bits | owner's rule for release builds |
    | A float that doesn't fit an integer | noted, and the program stops as above | *open 1*, second part |

    For the last two Metal and Vulkan promise nothing, so a kernel has to put a number in place in any case. Noting it as well,
    for 16 in a row, in µs (as it is, guarded, guarded and noted): dividing `i32` 176, 177, 177; `i64` 3,693, 3,700, 3,698; `f32`
    to `i32` 167, 168, 167; `f32` to `i64` 167, 201, 212.
18. **After a wrong position the item goes on with the nearest element of the same slice,** and nobody sees the result, because
    the program stops. That is only acceptable if it does (*open 1*); if it should go on, a wrong read gives 0 and a wrong write
    is skipped. A wrong write can only hit the item's own part. A slice that is empty, or shorter than what is read at once, is
    bound to memory with spare elements, and every position in it counts as wrong. A loop that isn't a plain count also ends when
    the item has noted something, or it might never.
19. **The report names the lowest item that went wrong, and the first check that failed in it,** not the first in time. So it is
    the same on every run: in the spike a wrong column and a matrix one element short gave the same item and check in 20 runs of
    each of 13 forms. Each `run` has notes of its own. The CPU looks at them in the order of the `run`s, so a later kernel that
    read wrong results isn't blamed.

### The same answer on the CPU and the GPU

20. **The rules for floats are the CPU's** ([numbers.md](https://github.com/tinkworks/rok/pull/96)). On Metal that takes three
    settings: "safe" maths, the "precise" functions, and **no fusing**: safe maths alone still makes one operation of `x * y + c`.
    How many of 4,194,304 random pairs gave other bits than on the CPU, not counting those where a number was subnormal (nearer to
    zero than 1.2e-38). The first row is for numbers from -1 to 1, and again for any bits:

    | | `+`, `*` | `/` | square root | `x * y + c` | fused |
    |---|---|---|---|---|---|
    | rok's settings | 0 | 0 | 0 | 0 | 0 |
    | "Safe" alone, numbers from -1 to 1 | 0 | 0 | 0 | 661,644 | 0 |
    | Metal's default, numbers from -1 to 1 | 0 | 1,191,644 | 662,853 | 0 | 0 |

    The three settings cost no time in any of the six kernels.
21. **What differs:**
    - subnormal numbers, which Metal takes as zero. numbers.md asks the owner about them;
    - which NaN comes out, which numbers.md leaves open on every machine;
    - where the CPU stops the program, a kernel's item goes on, and the program stops later (rule 17). If the owner chooses that
      divisions and conversions aren't noted, a release build gives a number from a GPU where the CPU would have stopped.
22. **`sum` and `dot` give the same bits,** in the groups that numbers.md defines: checked for `dot` of 4 million `f32`s, where an
    item adds one block of 2048 and the CPU adds the blocks: 148 to 297 µs in several runs.
23. **A matrix multiply adds each element with fused operations in the order of `k`,** from zero, not in `dot`'s groups. *Ours,
    for #40 and #51 to agree with.* CPUs and GPUs both make many elements side by side, so this order costs neither anything. All
    three kernels above gave the CPU's bits for every element of a 512² product, Metal's 8 by 8 matrices too. Hardware that adds
    in another order can't be used for it.
24. **`sin`, `exp` and the like** are rok's own code (*owner*), on both. Metal promises its own only to 4 to 16 units in the last
    place [T1].

## What it costs to compile and start

`build/gpu compile` and `start`, the same machine, 04:28 UTC, load 20. Milliseconds, medians of 15, for text that no cache had
seen:

| | Metal's text to its library | To machine code | Both, from the system's cache | From a file of our own |
|---|---|---|---|---|
| `saxpy`, no check | 6.4 | 4.5 | 0.05 | 0.22 |
| Matrix multiply, no check | 7.7 | 5.4 | 0.06 | 0.23 |
| The same, checked in each item | 10 | 9.8 | 0.06 | 0.24 |
| The same, dev build | 9.7 | 13 | 0.06 | 0.24 |
| In tiles, dev build | 12 | 33 | 0.06 | 0.24 |

- The first kernel of a process took 46 to 60 ms in all, as Metal starts. A program can do that beside its other work.
- **An edited kernel's result in under 50 ms (#42) fits** for all but large ones: 11 to 23 ms of Metal here, 45 ms for the last
  row.
- One tiny kernel, waited for, takes 0.18 to 0.19 ms. A thousand written down together take 1.5 to 1.7 ms. That is why `run`
  doesn't wait.
- MLX 0.32.0 multiplied the same 1024² in 242 µs each, eight at a time, by the CPU's clock and the median of 30. The spike's best
  took 342 µs on the GPU's clock, 1.4 times as long, and that flatters the spike, for the CPU's clock counts the start and the
  wait too. Tiles in ordinary code took 593, 2.5 times. So #46's goal of 1.5 needs Metal's 8 by 8 matrices, or something as good.

**The compiler writes Metal's text, not AIR.** *Ours.* AIR is what Metal's front end makes of it: LLVM's bitcode in a container
that Apple doesn't document. It would save at most the first column, about half. But it needs a writer for LLVM's bitcode, only
Apple's tools can read it, and what we find out by trying holds until a new system changes it. Text works wherever that version of
Metal does, and `rok expand` can show it.

"All rok, only drivers outside" (*owner*) holds for both: Metal's compiler is part of macOS and makes the machine code either way,
as a Vulkan driver does from SPIR-V. rok never calls Xcode's `metal` tool, which most machines lack. A finished program holds the
text and compiles it on its first run.

**No pipeline cache of our own at first.** *Ours.* The system keeps one that works across processes, if the text is the same byte
for byte. In a process, `run` keeps what it compiled. If the system's cache turns out to forget too soon, a file made with
`MTLBinaryArchive` took 0.20 ms: it also has to serve as the library in which the function is looked up, which worked but which
Apple doesn't promise.

## How positions are checked

*Ours; to be built after kernels run with a check at each step.* The compiler works out a range for each position, from:

- the item's number, 0 to `over - 1`; number parameters and lengths, known when `run` is called;
- a counted loop, `while k < n { … k += 4 }`, where the step is a positive constant and nothing else changes `k` or `n`. The last
  `k` is worked out exactly: for `n` = 16 and steps of 4 it is 12, so reading four elements from there is right;
- constants, `+`, `-`, `*`, `/` and `%` by something positive, `min`, `max` and `clamp` of these. What comes from data counts as
  any number of its type.

**On the CPU, before the start.** For each kernel it makes a small function that works out both ends and gives two answers: is
every position inside its slice, and does every number on the way fit 32 bits? What doesn't fit 32 bits is never used further, so
nothing can overflow unseen. If both are yes, `run` starts the kernel without checks and with 32-bit positions. If not, it starts
the one with checks, whose steps have 32 bits if the second answer was yes, and 64 if not.

**In the item, before a loop.** The kernel with checks holds each counted loop twice. The same sum, now with this item's own
values, also those that it read from memory, picks the one without checks or the one with. A loop in a loop is checked before the
outer one where that is possible.

Both ignore conditions, so `if k > 0 { x[k - 1] }` looks as if it could reach -1. So a kernel can be slower for it, never wrong.
Following simple conditions can come later, and changes no program.

What it costs otherwise: a kernel with checks takes about 1.4 to 1.8 times as long to compile as one without (20 ms against 13 for
the multiply), and is compiled when it is first wanted. No solver, no annotation, nothing for the programmer to prove. The editor
shows on each access which way it is checked. Dev builds check at each step, in 64 bits.

## Debugging

*Owner:* step through a kernel. No Apple tool lets a program step its own GPU code, so rok steps the same item on the CPU.

- **When a dev build finds a note, it calls the kernel itself for that item,** on the CPU: `saxpy(70000, …)`, in the same process,
  on the same buffers. That call stops where the GPU went wrong, as any function does, with its line, its variables and its stack,
  and the debugger is already there. Nothing is simulated, and the interpreter isn't needed, though it can do the same for #49.
- **The inputs have to be as they were.** What a kernel only reads, nobody has changed. If it reads its own part before writing
  it, as `saxpy` does, a dev build copies that buffer first: 64 MiB took 0.38 ms on the GPU. And a dev build waits after each
  `run`, 0.19 ms, so that no later kernel has changed anything.
- **If the CPU's call doesn't stop,** the paths differed: a subnormal number, the bits of a NaN, a vendor's maths that the program
  chose, or a bug in rok. The report then gives the line of the check, from the GPU's note, and says so.
- **A breakpoint in a kernel** makes its next `run` go to the CPU, item after item. With the condition `at == 70000` the GPU runs
  them all and that one is replayed.
- **`rok top`** shows each kernel's time from the GPU's own clock, and how long the CPU waited in `read` and `host`.

## The stand-in for tests

`Gpu` is a capability ([capabilities.md](https://github.com/tinkworks/rok/pull/140), a design too), so under `rok test` it is a
fake, with nothing to set up. Its buffers are ordinary memory and `run` is a loop over the items. It uses no system call, so CI
and the interpreter can run it. `Gpu.fail_at(3, Lost)` makes the third operation from now fail: that is how device loss is tested
without a GPU. `with Gpu.on_cpu() { … }` uses the same in a program.

A test on the real one is asked for, `with Gpu.device()? { … }`, and compares. Whether CI's Macs offer a GPU hasn't been tried;
until then the text of each kernel is compared with a stored one.

## Stage by stage

| Stage | What changes |
|---|---|
| Syntax, tree | `kernel` before `fn`: a word on the function's node. `rok fmt`: nothing else |
| Signature | Whether it is a kernel joins the hash. `run`'s signature is worked out from it, so an edit in a kernel's body checks no caller again |
| Type checking | Rules 2 to 6, 8 and 10, from the function alone |
| A query of its own, `kernel_check` | Rule 7: walks the MIR of everything the kernel calls, and names the way there: `blur calls names, which calls Vec.push`. Asked for kernels only, so other programs pay nothing and `type_check` stays local |
| Generics (#109) | A kernel is always specialized: a GPU has no tables of functions |
| Borrow checking | Nothing new. `&mut` parts are told apart by `run` |
| MIR | **No new operation.** On a GPU `bounds i, n` gives the nearest right index and makes the note, and `checked_` operations give the wrapped number and make it. So mir.md's open point about skipping an access goes away. Floats are needed first (#40) |
| Layout | The CPU's own, so a buffer is copied as it is. Metal aligns vectors of three to 16 bytes: rok's vector types must too, or use Metal's packed ones |
| Code generation | `src/codegen/metal/`: regions, locals and operations are written as they are. An early exit out of two loops is a flag, as for Vulkan |
| Artifact | `ArtifactKind::Metal`. It holds the kernel **with all it calls**, so its key has the hash of each. `bindings` say which parameter is which slot; notes are one number for each check, and the source map gives its node. The form is in the key: dev, unchecked, checked with 32-bit steps, checked with 64-bit steps |
| Debugger | A kernel's breakpoints, as above. Machine code for the CPU is made for every kernel in a dev build, and in a release build only if something calls it |
| Language server | Which way each access is checked; the rules above as errors while typing |

**Errors,** numbers to be agreed when they land; the capabilities design has `R0405` for `needs` on a kernel:

| Code | Says |
|---|---|
| R0601 | a kernel's first parameter is its item's number, an `i64` |
| R0602 | this type can't be a kernel's parameter, and why |
| R0603 | a kernel can't return a value, or fail |
| R0604 | a kernel can't allocate, and the calls that lead there |
| R0605 | a kernel can't call itself, and the calls that lead there |
| R0606 | this isn't possible in a kernel: `debug`, a reference chosen by a condition |
| R0607 | this GPU has no `f64`, and so on |

**What a program without kernels pays:** one bit in a signature. It holds no GPU code and doesn't import Metal. **Memory:** the
notes, 4 bytes for each check in a kernel, for each `run` that the CPU hasn't looked at yet; what the pool keeps of dropped
buffers.

## Compared

| | Out of bounds | Who may write where | When the CPU waits |
|---|---|---|---|
| Metal, CUDA | anything may happen | anywhere; races are yours | when told to |
| [WebGPU](https://www.w3.org/TR/WGSL/#out-of-bounds-access-sec) | always checked: another place in the buffer, zero, or the item ends. Not reported | anywhere | results come later, through a callback |
| [PyTorch](https://docs.pytorch.org/docs/stable/notes/cuda.html) on CUDA | the library's concern | whole tensors | when a result is read; invisible otherwise |
| rok | reported, and the program stops | its own part | when a result is read |

## Not yet: items that work together

The fastest matrix multiply needs 32 items that share registers. Others share memory and wait for each other at a barrier, which
goes wrong if one item doesn't reach it. **Proposal** (*ours, to be tried before it is decided*): no `barrier()`. A kernel may be
written for a group, and inside it `group.each(|i| …)` runs all items to its end before what comes next, so the CPU's version is
plain loops and a group can be replayed. SYCL has such a form and [deprecated
it](https://registry.khronos.org/SYCL/specs/sycl-2020/html/sycl-2020.html) while it is reworked, so a prototype comes first.
Metal's 8 by 8 matrices would be a type for groups, and rok's own `multiply` the first to use it. The same step brings
`&[Atomic<u32>]`, which all items may add to, as for a histogram, and tiles of a matrix as an item's part.

## The order to build it in

| | What | Where | After |
|---|---|---|---|
| 1 | `kernel fn`: parsed, formatted, rules 2 to 6; called on the CPU | `src/syntax/`, `src/fmt.rs`, `src/check/signature.rs`, `code.rs` | `f32` in types and MIR (#40) |
| 2 | `kernel_check`, rule 7 | `src/check/kernel.rs`, `src/query/` | 1 |
| 3 | From MIR to Metal's text, without checks; stored texts, and `saxpy` run on a Mac by a small program outside the crate | `src/codegen/metal/`, `src/artifact.rs` | 1 |
| 4 | Checks: notes, both builds, `bounds` as the nearest | `src/codegen/metal/check.rs` | 3 |
| 5 | `Buffer`, `run` and the stand-in, in rok | the standard library's `gpu/` | 1, #111, #113 |
| 6 | Metal behind the same functions: queue, waiting, dropped buffers, device loss | `gpu/metal.rok` | 3, 5, #41, #107 |
| 7 | Dev builds replay the item; breakpoints in kernels | the same, `src/debug/` | 4, 6, #14 |
| 8 | Ranges: the check before the start, the one in each item, 32-bit positions | `src/codegen/range.rs` | 4 |
| 9 | Groups, tiles, atomics, `multiply`, timed against MLX | all of these | 6, 8 |

2, 3 and 5 can be built side by side. Vulkan (#47) takes 4 and 8 as they are, with another writer.

**What this assumes of others.** *#41:* calling Metal means calling `objc_msgSend` under a different signature for each method.
*#57:* a thread of the system's can wake a task. *#47:* spirv.md's fault buffer becomes one number for each check, lowered to the
smallest item; a wrong read gives the nearest element and not zero, if the owner chooses to stop; no `barrier()`; and "an access
that may be out of bounds" isn't needed in the MIR. A device that allows 4 buffers in a kernel has 3 left beside the notes. *#46
as filed* asks that using a buffer while the GPU has it is a compile error: with rule 12 it waits instead, and only a slice from
`host()` gives the error. *design.md* still says that a wrong access is skipped, the first one is reported and a read gives zero:
to be changed, or kept, when question 1 is answered.

## Questions for the owner

1. **A position out of bounds in a kernel of a release build.** You asked to measure first. A matrix multiply with `n` too large
   by one reads past the end of `a`. Times are for the GPU, against no check, on one Mac.
   - (a) *Checked, and the program stops and names the line* **(recommended).** 0 to 3% in the six kernels tried. **It is dearer
     in a loop that can't be checked as a whole,** such as one with `if k > 0 { x[k - 1] }` inside: 0 to 5% in five of the kernels
     and 52% in the plain matrix multiply. If numbers over two billion are involved as well, it takes 1.0 to 4.4 times as long.
   - (b) *Checked, the first one is reported, and the program goes on: what you chose before.* A wrong read gives 0 and a wrong
     write is skipped. The same 0 to 3%. In the dearer loops up to 82% (48% for the fast matrix multiply), and 1.0 to 4.7 times
     with numbers over two billion. An app stays alive, with a wrong picture or a wrong number in it; on the CPU the same kernel
     stops the program. A loop that waits for a value it will never read has to be ended too.
   - (c) *Checked only before the start, which costs the GPU nothing.* No kernel is ever slower. Where the CPU can't tell in
     advance, a wrong position silently reads or changes other data. That is so for positions that come from data, and for the
     loops named in (a).
   - (d) *Never checked.* At most 3% faster than (a) in these six kernels, more in the dearer loops. A wrong position reads or
     overwrites whatever is there, the one place in rok where that could happen.

   **The second part: dividing by zero, and a decimal that fits no integer.** You said not to check in release builds. But on the
   CPU a release build stops at these two, and a GPU needs a number put in place anyway.
   - (a) *Report them too, and stop* **(recommended).** The same rule as on the CPU. No measurable cost for division and for `f32`
     to `i32`; 16 conversions to `i64` in a row took 212 µs, against 201 without the report.
   - (b) *Don't report: 0 for a division by zero, the nearest number for a conversion.* As you said it. The same program can then
     stop on the CPU and give a number on the GPU.
2. **What an item may write.** (a) *Only its own part of the result* **(recommended):** `y: &mut f32` is its element. No two items
   can clash, the answer is the same on every run, and a failed item can be replayed. A histogram, where many items add to one
   place, needs a special type that comes later, and so do the fast matrix multiplies, whose items make a tile each. (b) *Anywhere
   in a slice, as in Metal and CUDA.* Any kernel can be copied over as it is, and two items writing to one place is a bug that
   shows only sometimes. (a) can be widened later; (b) can't be taken back.
3. **Starting a kernel and waiting for it.** `saxpy.run(over: n, 2.0, &x, &mut y)`:
   - (a) *It reads as finished; the CPU really waits only when you read a result* **(recommended),** as in PyTorch. Where the time
     goes is less visible, so `rok top` shows it. If a kernel fails in a release build, the program stops at that later moment,
     after what it printed or saved in between.
   - (b) *You group kernels in a block, and the block waits at its end.* It is plain where the CPU waits, and touching a buffer
     inside is an error. More to write, and the CPU idles unless you start a task.
   - (c) *A buffer is handed over and comes back when the GPU is done,* as #46 was filed. The compiler sees everything. Each
     kernel then returns its buffers, and code that uses one several times gets long.
