# rok: design

rok is a new Rust-like language. Its compiler aims to be faster than rustc and at least as fast as
Blood, both to compile and to run. This page says what we build first and why. Written 2026-12-21;
the tags in brackets, such as [R2], point to [inspiration.md](inspiration.md). A number a project
publishes about itself is marked **claim**; a number we took ourselves is marked **measured**.

## Goals

The owner's goals, in the owner's words:

> Rust 1.100, then self host forever. One of the goals should be that we can rewrite all tinkworks tools
> in rok and make them compiler tools or part of stdlib, or way easier to write and maintain

So rok is written in Rust 1.100 until a rok-built compiler is no slower than the Rust-built one (goal 9
below), and from then on in rok. The test of the
language is whether the tinkworks tools get simpler to write and maintain in it, or become part of the
compiler or its standard library.

### First milestone: a tiny subset end to end

The subset, on aarch64-darwin, from source to a running executable:

- **Cold compile under 8 ms** for `fib` (rustc `-O0`: 85.1 ms, **measured**, [bench](../bench/README.md)).
- **A one-function edit to a running binary under 20 ms** on a 100k-line program.
- **Run time within 2x of rustc `-O0`** (`fib 35`: 58.3 ms, **measured**). The same for `sieve`.

What the subset holds: `i64`, `u64` and `bool`; `let` and `let mut`; functions and recursion; `if`,
`while` and `loop`; structs passed by value; fixed arrays and slices with bounds checks; `&` and `&mut`
parameters; built-in `print_i64`, `debug` for one number, `bool` or string literal, and, for string literals only, `print` (#76); and one `alloc_array` intrinsic
as the only heap. No generics, traits, `String` or other heap yet. `f64` comes in if it fits, for `nbody`.

The pipeline: lexer, parser, name resolution, type check, borrow check, MIR, the `quick` back end for
aarch64-apple-darwin, and our own Mach-O writer and linker, calling libc only through `write`, `exit` and, for
`alloc_array`, `mmap` stubs. Borrow checking and building the MIR ([mir.md](mir.md)) are #5's last step, so #6 starts
from a finished MIR. Queries, the definition store and in-place patching are there from the start, however simple.

Programs: hello world, `fib`, `sieve`, `nbody` if `f64` fits, and a generated 100k-line program of many small
functions for throughput. The milestone is met when, on the same machine and harness as the baseline:

- the three numbers above hold, and a cold compile of the 100k-line program takes under 500 ms;
- two compiles of the same program give the same bytes;
- every number is recorded with its date, machine and command.

When anomalyco publishes Blood's compiler, the same programs are written in Blood and timed with
`blood build`, cold and with `--dev`. Until then the report's Blood column says "not released".

### Later goals

1. Cold debug builds 10x faster than rustc's, and an edit to a running binary under 50 ms on 100k lines.
2. Run time within 10% of rustc `-O3` with the optimizing back end, and within 3x with the quick one.
   Blood's published tool numbers are the bar for the ported tools.
3. Memory safety without a garbage collector and without `unsafe` in user code: unsafe stays in a small,
   audited runtime.
4. A Rust programmer reads it at once: structs, enums, `when` in place of `match`, traits, modules.
5. Typed capabilities, so tests and sandboxes swap IO at compile time.

### More of the owner's requirements, 2026-12-21

In the owner's words:

> I want the Rock programming language to have:
> - Sharable caches in between work trees on a localhost, no matter what host that is (macOS, Windows, or Linux).
> - It to be at least as fast, if not twice as fast, as BLUD.
> - Have a debugger that can step in and step out almost instantaneously with very little overhead.
> - Performance observability and monitoring to be first-class and always there.

> Also have something prepared for compiler plugins, take inspiration from Kotlin fir checkers and compiler
> plugins. Also let's get something like tear and aeneas built into rok early on for correctness and property
> testing and formal verification

("Rock" is rok and "BLUD" is Blood.) What each one means, as the owner chose on 2026-12-21. The issues
#13 to #22 place them in milestone 2; the owner's "early on" sets no date.

1. **One cache per user, shared by every worktree.** `~/Library/Caches/rok` on macOS, `%LOCALAPPDATA%\rok`
   on Windows, `$XDG_CACHE_HOME/rok` on Linux (`~/.cache/rok` when it is unset); `ROK_CACHE` moves it. It is
   content-addressed by definition hash, safe for parallel writers, and swept to a size cap. Compiled
   output holds no worktree path, so a result made in one worktree is reused in another; the debugger maps
   paths back.
2. **Faster than Blood, like for like.** rok dev builds against `blood --dev` for compile time, rok release
   builds against Blood's release for run time. Each must at least match, and 2x is the target. Blood's
   tools (bgrep, bjq, bfd, bdu, bawk) are ported to rok to compare run times.
3. **A built-in debugger: step in, out and over in under 1 ms.** It uses rok's own debug data and patchable
   code, attaching slows nothing until a breakpoint is set, and a debug build runs within 10% of a plain
   `quick` build. It speaks DAP, so editors use it. The operating system's debug calls are one of rok's two
   `unsafe` modules (see Decided).
4. **Always-on monitoring under 1% of run time, in the compiler and in every program.** The compiler reports
   time per phase and query hits on every build. Every rok program samples stacks and keeps coarse
   counters, readable live from the same machine without a rebuild. Exact counts and remote export are
   switched on per run; nothing listens on the network by default. The 1% is measured in CI. The one
   exception is rok built as a library inside someone else's app: there the host app switches the sampler on.
5. **Frame pointers in every build.** They cost one register. The run-time cost on x86_64-linux, against rustc
   without them, is to be measured; the limit is set from that measurement. On aarch64-darwin there is
   nothing to measure: Apple's arm64 ABI requires a frame record ("Writing ARM64 code for Apple
   platforms"), so rustc keeps frame pointers there already. They make the 1 ms step-out
   and cheap stack sampling possible. The owner: "if we find later it's a
   bottleneck to performance goals we can revisit before 1.0".
6. **Compiler plugins: checkers first, then generators.** Like Kotlin's FIR checkers [O9], a checker reads
   resolved, typed definitions and reports diagnostics; it runs as a query and is cached per definition.
   Declaration generators (Kotlin's FIR extensions) come next. No IR rewriting before 1.0: it would cost
   compile time and break the debugger's mapping, the shared cache and the monitoring. Plugins are rok
   code run in the compiler, pure by capability: a plugin's signature can't ask for `Fs`, `Net` or `Clock`,
   so its output depends only on its inputs, and its hash is part of the cache key. The compiler runs them
   in its MIR interpreter (see Compiling).
7. **Property and model tests in the language,** as tear does for Rust [O10]: generators derived for every
   type, `property` and `model` (state-machine) tests that `rok test` runs, shrinking, failures saved and
   replayed first, and a fake clock through capabilities. Tests compile only under `rok test`.
8. **Contracts, then a Lean export.** `requires` and `ensures` in the language, checked by the property tests
   at no cost to normal builds. Then `rok verify` exports the pure model of a program to Lean, as Aeneas
   does for Rust [O11, O12], cached per definition and run in CI, never in the edit loop. Second-class
   borrows make that translation simpler than Rust's.
9. **Self-hosting when it is no slower.** rok switches to compiling itself only once the rok-built compiler
   is at least as fast as the Rust-built one, cold and incremental. Until then self-compilation runs in CI.

What these cost, and why the owner accepted it: frame pointers and the always-on sampling take a few percent
of run time; debug data and the cache's disk reads take some compile time, kept lazy and small; Windows'
virus scanning makes the shared store slower there than on macOS or Linux; plugins add queries but no
rewrites. The verification and test features cost nothing outside `rok test` and `rok verify`.

More, the same day:

> Also design cli tools and lsp and something like go fmt so there is only one way to write and format the
> language unless that goes against other goals

> Also ensure that llms have a very easy time writing and understanding and debugging rok code. Probably
> need mcp with v2 spec for all rok tools

> Macros are something I think I want to support

10. **One way to write it: `rok fmt` with no options.** It prints the lossless syntax tree back in one
    canonical layout. Editors format on save through the language server, and `rok fmt --check` fails CI.
    The compiler still builds unformatted code, so the edit loop never stops for spacing.
11. **The language server is the compiler.** `rok lsp` runs the same queries as `rok build`, one process per
    workspace, reading and writing the shared cache. Diagnostics match the compiler's, a build's results are
    reused in the editor, and plugin checkers show live. It also serves `rok fmt` and the debugger.
12. **One `rok` binary, and its commands and MCP tools match one to one:** build, run, test, verify, fmt,
    lsp, debug, top, cache, expand, fix and explain. Every command has `--json` output, and `rok mcp`
    serves the same commands as MCP tools with the same names and schemas, from one table, so they can't
    drift. The debugger and the monitoring are tools too, so an agent can set breakpoints, step and read
    profiles. It targets the newest stable MCP revision.
13. **Easy for LLMs to write, read and debug.** Types are required on every signature, struct field and
    public item, and inferred only inside function bodies, so code reads without running the compiler and
    type checking stays local. Every error has a stable code, a JSON form and a suggested fix that
    `rok fix` applies, and `rok explain <code>` describes it. The language reference and an `llms.txt` are
    generated from the compiler, so they can't drift from it.
14. **Macros: typed syntax macros and compile-time functions.** Hygienic pattern macros match and produce
    typed syntax trees, not raw tokens, and Zig-style compile-time functions generate code. Both are pure
    by capability, like plugins, and cached per call site by the hash of their inputs, so an unchanged call
    is never expanded again. Expanded code is formatted, seen by the language server and the debugger, and
    shown by `rok expand`. Derives become ordinary library macros.

These cost little: formatting and explicit signatures are part of parsing and checking anyway, and macro
expansion is cached like any query. What macros give up is Rust's procedural macros on token streams.

### Designed in now for later goals

The owner, 2026-12-21, on what rok should grow into (dictated, so "Roc" is rok; shortened):

> built-in, native assembly lowering capabilities, similar to how PyTorch ExecuTorch does. [...] native GPU
> abilities [...] written purely in Roc. And it should have the ability to go to any of the various graphics
> backends. [...] iOS and Android support [...] data science and LLM training and inference with Roc's highly
> optimized language and compiler and debugger [...] a really fun, awesome, and powerful language to make
> video game engines, rendering engines, real-time ray tracing

> Most importantly, we should have some of those things in mind so we can build all of the language, compiler,
> and debugger tools that will best support those end goals and experiences

None of these features is in milestone 1, and mobile is low priority. But thirteen choices are cheap to make
now and expensive to change later, so the owner chose to make them now. Milestone 1's time targets are
unchanged.

For GPUs, numeric work and games:

1. **MIR keeps structured control flow** (#5, #6). `if`, `loop`, `break`, `continue` and `return` stay nested
   regions in the flat arrays, and `quick` flattens them as it emits. A closure's `break` or `return` out of its
   call is an explicit exit in the MIR: a back end lowers it to a checked return value, or to a branch where the
   closure is inlined. Metal's shading language has no `goto` and WGSL and Vulkan's SPIR-V need
   structure [T1, T2, T3]; fusing loops, vectorizing and differentiating want it too.
2. **Scalar and vector types are data** (#5): interned as kind, bits and lanes, with size and alignment read
   from the type. Nothing assumes a value is 8 bytes. `quick` rejects what it can't emit yet.
3. **MIR pointers carry an address space** (#5). It is always `host` for now, and inferred: users don't
   write it.
4. **One set of float rules** (#5, #6): strict IEEE by default in the CPU back ends and the interpreter. Fused
   multiply-add is explicit, and "may reorder" is a flag on an operation. There is no global fast-math. GPU
   languages allow some differences, so a GPU back end follows the same rules where it can and documents the rest.
5. **A back end returns an artifact** (#6, #7): its kind, bytes, relocations, bindings, source map, frame
   size and callees, for one definition, instance and target. Source-map offsets are relative to the definition
   and hold no path, so moving text above it changes nothing. Machine code for this executable is one kind.
6. **An artifact's cache key names what made it** (#4, #13): beside the compiler version, options and plugin
   hashes, it has the back end, the `Target`, the instance's arguments and the artifact kind. A front-end result
   is keyed by the compiler version and by what its query read, options and plugin hashes included, so parsing and
   checking are reused across targets and back ends, and between `rok build` and `rok lsp`. What the interpreter
   computes is the exception: it uses the target's memory layout, so its results name the `Target` too.

For mobile, and for rok inside other programs:

7. **One `Target` record** (#13): architecture, OS, device or simulator, minimum OS, SDK, page size, object
   format, and CPU or GPU features with a fixed baseline per architecture. Code is keyed by all of it; a front-end
   query only if it asks, for a layout or a target condition. Only the command line reads the host, once, to fill
   in the default.
8. **Code blobs are position-independent with symbolic relocations** (#6, #7). The Mach-O executable is one
   writer over them; static and shared libraries are others, later. Page size comes from `Target`.
9. **The runtime can be a guest** (#6, #15). Start-up can run twice without harm, from `main` or from an exported
   function; any thread may enter; as a guest it takes over no signals; and its symbols carry a prefix per
   library, so two rok libraries fit in one app.
10. **Panics abort, and leave enough for crash tables** (#6), as described under Memory.
11. **The debugger's controller is separate from the process it controls** (#14). It talks to a small interface:
    memory, registers, breakpoints, write code. `debug/os` implements it for local processes. From iOS 26 an
    app on a device can't make code it wrote itself executable [T6], so a remote implementation comes later, and so
    can a GPU one.
12. **Interpreted and compiled code can share values** (#16). The interpreter keeps values in the target's memory
    layout, as typed buffers: pointers in them are symbolic (a buffer and an offset) and padding is zeroed, so
    results stay deterministic. A call doesn't assume how its callee runs. For now everything inside the compiler
    is interpreted, so this needs no `unsafe` there.
13. **The host app switches monitoring on when rok is a library** (#15): the exception in requirement 4.

The GPU layer takes after Rune's rune-gpu and rune-wgsl [T7], written in rok. From ExecuTorch it takes the idea of
lowering part of a program to a chosen target ahead of time [T4].

A GPU kernel is a `kernel fn`: ordinary rok that also runs on the CPU, and that can't allocate, open files or
print.

GPU back ends come in this order: Metal, Vulkan, then CUDA. The goal is that the compiler, the GPU layer and the maths
are all rok, with only the vendors' drivers outside. A program can choose a vendor's maths library for speed; rok's
own is the default. Until rok compiles itself (goal 9), the compiler is Rust. `quick` comes first and Cranelift after
it, for optimized builds, and releases use the system linker. The last two go when rok's own are as good: Cranelift
once rok's optimizer matches its run time, the system linker everywhere a platform doesn't demand it, as App Store
builds may.

Once SIMD and the GPU layer work, machine learning comes before games and rendering:

- **Tensors on rok's own small IR,** which fuses and plans memory with rok's cache and debugger. MLIR isn't linked
  in. An export to StableHLO [N7], for accelerators that need it, comes later.
- **An access out of bounds in a kernel is always checked,** in release builds too: the program stops and names the
  line, in a release build when it next waits for the GPU. On an M3 Max this cost 0 to 3% in six kernels. Loops that
  can't be checked as a whole cost more: 52% in a plain matrix multiply, and up to 4.4 times with positions over two
  billion ([gpu.md](gpu.md)). Other checks in kernels are for dev builds only: in a release build a division by zero
  gives 0, and a conversion that doesn't fit the nearest number. The same `kernel fn` called on the CPU stops.
- **Safe, portable SIMD types and intrinsics for everyone; inline assembly only in modules the project lists as
  trusted,** since rok can't check it.

Not decided yet: how a guest is sampled without signals on Linux and Android, and the shape of the mobile
packages.

### Built in: tasks, networking, logging, and later encryption

The owner, 2026-12-21:

> One thing rok needs built in is the equivalent of tokio, rustls, ring, and related concurrency and networking
> basic components

> Also need built in logging that can leverage rust and swift concepts to do best possible redacting

And on 2026-12-22:

> Initial versions of rok probably shouldn't have any crypto and just focus on making rok good and stable, then
> eventually adding crypto to stdlib

They ship with rok's standard library, encryption later than the rest, and a program that doesn't use them doesn't contain them. The owner chose
the main line of each goal. These details are proposals and may change: kqueue, io_uring and IOCP; the 100,000
idle connections, a test size nobody has measured yet; s2n-bignum beside fiat-crypto; crash reports following the
logging rules; and testing `secret` code for timing on the machine code.

15. **Lightweight tasks, with no `async`.** Code is written as plain blocking code, and any function that has the
    capability for it can wait. A task lives in a scope that waits for it or cancels it, so none leak, and it may
    borrow from that scope. A cancelled task's wait returns an error, so it leaves through ordinary returns and drops
    its values; a panic in a task aborts the whole program. There is one scheduler per core, over kqueue, io_uring
    (epoll where that is blocked) and IOCP. Each task has its own stack: the compiler works out its size where it can,
    from the frame sizes and callees each artifact records, and a guard page catches overflow. So a function checks
    nothing on entry, unless its frame is larger than the guard page: then it touches each page of the frame in order,
    so it can't step over the guard (#6). Before the design is final, a benchmark against tokio [N6] has to confirm
    it, on throughput, latency, and memory with 100,000 idle connections, naming the page size. A first prototype is
    as fast as tokio on an even load, and holds 100,000 idle connections in 206 MiB with small packed stacks, 1,574
    MiB with ordinary ones, and 163 MiB in tokio (**measured** on an M3 Max, #133). So a task gets a small stack where
    its size is proved, and a larger one elsewhere: packed small stacks have no guard page, so only a proved size may
    use one; rok can say which tasks need a large one, and why.
16. **Later: encryption from proven algorithms, and TLS in rok.** The first versions have no encryption, no TLS and so
    no HTTPS (**owner**, above). When it comes, rok gets its own implementation, compared with proven code in local
    experiments that swap one for the other ([crypto.md](crypto.md)); that code isn't committed here. The core
    arithmetic uses algorithms from projects with machine-checked proofs, such as fiat-crypto and s2n-bignum [N1, N2]; we don't invent any. Their proofs cover
    their own code: fiat-crypto's generated arithmetic, and s2n-bignum's machine code. They don't cover code we
    write from the same algorithms, and [inspiration.md](inspiration.md)'s rules, ideas and not code, and no binaries, stand. So
    published test vectors, differential tests and an outside security review come before anyone relies on it. TLS
    follows rustls's design [N3]: no input or output of its own, and safe defaults only.
17. **A `secret` type.** Code on secrets may not branch on them, index by them or use an instruction whose time
    depends on them, such as division. The mark stays on the type in MIR, so a back end knows; no back end may add
    a timing difference, and tests on the machine code check it. A secret can't be logged: that is a compile error.
    Nor may one appear in a literal or a compile-time function, since the shared cache or `--json` would keep it.
18. **Logging that hides by default.** Fixed text shows, and every logged value is hidden unless its type or the log
    line marks it public. That is stricter than Swift's unified logging [N4], which hides strings and objects by
    default but shows numbers. As with Rust's secrecy crate [N5], a type can carry the rule, so it holds wherever the
    value goes. A hidden value shows as `<hidden>`; a line can ask for a code instead, made with a random key for that
    run, so two lines can be matched and the value can't be guessed from it. The debugger shows its user ordinary
    values. Agents, through the MCP tools, and logs while developing get them only with `--show-values`, and crash
    reports hold none. Nobody sees a secret. Logging needs a capability, as waiting and starting a task do, so plugins
    and compile-time functions stay pure.

Not decided yet: how the sampler sees waiting tasks and stays off small task stacks, how Cranelift can be held to the
rules for secrets, and where TLS's ciphers and hashes come from.

### Not now

- Verifying the compiler, and dependent types.
- Resumable effect handlers, resumable generators and `async` functions. Lightweight tasks instead (goal 15).
- Procedural macros on token streams. Typed syntax macros and compile-time functions instead (goal 14).
- Lifetime parameters in signatures, specialization, negative impls, auto traits leaking out.
- Source compatibility with Rust, or a Rust FFI. A C ABI is enough.
- A package registry: a workspace is a store.

## Why rustc is slow

rustc runs each phase (parse, expand macros, resolve, type check, borrow check, lower to MIR,
monomorphize, generate code) as a memoized query, and revalidates them red-green between builds
[R10, R11]. Where its time goes [R2, R4]:

- **Checking and libraries:** the front end dominates, and it ran on one thread until recently. The
  parallel front end is nightly only; its **claim** is up to half the wall time on real code, for more
  memory [R1].
- **Clean debug builds of binaries:** mostly LLVM, which is parallel across codegen units.
- **Monomorphization:** libraries defer it, so the final binary pays for every generic its
  dependencies use.
- **Incremental rebuilds:** linking, the one step that isn't incremental. LLD by default on x86_64
  Linux cut a ripgrep incremental debug rebuild by 40% (**claim**, [R3]).
- **What users say:** in Rust's 2025 survey, incremental rebuilds were the top complaint, and 55% wait
  over 10 s for one. It names rebuilt workspace crates, linking from scratch and derive macros expanded
  again every build [R4].

The Cranelift back end makes debug builds faster where much code is generated: tinkworks/brrrlift
**measured** a clean build 26.5% faster on a 52-crate workspace, and an incremental rebuild no faster
[R6, R7]. rustc-perf shows steady gains of about 3% a period, not steps [R5, R8]. The 2026 roadmap aims
at a TPDE back end, relinking instead of rebuilding, and incremental linking with Wild [R9].

The language features that cost the most compile time are the ones rok leaves out or limits:
procedural macros run on every build, monomorphization of every generic, a trait solver with
projections and blanket impls, whole-body lifetime inference, crates as the unit of compilation,
build scripts, full debuginfo, and an external linker.

## What rok does about it

### Memory

- **Values with second-class borrows.** Values are owned, and moved unless they are small and simple. `&` and `&mut`
  can be parameters and local variables, and can't be returned, except as a projection of a parameter. A struct can
  hold one that never outlives the function that made the data, so no lifetime appears in a signature. Borrow checking
  is local to each function and needs no region inference across items: cheap, and easy to make incremental (Hylo,
  Blood) [O6, B1].
- **Owned heap types** (`Box`, `Vec`, `String`, `Map`) live in the standard library on a small trusted
  runtime. Sharing goes through `Rc`, `Arc` and arena indices. An `Arena` capability gives bump
  allocation with a lexical lifetime [B5].
- **Bounds** are checked, and a check goes away when the type checker can prove the range. No SMT solver.
- **Drop** happens at the end of scope. A value given away in only one branch is dropped at the end of the other.
  A panic aborts: there is no language unwinding [A3]. The back end
  records each prologue, so a writer can emit the call-frame tables that crash reporters and system
  unwinders read, on targets that need them [T5].
- Generational references stay a possible escape hatch for graph-shaped data, not the default: they
  cost a check on every dereference [B8, O6].

### Types and generics

- Traits with at most one level of associated-type projection, no blanket impls over foreign traits,
  and an orphan rule, so resolving an impl is a table lookup on (trait, type), not a search.
- **Generics compiled once for each shape of type,** in dev and release builds. Types share a copy only where the
  machine code would be the same, so nothing runs slower for it. Swift and Rattle go further, with one copy for all
  types [A3, A4, O7].
- **Capabilities:** `fn save(n: Note) needs Fs, Clock throws IoError`. They are passed as hidden parameters in
  registers, which costs little at run time (#140), with no continuations [B1, B2].

### Compiling

- **The unit is the definition, not the crate.** A store holds each definition under a hash of its
  resolved, normalized form; files are views of it (Blood) [B1].
- **Queries with red-green revalidation**, our own implementation of Salsa's design [O1]. A definition's
  signature and its body are separate queries, so editing a body invalidates only that body and its code.
- **Flat, data-oriented IR:** arrays, typed `u32` indices and interned types, parallel across
  definitions (Zig, Rattle) [A4, O5].
- **Three back ends behind one MIR:**
  1. `quick`, a single-pass emitter from MIR to machine code for aarch64-darwin and x86_64-linux with
     linear-scan register allocation: the default in the edit loop [A4, O3].
  2. `cranelift`, through the Cranelift crates, for optimized builds that are still fast, and wasm [O2].
  3. LLVM, later and only if Cranelift's run time misses the goal.
- **An interpreter for the same MIR,** small and without `unsafe`, runs plugins and compile-time functions
  inside the compiler, with results cached per definition. So the MIR must be interpretable as well as
  compilable. Compiling hot plugins with `quick` can come later.
- **Our own linker**, which writes code per function and patches the previous executable in place
  (Rattle, Zig, Wild) [A3, O4, O5]. The system linker only links a release.
- **Deterministic output:** the same store gives the same bytes, so mek can reuse a result by its inputs.

## The language's rules so far

The owner chose these on 2026-12-21 and 22, from options we proposed. The one marked **(for now)** may be relaxed
later without breaking code. The subset under First milestone says what is built first; most of this comes later.

**Numbers**

- **Overflow stops the program in dev builds and wraps in release builds,** as in Rust. `rok test` and the compiler's
  interpreter always check. The owner first chose a stop in every build, and changed it on seeing the cost: on an M3
  Max, summing 4,096 `i64`s in Rust took 1,098 ns with a check on each step and 264 ns without
  ([bench](../bench/README.md#what-the-rules-cost)). `+%`, `-%` and `*%` wrap in both.
- **On the CPU, what has no answer stops in every build:** dividing by zero, the smallest `i64` divided by -1, an
  index out of bounds, and a conversion that doesn't fit. A shift by the type's width or more stops in dev builds. In
  a GPU kernel only an index is checked in a release build; a dev build checks the rest too, and the debugger can step
  through the failing item.
- **Dividing a nonzero float by zero gives infinity,** and zero by zero NaN, as IEEE 754 says.
- **Float arithmetic keeps its written order,** except in rok's own `sum`, `dot` and tensor operations. Those add in
  fixed groups, so the answer is the same on every run and machine, and a loop can opt in. A dot product of 4,096
  `f32`s in Rust took 2,907 ns in strict order and 204 ns in groups of 32
  ([bench](../bench/README.md#what-the-rules-cost)).
- **A conversion is automatic only when no value can be lost,** such as `i32` to `i64`. Any other is written out and
  says what happens. `u64(x)` stops the program if the value doesn't fit, and `i64(1.9)` stops because of the
  fraction: `i64(x.round())`, `floor` and `trunc` say how to drop it. These three give a float, so they never fail.
  `u64.wrap(x)` keeps the low bits and `u64.clamp(x)` gives the nearest value that fits. `f32(x)` rounds to the
  nearest `f32` and stops only if the value is too large, and `f64(n)` rounds a whole number that no `f64` holds
  exactly.
- **`let x = 0;` is an `i64` from its own line (for now).** Comparing it with a `u64` later is an error that suggests
  `0u64`.
- **Lengths and positions are `i64`,** so `let mut i = 0; while i < items.len()` needs no conversion. A negative
  position stops the program, like one past the end.

**Expressions and names**

- **Evaluation is left to right, always,** so `a[i()] = v()` calls `i` first, unlike Rust, and `x += v()` reads `x`
  before it calls `v`.
- **A name can be reused** in the same function, as in Rust.
- **An ignored result is an error,** unless written `let _ = compute(x);`.
- **An unused variable is an error.** The message shows everything else that has to change with it, and the automatic
  fix removes the whole chain but keeps the calls. `rok fix` makes it unasked. A command also answers what would fail if a line or a variable were
  removed (#119).
- **`items.len()`** is the length of an array or a slice.
- **`for user in users { … }` means `users.each(|user| { … })`,** and `for i in 0..10` counts from 0 to 9. `break`,
  `continue`, `return` and `?` work as in any loop. `for user in &mut users` changes the items, and without `&mut` it
  only reads them.
- **`xs.swap(i, j)` trades two elements,** and a second function lends two at once and stops the program if they are
  the same.
- **A library's type can take an `f"…"`** (#31): `db.query(f"select name from users where id = {id}")` gets the fixed
  parts and the values apart, because `query` asks for the library's type. While compiling, the library may check the
  fixed text, prepare a result and generate code, and reads only files that the program names. SQL and HTML are for
  libraries, not for the standard library ([text-libraries.md](text-libraries.md)).
- **A constant has a name and a type, and any function on its right** that prints nothing and touches nothing outside:
  `const TABLE: [u64; 256] = checksums();` ([comptime.md](comptime.md)).
- **Values go into text with `f"Hello, {name}"`.** In a plain string, braces are plain characters. Formatting is
  ordinary functions: `{price.fixed(2)}`. One character is `'a'`.

**Data**

- **`when` takes a value apart and gives one back.** Leaving out a case is an error, and `else` covers the rest. `_`
  stands for a part that isn't used, and a case with an `if` doesn't count as covering its kind. With nothing after
  it, `when` is a chain of conditions. `|` joins cases that share an answer:

  ```rok
  let fee = when payment {
      Card(_, bank) if bank == home -> 0
      Card(_, _) -> 3
      Cash | Voucher -> 0
  }

  let size = when {
      n < 10 -> small
      n < 100 -> medium
      else -> large
  }
  ```

- **An enum's cases are named with it,** `Payment.Cash`; inside `when` the short name is enough. Cases begin with a
  capital letter and names with a small one, so a mistyped case is an error and never a new name. The parts of a case
  have names: `Card(number: i64, bank: Bank)` is made as `Payment.Card(number: 42, bank: home)`, and `when` takes them
  by position.
- **A struct of simple data is copied if it is small,** up to 64 bytes. A larger one is moved, borrowed, or copied on
  purpose with `.copy()`. One that owns memory, or holds a secret, is never copied by itself. In Rust, passing a 64 KB
  struct took 606 ns copied and under 1 ns borrowed ([bench](../bench/README.md#what-the-rules-cost)).
- **A struct that holds a reference is a `view struct`,** and lives no longer than the function that made the data
  runs, so no lifetime appears in a signature. The checking cost is to be measured.
- **Structs and enums get `==`, printing and use as a map key by themselves** if every part has them, and `Pair<A, B>`
  if `A` and `B` do. In another folder, printing shows only the `pub` fields and writes `..` for the rest:
  `User { name: "Ann", .. }`.
- **Generics are written as in Rust:** `fn largest<T: Ordered>(items: &[T]) -> &T?`, which gives a `&T` that may be
  missing. A function that copies a `T` says so, `T: Ordered + Copy`. A type at a call is `parse<u64>(text)`, and a
  parameter that takes a function is `test: fn(User) -> bool`.
- **A trait is implemented in the folder of the trait or of the type,** where the type of `Vec<User>` is `Vec`. Its
  methods need no import.
- **Closures are written as in Rust:** `users.filter(|u| u.age > 18)`. In one passed to `each`, `continue` goes to the
  next item and `return` leaves the enclosing function.
- **Iterators with `next()`** cover what `each` can't, such as merging two sorted files. The short form stays the
  normal way.
- **A reference to a temporary value keeps it alive,** as in Rust: after `let r = &5;` the value lives as long as `r`
  is used.
- **Methods** are written in `impl User { }` blocks.
- **A call shows what may change:** `sort(&mut items)`, or `sort(items)` where `items` is a `&mut` already. The other
  arguments may read what the call changes, `push(&mut s, s.len())`, but a change inside a change is an error whose
  fix writes two lines. A method call doesn't: `items.push(5)`, where `items` is declared `let mut` or is an `&mut`
  parameter.
- **Arguments can be named, and parameters can have defaults** (#118): `connect(host, timeout: 30)`.
- **A `Map` has no fixed order.**
- **`text.len()` counts bytes,** as in Rust; characters, and what a person sees as one, have functions with other
  names. A cut inside a character stops the program, and a second function gives `none` instead.
- **Text in quotes works where a `String` is needed,** and takes no memory until it is changed.
- **The compiler refuses data races.** A task gets its own data, data nobody changes, or data behind a lock or
  channel.

**Errors, missing values and contracts**

- **`throws` and `throw`, with `?` at the call.** A function's first line lists the enums of errors it can throw,
  `throws LoadError, NetError`, and `throw LoadError.NotFound` does it. A call that can throw is either marked with
  `?`, which passes the error on, or handled on the spot, so every exit is visible. It is an ordinary return, with no
  unwinding. An error that leaves `main` is printed, and the program exits with 1. Where two enums have a case of one
  name, `when load(path)` names the enum too, `IoError.NotFound`. Errors aren't in milestone 1; the MIR leaves room
  for a function with two ways out.
- **An error can be handled on the spot:** `load(path) else default_config()`, or `when load(path) { ok(c) -> c … }`
  to treat each kind on its own. Every kind has to be covered.
- **`User?` is a value that may be missing,** and `none` is the missing one. `let user = find(id) else return` and `if
  let user = find(id) { … }` give the found value a name, as a plain `User`.
- **Contracts are written under the signature,** one condition a line (#18). `result` is what the function returns,
  and `old(x)` is `x` as it was at the call:

  ```rok
  fn clamp(x: i64, low: i64, high: i64) -> i64
      requires low <= high
      ensures low <= result && result <= high
  {
  ```

- **A property test has its own keyword** (#17): `property name(a: i64) requires a > 0 { … }`. A failure found is
  saved in `rok-failures/`, in Git, and kept after the fix. Every run tries the same inputs, and a nightly one looks
  for more.
- **A stopped program says where.** `rok run` shows the file, line and column. Run on its own, a program prints the
  function and a position, and a `rok` command turns that into a line. So a line added above changes no compiled code.

**Programs and projects**

- **A folder is a module.** Its files see each other with nothing to declare. `use net.http;` names another folder,
  and each use says it again: `http.get(url)`. Folders of one project may use each other.
- **A project's code is in `src/`,** so `src/net/http` is `net.http`. `src/main.rok` is the program, and each file in
  `src/bin/` is one more.
- **A name is private to its module** unless marked `pub`, and so is each field of a `pub` struct. A folder inside the
  module is another module and sees no more of it than any other.
- **`main` lists what the program may touch:** `fn main() needs Fs, Net`. Anything else is refused. A call names what
  it uses: `Fs.read_text(path)`. A listed capability that isn't used is an error in `rok check`, the editor and tests,
  but the program still runs.
- **A part of a program can get less:** `with Fs.folder("downloads")? { … }`.
- **Tests see pretend files, clock and network,** and can ask for a real scratch folder.
- **Printing needs `Out`,** which `main` always has, so hello world lists nothing. `debug(x)` works anywhere without
  it: it writes to a separate stream, a release build refuses it, and it never shows a secret. In milestone 1, which
  has no `needs`, any function can print.
- **A system library is declared where it is used** (#41): `extern framework "Metal" { fn … }` names the library and
  the functions called. Your own project may do this, and a library only if your `rok.toml` names it.
- **A macro looks like a function over pieces of code** (#30): `macro assert(cond: expr) -> stmts { … }`, called as
  `assert!(total == 10)`.
- **Each item of a GPU kernel writes only its own part of the result.** A kernel is given buffers, not the program's
  own slices. Starting one reads like a call, and the program waits when it uses the result.
- **A secret becomes an ordinary value only through `reveal(key, "why")`.** In a log, `{public(ms)}` shows a value and
  the others are `<hidden>`. The debugger shows you ordinary values; agents and dev logs see them only with
  `--show-values`, and nobody sees a secret.
- **Dev builds can optimize the parts you pick:** libraries, and the modules a project lists, are compiled with
  optimizations and kept in the shared cache, so the code being edited still compiles at once.
- **Lists, maps, text, the basic traits and the capabilities need no `use`.** Everything else in the library does:
  `use std.json;` ([library.md](library.md)).
- **A small `rok.toml`** marks a project and holds things like its name and version. A single file, or a folder
  without one, still builds. A project may be named `my-tool`, and code imports it as `my_tool`.

**Commands**

- **Exit codes are the same for every command:** 0 done, 1 the answer is no, 2 wrong usage, 3 the code has errors, 4 a
  file couldn't be read or written. `rok run` gives the program's own code once it runs, and `--json` tells the two
  apart. A `main` that returns 256 or more stops with an error.
- **A byte-order mark at the start of a file is accepted,** and `rok fmt` removes it.
- **A column counts characters.** `--json` also has byte offsets, and the language server converts for editors.
- **`rok build` puts the finished program in a build folder,** or where `-o` says. Apart from a `.gitignore`, nothing
  else goes there: the cache is per user (goal 1).

Not decided by the owner, but taken as usual unless they object:

- `<<` drops the bits it shifts out, and in a release build a shift uses the count modulo the type's width, as Rust
  does;
- `let x: f64 = 1;` is allowed, because 1 is exact;
- fixed arrays have the same 64-byte limit for copying as structs;
- `_name` is for a variable that is unused on purpose;
- `else` is for the rest in `when`, and `_` for an ignored part. A case ends at a line break, unless the line is
  inside brackets or the next one starts with a binary operator or `.`; so a case can't start with one of those, and a
  pattern or condition that would is put in parentheses. `|` may stand inside a part, `Paid(Cash | Voucher)`;
- a name that touches a quote is an error, so that string prefixes can be added;
- the words of the language. Reserved, beside those in use (`break`, `continue`, `else`, `false`, `fn`, `if`,
  `let`, `loop`, `mut`, `return`, `struct`, `true`, `while`): `const`,
  `dyn`, `enum`, `extern`, `for`, `impl`, `in`, `move`, `none`, `pub`, `self`, `Self`, `throw`, `throws`, `trait`,
  `type`, `use`, `when`, `where` and `with`. Special only in their place, and free as names elsewhere: `as`, `check`,
  `ensures`, `framework`, `kernel`, `macro`, `model`, `needs`, `ok`, `old`, `op`, `property`, `requires`, `result`,
  `secret` and `view`. After `->`, `needs`, `requires` and `ensures` begin a clause if something other than the body
  or another clause follows; otherwise they name a type;
- `rok fmt` turns neither `for` nor `each` into the other, and the body of a `for` is checked as a loop's body, so a
  view of something made in one turn can't outlive it;
- a parameter's name is part of the signature's hash; defaults have a query of their own, so a changed one recompiles
  only the calls that use it;
- a negative number from `main` stops with an error too;
- a value given away in only one branch is dropped at the end of the other;
- a folder without `rok.toml` needs no `src/`;
- a field that is a `secret` takes away `==`, printing and use as a map key. Two secrets are compared by themselves,
  which gives a secret answer. `debug` shows such a struct, with `secret` for the field;
- an error that leaves a `property` fails it and is printed, as for `main`;
- a map with a fixed order may come later, as a type of its own;
- all files share one set of names in milestone 1;
- a path is text, and a file name on Linux that isn't valid text is listed and marked;
- a type can write its own `==` or printing, which then wins; an error about a missing one names the part that lacks
  it;
- a `Map`'s order is the same on every run in tests, plugins and compile-time functions. In a program it is drawn once
  for each run, so a function without `needs` that goes through a `Map` can differ between runs, never within one;
- a line from `debug` may not appear when rok reuses a result;
- a closure that is stored or handed to a task can't `return` from the function around it;
- the command that answers what a removal would break is called `rok whatif`;
- a reference that is returned borrows from every reference the function was given;
- a contract that doesn't type check is an error in the editor, `rok test` and `rok verify`, but `rok build` still
  builds;
- modules that a dev build optimizes still check overflow, and their generics are specialized;
- the build folder is `build/` where `rok build` runs.

Not decided yet: whether `debug` works in a `kernel fn`, which capability a call to an `extern framework` needs, how a
stopped program avoids macOS's crash report, and how a loop opts in to grouped float sums.

## Benchmarks

**Compile time:**

1. Hello world, `fib` and `sieve`: cold, unoptimized and optimized, against [the rustc baseline](../bench/README.md).
2. Generated programs of 10k, 100k and 1M lines, with many small functions and deep call graphs, and
   generic instances once generics land: lines a second and peak memory.
3. Incremental: edit a body, edit a signature, add a function. Time to a running binary at each size,
   against rustc incremental with LLD, rustc with Cranelift, and Blood `--dev`.
4. rok compiling itself, cold and incremental, once it can.

**Run time**, against rustc `-O3`, `clang -O3` and Blood:

5. The Benchmarks Game set: n-body, spectral-norm, fannkuch-redux, mandelbrot, binary-trees, fasta,
   k-nucleotide, and regex-redux later.
6. Blood's own workloads (a grep, a find, a jq and an awk) on its published inputs and method:
   hyperfine with 3 warm-ups and 9 runs, the median, outputs hash-checked [B2, B3]. This is the direct
   test of "at least as fast as Blood".
7. Levenshtein distance over many word pairs, in plain, bit-parallel, SIMD and Metal rows that are never mixed (#77).
8. For each: wall time, peak memory, stripped binary size, and the start-up time of an empty `main`.

**The compiler itself:** IR bytes per source line, the query hit rate after an edit, and time per phase,
from the first day.

## Blood's numbers so far

Every one is a **claim**: Blood's compiler was not public on 2026-12-21, so we could time nothing
[B1]. On an Apple M5 Max, with hyperfine as above [B2, B3]:

| Tool | Against | Claim |
|---|---|---|
| bgrep 0.1.5 | ripgrep 16.0.0 | 1.15x on a literal search, up to 3.26x on compressed files; a binary half the size |
| bjq 0.1.0 | jq 1.8.2 | 13.3x to 30.0x on 22.7 MB of NDJSON; 12.6x to 17.4x against jaq 3.2.0 |
| bfd | fd | 1.88x faster, 3.58x less memory |
| bdu | dua, dust | 1.12x faster than dua, 12.6x less memory than dust |
| bawk | gawk, mawk | 3.04x faster than the faster of the two |

These measure each tool's algorithms and libraries, not code generation, and Blood publishes no
compile times. Its build commands show it can emit LLVM IR that `clang` links [B5, B6]. On Hacker News,
commenters doubted the numbers until the source ships [B4].

## Decided

The owner, 2026-12-21:

- **Second-class borrows, with short-lived views,** as described under Memory. A struct may hold a reference that never
  outlives the function that made the data, which covers parsers and iterators.
- **Internal iteration, fused.** `each`, `filter`, `map` and the rest take closures, and the compiler fuses a chain
  into one loop. `break` and `return` work inside the closure, so the MIR needs closures that can break out of the
  call or return from the enclosing function. There are no resumable generators; iterators with `next()` (#121) cover
  merging and pausing.
- **Plugins and compile-time functions run in a MIR interpreter** inside the compiler, as described under
  Compiling (#16, #31).
- **Lightweight tasks, proven encryption (not in the first versions), a `secret` type and logging that hides by default,** the main lines of
  goals 15 to 18. The task design is final only once a benchmark against tokio confirms its speed and memory.
- **The 2 ms parse goal of #3 is to be met on several cores,** by parsing parts of a program in parallel. It can hold
  only when other cores are free, so the benchmark reports one core and several, and names the count: it is met from 3
  cores on, on an M3 Max ([bench](../bench/README.md)). The tree and the diagnostics are the same however many threads
  run.
- **The `quick` back end first,** for milestone 1; Cranelift next, for optimized builds that still compile fast.
- **Thirteen choices made now for GPUs, numeric work, games and mobile,** listed under Designed in now for later
  goals. They add shapes to milestones 1 and 2, not features.
- **`unsafe` in two modules only,** each listed in AGENTS.md's unsafe boundaries when its code lands, with its
  own tests:
  - the runtime's, which holds the memory under `Box`, `Vec` and the rest of the heap, switches task stacks and calls
    the system's fast network interfaces (goal 15);
  - `debug/os`, the debugger's Mach, ptrace and Windows debug calls (#14).

  The lexer has none: the owner chose the safe version.
- **Targets are set now and re-based when Blood ships:** milestone 1's targets are set now from rustc: its
  run time is relative to rustc, the compile times are absolute. When Blood's compiler is public, it is timed
  like for like and the targets rise to at least match it.
