# rok: values and references

What borrow checking accepts (#5): which variables hold a value, which may be changed, and what may happen to
something while a reference to it is still needed. It runs after type checking ([types.md](types.md)), on one function at a
time. The code is `src/borrow/`, the query `borrow_check` ([query.md](query.md)), and the errors are `R0301` to `R0309` in
`src/check/code.rs`, each with a program in `tests/check/err/borrow_*.rok`, but for `R0309`, which takes a program too large for that.

The rules are marked as in types.md: **settled** by the owner, **open**, a **refusal** that can be lifted later
without breaking a program, or **proposed**.

## Rules

1. **A variable has a value before it is used**, on every way that leads there (`R0303`). `let x: i64;` can be given
   its value later. A struct or an array is given as a whole first, then its parts can be changed. *Proposed.*

   ```rust
   let s: i64;
   if x < 0 { s = -1; } else { s = 1; }   // right: both ways give it one
   ```

2. **Copied or moved.** "Copy small ones only": a struct of simple data that takes up to 64 bytes is copied by itself, as a
   number is. A larger one is lent with `&`, moved, or copied on purpose with `.copy()`. One that owns memory, such as a list,
   is always moved. *Settled 2026-12-21.* A fixed array has the same limit: `[i64; 8]` is copied, `[i64; 9]` is moved. *Ours.*
   - [How bytes are counted](#how-bytes-are-counted) is the same on every target. `borrow::copied` decides it, for lowering too, and
     `borrow::moves` says why. Numbers, `bool`s and references aren't structs, and are never moved.
   - After a move the variable holds nothing (`R0304`), and a `mut` one can be given another value.
   - A value can't be moved out of a field, an element or from behind a reference (`R0305`). *Refusal.*
   - Both errors say how many bytes it takes, and have a fix that copies it where it was moved, unless it owns memory.
   - `[x; n]` copies `x` whatever its size, for that is what it says. Only what owns memory is refused there (`R0305`). *Proposed.*

3. **Only `mut` changes.** Assigning to a variable or a part of it, and `&mut` of it, need `let mut` or a `mut`
   parameter (`R0301`). One that was defined without a value may be given one once. Through a `&` nothing can be
   changed (`R0302`). *Proposed; as in Rust.*

4. **While a reference is still needed**, what it refers to can't be changed, moved or borrowed as `&mut`, and if the
   reference is a `&mut`, it can't be read either (`R0306`). A reference is needed until its last use, not until its block
   ends. *Proposed.*

   ```rust
   let r = &mut x;
   *r = 1;
   x = 2;            // right: `r` isn't used again
   let s = &x;
   x = 3;            // wrong: `s` is needed below
   print_i64(*s);
   ```

   Two `&mut`s that are both needed always refer to different things, so they may trade places, in a loop too: `let t = before;
   before = row; row = t;` for a table of which two rows are kept.

5. **Two fields are apart, two elements aren't.** `swap(&mut p.a, &mut p.b)` is right. `swap(&mut xs[0], &mut xs[1])`
   is refused, for nothing here knows two indexes to differ, not even two literals. *Refusal.* The library has
   `xs.swap(0, 1)`, and `xs.with_two(i, j, |a, b| { … })`, which checks that they differ ([generics.md](generics.md)).

6. **A `&mut` argument counts from the moment the call begins,** so the other arguments may still read what it refers
   to: `push(&mut s, s.len())`, `add(&mut x, x)` and, where `p` is a `&mut` already, `add(p, p.a)`. *Settled
   2026-12-22; Rust allows this only where the `&mut` isn't written.* The exact rule is ours, in
   [What arguments may do](#what-arguments-may-do).
   - **What is read has to be done before the call.** `add(&mut x, &x)` stays wrong, for both references are needed in
     it.
   - **A change inside a change stays wrong:** `push(&mut s, pop(&mut s) * 2)`. *Settled 2026-12-22; as in Rust, whose
     RFC 2025 leaves it out so that both changes stay visible.* The fix writes two lines: `let value = pop(&mut s) * 2;
     push(&mut s, value);`.
   - **`xs.len()` may be read while an element of `xs` is borrowed,** as `&mut` too, since nothing can change the length
     meanwhile. *Settled 2026-12-22.*
   - **The limit:** if these together make borrow checking of the 100k-line program more than 2% slower, or the random
     programs find a hole, the question goes back to the owner. Measured on 2026-12-22: no slower, and no hole.

7. **A `&mut` used by its name is lent, never moved.** `let q = r;` and `f(r)` borrow what `r` refers to, and `r` can be
   used again after the last use of `q`. *Proposed.*

   ```rust
   fn twice(xs: &mut [i64]) { fill(xs); fill(xs); }
   ```

8. **A function returns only a reference that comes from its reference parameters** (*settled in design.md*). To one of
   its own variables, by-value parameters included, it is `R0308`. So is the result of `alloc_array`, by the letter
   of that rule. *Open.*

9. **What a call returns may come from every reference it was given**, or for a `&mut` from every `&mut`, since the signature
   doesn't say which. So all of them stay borrowed while the result is needed. *Open.*

   ```rust
   let m = larger(&mut a, &mut b);
   a = 1;            // wrong, though `m` may be `b`'s
   *m = 2;
   ```

10. **Nothing outlives what it refers to** (`R0307`). A variable ends with its block. A value that isn't in a variable ends
    with its statement, unless a `let` keeps it: `let r = &5;`, `let r = &[1, 2];` and `&mut` of them work as in Rust
    (*settled 2026-12-22*). [Which values a `let` keeps](#which-values-a-let-keeps) says it exactly.

11. **A place is found before the value that goes in it is worked out**, as the order of evaluation asks. `xs[next(xs)] =
    next(xs)` is right. So is `*at(xs, 0) = 1`, but not `*at(xs, 0) = *at(xs, 1)`: the place on the left is a reference that `at`
    gave, still needed when the right side borrows `xs`. Read the value into a variable first. Rust runs the right side first there. Giving `r` another reference in the middle of `r[…] = …` is wrong. *Refusal.*

12. **Code that nothing reaches** can still break rule 3, which looks at no order, and none of the others.
    *Proposed.*

### What arguments may do

**The order.** Arguments are worked out from left to right, each once, and then the call begins. A value is copied, or moved, when its turn comes:
`f(x, { x = 2; x })` gives `f` what `x` was before and 2. For a `&` or `&mut` its place is found when its turn comes, indexes
and their checks included: `add(&mut xs[i], { i = 2; 1 })` changes the element that `i` said first.

**A `&mut` waits.** An argument that is written as one of these is borrowed as a `&` until the call begins, and only then as `&mut`:

- `&mut` of a variable, or of a field or an element of one: `&mut x`, `&mut p.items`, `&mut xs[i]`;
- `&mut` of what a `&mut` variable refers to, or of a part of that: `&mut *r`, and `&mut p.items` where `p` is a `&mut`;
- the name of a `&mut` variable: `r`.

Any other excludes other uses from its own turn on: one that a function returned, as in `add(at(xs, 0), xs[0])`, a place behind that, as in
`&mut *at(xs, 0)`, and one that an `if`, a block or a `loop` gives.

**What the arguments after it may do,** until the call begins:

- **Read** what it refers to, through the same variable: `add(&mut x, x)`, `add(r, *r)`, `f(&mut p, p.copy())`, in a block, a branch or
  a call of its own, `add(&mut x, get(&x))`. Through another variable it is `R0306`: after `let r = &mut x;`, `add(r, x)` is wrong, since `r` itself
  excludes `x`.
- **Not keep a reference to it.** What is read has to be a value, or a reference that is used up when the call begins. `add(&mut x, &x)` is
  wrong, and so is `add(&mut p.a, part(p))`, whose result may come from `p.a`. `add(&mut p.a, &p.b)` is right (rule 5).
- **Not change it,** move it or borrow it as `&mut`. That is `R0306`, and a fix writes the argument on a line of its own before the call:

  ```rust
  let value = pop(&mut s) * 2;
  push(&mut s, value);
  ```

  A tool can apply it. It is offered only if what the statement does before that argument can't notice that the argument now runs first: constants, variables that aren't
  `mut`, and references to a variable or a field. So not after a `s` that is read before, an index, or another call, nor in the condition of a
  `while` or on the right of `&&`. If an argument before it would notice, the message doesn't advise the move either. A function whose errors would copy
  megabytes of arguments into their fixes gets the fix for the first of them.
- **Leave.** After `break`, `continue` or `return` in an argument there is no call: `add(&mut x, if x > 5 { break } else { x })` is right.
- **Give the variable another reference:** `add(r, { r = other; *r })` changes what `r` referred to first. That `&mut` then waits no longer, and excludes
  other uses from there on.

A reference that was there before may be used by the arguments and not after: `let s = &x; add(&mut x, *s);`.

**Lengths.** `xs.len()` reads the length and nothing else, so it goes together with a reference to an element of `xs` or to a part of one:

```rust
let last = &mut xs[0];
while xs.len() > *last { *last += 1; }
```

That is sound because the length isn't in any element: whoever has only an element can't change it. This is so for arrays and slices, whose length nothing
changes, and stays so for a list, which can only grow through a `&mut` to the whole of it. While such a one is needed, `xs.len()` is `R0306`, for an array
too. A reference that a function returned counts as one to the whole of what it was given (rule 9): after `let r = at(xs, 0);`, `xs.len()` is
`R0306` while `r` is needed. **Only the built-in `len` of an array and a slice reads just the length,** `Builtin::Len` in the typed body. A function
that takes `xs`, whatever its name and whatever it does, reads all of it, and so does `xs.copy()`.

**Compared with Rust,** whose two-phase borrows are the same idea. Tried with rustc 1.100.1, 2026-12-22, on an array, a `Vec` and numbers:

| | rok | Rust |
|---|---|---|
| `add(r, *r)`, `add(p, p.a)`, by name | right | right |
| `let s = &x; add(&mut x, *s)`, `s.push(…)` with a `&s` from before | right | right by name and for a method |
| `add(&mut x, x)`, `push(&mut s, s.len())`, with `&mut` written | right | wrong (E0503, E0502): it begins where it is written |
| `add(&mut x, &x)` | wrong | wrong (E0502) |
| `let r = &mut x; add(r, x)` | wrong | wrong (E0503) |
| a change inside a change | wrong | wrong (E0499) |
| `let e = &mut xs[0]; xs.len(); *e = 1;` | right | wrong (E0502) |

**Cost.** Borrow checking the 100k-line program takes as long as before. If every call in it has a `&mut` that waits, it takes 5% more, about 50 ns a
call ([bench/README.md](../bench/README.md)). A `&mut` whose later arguments name neither its variable nor a reference isn't made to wait,
since nobody could tell.

### How bytes are counted

As a C compiler for a 64-bit machine would, whatever the target is, and with nothing left out or moved closer:

- a `bool` takes 1 byte; an `i64` and a `u64` take 8. A number of *b* bits will take *b* / 8 bytes, rounded up to a
  power of two. Each is aligned to its own size;
- a reference counts as 8 bytes, and one to a slice as 16, aligned to 8;
- `[T; n]` takes *n* times the size of `T` and is aligned as `T` is;
- a struct's fields are laid out in the order they are written, each at the next multiple of its alignment. The struct is aligned as
  its most aligned field, and its size is rounded up to a multiple of that. With no field it takes 0 bytes.

So `struct S { a: bool, b: i64, c: bool }` takes 24 bytes, and `[S; 3]`, with 72, is moved. This count decides what is copied
and nothing else: a target may lay a value out in another way. If one ever puts fields in another order, the count stays.

### Which values a `let` keeps

The checker and lowering follow this alike; `a_let_keeps_the_value_that_it_refers_to` has an example of each line.

A `&` or `&mut` of a **place** refers to that place, and nothing has to be kept. Else what it refers to is a value, or a field or an
element of one, and that whole value gets storage of its own. In the typed body the operand of a `Ref`, once every
`Field` and `Index` is taken off, is then neither a `Local` nor a `Deref`.

If a `let`'s variable is a reference, start at its initializer:

1. A `Coerce`: go on with what is in it.
2. A block with a value: go on with that value. An `if` with an `else`: go on with both, so `else if` too.
3. A `Ref`: **its value is kept.** From its operand, take off every `Field`, `Index` (its base, not its index),
   `Deref` and `Coerce`. If a `Ref` is there, as in `&*&5`, do this step for that one.
4. Anything else ends it: a call and its arguments, a `loop` and its `break`s.

**A kept value lives until the end of the block that the `let` is a statement of**, wherever in the initializer it was made, and
whether the variable is still used or not. For lowering:

- its storage (`live`) begins before the initializer, since a value made in one side of an `if` or in an inner block outlives that
  region; it is given its value where the `&` runs, or not at all on the other side;
- it ends (`dead`) after the `let`'s variable and before the variables that came earlier, and like them on every `break`,
  `continue` and `return` out of the block. In a loop each round has a new one;
- once values are dropped, a kept one is dropped there, if it was given.

**Any other value** ends with the statement it is in, which for the value of a block is the end of that expression, and for the
condition of an `if` or a `while` the end of the condition. So it isn't kept in `r = &5;`, in `let r: &i64; r = &5;` or in
`let r = part(&p());`. Rust accepts the first two for constants, which it puts in the program's data; rok
doesn't yet. *Refusal.*

**One mistake is one error.** A missing `mut` is reported once for its variable; a change that several references object
to, once. After an error the check goes on as if all were well. A function with a type error isn't borrow checked.
Each `R0306` shows three places: what was done, where the reference was made and where it is still needed; and it says
what to write instead. `R0301` has a fix that a tool can apply.

## Settled for later, and how these rules carry over

- **Changes are visible at the call** (*settled 2026-12-21*): `sort(&mut items)`. Rules 3 and 6 ask for just that when
  `items` is a variable. If it is a `&mut` already, `sort(items)` works as written (*settled 2026-12-21*): the `&mut` shows in the
  function's own signature.
- **No data races between tasks** (*settled 2026-12-21*): a task gets its own data, data that nobody changes, or data
  behind a lock or a channel. The rules above give the first two, if starting a task counts as a borrow that is needed until
  the task is waited for:
  - its own data is moved or copied into it (rule 2);
  - data that nobody changes is a `&` that is needed until the end of the scope that waits for the tasks: rule 4 then
    refuses any change before that. A `&mut` given to one task refuses everyone else in the same way, so two tasks can
    work on two fields. Two halves of an array need a function in the library that splits it;
  - a lock lends what is in it as a `&mut` parameter of a closure, so it can't be kept (rule 10). A lock must not lend it as the `&` that a call returns: that leaves
    the lock readable while the `&` is needed (see Compared), which is only sound as long as nothing changes behind a `&`;
  - a type says whether it may go to another task, as `copied` says whether it is copied: from its fields. `Rc` may not.

  Nothing in a body has to be solved for that, and no lifetime is written.
- **Closures** use the variables around them. What a closure uses counts as borrowed, read or `&mut`, from where it is
  made to its last use; one that is only passed down, as in `each`, holds nothing after the call.
  `break` and `return` in one leave blocks as they do here.
  A reference that such an exit carries out of a call ([mir.md](mir.md)) comes from what the call was given, as its result
  does (rule 9), and the exit ends the blocks that it leaves (rule 10).

## Short-lived views: a design

*Settled 2026-12-21:* "A struct may hold a reference if it never outlives the function that made the data", with no lifetime
notes in signatures, and written `view struct`. For after milestone 1; nothing of it is built. The examples use slicing and `T?`, which don't exist yet either.

```rust
view struct Parser { text: &[u8], at: i64 }

fn word(p: &mut Parser) -> &[u8] {
    let start = p.at;
    while p.at < p.text.len() && p.text[p.at] != 32 { p.at += 1; }
    let found = &p.text[start..p.at];
    p.at += 1;
    found                               // comes from the text, not from `p`
}

fn both(text: &[u8]) -> bool {
    let mut p = Parser { text: text, at: 0 };
    let a = word(&mut p);
    let b = word(&mut p);               // right: `a` borrows `text`, so `p` is free
    same(a, b)
}
```

**The rule.** A struct with a reference in it, or with another view, is a view. A view is borrowed from everything that its references
may refer to, and rules 4, 9 and 10 hold for it as for a reference. It may be in a variable, a parameter, a result and a
field of another view, and not in an array, a list, or a struct that isn't a view. In more detail:

1. **One set for each view,** not one for each field: a view of `a` and `b` borrows both until its last use. Giving a field
   another reference adds to the set; giving the variable another view replaces it. **Through a `&mut` to it,** both add: after `let r = &mut p;`,
   `r.text = &other;` and `*r = Parser { text: &other, at: 0 }` add `other` to the set of every view that `r` may refer to, here `p`'s, and nothing is
   taken out, for `r` may refer to another. So `p` borrows `other` when `r` is long gone.
2. **What a function returns** may come from every reference and view that it was given (rule 9). Given a reference to a view, it comes from
   what the view *holds*, and the function is refused if it returns `&p.at`, a part of the view itself.
3. **A view that holds a `&mut`** is lent on: what comes out of it borrows the view too. Else two calls could give the same `&mut` twice.
4. **A function can't put a reference from elsewhere into a view that it was lent:** `p.text = other`,
   `*p = Parser { text: other, at: 0 }` and `*p = *q` are all refused if `other` or `q` is another parameter, for the caller couldn't tell.
   `p.text = &p.text[1..]` and `*p = Parser { text: p.text, at: 0 }` are right, and so is returning a new view.
5. A view of `&`s is copied or moved by its size, as any struct. One that holds a `&mut` is moved, never copied.

**A signature** says nothing more than its types. That a type is a view, and whether it holds a `&mut`, is part of the struct's signature.

**An iterator** is a view with `next()`:

```rust
view struct Lines { rest: &[u8] }
fn next(l: &mut Lines) -> &[u8]?        // the lines borrow the text: they can be kept side by side

view struct Cells { all: &mut [i64], at: i64 }
fn next(c: &mut Cells) -> &mut i64?     // by 3 it borrows `c`: one cell at a time, as a loop needs it
```

**Checked per function,** as now. A view variable is tracked as a reference variable is. A parameter that is a reference to a view
stands for two things that differ, the view and what it holds. No body but the function's is read, and nothing is solved for.

**What Rust allows and this refuses:** two lifetimes in one struct, so that one field's data can end before the other's; a
reference to a view's own field as a result; putting a parameter's reference into a view behind `&mut` (`p.reset(text)`: make a new
view); views in a list or an array, such as a `Vec<Token>` whose tokens hold their text (keep positions, as with an arena);
an iterator over `&mut` whose items are kept side by side.

**Cost.** Estimated, not built. In the 100k-line program with two more references in each of its 9,210 functions, each made,
read once and passed to a call, borrow checking takes 3.9 to 4.3 ms more on one thread than with two numbers in their place
(`cargo bench --bench check`, Apple M3 Max, 2026-12-22, load 13 to 15, two runs): about 0.2 µs a reference. A view has one set, so it should cost
about what one reference does: 2 ms on one thread if every function had one, and nothing where there are none. More things in a
set cost more, which wasn't measured.

**In the checker as it is,** nothing stands in the way. Three things assume that a struct holds no reference, each in one place: `is_ref`
says which variables are tracked; `value_of` lends a reference only out of a variable, and asserts that there is no other; and a
parameter has one `Root`, where one to a view needs two. What is known of a variable has room for both already: whether
it is lent and what it refers to are kept apart. In type checking, `storable` is what forbids it.

**For the owner,** the recommended first:

1. **Does the struct say that it is a view?** Yes, `view struct` (*settled 2026-12-21*). Adding a reference to a plain struct is then an
   error there, and not in every place that stored it.
2. **What a result borrows from,** given a reference to a view. (a) What it holds, as above. (b) The view as well: simpler to say, but then
   a parser can't give two words. (c) A word in the signature that chooses.
3. **Views in lists.** (a) Not at first. (b) A list of views is a view, with one set for all: `Vec<Token>` works, and rule 4 has to
   refuse pushing to a list that was lent. It can be added later without breaking a program.
4. **Sets for each field.** (a) One for each view. (b) One for each field: accepts more, costs more. Also possible later.

## Compared

From general knowledge of these languages, not from tests against their compilers.

| | rok | Rust | Hylo | Swift |
|---|---|---|---|---|
| Lifetimes in signatures | none | where not implied | none | none for `inout` |
| A reference in a struct | not yet (short-lived views) | yes | no (as a projection, limited) | no |
| A reference in a variable | yes, to its last use | yes, to its last use | yes, `let` and `inout` bindings | no |
| What a returned one borrows from | all it could be | what the lifetimes say | what the subscript yields from | nothing is returned |
| Two literal indexes | overlap | overlap | overlap | overlap |
| When it is checked | compiling | compiling | compiling | compiling, and running for what is shared |
| Unit of the check | a function | a function | a function | a function |

What a Rust programmer will notice:

- `let y = get(&mut x);` with a `&` result leaves `x` readable. Rust keeps it borrowed as `&mut`.
- A reference that is returned on one way isn't borrowed on the others: `let r = at(p, 0); if *r > 0 { return r; } p.a = 1;`
  is right. Rust refuses it until its new checker (Polonius) is done.
- A struct or an array over 64 bytes is moved, without `Copy` being written or left out anywhere.
- `if c && { x = 1; true } { print_i64(x); }` is refused if `x` had no value before: what a condition gives is taken to be
  given on neither way.
- `add(&mut x, x)` is right, and `xs.len()` while an element is borrowed, as rule 6 says.
- `*at(xs, 0) = *at(xs, 1)` is wrong, as rule 11 says.
- `r = &5;` outside a `let` doesn't keep the value, and rule 9 borrows from more than elided lifetimes would.

## How it is checked

**On the typed body, not on the MIR.** Both would do. The typed body was chosen because:

- the validator refuses MIR that reads what may hold nothing, so a function with that error could not be lowered to
  be checked; as it is, lowering gets only functions that are right ([mir.md](mir.md));
- the MIR has no `mut`, no code that nothing reaches and no difference between a `&mut` that is lent and one that is
  copied, all of which an error is about;
- every expression has the node that an error points at, and the order of evaluation is said by the typed body too.

What this costs is a second reader of the order of evaluation, which has to agree with lowering's: the tests below compare them.

**One walk in the order the function runs.** The state says of each variable whether it may lack a value, and of each
reference what it may refer to, which `&mut` variables it may have been made from, and whether something since made it
unusable. That something did is no error: using an unusable reference is. So no pass has to find borrows that end.

**What makes a reference unusable:**

- Something done to a variable itself: every reference that may overlap the place, or only the `&mut`s if it is read.
- Something done through a `&mut` variable `r`, or a borrow of what it refers to: only the references that may have been made from
  `r` and overlap the place. Any other is left alone, even if both may refer to the same thing by what is known.
- Something done through a `&`, or through a reference that is in no variable: none.
- `x.len()`: only the `&mut`s to all of `x` or to something that `x` is a part of.

**A `&mut` that waits for its call** is lost by a change, as a `&` is, and by a read that isn't through the variable it was borrowed through
(`None` stands for the variable that it refers to). When the arguments are done, each does what a `&mut` does where it is made: it makes the others that overlap
unusable. Only then may the call use them. If its variable is given another reference in the meantime, it does so right then, for from then on
nobody knows what else was made from the old one.

The second rests on this: **two usable references, one of them a `&mut`, never overlap unless one was made from the other.** Say both come from
`x`, or from one reference, on two ways. The later of the two was made by borrowing that again, and this made the earlier one unusable, since the earlier
one was made from it. "Made from" is kept for every way that may have been taken, so it is never missed; when a
variable is given another reference, nothing is made from it any more. That is how `before` and `row` can trade places: after a round each
may be either array, and neither was made from the other.

Changes are written down as they are made and taken back for the other side of a branch, so a branch costs what it changes and not what
the function has. A loop is walked again only if its end changes what is known at its start; what was learned is
kept for when an outer loop comes round, so nesting adds walks and doesn't multiply them.

The check reads the typed body and the fields of the structs in it, never another body. `Checked::body` gives it only bodies
with every type settled and no error in them.

**Cost** for the 100k-line program: [bench](../bench/README.md#check). A reference is forgotten after its last use, or after the loop
around that, so those that come one after the other cost nothing. An access looks at the references that are still needed: with *n* of them all needed
to the end, that is quadratic. A loop that passes *n* references round, each to the next, takes *n* walks, for each learns one more step, and is
about the cube of *n*.

So **the work for one function has a limit,** counted in references and places that are compared, whether anything is found or not, and never in time, so that the answer is the same everywhere. Past it the
error is `R0309`: split the function. 300 references passed round one loop, or 4,000 all needed at once, are below it. The
`&mut`s of one call are told apart all at once, by the places that they refer to, so a call may have 20,000 of them to different places. That stops after a
number of steps, too: after it, each argument is compared with the others by itself.

How long the limit is depends on what is compared. 600 references passed round one loop reach it after 0.45 s. The slowest shape known is one call with a chain
of references, each made from the one before: 3,500 are below the limit and take 1.1 s, and 4,000 reach it after 1.7 s, with parsing and types (Apple M3 Max, 2026-12-22,
a release build of `Db::borrow_check` on one thread, load average 15).

## How it is tested

`src/borrow/machine.rs` runs typed bodies and watches every access, as Miri does for Rust. For each number in memory it keeps who
may use it (Stacked Borrows), and it stops at a use of what has ended, was moved or was never given. It runs the typed
body and shares no code with the checker. The numbers of bits, bounds and overflow don't matter to it.

The same programs, with a function that starts them, also go through lowering and the MIR's interpreter, which stops at a use of storage
that has ended, and must do what a walk over their text does (`what_borrow_checking_accepts_runs_as_written` in `src/lower/tests.rs`). So
a rule that the checker and lowering read differently shows. Of 1,000,000 programs
(`cargo test --release --lib lower -- --ignored --nocapture`, 2026-12-22) 81,376 were accepted whole, 12,162 of them with moves. All
651,008 runs returned, with the same output both ways.

`src/borrow/written.rs` writes random programs full of references. `cargo test --release --lib borrow -- --ignored
--nocapture`, 2026-12-22, 1,000,000 programs, each function run 40 times with other inputs:

- 384,028 functions were accepted, and none broke a rule in any run. 104,917 of them have a call with a `&mut` and a later argument
  that uses the same variable.
- 918,624 were refused. 888,252 of them broke a rule in some run.
- 30,372 broke none: of the 414,400 that did nothing wrong in 40 runs, 7.3% were refused. Most have one `R0306`.

The programs refused without breaking a rule are ones where the reason can't be seen by one walk: conditions that are never true
together, a call that returns the other argument, two indexes that differ, and values given in a condition. They are random, so this says
nothing about how often a person meets one. `cargo t` runs 3,000 of them.

To see whether the tests would notice a mistake, 13 were put into the checker one at a time. The first time four got
past `cargo test --lib borrow`. The generator now writes more of what they need, and named tests were added for the
rest (`what_a_reference_was_made_from_is_known_on_every_way`). A review found two more (`what_a_condition_does_is_done_on_the_ways_that_run_it`).

For what arguments may do, 12 more were put in one at a time, 10 into the checker and one each into lowering and the quick backend, and
`cargo test --lib borrow` noticed each. The random programs noticed 8 of the 12; only named tests noticed the others, such as a length read while all of an array
is borrowed. A 13th changed no answer. `src/borrow/compiled.rs` runs programs both in the MIR's interpreter and, compiled by the quick backend, in the emulator: there the
last two showed, an argument that has the value from after a later one and a large struct that isn't copied for the call.

They also find what nobody thought of. When references began to be forgotten after their last use, a random program showed that
the place on the left of `*r += { *r = 0; a }` is needed after the last time that `r` is named.

**Random programs find only what they contain.** At first none returned a `&mut` as a `&`, and a review found that such a function wasn't
walked at all. So in debug builds and tests the walk now notes each expression that it comes to, and stops the compiler if the body has one
that it passed over. The programs weaken references in every place where they can be, which the test counts, and
`an_error_is_found_wherever_it_is_written` puts a mistake in each place that an expression can have.

## Open

For the owner. What is built is the first option of each, and changing to another breaks no accepted program unless
it says so.

1. **`let r = &mut x;`**. design.md says that references are parameters. (a) Allow it in a variable until its last use, as built
   and recommended: `alloc_array` gives a `&mut` that has to be kept somewhere, and Rust programmers write it. (b) Only
   as a parameter: simpler to explain; breaks programs.
2. **Which argument a returned reference comes from.** (a) Any that it could, nothing to write. Recommended until real
   programs are refused for it. (b) A word on the parameter that says so. (c) The first one, as a convention.
3. **A function that returns `alloc_array`'s result.** (a) Refused; recommended, since `Vec` will be returned as a
   value. (b) Allowed: it is safe, for that memory is never given back, but it is a second rule to take back later.
4. **`&mut xs[0]` and `&mut xs[1]`.** (a) Refused. (b) Two different literals are apart. Decided 2026-12-22: (a), with
   `swap` and `with_two` in the library.
