# rok: the arm64 machine layer

What the `quick` back end's emitter (#6) calls to make machine code: `src/codegen/arm64/`. It knows nothing of MIR.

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
    a.mark(12, symbol);                            // what follows comes from byte 12 of this definition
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
- An argument that came on the stack is at `x29 + 16` and up.
- **Large frames touch each page,** from the top down, with a loop from four pages on. link.md asks for that in a frame
  larger than a page. Here it starts 1 KiB earlier: a frame just under a page, untouched, and the callee's first push
  below it could together step over the guard page.

## Checks

A check that fails stops the program. Overflow and wide shifts are checked in dev builds only, the rest in every
build ([design.md](design.md)). `Asm` has one function for each:

| Function | Stops at |
|---|---|
| `add_checked`, `sub_checked`, `mul_checked`, `neg_checked` | a result the type doesn't hold |
| `div_checked`, `rem_checked` | a division by zero, and the least number by -1. The instruction gives 0 and that number |
| `shift_checked` | a count of the type's width or more, or below 0. The instruction takes it modulo the width |
| `check_sign_change` | an i64 below 0 as a u64, or a u64 past the largest i64 as an i64 |
| `check_bounds` | an index not below the length |
| `alloc_array` | no memory: a size over 64 bits, or one the system refuses |
| `trap_if`, `trap` | whatever the emitter says, also with the program's own message |

The path without a failure falls through. After the function's epilogue, each kind of failure has one call of the runtime,
and each place that checks has two instructions, its place in the source and a branch to that call. Places on the same source
mark in a row share theirs. Such a program ends with

```text
panic: integer overflow at byte 57 of factorial
```

and `brk #1`, a signal, so a debugger or a crash report has the stack. The place counts from the definition's start, as in the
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

## The runtime

| Symbol | Given | Does |
|---|---|---|
| `rok.rt.start` | | the entry: calls the program's `main`, returns 0. Made for each program, since it names `main` |
| `rok.rt.print` | x0, x1: a string's address and length | writes it and a newline to the output |
| `rok.rt.print_i64` | x0: a number | writes it in decimal and a newline |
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
- **`alloc_array` never gives memory back** in milestone 1. Each array has pages of its own, at least 16 KiB, and costs a
  system call, so it is for few and large arrays.

## Tests

- `tests/encodings.txt` has 7,584 instructions as clang encodes them, or refuses to, with every register in every place and
  both sides of the ends of every immediate's range. `tests/encodings.rs` compares them on any host, and asks clang again on a Mac.
- `src/codegen/arm64/constants.txt` says how many instructions clang needs for 1,568 constants. `constant` needs one more for 36 of them.
- `tests/codegen.rs` runs programs made with the assembler in `tests/emulator`, checks the frame at every instruction, and
  that no write to the stack skips a page. On a Mac the same programs run on the processor and must end the same.

## Not yet

- Floating point and vectors, and so the pairs d8 to d15 in a frame.
- 8- and 16-bit checked arithmetic, and conversions between widths.
- Tail calls, jump tables, and other targets.
