# rok: generics, traits, methods, closures and iterators

A design, nothing of it built: generics and traits (#109), methods (#105), closures and iteration (#110), and iterators with `next()`
(#121). Each rule is the **owner's**, **ours** (the owner can change it) or **open** (a question at the end).

| What costs Rust time | What rok does |
|---|---|
| Finding an impl is a search, with blanket impls and projections | One row for each (trait, type): at most one impl in it |
| Every instance goes through the optimizer, in every crate that uses it | Checked and lowered once; an instance is only code generation, and types of one shape share it |
| `Filter<Map<Iter<…>>>`, a new type and several functions for each chain | One type, `Seq<T>`, and the chain becomes a loop before code generation |

## Measured

Programs written by hand in MIR, compiled by `quick` and run, on an Apple M3 Max. 2026-12-22, 03:44 UTC, 1-minute load 11 to 14 (other
builds running), three runs, the medians of 20 each, for 20,000 passes over 1,000 elements, the start of the process included. The programs
aren't in the tree. "By tables" is one copy of the code for all types: it reads an element's size from a table and calls to compare and to
move. MIR has no indirect call yet, so direct calls stand in for them: real tables should be no faster than this.

| | One type's own code | By tables |
|---|---|---|
| The largest of `i64`s | 15.6 to 16.0 ms | 24.2 to 24.5 ms |
| The largest of 32-byte structs, by a function of theirs | 24.3 to 24.5 ms | 24.2 to 24.6 ms |
| Reversing `i64`s | 11.1 to 11.6 ms | 24.8 to 25.1 ms |
| Reversing 32-byte structs | 14.8 to 15.2 ms | 28.0 to 28.5 ms |

- **Tables save little and can cost a lot.** They cost 1 to 2.2 times the run time here. What they can save is one more instance's 0.7 to
  1.1 µs in `quick`, for functions of 28 to 36 operations on one thread, and 0.1 µs to fill in its types. For scale: rok's own library,
  32,000 lines of Rust, comes to 17,600 functions in a debug build, instances and drop code included (`-Zprint-mono-items`), so 18 ms of one
  thread's work if rok's were like them. It should have fewer: 4,400 of those have `iter` in their name.
- **A chain costs nothing in a dev build** if each call is replaced by its body in MIR, even when nothing is cleaned up after:
  `users.filter(…).map(…).sum()` takes 19.4 to 20.1 ms so, and 19.5 to 19.7 ms as a loop written by hand. With a real call for each closure
  it takes 72.3 to 72.7 ms, and misses #110's limit of 3 times.
- Not measured: a release build, which doesn't exist yet, and real tables. So we ask to change design.md: **question 1**.

## Generics

```rok
fn largest<T: Ordered + Copy>(items: &[T]) -> T? {
    if items.len() == 0 { return none; }
    let mut best = 0;
    let mut i = 1;
    while i < items.len() {
        if items[best] < items[i] { best = i; }
        i += 1;
    }
    items[best].copy()
}

struct Pair<A, B> { first: A, second: B }
```

1. **Written as in Rust** (*owner's*): `<T: Ordered>`, more bounds with `+`. A long list goes in a `where`, after `fails` and before
   `requires`. (*Ours.*)
2. **A body is checked once, for every type** (*ours*). It may use of a `T` only what the bounds say. So a mistake is reported in the
   generic, never at a call, and a call is checked against the signature alone.
3. **A `T` is always moved** (*ours*). The body can't know whether a type is small enough to be copied by itself, and may not depend on it.
   `x.copy()` needs the bound `Copy`, which a type has by itself if it owns no memory and holds no `&mut` and no `fn`: a copied view would
   give the same `&mut` twice. A `T: Number` is copied as numbers are. The owner's example, `largest<T: Ordered>(items: &[T]) -> T?`, takes
   a value out of a borrowed list, so it needs that bound: **question 6**.
4. **A `T` is a type that can be stored,** so not a reference, a view or a function. `<view T>` allows a `&` and a view of `&`s too, never a
   `&mut` or a `fn`, and then the body may not store it in a list (*ours*). `Seq<view T>` below needs it. `&T` where `T` is itself a
   reference is just that reference, read only: there is no `&&User`.
5. **Type arguments are found from the call,** left to right: the receiver, then each argument, then the place that needs the result
   (*ours*). Each parameter's type is laid over its argument's, once: nothing is solved. A `User` given for a `T?` makes `T` a `User`. A
   type that nothing gives is an error on that line: `let mut v = Vec.new();` asks for `let mut v: Vec<i64> = Vec.new();`. So is the owner's
   rule for `let x = 0;`.
6. **Type arguments can be written at a call:** `Vec<i64>.new()`, `largest<i64>(&[])`. **Question 4.**
7. **Arithmetic on a `T`** needs `T: Number`, which only the built-in numbers have (*ours*). A whole number from 0 to 127 is a literal of
   any of them. `==` and `<` on a `T` or a struct call `Equal` and `Ordered`. Other operators for your own types can be added later.
8. **No endless types.** `fn f<T>(x: T) { f(Pair { first: x, second: 0 }); }` would need a new instance for ever. An instance whose types
   nest more than 32 deep or name more than 256 types is an error that shows the chain of calls (*ours*).

There is no specialization, no default type argument, and at first no number as one (`Matrix<3, 4>`), which tensors will want.

## Traits

```rok
trait Shape {
    fn area(&self) -> f64;
    fn is_larger<S: Shape>(&self, other: &S) -> bool { self.area() > other.area() }
}

impl Shape for Square { fn area(&self) -> f64 { self.side * self.side } }

impl<T: Show> Show for Vec<T> { … }      // for every Vec whose elements can be shown
```

**What a trait may contain** (*ours*): methods, functions without `self`, bodies for either that an impl may leave out, `type Item;`, and
traits it builds on (`trait Ordered: Equal`). It takes no type arguments, so `From<T>` isn't a trait: a type would have several, and finding
one would be a search. An associated type is at most one step away, `I.Item` and never `I.Items.Item` (*settled*). A trait as a type, for a
list of different shapes, can come later (`dyn` is kept free).

**Which impl is used** (*ours*, from design.md's "a table lookup"):

- An impl is for a **head**: a struct, an enum, a built-in type, `[T; n]`, `&[T]` or `T?`. Its type arguments are type parameters, each
  different: `Vec<T>`, not `Vec<u8>`. Conditions stand on those parameters alone.
- **No blanket impls,** not even bounded ones: `impl<T: Show> Log for T` is an error. A trait's own bodies or a function `log<T: Show>(x:
  T)` do it.
- So there is **at most one impl for each trait and head**. The row `(Show, Vec)` holds it. Whether `Vec<Pair<User>>` can be shown is one
  row for each type written in it. Each looks at a smaller type, so it ends.
- **It stands in the folder of the trait or of the type,** as modules.md has it: `rok build` reads only folders that are used, and a program
  that needs the impl uses both. **Question 2.**

**`==`, printing and map keys** (`Equal`, `Ordered`, `Show`, `Key`), and `Copy` for what owns memory, have to be asked for, in the struct's
or enum's first line: **questions 7 and 8**.

```rok
struct Point: Equal, Show { x: i64, y: i64 }
```

rok then writes the impl from the fields in order, or the cases. A field whose type lacks the trait is an error at that field, and in a
generic struct each `T` needs it. `Show` refuses a `secret` field. What was asked for is in the struct's signature. An impl written by hand
takes the place of the word. `debug(x)` and the debugger should show any struct without it (for #113).

## Methods

```rok
impl User {
    fn new(name: String, age: i64) -> User { User { name: name, age: age } }
    fn is_adult(&self) -> bool { self.age >= 18 }
    fn birthday(&mut self) { self.age += 1; }
}

let mut ann = User.new(name, 17);
ann.birthday();
```

1. **In `impl` blocks, with no mark at the call** (*owner's*). `self` is `&self`, `&mut self` or `self`, and nothing else. `birthday` needs
   `let mut ann`, or an `&mut` parameter.
2. **A function of the type is called with a dot,** `User.new(…)`, as the owner chose for `u64.wrap(x)`. `Self` is the block's type.
3. **`x.f()` is found in this order** (*ours*): a method that `x`'s type has of its own; else the one trait that has an `f` and an impl for
   the type. If two do, it is an error, and the fix writes `Show.f(&x)`. References are read through first; nothing else is tried. For a
   `T`, only its bounds count, and a private trait of another folder never does. Whether the trait has to be imported: **question 5**.
4. **One name once for each type,** whatever the bounds, and only in the folder that defines the type. (*Ours.*)
5. **`items.push(items.len())` is right** (*ours*). A receiver that is a variable, or a field of one, is borrowed when the call begins,
   after the arguments. With an index in it, as in `rows[i].push(rows.len())`, it is borrowed first and this is an error: the index was
   checked before the arguments ran. This is the one exception to rule 6 of borrow.md.
6. **Printing or reading a file in a trait's method** needs `needs` in the trait, since callers see only that (#113).

## Closures

```rok


fn first_adult(users: &[User]) -> i64? {
    users.each(|u| {
        if !u.is_adult() { continue; }      // the next user
        return u.id;                        // leaves first_adult
    });
    none
}
```

1. **`|u| u.age > 18`, and `return` leaves the function around it; `continue` goes to the next item** (*owner's*). `break` ends the call
   that the closure was given to, here `each`, and `?` leaves the function as `return` does (*ours*).
2. **In a parameter, a closure's type is `fn(&T) -> bool`:** **question 3.** A function's name can be given too: `names.map(shout)` means
   `names.map(|x| shout(x))`, so what `shout` needs counts here, and one that can fail is an error that suggests `|x| shout(x)?`.
3. **A `fn` parameter is lent, and calling it uses it as a `&mut`** (*ours*). It is never copied, and a view that holds one counts as a view
   that holds a `&mut`. So a `fn` can't be called while a call of it still runs:

   ```rok
   fn twice(f: fn(fn(&i64))) { f(|a| f(|b| print_i64(*a + *b))); }     // R0306
   twice(|give| { buf = Vec.new(); buf.push(1); give(&buf[0]); });     // else: frees what `a` refers to
   ```

   It can be passed on and kept in a view, never stored elsewhere. What is stored or given to a task is an owned closure, `Box<fn(i64) ->
   i64>`: it takes what it uses with it, and can't leave the function around it (*the last is settled in design.md*). It comes after #111.
4. **What a closure uses is borrowed,** `&` if it reads and `&mut` if it changes, from where it is made to its last use. A reference it uses
   is lent on: what it refers to is borrowed, not the variable. It may run any number of times, so it is checked as the body of a loop is.
   It can't move a variable out. **A reference that it is given ends with its call** if the `fn` type writes the `&`, as in `fn(&T)`. A `T`
   it may keep, as `find` does, so a closure that calls a `fn(T)` may only give it a reference that it was given itself or has through a
   `&`, not one to a variable of its own or to what it changes (`R0307`). (*Ours.*)
5. **`move |x| …`** copies or moves in what it uses. It is needed only when a function returns the closure, inside a view; such a closure
   can't leave that function. (*Ours; as in Rust.*)
6. **A closure's parameters have no type if its place gives one,** which has to be known from what stands left of it: in `fold(0, |sum, x|
   sum + x)` the `0` makes `sum` an `i64`. (*Ours.*)
7. **`break` and `continue` are errors in a closure that has to give a value,** such as `filter`'s: say `true` or `false`, or use
   `take_while`. So is `break` if the call it ends has to give a value. (*Ours.*)
8. **Calling a `fn` parameter may leave the function that calls it,** for the closure may `return`. Its values are dropped on the way.
9. **A closure needs no `needs` or `fails` of its own:** it uses what the function around it has. An owned one lists them in its type:
   `Box<fn(&Request) -> Reply needs Net>`, in parentheses if more type arguments follow.

## Iteration

**One type for a chain:** `Seq<T>` is a view of "something that gives `T`s to a function". It is ordinary library code:

```rok
view struct Seq<view T> { run: fn(fn(T)) }

impl<view T> Seq<T> {
    fn each(&mut self, f: fn(T)) { (self.run)(f); }      // also `sum`, `fold` and all that end a chain

    fn filter(self, keep: fn(&T) -> bool) -> Seq<T> {
        Seq { run: move |give| self.each(|x| if keep(&x) { give(x); }) }
    }

    fn map<view U>(self, f: fn(T) -> U) -> Seq<U> {
        Seq { run: move |give| self.each(|x| give(f(x))) }
    }
}
```

- `take(n)` counts in a variable of its closure and stops with `break`. Each closure above uses the `Seq` it took along as a `&mut`, and
  never moves it out. A `Seq` in a variable needs `let mut`.
- `users.filter(|u| u.is_adult()).map(|u| u.age)` is a `Seq<i64>`, however long the chain is. Nothing runs until `each`, `sum`, `fold`,
  `count`, `find`, `any` or `to_vec`. `sum` of floats adds in fixed groups.
- **Where a chain starts:** `trait Sequence { view type Item; fn seq(&self) -> Seq<Self.Item>; }`, in which `each`, `filter` and the rest
  have bodies that call `self.seq()`. Arrays, slices and lists have it and give `&T`, and `(0..n)` should, for counting. `each_mut(f:
  fn(&mut T))` is a method of its own and starts no chain. A `Map` has its own `each(|key, value| …)`; `entries()` gives views with both.
- `|x| *x > 5` needs its `*`. We recommend that operators read through a reference to a number or a `bool` (types.md refuses it), with #110.

### How a chain becomes one loop

A function that has a `fn` parameter or returns a view with a `fn` in it is **fused**: its MIR is copied into the caller, with the closure's
body where it is called, before code generation, in every build. [Kotlin's `inline`
functions](https://kotlinlang.org/docs/inline-functions.html) do this, and their lambdas can return in the same way.

- Parameters become locals, `return` becomes a `break` out of a region, and a closure's exits become jumps. The MIR has all three already.
  The chain above is 48 operations fused and 27 by hand: copies of locals, which a release build removes.
- **When it isn't fused:** a function that calls itself, as a walk over a tree does, or one of more than 200 operations (to be measured).
  The editor says where. It is compiled once for all closures. A closure is then two words, its code and the address of a record with the
  addresses of its variables, and a call of it is indirect. It leaves by one exit, which carries nothing and comes after those of `fails`;
  which `return` or `break` it was, and the value, are in that record. A task that makes such a call has no proven stack size.
- A function that returns a `Seq` is always fused, so it may not call itself: that is an error (*ours*). If a `Seq` may be one of two, as
  after an `if`, its closure is called indirectly.

## Iterators

```rok
trait Iterator {
    view type Item;
    fn next(&mut self) -> Self.Item?;
    fn each(&mut self, f: fn(Self.Item)) { loop { let x = self.next() else break; f(x); } }
    fn seq(&mut self) -> Seq<Self.Item> { … }       // and so `filter` and the rest
}

view struct Items<T> { all: &[T], at: i64 }

fn merge(a: &[i64], b: &[i64], out: &mut Vec<i64>) {
    let mut left = a.iter();
    let mut right = b.iter();
    let mut x = left.next();
    let mut y = right.next();
    loop {
        let p = x else break;
        let q = y else break;
        if *p <= *q { out.push(*p); x = left.next(); } else { out.push(*q); y = right.next(); }
    }
    if let p = x { out.push(*p); left.each(|rest| out.push(*rest)); }
    if let q = y { out.push(*q); right.each(|rest| out.push(*rest)); }
}
```

- **Use `each` and its family to go through one thing. Use `next()` for two things at once, or to stop and go on later.** (*Owner's.*)
- An iterator is a view (borrow.md). `&T?` takes one word: 0 is `none` (#104 decides layouts, and we assume this one).
- `next` is an ordinary call in a dev build, and inlined in a release build. Whether the merge is then as fast as with positions has to be
  measured (#115).
- An `Item` borrows what the iterator borrows, never the iterator itself. What has a buffer of its own, such as a reader, has an `each(f:
  fn(&[u8]))` instead. There is no `zip` of `Seq`s: `a.iter().zip(b.iter())` is an iterator.

## What it means at each stage

**Syntax.** New items `trait` and `impl`; new words `trait`, `where`, `self`, `Self`, `move`, `type`, `for` and `dyn`, to be reserved before
milestone 1 ends with those in design.md. In types: `Name<A, B>`, `fn(A) -> B`, `T.Item`.

- `>>` stays one token. Where it closes two lists the outer one has it, as `&&` is two references already. The definition's hash writes it
  as two `>`, since `Vec<Vec<i64>>` and `Vec<Vec<i64> >` are one type.
- In an expression, `name<` starts type arguments if types and a `>` follow, and then `(`, `.` or `{`: C#'s rule. The parser looks ahead at
  most 64 tokens.
- `|` where an expression starts opens a closure. `fn` without a name is a type, so it starts no item when the parser recovers. A piece of a
  parallel parse may start at a line with `trait` or `impl`. An `fn` that isn't indented may stand inside such a block, so a piece that ends
  with one open makes the cut bad, and is parsed again as syntax.md says. A test cuts there with any number of threads.

**Definitions and queries.** Each method is a definition of its own, `User.birthday` or `Shape for Square.area`: the trait, with its folder,
is part of the key. Its form is the block's header and its own tokens, so an edit in one runs only that one.

| Row or query | Key | Made from | Changes when |
|---|---|---|---|
| `impls` (input) | trait's and head's names | the headers, in a sync | such an impl comes or goes |
| `methods` (input) | head's name, method's name | blocks without a trait | such a method comes or goes |
| `trait_methods` (input) | method's name | traits | a trait gains or loses it |

| `fused_mir` | definition | its `mir`, and that of each callee it fuses | either does |
| `instances` | definition | its `fused_mir` | what it calls with which types |
| `codegen` | definition and **shape** | its `fused_mir`, `signature`s | see below |

- The rows hold names as they are written, since a sync resolves none. So an impl's header names the trait and the type by their own names,
  not by an alias (#108). Two folders with a `User` share a row; the query resolves its entries and drops what the reader can't see.
- A new impl reruns only what looked for that trait and type, also if it found none. **In a signature's hash:** the parameters by position,
  their bounds and `view`, not their names; `type Item`; which methods have a body, but not the body.

**Checking.** A `T` is `TypeKind::Param(n)`, and a struct's kind gains type arguments (MIR's `Instance` waits for that). The checker stays
one pass. New: a stack of open calls, so that a closure's parameters get their types before its body is walked. A call substitutes its types
into a signature, so its cost is the size of the signature. **Borrow checking** looks at the generic body once: a `T` is moved, and a `view
T` may refer to whatever the parameters do. Closures are walked where they stand, as loop bodies.

**MIR.** Lowered once, with `T` in the type table. A `T` is never a value but always in a local, unless it is a `Number`. An instance
changes only the tables (types, structs, callees), and no operation, so `copy`, `make` and calls into a local have to accept a type that
turns out to fit in a register. One exception: if a `view T` is a reference, a `ref` of it becomes a read. New: a callee that is a trait's
method, looked up when the table is filled in; a callee that is a value; an operation that makes a closure; and beside the operations a
table that says which definition a fused one comes from. `drop` is #111's.

**Shapes: which instances share code.** What a body can notice of a `T` is in its signature, so the shape of a type argument is its size,
alignment, marks such as `secret`, how it is passed, and which values it never has, since `T?` uses one (for a `Number`, exactly which it
is); the function that drops it, or none; and for each bound, the impl. `Vec<User>.push` and `Vec<Order>.push` are one piece of code if both
take 32 bytes and drop nothing; all references are one shape. The shape follows from the signature alone, so no body is read to find it. It
is hashed with stable names into the artifact's key, so another definition, build or worktree finds the same code in the shared cache. Go's
shapes are coarser and [need a table](https://github.com/golang/proposal/blob/master/design/generics-implementation-dictionaries-go1.18.md).

**When an instance is made.** `rok check` makes none. For a build, the instances that ordinary definitions name are collected after
checking, then those that these name, as a phase of its own (query.md). They are sorted by key, so threads change nothing. After an edit
only definitions whose `instances` changed are looked at. A new instance adds a function to the program, which takes a full link today: 1.3
ms at 100,000 lines ([bench](../bench/README.md#link)). **Release builds** make an instance for each shape too, from the same MIR.

**Debugger.** A shape's code serves several types. To know which, the debugger goes up the stack to the first caller that isn't generic.
Fused code has source marks of both definitions, so stepping into a closure works. **Language server.** A `T`'s methods come from its
bounds. Another type's need an index of its impls that only the server keeps.

**Errors.** New ones, from `R0601` on, but for `R0306` and `R0307`: a type that lacks a trait (shows the condition that failed); a generic
body that uses what no bound gives (the bound, as a fix); two traits with the method (a fix for each); two impls for one trait and head, or
one in the wrong folder, or a blanket one; an impl whose methods differ from the trait's (a fix that adds them); nothing says what `T` is
(the `let`, with the type to fill in); a `break` where a value is needed; a `Seq` function that calls itself, or types without end (the
chain of calls).

## What it costs

- **Checking:** generics are checked once, so nothing grows with their use. Each call adds a substitution, each bound a lookup. To be
  measured on the 100,000-line program with a tenth of its functions generic; the limit we propose is 10% more time for checking.
- **An edit in a generic body** checks and lowers it once, and makes code for each shape in use, about 1 µs each, so 0.5 ms if there are 500
  of them. #109 asks for one recompile; only tables give that. An edit in `each` reruns each function that fuses it.
- **A field added to `User`** gives it another size, so every function of `Vec<User>` or `Map<_, User>` that the program uses is made again,
  as is all code that holds a `User` by value. With 40 such functions that is about 40 µs by `quick`, estimated from the times above, and
  the full link for new names. So that it stays there: **in a dev build an instance with a type from the code being edited is made by
  `quick`,** and only the others of an optimized part by Cranelift. The price is that a `Vec<User>` runs at `quick`'s speed until `User`'s
  folder is listed as optimized. Tables would make less again here.

## Building it

In the one order for this milestone's five designs. A letter is a lane with files of its own: lanes run side by side, steps of one in turn.

| Step | What | Files | After |
|---|---|---|---|
| A1, A3, A5, A6 | Words; then `trait` and `impl`, with the cuts; types; closures and type arguments | `src/syntax`, `src/fmt` | |
| E1 | MIR: type arguments, filling in the tables, `copy` and `make` of any type | `src/mir`, `src/check/types.rs` | |
| H1 | MIR: fusing a call, by hand-written MIR against the interpreter | `src/mir/fuse.rs` | E1 |
| C3 | Methods as definitions, the `methods` row, receivers | `src/query/{db,names}.rs`, `src/check/methods.rs` | A3, folders |
| B7 | Generics without bounds: arguments from a call, `Param`, moves | `src/check/{signature,infer}.rs`, `checker/calls.rs` | E1, `fails` and `T?` |
| B9 | Traits and bounds, `Copy`, `Number`; those that are asked for; trait bodies, `type Item` | `src/check/traits.rs`, `src/query/names.rs` | B7, C3 |
| C6 | Instances and shapes | `src/query/{instances,codegen}.rs` | B9, drops |
| B10, D7 | Closures that are passed down, fused, with their exits | `src/check/closure.rs`, `src/borrow`, `src/lower/closure.rs` | B9, H1 |
| E5, F4 | Closures that aren't fused | `src/mir`, `src/codegen/quick/call.rs` | the exit number leaves x8 |
| J3 | `Seq`, `Sequence`, then `Iterator`, `Items`, merging | `std/{seq,iter}.rs` | views, H1 |

**Tests.** A counter shows that finding an impl takes one lookup with 10 impls and with 10,000. Generated generic programs answer as with
each `T` written out, and chains as loops, with `break`, `return` and drops, in the interpreter and both back ends. With the check switched
off, the interpreter has to stop at the programs that rules 3 and 4 of Closures refuse. File order and threads change no instance.

## What we assume of the other topics

**Memory (#111):** `drop` is an operation on a local with a type; a type that owns memory has one drop function; owned closures are a `Box`.
`Copy` for a `Vec` is its impl; keys use `Key`. **Enums (#104):** `T?` is a generic enum; one of a view is a view; `&T?` takes one word.
**Views (#120):** a view may hold a `fn`, and `view T` counts as a reference in every rule there. A function that returns a view may return
one with a `move` closure. **Modules (#108):** a project-wide row by plain names, and no aliases in an impl's header. **Macros (#30):** a
trait of your own can be asked for in the same way once a macro can write its impl.

## Questions for the owner

1. **May we change how a dev build compiles a generic function?** design.md says once, with tables. This changes no program, only speed.
   - (a) **One copy for each kind of type that differs in memory or functions. Recommended.** A millionth of a second each, and full speed.
   - (b) One copy for all, with tables. An edit recompiles one function, but generic code took 1 to 2.2 times as long in our tests.
   - (c) Tables, with (a) for modules that you pick. Two ways to build and test.
2. **Where may `impl Show for User` stand?** Hard to make stricter later.
   - (a) Anywhere in the project that defines `Show` or `User`. But rok reads only the folders a program uses, so an impl in a third folder
     would be there for one command and missing for another.
   - (b) **In the folder of `Show` or of `User`. Recommended:** you know where to look, and it can become (a) later.
   - (c) Anywhere. But two libraries with the same impl stop your build, and you can fix neither.
3. **How is the type of a closure parameter written?**
   - (a) **`fn each(self, f: fn(T))`. Recommended:** short, and a function's name fits there too.
   - (b) `f: |T|`, `keep: |&T| -> bool`: looks like the closure itself.
   - (c) `<F: Fn(&T) -> bool>(keep: F)`, as in Rust: familiar, but long, and it says there is a copy for each closure.
4. **How do you write a type at a call,** when nothing else says it?
   - (a) **`Vec<i64>.new()`, `largest<i64>(items)`. Recommended;** as in Kotlin and C#. The rare `f(a<b, c>(d))` is read as a call.
   - (b) `largest::<i64>(items)`, as in Rust: never unclear, but one more sign to learn, and rok uses `.` where Rust has `::`.
   - (c) Not at all: `let list: Vec<i64> = Vec.new();`. Simplest, but needs its own line.
5. **Must a file import a trait before it uses its methods?** For example `user.show()`, with `Show` from another folder.
   - (a) **No. Recommended:** the method is found from the type. If two traits have a `show`, you write which one.
   - (b) Yes, as in Rust: a file says all it uses, but "method not found, import the trait" is a common error there.
6. **Your example `largest<T: Ordered>(items: &[T]) -> T?` hands out a copy of an element.** For a `User` with a name, that copies memory.
   - (a) **`largest<T: Ordered + Copy>(…) -> T?`. Recommended:** the first line says that it copies. Returning `&T?` avoids the copy.
   - (b) As you wrote it, copying silently: shorter, but a slow copy can hide in any generic function.
   - (c) As you wrote it, but only for small types: then the error is at the call.
7. **Does a struct get `==`, printing in `f"…"` and use as a map's key by itself?** Hard to change: programs come to rely on it.
   - (a) **No, it asks for each. Recommended:** no password is printed by accident, and a new field that can't be compared is an error
     there.
   - (b) Yes, if all its fields can. But adding a field can take `==` away, and the errors are where it was used.
   - (c) `==` by itself, the others by asking. Two rules to remember, and the same surprise for `==`.
8. **How does it ask?**
   - (a) **`struct Point: Equal, Show { x: i64, y: i64 }`. Recommended:** reads like `T: Equal`, and fits on the first line.
   - (b) `#[derive(Equal, Show)]` on the line above, as in Rust: familiar, but a new kind of sign, and nothing else needs it yet.
   - (c) `impl Equal for Point;` for each: nothing new to learn, but a line for every one.
