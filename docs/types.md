# rok: names and types

What name resolution and type checking accept, for the milestone-1 subset ([syntax.md](syntax.md)), and what they
hand to the next stages. The code is `src/check/` (#5), run as queries ([query.md](query.md)). The table of
errors is `src/check/code.rs`; `tests/check/` has a small program for each.

Each rule below is marked:

- **settled**: the owner decided it, on the date given.
- **open**: put to the owner and not answered yet; what is written is what the checker does until then.
- **refusal**: an error today because it is unsure what it should mean. It can be allowed later without breaking a
  program.
- **proposed**: chosen in #5 as the least surprising. The owner can change it.

## Rules

1. **Overflow** stops the program in dev builds and in `rok test`; in a release build the result wraps. Wrapping will
   have an operator of its own later, such as `+%`. *Settled 2026-12-21; for the back ends (#6, #115) to do.* Dividing
   by zero and dividing the least `i64` by -1 stop the program in every build. *Settled 2026-12-21.* Shifting by 64 or
   more stops a dev build, *settled 2026-12-21*; that a release build uses the low six bits of the count is *proposed.*
2. **Conversions.** rok converts by itself only when no value can be lost, as from 32 to 64 bits. Any other
   conversion is written out and says what happens to a value that doesn't fit: stop, wrap or clamp. With only `i64`
   and `u64` none is lossless, so mixing them is an error. `i64(x)` and `u64(x)` convert, and stop the program if
   the value doesn't fit. A literal that doesn't fit, as in `u64(-1)`, is an error at once. *Settled 2026-12-21;
   that they are written as calls is proposed, since the grammar has no `as`.*
3. **Integer literals** take the type that their place, or the other operand, needs. If nothing says, it is `i64`. A
   `let` settles its variable's type on its own line: `let x = 0;` is an `i64` whatever is done with `x` later. *Settled
   2026-12-21, for now.* An error that comes of this points at the `let` too and has the fix, `0u64`, where the
   two types meet in an operator, an assignment, or a place whose type is written, such as an argument. It doesn't yet
   between the elements of an array, the branches of an `if` or the `break`s of a loop, nor through a reference
   (`g(&x)`). A literal that doesn't fit its type is an error. *Proposed.*
4. **Shadowing.** A later `let` hides an earlier one, and a variable hides a function. *Settled 2026-12-21.* Two
   parameters or two fields with one name are an error. *Refusal.*
5. **One set of names for all files** in milestone 1: there are no modules. *Settled 2026-12-21.* A function and a
   struct may share a name; two functions or two structs may not, and the first, by path and then by order, has
   it. *Proposed.* A definition can't have a built-in's name: `print`, `print_i64`, `alloc_array`, `i64`, `u64`,
   `bool`. *Refusal.*
6. **Order of evaluation** is left to right as written, always. In `a[i()] = v()`, `i()` runs first; the fields of a
   struct literal run in the order they are given. *Settled 2026-12-21.*
7. **An ignored result** is to be an error unless it is written `let _ = compute(x);`, and `_` in a `let` is to be no
   name: never read, and allowed more than once. A call that returns nothing, or never returns, is fine. *Settled
   2026-12-21, not built yet: today a result can be ignored, and `_` is a name like any other.* That `x + 1;` is
   the same error is proposed. An unused variable is an error too: *settled 2026-12-21, not
   built yet.*
8. **Length.** `items.len()` is to give the length of an array or a slice. It is an `i64`. *Settled 2026-12-21,
   not built yet.* `let i = 0;` is one, so `while i < items.len()` works as it is, and no array is longer
   than the largest `i64`, since memory isn't.
9. **Operators.** Both operands have one type. Arithmetic is on integers; `&`, `|`, `^` and `!` are on `bool` too;
   `-x` is not on `u64`; `&&` and `||` are on `bool` alone. How far to shift is of either integer type. *Proposed.*
   `==` and `!=` compare integers and `bool`s, `<` and the like integers: not structs, arrays, strings or
   references. An operator doesn't read through a reference: write `*x`. *Refusal.*
10. **Indexes** and the length given to `alloc_array` are of either integer type, for the programs in
    [design.md](design.md) index by `i64`. A negative one stops the program like any out of bounds. *Settled 2026-12-21.*
11. **References.** `&mut T` is accepted as `&T`, and one to an array as one to a slice. `.` and `[]` read through
    one. A parameter, a result and a `let` can be a reference; a field or an element can't, and neither can what a
    reference points to. `&` of a value that isn't in a variable is allowed. *Proposed; that they aren't stored is
    settled in design.md.* In `let r = &5;` the value lives as long as `r` is used, as in Rust. *Settled 2026-12-21;
    for the borrow checker and the MIR to do.*
12. **Slices** have no size, so one is always behind a reference. *Proposed.*
13. **String literals** can be kept in a `let` and given to `print`. Their type has no name, so no signature can
    have it. *Refusal, until there is a standard library.*
14. **`alloc_array(n)`** gives a `&mut [T]`, `T` being what its place needs, and `i64` if nothing says. `let a: &mut
    [bool] = alloc_array(n);` takes a byte an element. *Proposed.*
15. **An array type's length** and that of `[x; n]` is an integer literal: there are no constants yet. *Refusal.*
16. **Functions aren't values**: one can only be called. *Refusal.*
17. **Blocks.** An `if` without `else`, a loop's body, and an `if` or block that is a statement without `;` are `()`.
    Only `loop` gives a value, by `break`. Code after a `return` is checked and allowed. *Proposed.* A `break` or
    `continue` that would leave or repeat a `while` can't be in its condition; one of a loop inside the condition can.
    *Refusal.*
18. **Structs.** A struct literal gives every field once. A struct can't contain itself, for it would have no size;
    how large one is depends on the target, so whether it is too large is for the back end to say. *Proposed.*
    One of simple data, such as numbers, and of at most 64 bytes is copied when it is used. A larger one, or one that
    owns memory, is moved, unless it is borrowed or copied with `.copy()`; borrow checking does that, and `.copy()` isn't built yet.
    *Settled 2026-12-21; for the borrow checker to do.*
19. **What never gives a value**, such as `return x`, `break` or `loop {}`, fits in every place that wants one, an
    operand included: `1 + return` is right. The end of a block, or of the function, isn't reached if something in it
    that always runs never ends, so no value is needed there. *Proposed.* There is nothing in it to look at: `*`, `&`,
    `.x`, `[i]` and a call of it are errors. *Refusal.*
20. **A part of a value that no variable holds** can be assigned to through a reference, as in `*&mut 1 = n;`. What is
    assigned says of which type it is, if it doesn't itself. *Proposed.*
21. **`main`** takes no parameters, and returns nothing or an `i64`, the number that the program exits with. One that isn't from 0 to
    255 stops the program, *settled 2026-12-21*. *That it is
    the program's number was settled 2026-12-21; the rest is a refusal.*

A function that can fail will say `fails` in its signature and be called with `?` (*settled 2026-12-21*): neither may
get another meaning.

**Not checked here, but by the borrow checker, which comes next:** assigning to a variable that isn't `mut` or
borrowing it as `&mut`, using what was moved, reading a `let x: i64;` before it has a value, and returning a
reference to a variable.

## Inference

Types are written on every signature and field, and inferred inside bodies only. One pass goes over the nodes of a
body, children first; an expression's type follows from its parts. What can be unknown is one thing: which integer a
literal is, or what the elements of `alloc_array(n)` or `[]` are. A type has at most one unknown in it. The
first of these settles it: the place that needs a type, the other operand, the other elements or branches, or
the end of the statement, which makes it `i64` (for `[]`, an error). So there are no constraints to solve, and
an error is about one line, or two.

There is no recursion over expressions, so a chain of 50,000 operators or `else if`s is checked in a stack
of constant size (`long_chains_and_deep_nesting_are_checked`).

## Types as data

A type is an index into the `Types` of the result it is in. The first seven (error, `!`, `()`, `bool`, `i64`, `u64` and
the string literal's) are the same in all; the others are stored once each, in the order the result needed them.
There is no table shared by threads, so an index depends on nothing but what was checked, and results are the same on
any number of threads and in every run. When a result is hashed or stored, its table goes with it, and a struct is
written by its definition's name.

- **A scalar** is a kind, a number of bits and a number of lanes. `Layout` reads its size from those and a
  `Target`; checking asks for neither, so its results are shared between targets.
- **A reference** has an address space, always `Host`.
- **`Marks`** is a byte beside each type's shape, part of its identity and always 0: room for `secret` and for who
  may log a value ([design.md](design.md), goals 17 and 18).

## Results

`type_check` gives a `Checked`:

- **The body**, flat arrays of expressions, lists and variables with typed indices. An expression comes after its
  parts, and the last is the function's block. Control flow stays nested. Everything implied is written: reading
  through a reference is a `Deref`, passing a `&mut [i64; 3]` as a `&[i64]` a `Coerce`, and every literal has its
  type. Parts are named in the order they run. `Loop` lists the `break`s that leave it.
- **The diagnostics**, each with a code, a place, a message, second places, and perhaps a fix: the text to put
  at a place. A place is a node and which part of it, never an offset, so an edit elsewhere and formatting
  leave the result as it is; `View::show` finds the places in the files as they are now. In another definition a
  place is its name or a node of its header, whose number its body can't change.
- **`broken`**: it has an error here or a syntax error, or something it uses does where its users can see it: in the
  signature of a function it calls, or in a struct or what that holds. That is reported there and not again here.
  `Checked::body` gives nothing then, so no code is made of it. An error inside the body of a function it calls
  doesn't count. Nor does a syntax error in a comment, such as a text-direction character: a definition's results
  don't depend on its comments. The file's parse reports it, and whoever builds has to refuse a file with any syntax
  error.

**What a later stage can rely on.** In a body from `Checked::body` every type is settled, there is no error, every
value has a size (a slice is only indexed or referred to), what has the type `!` never comes to its end, and the
function's end isn't reached without its value. `src/check/flaw.rs` looks for all of this in each finished body,
sharing no rule with the checker. In a debug build a flaw is a panic; in a release build it is the error `R0901`, a
mistake in the compiler, and the body isn't handed on. A part of an expression can have the type `!` whatever the
expression's own is. How large a type is isn't checked: `Layout::of` gives `None` for one that is too large.

**One mistake is one error.** What is wrong gets the error type, which fits everywhere, and a name that isn't defined
is reported the first time in a definition. `one_word_changed_is_one_error_in_that_definition` changes thousands
of words in right programs to check it.

**"Did you mean"** is worked out when an error is shown. A definition with an unknown name depends on that name
only, not on all the names there are. After 50 errors in the names of one definition, its own variables aren't
looked at.

**With syntax errors** a definition is checked too. A statement with one in it says nothing else, nor does the
header, a missing value at the end isn't reported, and no name is unknown if a `let` lost its own.
