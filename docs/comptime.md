# rok: compile-time functions

A compile-time function is an ordinary rok function that the compiler runs while it builds a program, to get a value:
a table, a parsed constant, a length (#31). `src/comptime/` is the engine and `src/query/comptime.rs` the query over it.
There is no syntax for it yet: that is the owner's to choose, [below](#how-a-constant-could-be-written).

```text
Call { def, args, target, limits }  ->  a Value, or a Failure that says why and where
```

It runs the function's MIR in the interpreter ([mir.md](mir.md)), so anything that lowers can run: loops, recursion, structs,
arrays, `alloc_array`. The same function also runs in the program, and there is nothing to mark on it.

## The rules

- **The same on every machine and in every run.** What a call gives follows from the functions that run, the arguments, the
  target and the limits. A pointer is a buffer and an offset, memory begins as zeros, limits count steps and bytes and never
  time, and the bits between two fields are zero.
- **Nothing outside.** There is no way to read a file, the time or the environment: the interpreter has none. A function that
  prints is refused with the place of the `print`, even if that wouldn't be reached, because a signature will say so
  (`needs Out`). When capabilities exist, any `needs` is refused the same way. *Open: see [below](#open).*
- **It always ends,** at the latest at a limit.
- **Checks as in a dev build,** always: overflow, bounds, division and conversions stop the function, and that is an error
  in the program, also when a release build would have wrapped.
- **No `unsafe`,** and no recursion of the compiler's own stack: a deep recursion reaches the memory limit.

## Values

A `Value` is a number, a `bool`, a text, or a struct or fixed array of them. It is kept as the bytes it has in the target's
memory, plus a `Shape`, which is its type without a table to look it up in. So a table of 65,536 numbers is one block of 512 KB that
can go into the program as it is. Where a text is, the bytes hold its place in the value's list of texts and its length.

- **Compared** as bytes and shape. There is one form for each value: the bytes between fields are zero, and texts are in the
  order they are in the value. `decode` refuses everything else.
- **Stored and hashed** with each definition by its key, so it means the same in another worktree.
- **Shown** as it would be written, cut at a length: `P { x: 9, ok: true }`, `[0, 1, 4, … 65533 more]`.
- **Taken apart** with `Value::whole`, `Part::kind` and `Part::part`, for a macro or a plugin written in Rust.
- **In MIR** with `Value::emit`: a constant for a number or a text, `make` or `fill` for the rest.

**Not a value:** a reference or a slice, since it would refer to memory that is gone; a vector; nothing (`()`); and a type with a
mark, which is how a `secret` will be kept out of the cache (docs/design.md, goal 17). Only the call's own arguments and result are
looked at, and nothing sets a mark yet.

**A table should be data, and MIR has no data yet.** `emit` makes an operand of each element, which suits a few dozen. For
more, MIR needs an operation that fills a local from constant bytes, or a place in constant data, and the back end an artifact of
them: `Value::bytes` is that artifact's content already, except for the addresses of texts.

## The query

`Db::call` gives a call its key, and `View::comptime` asks for the result.

- **The key** is the hash of the function's key, the arguments, the target and the limits. The whole `Target` is in it, as
  docs/design.md's choice 6 says, though today only the size of a pointer can change a result, and every target has the
  same. That costs a run for each target, and is right on the day a function can ask for the size of a type.
- **It reads the MIR of each function that is called as it runs,** and of no other. An edit of a function that the run never
  reached, a comment, or another file runs nothing again. An edit of one it did reach runs it again, and if the value is the
  same, nothing that uses the value runs (`a_result_depends_on_what_the_run_read_and_on_nothing_else`).
- **Stored:** a value is, for other worktrees and later builds. A failure isn't, and is found again by a new process.
- **A cycle** is a value, as everywhere: a constant that needs itself is an error at each definition in the ring.
- **Threads:** a call runs once, and other threads that want it wait.

A key is made between two views, as every key is (docs/query.md). For a call that is known only while a query runs, such as
one in the body that is being checked, `compute` runs it as a part of that query. The query then depends on what the call
read, but two queries that make the same call run it twice.

## Errors

The error is at the call, and then come the calls on the way to the place where it stopped, in order:

```text
this isn't done after 20000000 steps, the most that a call may take while compiling
  `start` calls `deep` here
  `deep` calls itself here, 41 times inside each other
  it was here when it was stopped
```

A call that repeats is one line. A list of more than 16 is cut in the middle, and says how many are left out. The places
are nodes, so they are right after an edit above them. `View::show_failure` finds them in the file. The errors have no
code yet: it comes with the syntax.

| Reason | Example |
|---|---|
| the function stopped itself | overflow, an index out of bounds, division by zero, a conversion that doesn't fit |
| too many steps, or too much memory | `while true {}`, endless recursion |
| it prints | `print_i64(x)` in it or in something it calls |
| something it calls has an error | |
| its arguments or its result are no values | a `&[i64]` |

## Speed, and the limits

NUMBERS

## What it will serve

**Macros that run code (#30).** A macro's template stays a pattern: it is matched and filled in without running anything. Where one
has to compute, such as a name's hash or a field's number, the template calls a compile-time function on pieces that are values: numbers,
texts, and the names and types of fields as text. The expansion runs it with `compute`, so it depends on that function's MIR and
expands again when it changes. A function on syntax itself needs syntax as a value. That fits the same way, as a struct of
an array of nodes, but arrays have a fixed length today, so it waits for slices or `Vec` in values. An expansion has
to be done before names are resolved, and the function's own MIR needs its names: so a macro may use only functions
that don't depend on what that macro makes. The engine reports it as a cycle otherwise.

**Plugins (#16).** A checker is a function from a typed definition to a list of diagnostics, run the same way with the same limits
for each definition. What it needs beyond this: a definition as a value, `Vec` or slices in values, and its own `Limits`, since it
runs for every definition. One interpreter kept for many calls would save loading the plugin's functions each time.
`Run` starts afresh for each call today.

**Array lengths that are computed,** `[i64; size(3)]` or `[i64; SIZE]`. The `signature` query, or the type check of a body, runs the
call with `compute` and puts the number in the type. Two things follow:

- A signature then depends on a function's body. An edit there runs the call again, and stops there if the number is the same.
  A function whose own signature needs its own result is a cycle, which is the right answer.
- Signatures and type checks are shared between targets, and must stay so. No function can tell targets apart
  today. When one can, as with the size of a type, that has to be an error in a length, or the length would differ by target
  while the type check doesn't say so.

## How a constant could be written

The owner's to choose. The engine is the same for all three.

**A. A definition of its own (recommended).**

```text
const SIZE: i64 = 256;
const TABLE: [u64; 256] = checksums();
```

- A name for the value, its type written out as for every public item, and any function on the right. Whether the function
  can run while compiling follows from what it does and later from its `needs`, so nothing is marked on it.
- For the compiler it is a definition like a function without parameters: a key of its own, its MIR, and a value for each
  target. It is checked when it is defined, not only where it is used.
- Against: a library's function that starts to print breaks a constant elsewhere. `needs Out` in the signature will make that
  visible as the change that it is.

**B. The same, but only functions marked `const fn`,** as in Rust. The author promises that the function will stay usable. But every
helper needs the mark too, people forget it, and the promise that matters, no `needs`, is in the signature anyway.

**C. At the place of use,** as in Zig: `let table = comptime checksums();`. Nothing to name, and it fits inside a generic function.
But a value used twice is written twice or passed along, and a reader can't tell from the top of a file what is computed
while compiling.

A first, and C later as a block (`const { checksums() }`) if a value without a name turns out to be wanted often.

## Open

For the owner:

1. The form of a constant, above.
2. **Printing while compiling.** Refused now, the strict choice. `debug(x)`, which works anywhere, could be let through and shown as a note of
   the build. That is worth having, and can be added without breaking anything.
3. **The limits,** and who may raise them. Proposed: the numbers above for everyone, and a higher limit written at the constant that
   needs it, so that a slow build has a visible reason; not in `rok.toml`, where it would hide it.

Later:

- Constant data in MIR and in the artifacts, so that a table costs nothing to compile.
- Slices, `Vec` and `Map` as values, once they exist.
- Compiling a hot function with `quick` instead of interpreting it, as docs/design.md leaves open. It would need the same limits
  and a second `unsafe` boundary's worth of care.
- **Calls are kept** for as long as the `Db` is, with their arguments, as names are. A language server in which someone types an argument
  adds one for each number typed.
- A value is run again for each target even where the target can't matter.
