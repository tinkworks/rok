# rok: machine code for arm64

Two layers (#6): `quick`, the back end that makes a function from its [MIR](mir.md) in one pass, and under it the machine layer,
which knows nothing of MIR.

## The quick back end

`src/codegen/quick/`. It walks the operations once, forward, looks at most one ahead, and has no pass before that.

| File | Holds |
|---|---|
| `mod.rs` | `Quick`: a body in, an artifact in the store out; the walk |
| `convention.rs` | where arguments, results and exits are. No other file knows |
| `words.rs` | where values and locals are, and which registers are free |
| `place.rs` | places as addresses, and whatever is no value: copies, `make`, `fill` |
| `number.rs`, `call.rs`, `region.rs` | arithmetic, calls, and what branches |
| `object.rs` | a function's code without a store, for the query and the shared cache |

```rust
let mut quick = Quick::new(&mut store)?;                  // one for each thread, with its own store
let id = quick.function(&mut store, &mut symbols, def, &body)?;   // `symbols` gives a definition's symbol
runtime::add_to(&mut store, main, used)?;                 // with `quick.used()` of all threads
```

It refuses vectors, and integers of other sizes than 8, 16, 32 and 64 bits, with `Error::Unsupported`. A body has to be valid.

### Where things are

- **A value** is one or two words, each on its own: in a register of x9 to x15, in the frame, or not made yet because it is
  a constant, a string's address, or still in a local's register. So `load _1`, `len _1`, a `bounds` and a conversion that keeps the
  bits are often no instruction. If the local changes first, the value gets a register of its own.
- **When x9 to x15 run out,** the value that was made first goes to a slot, and is loaded where it is used. What the operation itself
  holds can't go there, so that has a bound: six of the seven, however long a place is. A test takes the seventh away.
- **A local** has one home from `live` to `dead`: x0 to x7 if nothing is called while it is live, a parameter in the register it came
  in; else x19 to x28; else, or if its address is taken or it is no value, a slot. `Quick::homes` says which, for the debugger (#14).
- **A number fills its register,** widened by its sign, whatever its type. So one of up to 32 bits is added in 64 without loss, and
  fits if widening its lowest bits gives it back.
- **Before a region opens, every value that waits goes to the frame.** So each way out of it finds them in the same place, and no
  branch needs moves. It costs a store and a load for a value that waits across an `if`, a `loop` or an `on_exit`.
- **Before a call,** the values in x9 to x15 go to the frame. They are loaded when they are used, not before.
- **Nothing in a loop that this back end writes itself,** for a large copy or a `fill`, may make room for a register: `reserve` does it before.

One operation ahead, it sees that a comparison is only branched on (`cmp`, `b.cond`), and that a result is only set to a local, returned, or
passed to the call that comes next. Then it is made where it goes. And if the next operation is arithmetic on what a call returned, it reads that from x0.

### What isn't done twice

`Known` in `words.rs`. In `all[i].by.x = all[i].by.x + 1`, the second check and the second address cost nothing:

- **A check that passed** (`checked`, up to eight): this local's register is below that length. **An element's address**
  (`elements`, the last two), made from a base, an index and a size, stays in its register of x9 to x15.
- Only what locals in registers hold counts, since nothing else changes them unseen: `detach`, which comes before each change, forgets what
  is made from that register.
- **At the start of a loop, at an `else` and at the end of a region all is forgotten,** because the code there is reached in more than one way.
  Inside an `if`, what was known before it stays known.
- A call loses the addresses, and an address makes room before any value does. So remembering one never sends a value to the frame.

A division by a power of two, signed or not, takes one to four instructions instead of `sdiv`.

### Calls

Apple's C convention, between rok's functions too: a struct or an array of up to 16 bytes goes in one or two registers, a larger one is copied
and its address passed, and a larger result is written where x8 points. What rok adds:

- A number is widened to 64 bits by whoever makes it, not only to 32.
- A function with exits leaves 0 in x8, or the exit's number. What an exit carries goes where a result would. If one of them is
  larger than 16 bytes, the caller gives the address of a slot that has room for the largest.
- A result is written straight to its local, but not if a reference to that exists: `p = f(&p)` gets a slot, and a copy.

### What an artifact says

- **Source marks hold nodes, not bytes.** The MIR names a node of the definition's tree, since an offset would change the code
  with every space. So a failed check says `integer overflow at node 57 of f`, and whoever shows the message has to look the node up.
- **Relocations and calls** are the machine layer's: `Artifact::calls`, `calls_itself`, and `calls_indirectly`, which is never set so far,
  because MIR has no functions as values.
- **Where a local lives** is known without a cost, but not between which two bytes of the code: `Asm` doesn't say where it is.
- **A function's code** follows from its body, the target, and the names of the function and of what it calls. A definition's own name is in it, for
  the messages. `Object` has the same with definitions and strings in place of symbols, and stores its bytes. The query
  `codegen` makes one for each function ([query.md](query.md)), and `src/cli/program.rs` puts them into one store and links them.
  `Object::used` says which of the runtime's functions a program made of stored code needs.
- **The build kind, dev or release, will be a field of an artifact's key,** beside the back end and the `Target` ([query.md](query.md)): checks
  for overflow are only in dev builds (the owner's decision), so the same definition has other code. `quick` makes dev builds and always checks,
  so nothing has the field yet. If lowering makes other operations for a release, the MIR's key needs it too.

## The machine layer

What `quick` calls to make machine code: `src/codegen/arm64/`.

| File | Holds |
|---|---|
| `reg.rs` | registers by type: an operand takes `RegSp` or `RegZr`, so the stack pointer and the zero register, both number 31, can't be mixed up. There is no x18 |
| `encode.rs` | one function for each instruction. An operand that doesn't fit gives `None` |
| `constant.rs` | a number in a register, in one to four instructions |
| `asm.rs`, `frame.rs` | the function assembler: labels, calls, slots, checks, source marks, and the frame |
| `runtime.rs` | the functions the compiler adds to a program |

## Calling it

```rust
let mut a = Asm::new(&mut store)?;                 // one for each thread, with its own store
let id = a.function(&mut store, symbol, |a, store| {
    a.mark(12, symbol);                            // what follows comes from node 12 of this definition
    let slot = a.slot(8, 8);
    a.store(Store::B64, X0, SP, slot.offset());
    a.add_checked(Int::I64, X0, X0, Operand::Imm(1));
    a.ret();
})?;
// When all threads are done, with the uses of all their assemblers:
let runtime = runtime::add_to(&mut store, main, used)?;
```

Link the runtime's ids after the program's, with `rok.rt.start` as the entry.

- **Walk the body once.** `put` takes any instruction that `encode` made. `load`, `store`, `add_imm`, `cmp`, `and_imm` and
  the like take any operand, and use x16 or x17 if it doesn't fit.
- **Errors keep.** The first one is what `function` returns, and nothing is added to the store. So check nothing on the
  way. Apart from `TooLarge` each is a mistake in the emitter.
- **The closure must do the same each time.** It runs again, with longer forward branches, if one didn't reach: 32 KiB for
  `tbz` and `tbnz`, 1 MiB for the other conditional ones. A function may be 128 MiB. Backward branches always know.
- **`ret` is a branch to the one epilogue,** and nothing at the end of the body. A body that doesn't end in a branch, a
  return or a `brk` gets a `brk #0`, so it can't run on into the next function.
- **The buffers stay** from function to function: an instruction or a function allocates nothing once they have grown.

## Registers

Calls follow Apple's C convention, between rok's functions too, as [link.md](link.md) says.

| Registers | For | After a call |
|---|---|---|
| x0 to x7 | arguments, and results from x0 on; else free | lost |
| x8 | the address of a result returned in memory; else free | lost |
| x9 to x15 | free | lost |
| x16, x17 | the assembler's and the linker's: no value stays here from one call of `Asm` to the next | lost |
| x18 | the system's: never touched | |
| x19 to x28 | free, after `Asm::save` | kept |
| x29, x30 | the frame record | kept |

Of a 32-bit value the register's upper half means nothing: use operations of `W32`, or widen it.

## The frame

```text
caller's sp ->  +------------------------+
                | x29, x30               |  <- x29
                | saved pairs, x19/x20.. |
                | slots                  |
                | outgoing arguments     |  <- sp, for the whole body
                +------------------------+
```

- The body is written before the frame's size is known, so slots count up from the stack pointer, and the prologue goes in
  front of the body at the end. The body never moves the stack pointer.
- `outgoing` comes before the first `slot`. A slot that was released is given again to one of the same size.
- **`release` takes only a live slot of the function being written.** One of another function of the same assembler, one
  that no function took, or one released already is `AsmError::Frame`, in every build of the compiler: given again, it
  could overlap a slot that is live. Assemblers number their functions separately, so a slot of another assembler isn't
  always noticed.
- An argument that came on the stack is at `x29 + 16` and up.
- **Large frames touch each page,** from the top down, with a loop from four pages on. link.md asks for that in a frame
  larger than a page. Here it starts 1 KiB earlier: a frame just under a page, untouched, and the callee's first push
  below it could together step over the guard page.

## Checks

A check that fails stops the program ([design.md](design.md)). Overflow, in `add`, `sub`, `mul`, `neg` and shifts, is checked only
in dev builds, which are all that `quick` makes; a division by zero or of the least number by -1, a conversion, an index and an
array's memory in every build. `Asm` has one function for each:

| Function | Stops at |
|---|---|
| `add_checked`, `sub_checked`, `mul_checked`, `neg_checked` | a result the type doesn't hold |
| `div_checked`, `rem_checked` | a division by zero, and the least number by -1. The instruction gives 0 and that number |
| `shift_checked` | a count of the type's width or more, or below 0. The instruction takes it modulo the width |
| `check_sign_change` | an i64 below 0 as a u64, or a u64 past the largest i64 as an i64 |
| `check_bounds` | an index not below the length |
| `alloc_array` | no memory: a size over 64 bits, or one the system refuses |
| `trap_if`, `trap` | whatever the emitter says, also with the program's own message |

The path without a failure falls through. After the function's epilogue, each kind of failure of each definition in the
function, its own and those inlined into it, has one call of the runtime, in the order of their first places. Each place
that checks has two instructions, its place in the source and a branch to that call. Places on the same source
mark in a row share theirs. Such a program ends with

```text
panic: integer overflow at node 57 of factorial
```

and `brk #1`, a signal, so a debugger or a crash report has the stack. The place is a node of the definition's tree, as in the
source map: moving the definition changes neither its code nor the message. When several places share a call, the
stack only shows the function; the message has the place.

**What they cost** (Apple M3 Max, 2026-12-21, `cargo bench --bench codegen`, [bench](../bench/README.md)). "In a chain", each operation
needs the last one's result, as in a counter or a sum. "Side by side", eight don't depend on each other, the worst case:

| Operation | Bytes | Checked, in the path | And out of it | In a chain | Checked | Side by side | Checked |
|---|---|---|---|---|---|---|---|
| add, or subtract | 4 | 8 | 8 | 0.24 ns | 0.24 ns | 0.01 ns | 0.12 ns |
| multiply, i64 | 4 | 16 | 8 | 0.80 ns | 0.81 ns | 0.10 ns | 0.24 ns |
| multiply, u64 | 4 | 12 | 8 | 0.80 ns | 0.80 ns | 0.10 ns | 0.24 ns |
| divide, i64 | 4 | 20 | 16 | 1.92 ns | 1.92 ns | 0.52 ns | 0.67 ns |
| shift by a register | 4 | 12 | 8 | 0.25 ns | 0.25 ns | 0.01 ns | 0.12 ns |
| i64 to u64, after an add | 4 | 8 | 8 | 0.25 ns | 0.25 ns | 0.01 ns | 0.12 ns |
| load from an array | 4 | 12 | 8 | 1.08 ns | 1.08 ns | 0.11 ns | 0.12 ns |

The first check of a kind in a function takes 12 bytes more out of the path, for the two instructions of the shared call and
the function's name; a longer name takes more, once. A shift by a constant is checked while compiling and costs nothing.
A chain hides the check, because the processor predicts the branch and goes on. Side by side a check costs up to about 0.15 ns,
half a cycle, since a cycle has room for only so many branches.

**With many definitions inlined into one function,** the code of its checks grows with their number, and so does the time it
takes: from `SORT_SITES` (32) places on, `Asm` sorts them by kind and definition, where it used to search all places for each
pair. Measured on 2026-12-22 on a Linux VM (Intel Xeon, 2.2 GHz, 4 CPUs, load about 1), with `cargo test --release --test
codegen failed_checks_of_many -- --nocapture`, three runs each: a generated function with an addition in each of D
definitions.

| D | Bytes | Time before | Time after |
|---|---|---|---|
| 1,000 | 32,016 | 4.1 ms | 0.24 to 0.89 ms |
| 16,000 | 512,016 | 315 ms | 3.7 to 8.1 ms |

The bytes are the same before and after: 32 for each definition, as the test checks. 16 times the definitions took 77 times
the time before, and 9 to 15 times after; the test only prints the times, as a busy machine would fail a bound.

Below 32 places the search is kept: it is no slower there, and most functions have few. With each place of a definition of
its own, the search's worst case, a function of 32 places took 4.1 µs either way, one of 16 took 2.5 µs searched and 2.6 µs
sorted, and one of 64, 11.3 µs searched and 7.9 µs sorted (the same VM, the best of five runs of 2,000 functions). With
the sort alone the machine layer was 16% slower than before in `cargo bench --bench codegen` on the same VM: the part
without prologues and the store took 7.3 ms where it took 6.2 ms (medians). With the search below 32 it takes 6.3 to 6.8 ms
where it took 5.9 to 6.0 ms, three runs each, about half of that for the slots' numbers that `release` checks.

## The runtime

This is arm64's, of dev builds. Release builds on x86-64 Linux have one of their own, with the same symbols, texts and ends,
that calls Linux itself ([cranelift.md](cranelift.md#the-runtime)).

| Symbol | Given | Does |
|---|---|---|
| `rok.rt.start` | | the entry: calls the program's `main`, returns 0, or the number that `main` returns, which stops the program if it isn't from 0 to 255. Made for each program, since it names `main` |
| `rok.rt.print` | x0, x1: a string's address and length | writes it and a newline to the output |
| `rok.rt.print_i64` | x0: a number | writes it in decimal and a newline |
| `rok.rt.debug` | x0, x1: a value, and its length if it is a string; x2: its kind (`Shown`); x3, x4: a place and a name | writes `debug at node 57 of stamped: 12` and a newline to the error output, in several writes. If that fails, the program goes on, unless the system ends it by `SIGPIPE` (below) |
| `rok.rt.alloc_array` | x0, x1: a count and an element's size | gives the address of that many zeros, or 0 without memory. Call it through `Asm::alloc_array`, which checks |
| `rok.rt.panic` | x0, x1: a message; x2, x3: a name and a place | writes them to the error output, then `brk #1` |
| `rok.rt.panic.*` | x0, x1: a name and a place | `panic` with the message for one kind of failure |
| `rok.rt.write`, `.write_i64`, `.write_failed` | | what the others share |

- They call `_write`, `_exit` and `_mmap` of the C library, and hold their own texts. `Asm::used` says which a program
  needs, and only those are in it.
- **Output that can't be written** ends the program with a message on the error output and exit code 74, `EX_IOERR`. When
  the reader of a pipe has gone, as in `prog | head`, the system ends the program first, without a message, by
  signal 13 (`SIGPIPE`), as it does most C programs; only where that signal is ignored is it exit code 74. A write of
  only a part goes on with the rest. A write of nothing counts as a failure, since it could go on for ever.
- **A write that gives -1 ends the program,** also when a signal stopped it before it wrote anything (`EINTR`), or the
  output doesn't block and is full (`EAGAIN`). Which error it was is in `errno`, and only another function of the C
  library, `___error`, reads that. Trying every error again isn't safe: on FAT and exFAT, macOS moves the file's position
  on after a write that failed for a full disk, so a second one that works would leave a gap. A rok program has no
  signal handler, so `EINTR` isn't expected today. Open: see [below](#not-yet).
- **`alloc_array` never gives memory back** in milestone 1. Each array has pages of its own, at least 16 KiB, and costs a
  system call, so it is for few and large arrays.

## Tests

- `tests/quick.rs` runs MIR three ways that have to end the same, stops with their message and place included: in the interpreter, in the
  emulator, and, linked, on a Mac's processor. The programs are those of `tests/mir` and generated ones, 1,500 in the emulator and of the first 400 most on the Mac.
  `tests/trouble` makes them: more values and locals than registers, values that wait across calls and regions, up to 14
  arguments, structs of 0 to 328 bytes, and exits. It makes a program that fails small. `src/codegen/quick/tests.rs` does it in the emulator with the 3,000
  of the MIR's own generator.
- `tests/encodings.txt` has 7,584 instructions as clang encodes them, or refuses to, with every register in every place and
  both sides of the ends of every immediate's range. `tests/encodings.rs` compares them on any host, and asks clang again on a Mac.
- `src/codegen/arm64/constants.txt` says how many instructions clang needs for 1,568 constants. `constant` needs one more for 36 of them.
- `tests/codegen.rs` runs programs made with the assembler in `tests/emulator`, checks the frame at every instruction, and
  that no write to the stack skips a page. On a Mac the same programs run on the processor and must end the same.
- **The emulator keeps a call to the convention** (`Call` in `tests/emulator/mod.rs`) in `execute`, which every test
  that runs a whole linked program uses; the debugger's tests step threads of their own. At a
  `bl` or `blr` it puts other numbers into x9 to x17, which are never arguments, and into x19 to x28. At the return those
  must still be there, or it stops with the register's name, as the callee changed it without `save`; then the caller's
  come back, and x2 to x7, x9 to x17 get other numbers, as they are never results. The flags are the caller's, with Z, C
  and V inverted, whatever the callee did with them, so a condition kept across a call reads otherwise for some of the
  numbers compared (`hi`, `ls`, `gt` and `le` read the same after two equal ones), and `mi` and `pl`, which read N alone,
  always read the same. It doesn't know a callee's signature, so x0, x1 and x8, which may be results, keep what
  the callee left there. A `ret` to the last call's address must leave the stack pointer as it was at the call, and
  when the entry returns, no call may be left.
- **On the processor, few programs stop:** macOS writes a crash report for each one that ends at a `brk`. So each of the two files runs at
  most five such programs there, and leaves the others to the emulator. `ROK_CRASHES=500 cargo test --test quick --test codegen on_macos`
  runs more.

## Not yet

- Floating point and vectors, and so the pairs d8 to d15 in a frame.
- In the machine layer, 8- and 16-bit checked arithmetic, and conversions between widths. `quick` has its own.
- Tail calls, jump tables, and other targets.
- **Writing again after `EINTR`, and waiting for output that doesn't block.** Both need `___error`, a function of the C
  library that a program doesn't import yet ([design.md](design.md) allows `write`, `exit` and `mmap`); the capability
  stubs of [capabilities.md](capabilities.md) plan it. Then `EINTR` alone can be written again. For `EAGAIN` the options,
  for whoever decides: wait with `poll` for `POLLOUT` and write again (proposed; needs `_poll` too); sleep a little longer
  each time (`_nanosleep`); clear `O_NONBLOCK` with `fcntl` (no: the flag belongs to the open file, which other
  processes share); or end the program, as now. With `poll`: macOS's poll(2) says it doesn't support devices (it gives
  `POLLNVAL` for `/dev/null`), so anything but `POLLOUT` must end the program, not loop; and waiting blocks a whole
  thread, which lightweight tasks will have to replace.
