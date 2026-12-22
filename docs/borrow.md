# rok: values and references

What borrow checking accepts (#5): which variables hold a value, which may be changed, and what may happen to
something while a reference to it is still needed. It runs after type checking ([types.md](types.md)), on one function at a
time. The code is `src/borrow/`, the query `borrow_check` ([query.md](query.md)), and the errors are `R0301` to `R0308` in
`src/check/code.rs`, each with a program in `tests/check/err/borrow_*.rok`.

The rules are marked as in types.md: **settled** by the owner, **open**, a **refusal** that can be lifted later
without breaking a program, or **proposed**.

## Rules

1. **A variable has a value before it is used**, on every way that leads there (`R0303`). `let x: i64;` can be given
   its value later. A struct or an array is given as a whole first, then its parts can be changed. *Proposed.*

   ```rust
   let s: i64;
   if x < 0 { s = -1; } else { s = 1; }   // right: both ways give it one
   ```

2. **Copied or moved.** "A struct made only of numbers and other simple data is copied by itself, so it behaves like a
   number. One that owns memory, such as a list, is moved instead" (*settled 2026-12-21*). So a struct is moved if
   anything in it is, and an array as its elements are. One function decides it, `borrow::copied`. Nothing in
   milestone 1 owns memory, so nothing is moved yet; the tests use a type that stands in for one.
   - After a move the variable holds nothing (`R0304`), and a `mut` one can be given another value.
   - A value can't be moved out of a field, an element or from behind a reference, nor repeated in `[x; n]` (`R0305`).
     *Refusal.*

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

5. **Two fields are apart, two elements aren't.** `swap(&mut p.a, &mut p.b)` is right. `swap(&mut xs[0], &mut xs[1])`
   is refused, for nothing here knows two indexes to differ, not even two literals. *Refusal.*

6. **Arguments are borrowed from left to right and all needed when the call begins.** `add(&mut x, x)` is wrong, and so is
   `add(&mut x, &x)`: read `x` into a variable first. *Proposed; as in Rust.*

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
    next(xs)` is right. Giving `r` another reference in the middle of `r[…] = …` is wrong. *Refusal.*

12. **Code that nothing reaches** can still break rule 3, which looks at no order, and none of the others.
    *Proposed.*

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
  `items` is a variable. If it is a `&mut` already, `sort(items)` is accepted today; see the open points.
- **No data races between tasks** (*settled 2026-12-21*): a task gets its own data, data that nobody changes, or data
  behind a lock or a channel. The rules above give the first two, if starting a task counts as a borrow that is needed until
  the task is waited for:
  - its own data is moved or copied into it (rule 2);
  - data that nobody changes is a `&` that is needed until the end of the scope that waits for the tasks: rule 4 then
    refuses any change before that. A `&mut` given to one task refuses everyone else in the same way, so two tasks can
    work on two fields. Two halves of an array need a function in the library that splits it;
  - a lock lends what is in it as a `&mut` parameter of a closure, so it can't be kept (rule 10);
  - a type says whether it may go to another task, as `copied` says whether it is copied: from its fields. `Rc` may not.

  Nothing in a body has to be solved for that, and no lifetime is written.
- **Closures** use the variables around them. What a closure uses counts as borrowed, read or `&mut`, from where it is
  made to its last use; one that is only passed down, as in `each`, holds nothing after the call.
  `break` and `return` in one leave blocks as they do here.
  A reference that such an exit carries out of a call ([mir.md](mir.md)) comes from what the call was given, as its result
  does (rule 9), and the exit ends the blocks that it leaves (rule 10).

## Compared

From general knowledge of these languages, not from tests against their compilers.

| | rok | Rust | Hylo | Swift |
|---|---|---|---|---|
| Lifetimes in signatures | none | where not implied | none | none for `inout` |
| A reference in a struct | no | yes | no (as a projection, limited) | no |
| A reference in a variable | yes, to its last use | yes, to its last use | yes, `let` and `inout` bindings | no |
| What a returned one borrows from | all it could be | what the lifetimes say | what the subscript yields from | nothing is returned |
| Two literal indexes | overlap | overlap | overlap | overlap |
| When it is checked | compiling | compiling | compiling | compiling, and running for what is shared |
| Unit of the check | a function | a function | a function | a function |

What a Rust programmer will notice:

- `let y = get(&mut x);` with a `&` result leaves `x` readable. Rust keeps it borrowed as `&mut`.
- A reference that is returned on one way isn't borrowed on the others: `let r = at(p, 0); if *r > 0 { return r; } p.a = 1;`
  is right. Rust refuses it until its new checker (Polonius) is done.
- `r = &5;` outside a `let` doesn't keep the value, and rule 9 borrows from more than elided lifetimes would.

## How it is checked

**On the typed body, not on the MIR.** Both would do. The typed body was chosen because:

- the validator refuses MIR that reads what may hold nothing, so a function with that error could not be lowered to
  be checked; as it is, lowering gets only functions that are right;
- the MIR has no `mut`, no code that nothing reaches and no difference between a `&mut` that is lent and one that is
  copied, all of which an error is about;
- every expression has the node that an error points at, and the order of evaluation is said by the typed body too.

What this costs is a second reader of the order of evaluation, which has to agree with lowering's.

**One walk in the order the function runs.** The state says of each variable whether it may lack a value, and of each
reference what it may refer to, which variables it was surely made from, and whether something since made it
unusable. Any access to a place makes the references that overlap it unusable, but for the one that it goes
through and those that this one was made from. That alone is no error: using an unusable reference is. So no pass has
to find last uses first.

Changes are written down as they are made and taken back for the other side of a branch, so a branch costs what it changes and not what
the function has. A loop is walked again only if its end changes what is known at its start; what was learned is
kept for when an outer loop comes round, so nesting adds walks and doesn't multiply them.

The check reads the typed body and the fields of the structs in it, never another body. `Checked::body` gives it only bodies
with every type settled and no error in them.

**Cost** for the 100k-line program: [bench](../bench/README.md#check). The time of one access grows with the references in
scope, so a function with thousands of them is quadratic.

## How it is tested

`src/borrow/machine.rs` runs typed bodies and watches every access, as Miri does for Rust. For each number in memory it keeps who
may use it (Stacked Borrows), and it stops at a use of what has ended, was moved or was never given. It runs the typed
body, since nothing lowers one to MIR yet, and shares no code with the checker. The numbers of bits, bounds
and overflow don't matter to it. Once lowering exists, the same programs should run in the MIR's interpreter too, which
would also catch a lowering that disagrees about order.

`src/borrow/written.rs` writes random programs full of references. `cargo test --release --lib borrow -- --ignored
--nocapture`, 2026-12-22, 1,000,000 programs, each function run 40 times with other inputs:

- 724,020 functions were accepted, and none broke a rule in any run.
- 783,964 were refused. 737,275 of them broke a rule in some run.
- 46,689 broke none: of the 770,709 that did nothing wrong in 40 runs, 6.1% were refused. Most have one `R0306`.

The programs refused without breaking a rule are ones where the reason can't be seen by one walk: conditions that are never true
together, a call that returns the other argument, and two indexes that differ. They are random, so this says
nothing about how often a person meets one. `cargo t` runs 3,000 of them.

To see whether the tests would notice a mistake, 13 were put into the checker one at a time. The first time four got
past `cargo test --lib borrow`. The generator now writes more of what they need, and named tests were added for the
rest (`what_a_reference_was_made_from_is_known_on_every_way`).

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
4. **`sort(items)` where `items` is a `&mut` already.** (a) Accepted. (b) An error that asks for `sort(&mut *items)`, or a shorter form, so
   that every change shows at the call; breaks programs, so it is best decided early. Recommended: (a), as the `&mut` shows in the
   function's own signature.
5. **`&mut xs[0]` and `&mut xs[1]`.** (a) Refused. (b) Two different literals are apart. Recommended: (a), and a `swap`
   and a `split` in the library.
