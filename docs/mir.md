# rok: MIR

MIR is the form of a function between the type checker (#5) and whatever runs it: a back end (#6), or the
interpreter that runs plugins and compile-time functions (#16, #31). `src/mir/` holds the data, a builder, a
validator, a text form, the interpreter and the stored bytes. `src/lower/` makes it from the typed
body. Borrow checking is the next step of #5.

```text
fn fib(_0: i64) -> i64 {
  %0 = lt _0, 2i64
  if %0 {
    return _0
  }
  %1 = checked_sub _0, 1i64
  %2 = call fib(%1)
  %3 = checked_sub _0, 2i64
  %4 = call fib(%3)
  %5 = checked_add %2, %4
  return %5
}
```

## The form

A `Body` is flat arrays indexed by typed `u32`s. `Body::insts` holds the operations in the order they happen: 16
bytes each, and 4 for the node they come from. A node is one of the definition's own tree, never an offset.

**A local** (`_0`) holds a value of any type. The parameters come first. Every other local begins with `live` and ends
with `dead`, the last one begun first. That is where a drop goes later. Each says two things that a back end would
otherwise have to look for, and that the builder knows when the local ends:

- `addressed`: something takes a reference to it, so it has to be in memory;
- `crosses_call`: something is called while it is live, so a register that a call may lose can't keep it.

**A value** (`%0`) is what one operation gives: a scalar, a vector, a reference or a string, which is what fits in one
register, or two for a slice or a string. **It is used exactly once, in the region it was made in.** So its register
is free after its use, and no pass has to find out how long it lives. What is wanted twice, or in another region, goes
to a local; so does an `if` with a value. `discard` uses up a value that nobody wants.

**An operand** is a value, a constant with its type (`2i64`, `true`, `"text"`), a local's content as it is when the
operation runs (`_0`), or the same taken out of it (`move _0`), after which the local holds nothing.

**A place** (`_1.*[%4].0`) is a local and steps from it: `.*` follows a reference, `.0` is a field, `[%4]` an element.

**Regions.** `if`, `loop` and `on_exit` open one, `}` closes it. `break`, `continue`, `return` and `exit` end the
region they are in, and with it every local that began in the regions they leave. `break` and `continue` name their loop,
which may be any around them. There is no `goto`. A `while` is a `loop` that starts with `break '0 unless %c`. Nothing
comes after code that never goes on.

**Order.** Operations happen in the order they are written, so rok's rule, strictly left to right, is lowering's to
keep. An operation reads all its operands, in order, before it writes. The interpreter and the back ends keep the
order of whatever can be seen: calls, prints and stops.

### Operations

| Operation | Does |
|---|---|
| `live _1: T`, `dead _1` | begins and ends a local's storage |
| `_1 = x` | writes a whole local |
| `%0 = load p`, `p = x` | reads a value from a place; writes to a part of a local or through a reference |
| `p = copy q` | from place to place, for a type that is no value |
| `_1 = make(x, y)`, `_1 = fill x` | a struct or an array of its parts; an array of one element |
| `%0 = ref p`, `ref mut p` | a reference to a place |
| `%0 = coerce x to T` | `&mut T` as `&T`, or a reference to an array as one to a slice |
| `%0 = len x` | the length of a slice or string, a `u64` |
| `%0 = bounds i, n` | stops unless `i`, read as unsigned, is below `n`; the index as a `u64` |
| `checked_` or `wrapping_` `add` `sub` `mul` `div` `rem` `shl` `shr` `neg` | arithmetic that stops when the result doesn't fit, or keeps its low bits |
| `and` `or` `xor` `not`, `eq` `ne` `lt` `le` `gt` `ge` | on bits and `bool`s; comparisons |
| `checked_`, `wrapping_` or `clamping_convert x to T` | an integer as another type: stops, keeps the bits, or takes the nearest |
| `call f(x)`, `_1 = call f(x)` | a call; the second form is for a result that is no value |
| `print x`, `print_i64 x`, `alloc_array n to T` | the runtime's |
| `discard %0` | uses up a value |
| `if x {`, `} else {`, `loop '0 {`, `on_exit 1 {`, `}` | regions |
| `break '0`, `break '0 unless x`, `continue '0`, `return x`, `exit 1` | ways out |

- **The owner's rule is that overflow stops the program,** in every build (2026-12-21). So lowering emits the
  `checked_` forms. The wrapping ones are for a later operator such as `+%`. Neither is undefined, ever.
- Dividing by zero stops in both forms, because no bits would be right. The smallest number by -1 overflows, for `rem`
  as for `div`. A shift by an amount outside `0..bits` overflows, and wraps to the remainder.
- **A bounds check is an operation of its own,** and a place's index is taken as checked. Where the compiler proves an
  index, it leaves the `bounds` out. For a GPU kernel, lowering can put something else there.
- Later, on `Op::Binary`, which has two bytes free: a flag that a float operation may be reordered. Fused multiply-add will be
  an operation.

### Types, layouts and targets

Types are `src/check/types.rs`': scalars and vectors as kind, bits and lanes, and an address space on every reference,
which a `ref` takes over from its place. A back end refuses the ones it can't emit yet. No size and no offset is in the MIR,
so one body serves every target: `Layouts::new(body, target)` gives them, in the order the fields are written.

**A body is complete.** `Body::structs` has the fields of every struct it uses, an inner struct before the one it is
in, and `Body::callees` the signature of everything it calls. A back end reads nothing else, and its query
depends on nothing else.

Each table holds only what is used, in the order it is first needed. So the text form gives back the same body, and
two builds the same bytes.

### Exits, and functions that fail

A function may have other ways to leave than returning, numbered from 1: `fn each(…) exits 2`. `exit 1` leaves by the
first. Each call of such a function is followed by one `on_exit` region for every exit, in order, and each of them
leaves itself: by `break`, `continue`, `return`, or an `exit` of its own that passes it on.

This is a closure's `break` and `return` from the function around it. `tests/mir/exits.mir` has both. An exit carries only
its number; what a closure's `return` gives is written through a reference first. A back end returns the number
in a register and compares it after the call, and where the closure is inlined the exit is a jump. Nothing unwinds.

**`fails E`** fits the same shape, later:

- the function has exit 1, and failing is `exit 1` with the error;
- `f()?` is the call and `on_exit 1 { … exit 1 }`, after whatever has to be dropped;
- a call that is matched goes on in one place or another: both inside a `loop` that each leaves by `break`.

Only one thing is missing: an exit has to carry a value. Then `exits 2` becomes a list of types, `Op::Exit` gets an
operand, and `Op::OnExit` a local that the value goes to, as `CallInto` has for a result. Both operations have the room.

## How a back end walks it

Once, forward, with no pass before. `quick` needs a register for each value (by `InstId`), a home for each live local, a
stack of open regions and a set of free registers:

- **`live`:** a register that calls keep (x19 to x28) if `crosses_call`, else one they lose (x9 to x15), else a slot in the
  frame. A local that is `addressed` or no value gets a slot. A home stays the same until `dead`, so both ends of a
  branch and of a loop agree about it without moves. Slots are a stack, because locals are.
- **An operand** that is a value frees its register. A result takes a free one, after its operands gave theirs back.
- **A place** is an address: base, offset, and an index shifted by the element's size, often one `ldr`.
- **One operation ahead is worth a look.** If the next one is the only use, which the rule above makes easy to see: a
  comparison and its `if` become `cmp` and `b.cond`, and a result that is `set` to a local is made in its register.
- **`if`, `loop`:** a label for each, and a list of branches to patch at its end. The registers of values that are
  not used yet stay taken through the region; at its end the free set is what it was at its start.
- **A call:** values that are not used yet are stored before it and loaded after, so a register is a value's for as long as it lives.
- **A check that fails** branches to a block after the function. Its message is `Why::message`, the interpreter's.

`fib`, with `_0` in x19 because it crosses calls:

| MIR | Registers | Code |
|---|---|---|
| start | `_0` x19 | prologue, `mov x19, x0` |
| `%0 = lt _0, 2`, `if %0 {` | | `cmp x19, #2`, `b.ge 1f` |
| `return _0`, `}` | | `mov x0, x19`, epilogue, `1:` |
| `%1 = checked_sub _0, 1` | `%1` x9 | `subs x9, x19, #1`, `b.vs overflow` |
| `%2 = call fib(%1)` | `%1` freed, `%2` x9 | `mov x0, x9`, `bl fib`, `mov x9, x0` |
| `%3 = checked_sub _0, 2` | `%3` x10 | `subs x10, x19, #2`, `b.vs overflow` |
| `%4 = call fib(%3)` | `%3` freed, `%4` x10 | `str x9, [sp, #s]`, `mov x0, x10`, `bl fib`, `ldr x9, [sp, #s]`, `mov x10, x0` |
| `%5 = checked_add %2, %4` | both freed, `%5` x9 | `adds x9, x9, x10`, `b.vs overflow` |
| `return %5` | `%5` freed | `mov x0, x9`, epilogue |

`bench/mir.rs` makes such a walk, without the machine code. Cranelift makes a variable of each local, and MSL or WGSL
writes regions and locals as they are.

## Building it

`Builder` makes a body in one pass, for lowering, borrow checking and the text form's parser. Constants are given by value.
Code that is never reached is left out: after a `break` or a `return`, the builder ignores what it is asked for
until the region ends. `finish` checks the body in a debug build. Ask for a type (`Builder::ty`) just before the
operation that needs it: a type that nothing uses is an error.

`validate` refuses whatever breaks a rule on this page: types, nesting, values used twice, never, too early or in
another region, storage, what is read and may hold nothing, tables with anything too many. It is one pass forward, loops
included, and panics on nothing. `validate_calls` compares what a body says of its callees with them. The
validator can't tell that an index was checked, or that a reference outlives what it refers to: the interpreter can.

## The text form

`print` writes it and `parse` reads it, so that a back end can be tested without a front end. `tests/mir/` has hello
world, `fib`, `sieve`, structs by value, and exits. A text holds structs, functions, and functions that are only
declared (`fn f(i64) -> i64;`), in any order.

- Locals are numbered in the order they begin. Values and loops may have any name.
- `@12` at the end of a line is its node. Without one it is node 0.
- `//` starts a comment.
- What `parse` returns was validated, and an error names its line.

## The interpreter

`run(code, target, limits, def, args)` runs a function on arguments given as the bytes they have on the target, and returns
the result's bytes, what was printed and the number of steps. A back end is right if it does the same.

- **Values are bytes in the target's layout.** What is between fields is zero. A pointer is a buffer and an offset, so
  nothing depends on an address, and one can't come from outside or be returned to it.
- **It always ends.** A step is a bounded amount of work, so big copies cost several. Buffers, frames and output
  count as memory. A deep recursion reaches the memory limit and not the end of the compiler's stack.
- **It says why it stopped:** the program stopped itself, for a reason (`Why`) and at a node of a definition; a limit was
  reached; or the MIR did something that no MIR may do, such as an index that nobody checked, which is a bug in the compiler.

## Bytes and names

`encode` and `decode` are what `Persist` needs (docs/query.md), and `src/query/mir.rs` ties them to a database. A
definition is written by its key. Every body has one form, and `decode` accepts nothing else: what it returns was
validated. The hash is of those bytes.

**Reading a body back costs more than building it** (bench/README.md). So the query for MIR should have a `Codec` only
if type checking, borrow checking and lowering together turn out to cost more than that; codegen's artifact is
what is worth storing.

## Lowering

`src/lower/` makes the MIR of a definition from its typed body (docs/types.md). `View::mir` asks for it: a query that
reads the definition's `type_check` and the `signature`s of what it calls and of every struct inside a type it uses. So
an edit in a callee's body doesn't make its callers' MIR again, and a new field does. `View` is the interpreter's
`Code`, so a program runs from its text (`src/lower/tests.rs`).

**Order** is strictly left to right as written:

- `a[i()] = v()` runs `i()`, checks the index, runs `v()`, then stores. So an index out of bounds stops the program
  before `v()` prints.
- `x += v()` is `x = x + v()` with `x` found once: what `x` holds is read before `v()` runs. *Proposed.*
- A struct literal's fields run as they are given and are used in the order of the struct.
- An operand that is a local is read when its operation runs. If something in between may write to it, it is copied
  first. `scan.rs` says what may: an assignment, to a variable that is assigned to or borrowed as `&mut` anywhere in the
  function, and a call, to one that is borrowed so. The reference that a place starts at is kept in the same way.

**Values and locals:**

- A variable of a value type begins after its first value is there, so a call that gives it isn't one that it lives through.
- What fits in no register, an `if`, a `loop` with a value, `&&` and `||` are made in the local they go to. When that is
  a variable that is assigned to, `&&` and `||` get a local of their own, since the variable may be read in them.
- What a function returns isn't kept in a local: each branch returns, and so does each `break` of a `loop` that is returned.
- **Copy or move** is decided in one place, `Lower::whole`. A struct made only of simple data is copied (the owner,
  2026-12-21), and in milestone 1 every struct is. What lowering made for one use is moved.
- A value never owns what has to be dropped; only locals may.
- `a[2]` of an array of three has no `bounds`.

**When storage ends:** a variable with its block, and a temporary, which is a value that `&` or `[]` needed a place for,
with its statement. So after `let r = &5;` `r` refers to nothing: borrow checking has to refuse a use of it, or `let`
has to keep such a value as long as its variable, as Rust does. *Open.* Until then the interpreter stops, with
`Stop::Wrong`.

**What is refused.** `Lowered` holds MIR or why there is none (`Refused`). A definition with an error has none; nor has one
that uses a function whose signature is wrong, or a struct that contains itself: `uses.rs` finds that without
recursion, before any type is made. Structs may hold each other 256 deep, as deep as the parser lets types nest. Until
borrow checking does, lowering also refuses to read a variable that may have no value and to write behind a `&`, because no
valid MIR says that.

**Depth.** Lowering recurses as deep as expressions nest, which the parser limits. Chains of operators and of
`else if` can be any length and are loops.

**Tests.** `src/lower/eval.rs` walks the typed body with values that are trees. Generated functions print, return and
stop in the interpreter as they do there, at the same node; so do programs in which any operand may write to what another
reads.

### What a back end should know

- A value may wait while other regions open and close, and through calls: `f(1) + if c { g() } else { 2 }`.
- A value may be left unused where its region is left: in `f(g(), return)` nothing uses what `g` gave.
- `_1 = call f(…)` may have a reference to `_1` among its arguments, as in `p = f(&p)`. The result is written when `f`
  has returned, so pass the address of `_1` for it only if `_1` isn't `addressed`.
- An `if` with an empty region, and one on a constant, happen. Nothing is folded.
- `||` is `not` and `if`: worth looking one operation ahead, as for a comparison.
- Regions nest as deep as an `else if` chain is long, 100,000 in a test, so don't recurse over them.

### What borrow checking needs

It can walk the finished MIR as the validator does. A reference in a value lives until its use, one in a local until
`dead`. The validator already refuses what is read after it was moved.

## Not yet

- Conditions as jumps: `while a && b` puts `a && b` in a local first.
- Drops, moves out of a field, and functions as values. A drop will be an operation before `dead` and before each way out.
- Floats, comparisons of vectors, and access to one lane.
- Code from another definition, when callees are inlined or fused: a node will need to say whose it is.
- Arguments that hold references, for plugins that are given syntax trees.
