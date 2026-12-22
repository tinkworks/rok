# rok: the GPU

How a `kernel fn` is written, started, checked and debugged, and the layer under it: buffers, a queue, compiled
kernels, and a stand-in for tests (#42, #43, #46, #49). A design: nothing of it is built in rok. What it costs was
measured with kernels written in Metal by hand, in `spike/gpu/`, which rok's crate and CI don't build.

Rules are marked **owner** (decided, in [design.md](design.md)), **ours** (chosen here; can still change), **refusal**
(an error now that can be allowed later without breaking a program) or **open** (a question at the end; the text
follows our recommendation).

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

**Keep the bounds checks in release builds: nearly all of them can happen once, on the CPU, before the kernel starts,
and then cost the GPU nothing.** GPU time against the same kernel without any check, positions in 32 bits:

| Kernel | No check | Checked before the start | In the kernel, noted at its end | In the kernel, the obvious way | A dev build |
|---|---|---|---|---|---|
| Matrix multiply, a plain loop, 512² | 314 µs | 1.00 | 1.08 | 1.85 | 5.5 |
| The same in tiles of 4 by 4, 1024² | 592 µs | 1.00 | 0.99 | 0.89 | 1.9 |
| The same with Metal's 8 by 8 matrices, 1024² | 342 µs | 1.00 | 1.03 | 1.45 | 2.2 |
| `saxpy`, 4 million | 158 µs | 0.99 | 1.00 | 1.00 | 1.9 |
| Sparse matrix by a vector, 4 million entries | 261 µs | 0.94 | 0.94 | 0.94 | 0.9 |
| Mean of 5 by 5 neighbors, 1536² | 60 µs | 1.00 | 1.47 | 1.98 | 7.1 |

- **Checked before the start:** the CPU works out the largest position that the kernel can ask for and compares it
  with the length. If it fits, the kernel runs without checks. Here that is only the kernel's side of it: the CPU's is
  a few operations and isn't built. In the sparse product the positions come from data, so those checks stay in the
  kernel, in this column too.
- **Noted at its end:** a wrong position is replaced by the nearest right one, the item remembers it, and reports it
  once when it ends. (Here a wrong write was skipped; rule 18 lets it hit the item's own part instead, which wasn't
  timed.) **The obvious way:** a branch at each access, which skips it, gives 0 and reports at once.
- **A dev build** also has 64-bit positions and overflow checks on them, the obvious way.
- **64-bit positions cost more than checks:** 2.5 times for the plain loop and 3.2 for the neighbors, with no check at
  all. rok's positions are `i64`, so they have to be narrowed. The check before the start proves that too.
- A ratio below 1 is how the code happened to be laid out, not a gain to count on.
- Apple's own checker (`MTL_SHADER_VALIDATION=1`) made the kernels without checks 2.2 to 8.6 times slower.
- **Without a check, a write past the end of one buffer changed the next one,** silently. Metal reported nothing.

An Apple M3 Max, macOS 26.6.2, 2026-12-22, 03:59 to 04:02 UTC, 1-minute load 14 to 22 from other builds. `build/gpu
checks`: the median of 40 runs by the GPU's own clock, forms taking turns; the table has the middle of three such
runs, whose ratios were within 0.08 of each other. The microseconds are the last run's or within 20% of it. **Only
this GPU was measured.** The head of `spike/gpu/main.swift` says how to build it.

## Rules

### What a kernel is

1. **`kernel fn` marks an ordinary function** (*owner*). Called by its name it runs one item on the CPU:
   `saxpy(5, 2.0, &x, &mut y[5])`. So a test, the debugger and `rok fmt` need nothing new.
2. **The first parameter is the item's number,** an `i64` from 0. A kernel that doesn't use it writes `_at`. *Ours.*
   Rows and columns come from `/` and `%`; a pair of numbers can follow (*refusal*).
3. **The others are numbers, `bool`s, `&[T]` and the item's own part of a result** (rule 4). `T` is a number, a vector
   or a struct of them, without a reference or memory of its own. *Ours, agreed for #43.* A struct of numbers as a
   parameter is a *refusal*.
4. **An item writes only its own part** (*open 2*). The type says what that is, and `run` cuts the buffer accordingly:

   | Parameter | Item `at` gets | `run` wants a buffer of |
   |---|---|---|
   | `y: &mut f32` | element `at` | `over` elements |
   | `y: &mut [f32; 16]` | elements `16 * at` to `16 * at + 15` | `16 * over` |
   | `y: &mut [f32]` | an equal share | any multiple of `over` |

   Two items can't touch the same element, and nobody reads what another writes. So a kernel has no data races
   (*owner*: the compiler refuses them), gives the same answer in any order, and one item can be run again by itself.
   A buffer of the wrong length stops the program at the `run`.
5. **It gives back nothing.** `-> f32` is a *refusal*.
6. **It lists nothing and can't fail:** no `needs` (*owner*), no `fails` (*refusal*). What it calls may fail if that
   is handled in place.
7. **Neither it nor anything it calls may allocate or call itself** (*owner* for the first, *ours* for the second:
   Vulkan can't, and on Metal the depth is limited). `String`, `Vec`, `Box`, stored closures and calls through a
   trait's table are refused with it. Closures that are only passed down are fine.
8. **`debug(x)` is refused in a kernel** (*refusal*): a million items would each write a line. The error points to
   replaying one item.
9. **A type that the GPU lacks** is an error only when the kernel is built for that GPU: Metal has no `f64`. On the
   CPU it works.
10. **References are parameters and locals, never chosen by a condition,** as `if c { &a } else { &b }` (*refusal*;
    Vulkan can't).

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

11. **Each kernel has a second function, `run`,** whose signature follows from its own: the item's number becomes
    `over: i64`, `&[T]` becomes `&Buffer<T>`, and a part becomes `&mut Buffer<T>`. It needs `Gpu`. No body is read to
    check a call. *Open 3.*
12. **`run` reads as if the kernel had finished when it returns** (*open 3*). In fact it writes the work down and goes
    on; `read`, `host` and the end of the program wait. Kernels run in the order written; the runtime may overlap two
    that share no buffer that either changes.
13. **Buffers.** *Ours.*

    | | |
    |---|---|
    | `Gpu.buffer(&items)?`, `Gpu.zeros<f32>(n)?` | makes one: owned, moved, dropped like a `Vec` |
    | `b.read(&mut items)?`, `b.write(&items)?` | copies out or in |
    | `b.host()?`, `b.host_mut()?` | the content as a slice on the CPU. No copy where the memory is shared, as on every Apple chip |

    `host()` is a reference that comes from the buffer. So while the slice is needed, giving the buffer to a kernel
    that changes it is the ordinary error `R0306`, and no new borrow rule is needed. A buffer dropped while the GPU
    uses it is given back when the GPU is done.
14. **Tasks.** A task that waits for the GPU lets others run (#57). A buffer goes to another task by the usual rules.
15. **What can fail** is `enum GpuError { NoDevice, NoMemory, Lost }`. `run` itself never does: a GPU that was lost,
    or that the system stopped because a kernel ran for too long, shows at the next `read` or `host`, and every
    buffer's content is gone then.

### When something goes wrong in a kernel

A GPU can't stop a program. So the kernel makes a note, and the program stops when it sees it.

16. **Dev builds check everything that the CPU does,** and the program stops at the `run`, with the line in the
    kernel, the item, and the values (*owner*: "check and be able to step through debugger").
17. **Release builds** (*owner*: "don't check in release builds for maximum throughput", bounds measured first):

    | | Release build | Who |
    |---|---|---|
    | A position out of bounds | noted; the program stops at the next `read` or `host` | *open 1* |
    | Overflow | wraps | owner |
    | Dividing by zero, or the smallest number by -1 | 0, or the smallest number, not noted | ours: without a guard Metal and Vulkan promise nothing |
    | A shift by the width or more | the count's low bits | owner's rule for release builds |
    | A float that doesn't fit an integer | the nearest that does; 0 for NaN | ours |

    A guard on division cost nothing that could be measured: 16 divisions in a row, 180 µs without and 182 with it.
18. **After a wrong position the item goes on with the nearest element of the same slice,** and nobody sees the
    result, because the program stops (*open 1*). This changes design.md's proposal that a skipped read gives zero:
    zero needs a branch or a choice at each access, which is what made "the obvious way" dear. A wrong write can only
    hit the item's own part. An empty slice is bound to one spare element. A loop that isn't a plain count also ends
    when the item has noted something, or it might never.
19. **The report names the lowest item that went wrong,** not the first in time, so it is the same on every run. In
    the spike, two wrong rows out of 262,144 gave the same item in each of 20 runs, in every form.

### The same answer on the CPU and the GPU

20. **The rules for floats are the CPU's** ([numbers.md](https://github.com/tinkworks/rok/pull/96)). On Metal that
    takes three settings: "safe" maths, the "precise" functions, and **no fusing**: safe maths alone still makes one
    operation of `x * y + c`. How many of 4,194,304 random pairs gave other bits than on the CPU, not counting those
    where a number was subnormal (nearer to zero than 1.2e-38). The first row is for numbers from -1 to 1, and again
    for any bits:

    | | `+`, `*` | `/` | square root | `x * y + c` | fused |
    |---|---|---|---|---|---|
    | rok's settings | 0 | 0 | 0 | 0 | 0 |
    | "Safe" alone, numbers from -1 to 1 | 0 | 0 | 0 | 661,644 | 0 |
    | Metal's default, numbers from -1 to 1 | 0 | 1,191,644 | 662,853 | 0 | 0 |

    The three settings cost no time in any of the six kernels.
21. **The one exception on Metal is subnormal numbers,** which it takes as zero. numbers.md asks the owner about them.
22. **`sum` and `dot` give the same bits,** in the groups that numbers.md defines: checked for `dot` of 4 million
    `f32`s, where an item adds one block of 2048 and the CPU adds the blocks: 295 µs.
23. **A matrix multiply adds each element with fused operations in the order of `k`,** from zero, not in `dot`'s
    groups. *Ours, for #40 and #51 to agree with.* CPUs and GPUs both make many elements side by side, so this order
    costs neither anything. All three kernels above gave the CPU's bits for every element of a 512² product, Metal's 8
    by 8 matrices too. Hardware that adds in another order can't be used for it.
24. **`sin`, `exp` and the like** are rok's own code (*owner*), on both. Metal promises its own only to 4 to 16 units
    in the last place [T1].

## What it costs to compile and start

`build/gpu compile` and `start`, the same machine, 04:01 UTC, load 14 to 18. Milliseconds, medians of 15, for text
that no cache had seen:

| | Metal's text to its library | To machine code | Both, from the system's cache | From a file of our own |
|---|---|---|---|---|
| `saxpy`, no check | 5.4 | 4.1 | 0.04 | 0.20 |
| Plain matrix multiply, no check | 6.7 | 4.5 | 0.04 | 0.19 |
| The same, dev build | 8.8 | 10 | 0.05 | 0.21 |
| In tiles, dev build | 11 | 32 | 0.06 | 0.22 |

- The first kernel of a process took 46 ms in all, as Metal starts. A program can do that beside its other work.
- **An edited kernel's result in under 50 ms (#42) fits** for all but large ones: 9 to 19 ms of Metal here, 43 ms for
  the last row.
- One tiny kernel, waited for, takes 0.19 ms. A thousand written down together take 1.5 to 1.7 ms. That is why `run`
  doesn't wait.
- MLX 0.32.0 multiplied the same 1024² in 242 µs each, eight at a time, by the CPU's clock and the median of 30. The
  spike's best took 342 µs on the GPU's clock, 1.4 times as long; tiles in ordinary code took 592, 2.4 times. So #46's
  goal of 1.5 needs Metal's 8 by 8 matrices, or something as good.

**The compiler writes Metal's text, not AIR.** *Ours.* AIR is what Metal's front end makes: LLVM's bitcode in a
container that Apple doesn't document.

| | Text | AIR |
|---|---|---|
| Saves | | at most the first column, about half |
| Works on | every Mac, iPhone and iPad with that Metal version | what we found out by trying, until a new system changes it |
| Can be read, tested, shown by `rok expand` | yes | only with Apple's tools |
| Needs | nothing | a writer for LLVM's bitcode |

"All rok, only drivers outside" (*owner*) holds for both: Metal's compiler is part of macOS and makes the machine code
either way, as a Vulkan driver does from SPIR-V. rok never calls Xcode's `metal` tool, which most machines lack. A
finished program holds the text and compiles it on its first run.

**No pipeline cache of our own at first.** *Ours.* The system keeps one that works across processes, if the text is
the same byte for byte. In a process, `run` keeps what it compiled. If the system's cache turns out to forget too
soon, a file made with `MTLBinaryArchive` took 0.20 ms: it also has to serve as the library in which the function is
looked up, which worked but which Apple doesn't promise.

## How the check before the start works

*Ours; to be built after kernels run with checks inside.* The compiler works out a range for each position, from:

- the item's number, 0 to `over - 1`; number parameters and lengths, known when `run` is called;
- a counted loop, `while i < n { … i += 1 }`, where nothing else changes `i` or `n`;
- constants, `+`, `-`, `*`, `/` and `%` by something positive, `min`, `max` and `clamp` of these.

It makes a small function for the CPU that computes both ends, with overflow counted as "doesn't fit", and says
whether every position is inside its slice and every number on the way fits 32 bits. **If so, `run` starts the kernel
without checks and with 32-bit positions.** If not, it starts the one with checks, for the range may be too careful:
it ignores conditions, so `if at > 0 { x[at - 1] }` looks as if it could reach -1. So a kernel can be slower for it,
never wrong. The one with checks is compiled when it is first wanted.

A position that comes from data, as `x[columns[p]]`, keeps its check in both. No solver, no annotation, nothing for
the programmer to prove. The editor shows on each access which kind it is. Dev builds always use the kernel with
checks, so there is one kernel to compile.

## Debugging

*Owner:* step through a kernel. No Apple tool lets a program step its own GPU code, so rok steps the same item on the
CPU.

- **When a dev build finds a note, it calls the kernel itself for that item,** on the CPU: `saxpy(70000, …)`, in the
  same process, on the same buffers. That call stops where the GPU went wrong, as any function does, with its line,
  its variables and its stack, and the debugger is already there. Nothing is simulated, and the interpreter isn't
  needed, though it can do the same for #49.
- **The inputs have to be as they were.** What a kernel only reads, nobody has changed. If it reads its own part
  before writing it, as `saxpy` does, a dev build copies that buffer first: 64 MiB took 0.38 ms on the GPU. And a dev
  build waits after each `run`, 0.19 ms, so that no later kernel has changed anything.
- **If the CPU's call doesn't stop,** the paths differed: a subnormal number, or a bug in rok. The report then gives
  the line of the check, from the GPU's note, and says so.
- **A breakpoint in a kernel** makes its next `run` go to the CPU, item after item. With the condition `at == 70000`
  the GPU runs them all and that one is replayed.
- **`rok top`** shows each kernel's time from the GPU's own clock, and how long the CPU waited in `read` and `host`.

## The stand-in for tests

`Gpu` is a capability ([capabilities.md](https://github.com/tinkworks/rok/pull/140), a design too), so under `rok
test` it is a fake, with nothing to set up. Its buffers are ordinary memory and `run` is a loop over the items. It
uses no system call, so CI and the interpreter can run it. `Gpu.fail_at(3, Lost)` makes the third operation from now
fail: that is how device loss is tested without a GPU. `with Gpu.on_cpu() { … }` uses the same in a program.

A test on the real one is asked for, `with Gpu.device()? { … }`, and compares. Whether CI's Macs offer a GPU hasn't
been tried; until then the text of each kernel is compared with a stored one.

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
| Artifact | `ArtifactKind::Metal`. It holds the kernel **with all it calls**, so its key has the hash of each. `bindings` say which parameter is which slot; notes are one number for each check, and the source map gives its node. The kinds of form, dev, checked and unchecked, are in the key |
| Debugger | A kernel's breakpoints, as above. Machine code for the CPU is made for every kernel in a dev build, and in a release build only if something calls it |
| Language server | Which accesses are checked before the start; the rules above as errors while typing |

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

**What a program without kernels pays:** one bit in a signature. It holds no GPU code and doesn't import Metal.

**Memory:** the notes, 4 bytes for each check in a kernel; what the pool keeps of dropped buffers.

## Compared

| | Out of bounds | Who may write where | When the CPU waits |
|---|---|---|---|
| Metal, CUDA | anything may happen | anywhere; races are yours | when told to |
| [WebGPU](https://www.w3.org/TR/WGSL/#out-of-bounds-access-sec) | always checked: another place in the buffer, zero, or the item ends. Not reported | anywhere | results come later, through a callback |
| [PyTorch](https://docs.pytorch.org/docs/stable/notes/cuda.html) on CUDA | the library's concern | whole tensors | when a result is read; invisible otherwise |
| Rune's rune-gpu [T7] | a copy is checked before it is recorded; the shaders are WebGPU's | as WebGPU's | callbacks and `poll` |
| rok | reported, and the program stops | its own part | when a result is read |

The nearest element, which WebGPU allows too, is only acceptable here because the program stops afterwards.

## Not yet: items that work together

The fastest matrix multiply needs 32 items that share registers. Others share memory and wait for each other at a
barrier, which goes wrong if one item doesn't reach it. **Proposal** (*ours, to be tried before it is decided*): no
`barrier()`. A kernel may be written for a group, and inside it `group.each(|i| …)` runs all items to its end before
what comes next, so the CPU's version is plain loops and a group can be replayed. SYCL has such a form and [deprecated
it](https://registry.khronos.org/SYCL/specs/sycl-2020/html/sycl-2020.html) while it is reworked, so a prototype comes
first. Metal's 8 by 8 matrices would be a type for groups, and rok's own `multiply` the first to use it. The same step
brings `&[Atomic<u32>]`, which all items may add to, as for a histogram, and tiles of a matrix as an item's part.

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
| 8 | The check before the start, 32-bit positions | `src/codegen/range.rs` | 4 |
| 9 | Groups, tiles, atomics, `multiply`, timed against MLX | all of these | 6, 8 |

2, 3 and 5 can be built side by side. Vulkan (#47) takes 4 and 8 as they are, with another writer.

**What this assumes of others.** *#41:* calling Metal means calling `objc_msgSend` under a different signature for
each method. *#57:* a thread of the system's can wake a task. *#47:* spirv.md's fault buffer becomes one number for
each check, lowered to the smallest item; no `barrier()`; and "an access that may be out of bounds" isn't needed in
the MIR. A device that allows 4 buffers in a kernel has 3 left beside the notes. *#46 as filed* asks that using a
buffer while the GPU has it is a compile error: with rule 12 it waits instead, and only a slice from `host()` gives
the error.

## Questions for the owner

1. **A position out of bounds in a kernel of a release build.** You asked to measure first. A matrix multiply with `n`
   too large by one reads past the end of `a`.
   - (a) *Always checked, on the CPU before the start where possible* **(recommended).** The program stops and names
     the line. It cost the matrix multiplies nothing on the GPU, and a few operations on the CPU, which aren't built
     yet. Where the check has to stay in the kernel it cost 0 to 8% there, and 47% in the worst kernel we tried.
   - (b) *Checked only where it is free,* so not when it has to stay in the kernel. No kernel is ever slower, and one
     that uses positions from data can silently change other data.
   - (c) *Never checked.* As fast as (a) in these kernels but for the cases above. A wrong position reads or
     overwrites whatever is there, the one place in rok where that could happen.

   In (a) the program stops rather than going on: you chose "skipped, and the first one reported" before. Going on
   would keep an app alive with a wrong picture or a wrong number.
2. **What an item may write.** (a) *Only its own part of the result* **(recommended):** `y: &mut f32` is its element.
   No two items can clash, the answer is the same on every run, and a failed item can be replayed. A histogram, where
   many items add to one place, needs a special type that comes later. (b) *Anywhere in a slice, as in Metal and
   CUDA.* Any kernel can be copied over as it is, and two items writing to one place is a bug that shows only
   sometimes. (a) can be widened later; (b) can't be taken back.
3. **Starting a kernel and waiting for it.** `saxpy.run(over: n, 2.0, &x, &mut y)`:
   - (a) *It reads as finished; the CPU really waits only when you read a result* **(recommended),** as in PyTorch.
     Nothing to get wrong. Where the time goes is less visible, so `rok top` shows it.
   - (b) *You group kernels in a block, and the block waits at its end.* It is plain where the CPU waits, and touching
     a buffer inside is an error. More to write, and the CPU idles unless you start a task.
   - (c) *A buffer is handed over and comes back when the GPU is done,* as #46 was filed. The compiler sees
     everything. Each kernel then returns its buffers, and code that uses one several times gets long.
