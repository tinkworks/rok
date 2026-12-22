# rok: compile-time functions

A compile-time function is an ordinary rok function that the compiler runs while it builds a program, to get a value:
a table, a hash, a length (#31). `src/comptime/` runs one call and `src/query/comptime.rs` is the query over it.
**Nothing in the language asks for one yet:** how that is written is the owner's to choose, [below](#how-a-constant-could-be-written).
Until then only the compiler's own code, tests and the benchmark call it.

```text
Call { def, args, target, limits }  ->  a Value, or a Failure that says why and where
```

It runs the function's MIR in the interpreter ([mir.md](mir.md)), so loops, recursion, structs, arrays and `alloc_array` all work, and
nothing is marked on the function, which the program can call too.

Everything here is *ours* unless it says **owner**.

## The rules

- **The same on every machine and in every run.** What a call gives follows from the functions that run, the arguments, the
  target and the limits. A pointer is a buffer and an offset, memory begins as zeros, and limits count steps, bytes and calls, never
  time.
- **The same as in the program.** Random functions on structs, arrays and numbers give the value, or stop for the reason and at the place, that the code of
  `quick` does in the emulator (`tests/comptime.rs`). A release build wraps on overflow: there a call that would have wrapped is still an
  error, for the interpreter always checks (**owner**, [design.md](design.md)). After random edits a call says what a new compiler says, also from a cache
  that was damaged (`tests/comptime_edits.rs`).
- **Nothing outside.** The interpreter has no way to read a file, the time or the environment. A function that prints is refused, at
  the `print`, when it is called, even if that `print` wouldn't be reached, since its signature will say it one day.
- **It always ends,** at the latest at a limit: of steps, of memory, and of how many functions are inside each other. Taking the
  value out costs steps too.
- **No `unsafe`,** and a deep recursion uses the interpreter's memory, not the compiler's stack.

**Capabilities don't exist in the language yet** (`needs Fs, Net, Clock`), so there is nothing to refuse and this claims nothing about them: #31's
box for that stays open. When they do, a function whose signature lists any is refused at the call, by type checking and
from the signature alone, before anything runs ([capabilities.md](capabilities.md), rule 21, code R0505). The check for `print` in `src/comptime/mod.rs`
goes then. It names every built-in, so one that is added before that must say which side it is on or the compiler doesn't build.

## Values

A `Value` is a number, a `bool`, or a struct or fixed array of them. It is kept as the bytes it has in the target's
memory, plus a `Shape`, which is its type without a table to look it up in. So a table of 65,536 numbers is one block of 512 KB that
can go into the program as it is.

- **Compared** as bytes and shape. There is one form for each value: the bytes between fields are zero, and `decode` refuses anything else.
- **Stored and hashed** with each struct by its key, so it means the same in another worktree.
- **Shown** as it would be written, cut at a length: `P { x: 9, ok: true }`, `[0, 1, 4, … 65533 more]`.
- **Taken apart** with `Value::whole`, `Part::kind` and `Part::part`.

**Not a value:** a reference or a slice, since it would refer to memory that is gone; a text, whose type can't be written in a
signature yet; nothing (`()`); a type of more than 10,000 parts; and a type with a mark, which is how a `secret` will be kept out of the cache
([design.md](design.md), goal 17), though nothing sets one yet. Only the call's own arguments and result have to be values.

**No program can hold one yet.** MIR has no constant data: it needs an operation that fills a local from constant bytes, or a place in
constant data, and the back ends an artifact of them, whose content `Value::bytes` already is.

## The query

`Db::call` gives a call its key, and `View::comptime` asks for the result.

- **The key** is the hash of the function's key, the arguments, the target and the limits. The whole `Target` is in it, as
  design.md's choice 6 says, though today no part of it can change a result. That costs a run for each target, and is right on the day a function can ask for the
  size of a type.
- **It reads the MIR of each function as it is first called,** and of no other. So an edit of a function that the run never
  reached, or of a comment, runs nothing again. An edit of one it did reach runs it again, and if the value is the
  same, nothing that uses the value runs (`a_result_depends_on_what_the_run_read_and_on_nothing_else`).
- **An unchanged call is one lookup,** which reads no function (`an_unchanged_call_costs_one_lookup`). After an edit, what the call read is checked once.
- **A run is a part of the query,** so several threads that want one call run it once, and get the same on any number of threads.

A key is made between two views, as those of definitions are ([query.md](query.md)). A call that is known only while a query runs, such as one in
the body being checked, can be run by `compute` as a part of that query. Two queries that make the same call then run it twice.

### Saved results

A value is saved; the answers would be the same without that. What it saves is the interpreter's time: finding a value brings the MIR of every function that the call
read up to date, which isn't saved itself. For a tiny function that is no gain, and for a table it is.

- **Why a call has no value isn't saved,** so each new process finds it again. A call that runs into the limit of steps costs that time in every build until it is
  put right.
- **An older cache** changes nothing. The compiler's build is in the name of every result and in the cache's folder, so another build's
  results are never looked at, and the formats need no version. An entry that is damaged, or whose value `decode` refuses, is a miss: the call runs, and the entry
  is written again (`a_store_that_does_not_help_changes_no_answer`).

## Errors

The error is at the call, and then come the calls on the way to the place where it stopped, in order:

```text
this needs more than 10000 functions that call each other, the most that a call may be in at once while compiling
  `start` calls `deep` here
  `deep` calls itself here, 9998 times inside each other
  it was here when it was stopped
```

A call that repeats is one line. A list of more than 16 is cut in the middle, and says how many are left out. The places
are nodes, so they are right after an edit above them. `View::show_failure` finds them in the files. The errors have no
code yet: it comes with the syntax.

| Reason | Example |
|---|---|
| the function stopped itself | overflow, an index out of bounds, division by zero, a conversion that doesn't fit |
| a limit | `while true {}`, endless recursion, `alloc_array(100000000)` |
| it prints | `print_i64(x)` in it or in something it calls |
| something it calls has an error | |
| its arguments or its result are no values | a `&[i64]` |

## Speed, and the limits

| | Steps | Time |
|---|---|---|
| a table of 65,536 checksums | 7,176,232 | 81 ms |
| a table of 65,536 squares | 557,078 | 6.4 ms |
| reading 4,096 characters of settings | 238,750 | 2.2 ms |
| `1` | | 0.46 µs |
| 9,999 calls inside each other | | 1.2 ms |
| a loop without an end, until 20,000,000 steps | 20,000,000 | 161 ms |
| the same call again, nothing changed | | 42 ns |
| the same, after an edit of another function | | 250 ns |

Medians of `cargo bench --bench comptime`, 2026-12-22, 13:14 UTC, Apple M3 Max, load 14. A step takes 8 to 12 ns.

So the limits are, for each call: **20,000,000 steps**, which stop a runaway loop after about a sixth of a second there; **64 MiB** held at
once; and **10,000 functions** inside each other. They are `LIMITS` in `src/comptime/mod.rs`.

## What it will serve

None of this is built.

- **Macros that run code (#30).** A template stays a pattern, filled in without running anything. Where one has to compute, such as a
  name's hash, it calls a compile-time function on pieces that are values. The expansion runs it as a part of its own query, so it
  expands again when that function changes. An expansion is done before names are resolved, and a function's MIR needs its names: so a macro
  may use only functions that don't depend on what the macro makes, and anything else is a cycle.
- **Plugins (#16).** A checker is a function from a typed definition to diagnostics, run with limits for each definition. It needs a
  definition as a value, slices or `Vec` in values, and perhaps one interpreter that is kept for many calls: each call
  starts afresh today.
- **Array lengths that are computed,** `[i64; SIZE]`. A signature then depends on a function's body, and an edit there stops at the
  number if that is the same. Signatures are shared between targets, so what differs by target, as the size of a type may one day,
  has to be an error in a length.

## How a constant could be written

The owner's to choose, so the parser knows none of these. The engine is the same for all three.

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
helper needs the mark too, and the promise that matters, no `needs`, will be in the signature anyway.

**C. At the place of use,** as in Zig: `let table = comptime checksums();`. Nothing to name, and it fits inside a generic function.
But a value used twice is written twice or passed along, and a reader can't tell from the top of a file what is computed
while compiling.

**A constant that needs itself,** directly or through a function, such as `const N: i64 = f();` where `f` uses `N`, has no
value: the query engine finds the circle on any number of threads, and the error names each constant and function in it.

We propose A first, and C later as a block (`const { checksums() }`) if a value without a name turns out to be wanted often.

## Open

For the owner:

1. The form of a constant, above.
2. **The limits,** and who may raise them. Proposed: the numbers above for everyone, and later a higher limit written at the constant that
   needs it, so that a slow build has a visible reason; not in `rok.toml`, where it would hide it.
3. **`debug(x)` while compiling,** once it exists. Proposed: let through, and shown as a note of the build
   that runs the call. A build that finds the value saved doesn't run it and shows nothing, unless we keep the lines with
   the value. `print` stays refused.

Later:

- The syntax, and constant data in MIR and in the artifacts, so that a program can use a table.
- Texts, slices, `Vec` and `Map` as values, once a signature or a field can have them.
- Compiling a hot function with `quick` instead of interpreting it, as design.md leaves open.
- **Calls are kept** for as long as the `Db` is, with their arguments, as names are. A language server in which someone types an argument
  adds one for each number typed.
