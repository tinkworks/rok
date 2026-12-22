# rok: MIR

MIR is the form of a function between the type checker (#5) and whatever runs it: a back end (#6), or the
interpreter that runs plugins and compile-time functions (#16, #31). `src/mir/` holds the data, a builder, a
validator, a text form, the interpreter and the stored bytes. `src/lower/` makes it from the typed
body. Borrow checking ([borrow.md](borrow.md)) runs before lowering.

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
region they are in, and with it every local that began in the regions they leave. An `on_exit` of an exit that carries a
value begins a local too, which holds it. `break` and `continue` name their loop,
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
| `p = copy q` | from place to place, for a type that is no value, or was a [type parameter](#type-parameters) |
| `_1 = make(x, y)`, `_1 = fill x` | a struct or an array of its parts; an array of one element |
| `%0 = ref p`, `ref mut p` | a reference to a place |
| `%0 = coerce x to T` | `&mut T` as `&T`, or a reference to an array as one to a slice |
| `%0 = len x` | the length of a slice or string, a `u64` |
| `%0 = bounds i, n` | stops unless `i` is below `n`; the index as a `u64`. `i` is widened to 64 bits first, by its sign if it has one, and then read as unsigned: -1 is never below |
| `checked_` or `wrapping_` `add` `sub` `mul` `div` `rem` `shl` `shr` `neg` | arithmetic that stops when the result doesn't fit, or keeps its low bits |
| `and` `or` `xor` `not`, `eq` `ne` `lt` `le` `gt` `ge` | on bits and `bool`s; comparisons |
| `checked_`, `wrapping_` or `clamping_convert x to T` | an integer as another type: stops, keeps the bits, or takes the nearest |
| `call f(x)`, `_1 = call f(x)` | a call; the second form is for a result that is no value, or was a type parameter |
| `print x`, `print_i64 x`, `alloc_array n to T` | the runtime's |
| `debug x` | shows an `i64`, a `u64`, a `bool` or a string on the error output, with this operation's node and the function's name. The interpreter keeps these apart from the output (`Run::debugged`) |
| `discard %0` | uses up a value |
| `if x {`, `} else {`, `loop '0 {`, `on_exit 1 {`, `on_exit 2, _3: T {`, `}` | regions |
| `break '0`, `break '0 unless x`, `continue '0`, `return x`, `exit 1`, `exit 2, x` | ways out |

- **The owner's rule is that overflow is checked in dev builds, the interpreter and `rok test`, and wraps in release builds**
  (2026-12-21). The MIR is the same for all of them: lowering emits the `checked_` forms, and the back end of a release build
  makes `checked_` `add`, `sub`, `mul`, `shl`, `shr` and `neg` as `wrapping_`, but never `checked_` `div` or `rem`. The wrapping
  forms are for a later operator such as `+%`, and wrap in every build. Neither is undefined, ever.
- **What stops in every build:** dividing by zero, the smallest number by -1, for `rem` as for `div`, `bounds`, and
  `checked_convert`.
- Dividing by zero stops in both forms, because no bits would be right. The smallest number by -1 wraps in the wrapping form. A
  stop there has a reason of its own, `Why::DivideOverflow`, "the smallest number of its type is divided by -1", since it isn't the overflow
  that a release build lets pass.
- A shift by an amount outside `0..bits` overflows, and wraps to the remainder.
- **A bounds check is an operation of its own,** and a place's index is taken as checked. Where the compiler proves an
  index, it leaves the `bounds` out. A constant index past the end of a fixed array is refused: that proof is wrong.
- Later, on `Op::Binary`, which has two bytes free: a flag that a float operation may be reordered. Fused multiply-add will be
  an operation.

### Types, layouts and targets

Types are `src/check/types.rs`': scalars and vectors as kind, bits and lanes, and an address space on every reference,
which a `ref` takes over from its place. A back end refuses the ones it can't emit yet. No size and no offset is in the MIR,
so one body serves every target: `Layouts::new(body, target)` gives them, in the order the fields are written.

**A body is complete.** `Body::structs` has the fields of every struct it uses, an inner struct before the one it is
in, and `Body::callees` the signature of everything it calls. A back end reads nothing else, and its query
depends on nothing else.

**What is called, and a struct, is a definition with the types it is given** (`Instance`), so that two instances of one
generic definition can be in one body. The types are a list in the body's `Types`, which holds each list once, so two instances of one
table are the same if they are equal. `TypeKind::Struct` holds one too. A callee is a `Called`, whose
one case is a function by its instance; a function that is only known when the program runs will be another. The text form writes
them as `f<i64>(…)`, and will write `call %0(…)`. Ask for a struct by its type (`Body::struct_of`, `Body::fields`) and for a callee's
definition by `Callee::def`, which is `None` for one that is given types: its definition alone doesn't say what runs.

Each table holds only what is used. The builder adds an entry when it is first asked for, so the same calls make the same
bytes, and what it made comes back the same from the text form, but for marks on types, which the text doesn't show.
Another order of the types, structs or callees, or a constant that is there twice, is another body that does the same. `validate`
takes it: only the builder's order is always the same.

### Type parameters

`Body::type_params` says how many a function has. In its types, `T0` and `T1` are the first and the second (`TypeKind::Param`):

```text
fn swap<T0, T1>(_0: Pair<T0, T1>) -> Pair<T1, T0> {
  live _1: Pair<T1, T0>
  live _2: T1
  _2 = copy _0.1
  …
```

Nothing makes such MIR yet but tests and the text form: the type checker has no type parameters (#109, [generics.md](generics.md)).

- **A `T0` is never a value,** only what a local, a field or an element holds, because it may turn out to be large. So it is copied with `copy`, a
  part of `make`, and returned by `_1 = call f(…)`. Once `i64` is given for it, these are operations on a value, and they stay as they are.
- **What is given can be stored:** no reference, slice, string or nothing.
- **Nothing with a type parameter has a layout,** and none of it runs: the interpreter stops with `Wrong`, a back end and the export to Lean refuse it.

**`fill(generic, key)`** makes the function that can run. A `Key` is a definition and the types it is given, with the structs in these, so it
means the same whichever body it was read from. Only the tables change, and in the operations the numbers of types and callees. Two types or
callees that are one with these types become one.

**`Instances::of(code, roots, …)`** finds every instance that functions name, then those that these name, and makes each once, one after
another on one thread. They are in the order of their names, so the order of the roots changes nothing. `Filled` gives them to the interpreter. A
back end asks `Callee::def` and refuses a call of an instance for now: that has no symbol yet.

What has no end, or would take too long, is an error (`Unfit`), and `Instances` says by which calls it came there. All limits but the last are
*ours*, and generics.md has the reason for the first:

| At most | |
|---|---|
| 32 deep, and 256 types named | of what a definition is given |
| 65,536 instances, and 16,777,216 entries in the tables read and made | of a program (`Bounds`, which a caller may set) |
| 256 type parameters | of a function or a struct |
| 16,384 structs that are given types | that one body made by the builder names |
| 256 deep | of any type, as lowering has it already |

A struct that contains itself only through what it is given (`struct A<T0> {T0}`, `struct B {A<B>}`) is refused by the builder, which gives the
reason in `Builder::fault` and as the error of `try_finish`.

### Exits, and functions that throw

A function may have other ways to leave than returning, numbered from 1, and each may carry a value of one type:
`fn each(…) exits (_, i64)` has two, and the first carries nothing. Where none does, `exits 2` says how many there are.
`exit 1` leaves by the first, `exit 2, x` by the second with `x`.

Each call of such a function is followed by one `on_exit` region for every exit, in order, and each of them
leaves itself: by `break`, `continue`, `return`, or an `exit` of its own that passes it on. `on_exit 2, _3: i64 {` begins the
local `_3`, which holds what the exit carried. It is like any other local, but has no `dead`, since its region is always
left. The call's own result isn't there in these regions.

This is a closure's `break` and `return` from the function around it. `tests/mir/exits.mir` has both. Where the closure is
inlined, an exit is a jump, and what it carries is written to a local first. Nothing unwinds.

**`throws E`** fits the same shape, later ([cases.md](cases.md)):

- the function has exit 1, which carries an `E`, and `throw x` is `exit 1, x`. A second enum in the list is exit 2;
- `f()?` is the call and `on_exit 1, _4: E { … exit 1, _4 }`, after whatever has to be dropped;
- a call that is matched goes on in one place or another: both inside a `loop` that each leaves by `break`.

## How a back end walks it

Once, forward, with no pass before. `quick` needs a register for each value (by `InstId`), a home for each live local, a
stack of open regions and a set of free registers:

- **`live`:** a register that calls keep if `crosses_call`, else one they lose, else a slot in the frame. A local that
  is `addressed` or no value gets a slot. A home stays the same until `dead`, so both ends of a branch and of a loop
  agree about it without moves. Slots are a stack, because locals are.
- **An operand** that is a value frees its register. A result takes a free one, after its operands gave theirs back.
- **A place** is an address: base, offset, and an index shifted by the element's size, often one `ldr`.
- **One operation ahead is worth a look.** If the next one is the only use, which the rule above makes easy to see: a
  comparison and its `if` become `cmp` and `b.cond`, and a result that is `set` to a local is made in its register.
- **`if`, `loop`:** a label for each, and a list of branches to patch at its end. A value that isn't used yet has to be in
  the same place on every way out of the region: `quick` puts it in the frame before the region opens.
- **A call:** values that are not used yet are stored before it, and loaded where they are used.
- **A function with exits** returns which way it left in a register of its own, 0 for returning. What an exit carries goes
  where a result of its type goes, and the caller's room for a result in memory has to be large enough for each of them. A
  plain exit costs the number and one comparison after the call.
- **A check that fails** branches to a block after the function. Its message is `Why::message`, the interpreter's.

Which registers `quick` uses for what, and how it calls: [codegen.md](codegen.md).

What one operation at a time doesn't show:

- **The prologue.** Which kept registers and how large a frame are known only at the end: patch it, or write it last.
- **`bounds` of a local** needs a register of its own. It can share the local's only if nothing writes to
  the local before the value is used, which takes looking ahead.
- **`crosses_call` counts the MIR's calls.** One that the back end adds itself, such as a `memcpy` for `copy`, `fill` or `make`,
  isn't in it: it has to keep the registers that a call may lose, or not be a call.
- **A narrow signed index** is widened by its sign before the comparison, as the table above says.

`bench/mir.rs` makes such a walk, without the machine code. Cranelift makes a variable of each local, and MSL or WGSL
writes regions and locals as they are.

## Building it

`Builder` makes a body in one pass, for lowering, borrow checking and the text form's parser. Constants are given by value.
Code that is never reached is left out: after a `break` or a `return`, the builder ignores what it is asked for
until the region ends. `finish` checks the body in a debug build. Ask for a type (`Builder::ty`) just before the
operation that needs it: a type that nothing uses is an error.

`validate` refuses whatever breaks a rule on this page: types, nesting, values used twice, never, too early or in
another region, storage, what is read and may hold nothing, tables with anything too many. It is one pass forward,
loops included, and panics on nothing. Regions may nest as deep as an `else if` chain is long. What it remembers for
each open region is a few bits for each local that is live there, and it refuses a body when that comes to more than
32 MB in all: about 6,000 loops in each other with 6,000 live locals around them. It also stops once it has written 4
GB of such bits, as for 50,000 `if`s in a row with 100,000 live locals. Such a body isn't known to be wrong, and
`Invalid::is_limit` says so. A release build of the compiler doesn't check what it builds, so it compiles one, but
`decode` never takes it, so it is made anew each time. In a debug build `Builder::try_finish` gives the error, and
`finish` panics with it. `validate_calls` compares what a body says of its callees with them. The validator can't tell
that an index was checked, or that a reference outlives what it refers to: the interpreter can.

## The text form

`print` writes it and `parse` reads it, so that a back end can be tested without a front end. `tests/mir/` has hello
world, `fib`, `sieve`, structs by value, exits, and type parameters. A text holds structs, functions, and functions that are only
declared (`fn f(i64) -> i64;`), in any order.

- A function's exits are how many there are (`exits 2`), or what each carries (`exits (_, i64)`), `_` for nothing.
- `struct Pair<T0, T1> {T0, T1}` and `fn f<T0>(…)` have type parameters, which are always named so. `struct Pair<i64, u8> {i64, u8}` and
  `fn f<i64>(i64);` say what one instance is. `print` writes structs that way, and functions that are only called, because a body has nothing else of
  them. Where a text has both, an instance's own line counts.
- Locals are numbered in the order they begin. Values and loops may have any name.
- `@12` at the end of a line is its node. Without one it is node 0.
- `//` starts a comment.
- What `parse` returns was validated, and an error names its line.

## The interpreter

`run(code, target, limits, def, args)` runs a function on arguments given as the bytes they have on the target, and returns
the result's bytes, what was printed and the number of steps. A back end is right if it does the same, in a dev build; a release build wraps on overflow instead of stopping.

- **Values are bytes in the target's layout.** What is between fields is zero, in an argument too, whatever was given there;
  one with a `bool` that is neither 0 nor 1 is refused. A pointer is a buffer and an offset, so
  nothing depends on an address, and one can't come from outside or be returned to it.
- **It always ends.** A step is a bounded amount of work, so big copies cost several. Memory is counted by the room
  that is held and not by what is in use: buffers, frames, output, and what is worked out about each function. While
  something grows, its old and its new room both count, and the program stops when it can't grow by an eighth. Only 32
  KB of freed buffers, kept for the next ones, come on top. A deep recursion reaches the memory limit and not the end
  of the compiler's stack; `run_within` also limits how many functions are inside each other.
- **It says why it stopped:** the program stopped itself, for a reason (`Why`) and at a node of a definition; a limit was
  reached; or the MIR did something that no MIR may do, such as an index that nobody checked, which is a bug in the compiler.
  With that come the calls that hadn't returned (`Run::calls`).
  It finds a reference to a local that is `dead`, but not one to a local that was moved: that reads the old value.
- **What an exit of the first function carried** is in `Run::carried`.

## Bytes and names

`encode` and `decode` are what `Persist` needs (docs/query.md), and `src/query/mir.rs` ties them to a database. A
definition is written by its key. Equal bodies have equal bytes, and `decode` accepts no other bytes for them; what it
returns was validated. The hash is of those bytes. Two bodies that do the same may differ in the order of their tables, as said above.

**Reading a body back costs more than building it** (bench/README.md). So the query for MIR should have a `Codec` only
if type checking, borrow checking and lowering together turn out to cost more than that; codegen's artifact is
what is worth storing.

## Lowering

`src/lower/` makes the MIR of a definition from its typed body (docs/types.md). `View::mir` asks for it: a query that
reads the definition's `borrow_check`, its `type_check` and the `signature`s of what it calls and of every struct inside a type it uses. So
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
- **Copy or move** of a variable is decided by `borrow::copied`, which borrow checking uses too: a struct or an array of more
  than 64 bytes is moved ([borrow.md](borrow.md), rule 2). What lowering made for one use is moved, whatever its size.
- A variable that is moved into an operand and given another value while that waits, as in `f(a, { a = g(); 1 })`, is moved to a
  local of its own first.
- **`x.copy()`** is what a use of a variable that is copied is, whatever its type: nothing is moved out of `x`.
  **`x.len()`** is `len` and a conversion to `i64`, or the number itself for an array in a variable.
- What a `let` gives a variable that nothing names, such as `_`, is computed and kept in no local.
- A value never owns what has to be dropped; only locals may.
- `a[2]` of an array of three has no `bounds`.

**When storage ends:** a variable with its block, and a temporary, which is a value that `&` or `[]` needed a place for,
with its statement or, at a block's end, with the block. One in the condition of an `if` or a `while`, or on the right of
`&&` or `||`, ends before what that decides begins. What a `let` borrows lives as long as its variable, as in Rust (the
owner, 2026-12-21): the value of an `&` that is the `let`'s own value, or that ends a block or each side of an `if` that is, and
what such a place is a part of. `storage.rs` has the rule:

| Lives as long as `r` | Ends with the statement |
|---|---|
| `let r = &5;` | `r = &5;` |
| `let r: &mut [i64] = &mut [1, 2, 3];` | `let r = first(&mut [1, 2, 3]);` |
| `let r = &S { x: 1 }.x;`, `let r = &*&5;` | `let r = &*first(&mut [1, 2, 3]);` |
| `let r = if c { &1 } else { &2 };`, `let r = { f(); &3 };` | `let r = loop { break &4; };` |

Its local begins before the variable and outside the branch that gives it its value. [borrow.md](borrow.md#which-values-a-let-keeps) has
the rule in full, which borrow checking follows with code of its own.

**What has no MIR.** `Lowered` holds MIR or why there is none (`Refused`):

- `NoBody`: type checking or borrow checking found an error, or type checking found one in something that this uses, such as a struct
  that contains itself. Only a function that `borrow_check` doesn't call `broken` is lowered, so lowering looks for no error of
  its own. A reference may still be kept for longer than what it refers to: `{ let b = 2; r = &b; }` is right if `r` isn't used after.
- `TooDeep`, `TooDeepHere`: a type may be 256 deep, counting the arrays, references and structs in it (`uses.rs`): as deep as the
  parser lets a written type nest, so that a later stage may recurse over one.
- `TooLarge`: many thousand locals are live under as many regions, more than the validator can keep track of. Only a debug
  build of the compiler says so, for only that one checks what it builds; a release build compiles the function. It is a limit, and
  no error in the program.
- `Mistake`: a variable is read that may have no value, or something behind a `&` is written to, and borrow checking let it through. That is
  a mistake in the compiler, to be shown as `R0901`, never as the user's. Debug builds and tests stop there.

**Depth.** Lowering recurses as deep as expressions nest, which the parser limits. Chains of operators, of `else if`
and of `.x` and `[i]` can be longer and are loops.

**Tests.** `src/lower/eval.rs` walks the typed body with values that are trees and never end. Generated functions print,
return and stop in the interpreter as they do there, at the same node:

- programs of numbers, structs and arrays;
- programs full of references and moves, written at random: those that borrow checking accepts, all of them. The interpreter
  stops at a use of storage that has ended, and the validator at one of what was moved, so this checks borrow checking and lowering against
  each other;
- programs in which any operand may write to what another reads. Borrow checking refuses nearly all, for they change what is
  still borrowed. What they do is defined all the same, so the test lowers them without asking.

### What a back end should know

- A value may wait while other regions open and close, and through calls: `f(1) + if c { g() } else { 2 }`.
- A value may be left unused where its region is left: in `f(g(), return)` nothing uses what `g` gave.
- `_1 = call f(…)` may have a reference to `_1` among its arguments, as in `p = f(&p)`. The result is written when `f`
  has returned, so pass the address of `_1` for it only if `_1` isn't `addressed`.
- An `if` with an empty region, and one on a constant, happen. Nothing is folded.
- `||` is `not` and `if`: worth looking one operation ahead, as for a comparison.
- Regions nest as deep as an `else if` chain is long, 100,000 in a test, so don't recurse over them.

## Not yet

- Conditions as jumps: `while a && b` puts `a && b` in a local first.
- Drops, moves out of a field, and functions as values. A drop will be an operation before `dead` and before each way out.
- Floats, comparisons of vectors, and access to one lane.
- Code from another definition, when callees are inlined or fused: a node will need to say whose it is, best in a table beside
  the operations, so that `Inst` doesn't grow.
- For generics: bounds and what they give (`call Ordered.less for T0`), a type parameter that is a value because it is a number, `T0.Item`, closures and
  indirect calls, and code for an instance and for `copy` and `call` of what turned out to be a value.
- A value of a compile-time function (`src/comptime/value.rs`) of a struct that is given types.
- Skipping an access out of bounds, for GPU kernels: the place has to say that its index may be out of bounds, because the
  link to its `bounds` is lost once the index is in a local, as in `a[i] += 1`. One body still serves every target.
- Marks (`secret`) on what `eq`, `bounds` and `len` give: their types are fixed, so a mark on an operand is lost there.
- Arguments that hold references, for plugins that are given syntax trees.
