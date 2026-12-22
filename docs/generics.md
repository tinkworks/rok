# rok: generics, traits, methods, closures and iterators

A design: generics and traits (#109), methods (#105), closures and iteration (#110), and iterators with `next()` (#121). Of it, only type arguments in the MIR
are built ([mir.md](mir.md#type-parameters)), step E1 [below](#building-it). Each rule is the
**owner's**, **ours** (the owner can change it) or **open** (a question at the end). "Refused" can be allowed later.

## Measured

Programs written by hand in MIR, compiled by `quick` and run, on an Apple M3 Max. 2026-12-22, 03:44 UTC, 1-minute load 11 to 14 (other builds running), three
runs, the medians of 20 each, for 20,000 passes over 1,000 elements, the start of the process included. "By tables" is one
copy of the code for all types: it reads an element's size from a table and calls to compare and to move. MIR has no indirect call yet, so direct calls stand
in for them: real tables should be no faster than this.

| | One type's own code | By tables |
|---|---|---|
| The largest of `i64`s | 15.6 to 16.0 ms | 24.2 to 24.5 ms |
| The largest of 32-byte structs, by a function of theirs | 24.3 to 24.5 ms | 24.2 to 24.6 ms |
| Reversing `i64`s | 11.1 to 11.6 ms | 24.8 to 25.1 ms |
| Reversing 32-byte structs | 14.8 to 15.2 ms | 28.0 to 28.5 ms |

- **Tables save little and can cost a lot.** They cost 1 to 2.2 times the run time here. What they can save is one more instance's 0.7 to 1.1 µs in `quick`,
  for functions of 28 to 36 operations on one thread, and 0.1 µs to fill in its types.
- **A chain costs nothing in a dev build** if each call is replaced by its body in MIR, even when nothing is cleaned up after: `users.filter(…).map(…).sum()`
  takes 19.4 to 20.1 ms so, and 19.5 to 19.7 ms as a loop written by hand. With a real call for each closure it takes 72.3 to 72.7 ms, and misses #110's limit
  of 3 times.
- Not measured: a release build, which doesn't exist yet, and real tables. So the owner chose one copy for each shape.

## Generics

```rok
fn largest<T: Ordered + Copy>(items: &[T]) -> T? {
    if items.len() == 0 { return none; }
    let mut best = 0; let mut i = 1;
    while i < items.len() {
        if items[best] < items[i] { best = i; }
        i += 1;
    }
    items[best].copy()
}
struct Pair<A, B> { first: A, second: B }
```

1. **Written as in Rust** (*owner's*): `<T: Ordered>`, more bounds with `+`. A long list goes in a `where`, after `throws` and before `requires`. (*Ours.*)
2. **A body is checked once, for every type** (*ours*). It may use of a `T` only what the bounds say. So a mistake is reported in the generic, never at a
   call, and a call is checked against the signature alone.
3. **A `T` is always moved** (*ours*). The body can't know whether a type is small enough to be copied by itself, and may not depend on it. `x.copy()` needs
   the bound `Copy`, which a type has by itself if every part has it ([below](#what-a-type-can-do-by-itself)), also if it owns memory. A `&mut` and a `fn`
   don't: a copied view would give the same `&mut` twice. A `T: Number` is copied as numbers are. `largest` takes a value out of a borrowed list, so it says
   that it copies. Without that bound it returns a `&T?`, a `&T` that may be missing. (*Owner's.*)
4. **A `T` is a type that can be stored,** so not a reference, a view or a function. `<view T>` allows a `&` and a view of `&`s too, never a `&mut` or a `fn`,
   and then the body may not store it in a list (*ours*). `Seq<view T>` below needs it. `&T` where `T` is itself a reference is just that reference, read
   only: there is no `&&User`.
5. **Type arguments are found from the call,** left to right: the receiver, then each argument, then the place that needs the result (*ours*). Each
   parameter's type is laid over its argument's, once: nothing is solved. A `User` given for a `T?` makes `T` a `User`. A text in quotes makes it a `String`,
   which costs nothing (#111), and a `view T` a `&str`. A type that nothing gives is an error on that line: `let mut v = Vec.new();` asks for `let mut v:
   Vec<i64> = Vec.new();`. So is the owner's rule for `let x = 0;`.
6. **Type arguments can be written at a call** (*owner's*): `parse<u64>(text)`, `Vec<i64>.new()`. The rare `f(a<b, c>(d))` is read as a call.
7. **Arithmetic on a `T`** needs `T: Number`, which only the built-in numbers have (*ours*). A whole number from 0 to 127 is a literal of any of them. `==`
   and `<` on a `T` or a struct call `Equal` and `Ordered`. Other operators for your own types can be added later.
8. **No endless types.** `fn f<T>(x: T) { f(Pair { first: x, second: 0 }); }` would need a new instance for ever. An instance whose types nest more than 32
   deep or name more than 256 types is an error that shows the chain of calls (*ours*).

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

**What a trait may contain** (*ours*): methods, functions without `self`, bodies for either that an impl may leave out, `type Item;`, and traits it builds on
(`trait Ordered: Equal`). It takes no type arguments, so `From<T>` isn't a trait: a type would have several, and finding one would be a search. An associated
type is at most one step away, `I.Item` and never `I.Items.Item` (*settled*). A trait as a type, for a list of different shapes, can come later (`dyn` is kept
free).

**Which impl is used** (*ours*, from design.md's "a table lookup"):

- An impl is for a **head**: a struct, an enum, a built-in type, `[T; n]`, `&[T]` or `T?`. Its type arguments are type parameters, each different: `Vec<T>`,
  not `Vec<u8>`. Conditions stand on those parameters alone.
- **No blanket impls,** not even bounded ones: `impl<T: Show> Log for T` is an error. A trait's own bodies or a function `log<T: Show>(x: T)` do it.
- So there is **at most one impl for each trait and head**. The row `(Show, Vec)` holds it. Whether `Vec<Pair<User>>` can be shown is one row for each type
  written in it. Each looks at a smaller type, so it ends.
- **It stands in the folder of the trait or of the type** (*owner's*), where the type is the one before its `<`: `impl Show for Vec<User>` is refused in
  `User`'s folder, for its type is `Vec`. `rok build` reads only folders that are used, and a program that needs the impl uses both.

### What a type can do by itself

**A struct or an enum has `==`, printing in `f"…"` and use as a map's key by itself, if every part has them** (*owner's*): the traits `Equal`, `Show` and
`Key`. The rest is *ours*:

- **So has `.copy()`** (`Copy`), which is always written out for what owns memory. **`Ordered` is never automatic:** which field counts first is a choice, so
  `<` needs an `impl`.
- **`Pair<A, B>` has `==` when `A` and `B` have it,** as if `impl<A: Equal, B: Equal> Equal for Pair<A, B>` stood there. A type that contains itself has what
  its other parts have.
- **What takes them away:** a `secret` part takes `==`, printing and use as a key. So
  does a part that lacks them, by the table below.
- **An impl written by hand wins,** also where a part takes the automatic one away. An own `Equal` ends the automatic `Key`, for equal keys have to be found
  in one place.
- **The error names the part,** since a new field can break a `==` far away: ``this needs `==`, and `User` has none: its field `login` is a `Login`, whose
  field `key` is `secret` (src/login.rok:4)``.
- **Printed as the code that makes it,** with texts in quotes: `User { name: "Ann", age: 17 }`, `Payment.Card(number: 42, bank: Bank.Home)`. In the folder
  of the type every field shows. In any other folder, one below it too, only its `pub` fields do, and `..` stands for the rest: `User { name: "Ann", .. }`
  (*owner's*). So a value that is shown cut short says so.
- **The folder that counts** is the one in which the `print` or the `f"…"` is written (*ours*). A generic function that prints a `T` is in its own folder,
  so it shows a `User` from outside; a `User` in a list or in another struct follows the same rule. An own `Show` prints the same everywhere. `Show` has a
  second method for a value inside another, `show_part`, which is `show` unless a type says otherwise; texts add the quotes in it.
- **`debug(x)` and the debugger need no `Show`:** they show any value with all its fields, in every folder, and write `secret` for such a part. `print` and
  `debug` lend what they are given, so `print(user.name)` moves nothing.

**What the parts are made of** (*ours*). "If `T`" means: if its parts have it. A `T?` prints as `none` or as its value, a list as `[1, 2]`, a map as `{"a": 1}` in
its own order.

| Type | `==` | `<` | Printing | Key | `.copy()` |
|---|---|---|---|---|---|
| integers, `char`, `&str`, `String` | yes | yes | yes | yes | yes; of a `&str`, a `String` |
| `bool`, `Range` | yes | no | yes | yes | yes |
| floats | as IEEE 754 | as IEEE 754 | yes | no | yes |
| `T?`, `[T; n]`, `&[T]`, `Vec<T>`, `Box<T>` | if `T` | no (*refusal*) | if `T` | if `T` | if `T`; of a `&[T]`, a `Vec<T>` |
| `&T`, `&mut T` | as `T`: what they refer to is compared | as `T` | as `T` | as `T` | as `T`: a new `T` |
| `Map<K, V>`, `Set<K>` | if `V`; the order doesn't matter | no | if both | no | if both |
| a number marked `secret` | gives a `secret bool`; no `Equal` | the same; no `Ordered` | no | no | yes |
| a `fn`, an open file, a lock, a task | no | no | no | no | no |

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

1. **In `impl` blocks, with no mark at the call** (*owner's*). `self` is `&self`, `&mut self` or `self`, and nothing else. `birthday` needs `let mut ann`, or
   an `&mut` parameter.
2. **A function of the type is called with a dot,** `User.new(…)`, as the owner chose for `u64.wrap(x)`. `Self` is the block's type.
3. **`x.f()` is found in this order** (*ours*): a method that `x`'s type has of its own; else the one trait that has an `f` and an impl for the type. If two
   do, it is an error, and the fix writes `Show.f(&x)`. References are read through first; nothing else is tried. For a `T`, only its bounds count, and a
   private trait of another folder never does. A trait needs no `use` for this (*owner's*).
4. **One name once for each type,** whatever the bounds, and only in the folder that defines the type. (*Ours.*)
5. **`items.push(items.len())` is right** (*owner's*, 2026-12-22). A receiver is an argument like any other: its place is found first, and it excludes other uses
   from when the call begins (rule 6 of [borrow.md](borrow.md#what-arguments-may-do)). So `rows[i].push(rows.len())` is right too (*ours*): the index was checked before
   the arguments ran, and they can't change `rows`.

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

1. **`|u| u.age > 18`, and `return` leaves the function around it; `continue` goes to the next item** (*owner's*). `break` ends the call that the closure was
   given to, here `each`, and `?` leaves the function as `return` does (*ours*).
2. **In a parameter, a closure's type is `fn(&T) -> bool`** (*owner's*). A function's name can be given too: `names.map(shout)` means `names.map(|x|
   shout(x))`, so what `shout` needs counts here, and one that can throw is an error that suggests `|x| shout(x)?`.
3. **A `fn` parameter is lent, and calling it uses it as a `&mut`** (*ours*). It is never copied, and a view that holds one counts as a view that holds a
   `&mut`. So a `fn` can't be called while a call of it still runs:

   ```rok
   fn twice(f: fn(fn(&i64))) { f(|a| f(|b| print_i64(*a + *b))); }     // R0306
   twice(|give| { buf = Vec.new(); buf.push(1); give(&buf[0]); });     // else: frees what `a` refers to
   ```

   It can be passed on and kept in a view, never stored elsewhere. What is stored is an owned closure, `Box<fn(i64) -> i64>`: it takes what
   it uses with it, and can't leave the function around it (*the last is settled in design.md*). It comes after #111. A task's closure may borrow until its
   scope ends ([tasks.md](tasks.md)).
4. **What a closure uses is borrowed,** `&` if it reads and `&mut` if it changes, from where it is made to its last use. A reference it uses is lent on: what
   it refers to is borrowed, not the variable. It may run any number of times, so it is checked as the body of a loop is. It can't move a variable out. **A
   reference that it is given ends with its call** if the `fn` type writes the `&`, as in `fn(&T)`. A `T` it may keep, as `find` does, so a closure that calls
   a `fn(T)` may only give it a reference that it was given itself or has through a `&`, not one to a variable of its own or to what it changes (`R0307`).
   (*Ours.*)
5. **`move |x| …`** copies or moves in what it uses. It is needed only when a function returns the closure, inside a view; such a closure can't leave that
   function. (*Ours; as in Rust.*)
6. **A closure's parameters have no type if its place gives one,** which has to be known from what stands left of it: in `fold(0, |sum, x| sum + x)` the `0`
   makes `sum` an `i64`. (*Ours.*)
7. **`break` and `continue` are errors in a closure that has to give a value,** such as `filter`'s: say `true` or `false`, or use `take_while`. So is `break`
   if the call it ends has to give a value. (*Ours.*)
8. **Calling a `fn` parameter may leave the function that calls it,** for the closure may `return`. Its values are dropped on the way.
9. **A closure needs no `needs` or `throws` of its own:** it uses what the function around it has. An owned one lists them in its type: `Box<fn(&Request) ->
   Reply needs Net>`, in parentheses if more type arguments follow.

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

- `take(n)` counts in a variable of its closure and stops with `break`. Each closure above uses the `Seq` it took along as a `&mut`, and never moves it out. A
  `Seq` in a variable needs `let mut`.
- `users.filter(|u| u.is_adult()).map(|u| u.age)` is a `Seq<i64>`, however long the chain is. Nothing runs until `each`, `sum`, `fold`, `count`, `find`, `any`
  or `to_vec`. `sum` of floats adds in fixed groups.
- **Where a chain starts:** `trait Sequence { view type Item; fn seq(&self) -> Seq<Self.Item>; }`, in which `each`, `filter` and the rest have bodies that
  call `self.seq()`. Arrays, slices and lists have it and give `&T`; a range `0..n` has it and gives numbers. `each_mut(f: fn(&mut T))` is a method of its own
  and starts no chain. `xs.swap(i, j)` trades two elements, and `xs.with_two(i, j, |a, b| { … })` lends two at once and stops the program if `i` and `j`
  are the same (*owner's; the second name is ours*). A `Map` has its own `each(|key, value| …)`; `entries()` gives views with both.
- `|x| *x > 5` needs its `*`. We recommend that operators read through a reference to a number or a `bool` (types.md refuses it), with #110.

### `for`

```rok
for user in users { if user.age > 99 { break; } print(user.name); }     // `user` is a `&User`
for i in 0..10 { print(f"{i}"); }                                       // 0 to 9
for user in &mut users { user.age += 1; }                               // `user` is a `&mut User`
```

- **`for x in e { … }` means `e.each(|x| { … })`** (*owner's*). So it takes whatever has an `each` for one item: lists, ranges, a `Seq` such as
  `users.filter(…)`, and an iterator, which goes on where `next()` stopped. For a `Map` write `for entry in counts.entries()`. (*Ours.*)
- **Its body is checked as a loop's body** (*ours*), and `break`, `continue`, `return`, `?` and `throw` do in it what they do in a loop. A view made from what
  this turn holds, put in a variable outside, is `R0307`. `users` is lent until the loop ends, so `users.push(…)` in it is `R0306`. As in every closure, a
  variable from outside can't be given away.
- **`for x in &mut e { … }` means `e.each_mut(|x| { … })`** and changes the items (*owner's*). `for x in e` only reads them; an assignment to `x`
  there is an error that offers `&mut`.
- `x` is a new name or `_`. The loop gives no value. `rok fmt` turns neither form into the other (*ours*).
- **`a..b` is an ordinary value** of the type `Range`, two `i64`s, `from` and `to`. So it can be an argument, as in `text.get(2..5)`. Other numbers are a
  *refusal*. In brackets either end may be left out: `text[2..]`.

### How a chain becomes one loop

A function that has a `fn` parameter or returns a view with a `fn` in it is **fused**: its MIR is copied into the caller, with the closure's body where it is
called, before code generation, in every build.

- Parameters become locals, `return` becomes a `break` out of a region, and a closure's exits become jumps. The MIR has all three already. The chain above is
  48 operations fused and 27 by hand: copies of locals, which a release build removes.
- **When it isn't fused:** a function that calls itself, as a walk over a tree does, or one of more than 200 operations (to be measured). The editor says
  where. It is compiled once for all closures. A closure is then two words, its code and the address of a record with the addresses of its variables, and a
  call of it is indirect. It leaves by one exit, which carries nothing and comes after those of `throws`; which `return` or `break` it was, and the value, are
  in that record. A task that makes such a call has no proven stack size.
- A function that returns a `Seq` is always fused, so it may not call itself: that is an error (*ours*). If a `Seq` may be one of two, as after an `if`, its
  closure is called indirectly.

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
    let mut left = a.iter(); let mut right = b.iter();
    let mut x = left.next(); let mut y = right.next();
    loop {
        let p = x else break; let q = y else break;
        if *p <= *q { out.push(*p); x = left.next(); } else { out.push(*q); y = right.next(); }
    }
    if let p = x { out.push(*p); left.each(|rest| out.push(*rest)); }
    if let q = y { out.push(*q); right.each(|rest| out.push(*rest)); }
}
```

- **Use `each` and its family to go through one thing. Use `next()` for two things at once, or to stop and go on later.** (*Owner's.*)
- `next` is an ordinary call in a dev build, and inlined in a release build. Whether the merge is then as fast as with positions has to be measured (#115).
- An `Item` borrows what the iterator borrows, never the iterator itself. What has a buffer of its own, such as a reader, has an `each(f: fn(&[u8]))` instead.
  There is no `zip` of `Seq`s: `a.iter().zip(b.iter())` is an iterator.

## What it means at each stage

**Syntax.** The new words are reserved with those of the other designs. Added to syntax.md and to the grammars of cases.md and modules.md:

```text
item     = 'pub'? (fn | 'view'? struct | enum | trait) | impl        after the name of each: params?
params   = '<' param (',' param)* ','? '>'                           param = 'view'? ident (':' bounds)?      bounds = path ('+' path)*
where    = 'where' ident ':' bounds (',' ident ':' bounds)*          after `throws`, before contracts; no comma at the end
trait    = 'trait' ident (':' bounds)? '{' ('view'? 'type' ident ';' | method)* '}'
impl     = 'impl' params? (path 'for')? type '{' ('type' ident '=' type ';' | 'pub'? method)* '}'
method   = fn, whose first parameter may be 'self', '&' 'self' or '&' 'mut' 'self'; in a trait `;` may stand for its block
type     = … | path args? | ident '.' ident | 'fn' '(' (type (',' type)*)? ')' ('->' type)? needs? throws?
args     = '<' type (',' type)* ','? '>'
range    = otherwise ('..' otherwise)?                               between `assign` and `otherwise`: `0..n - 1`, `a..b else c` is `a..(b else c)`
block_like = … | 'for' (ident | '_') 'in' cond block                 `cond` as after `if`: no struct literal outside parentheses
postfix  = … | path args, if `(`, `.` or `{` follows
atom     = … | 'move'? '|' (ident (':' type)? (',' ident (':' type)?)*)? '|' expr          the body goes as far as it can; `||` has no parameters
```

A `for` is an expression of the type `()`, as a `while` is, and as a statement it needs no `;`. `a..b..c` is an error.

- `>>` stays one token. Where it closes two lists the outer one has it, as `&&` is two references already. The definition's hash writes it as two `>`, since
  `Vec<Vec<i64>>` and `Vec<Vec<i64> >` are one type.
- In an expression, `name<` starts type arguments if types and a `>` follow, and then `(`, `.` or `{`: C#'s rule. The parser looks ahead at most 64 tokens.
- `|` where an expression starts opens a closure. `fn` without a name is a type, so it starts no item when the parser recovers. A piece of a parallel parse
  may start at a line with `trait` or `impl`. An `fn` that isn't indented may stand inside such a block, so a piece that ends with one open makes the cut bad,
  and is parsed again as syntax.md says. A test cuts there with any number of threads.

**Definitions and queries.** Each method is a definition of its own, `User.birthday` or `Shape for Square.area`: the trait, with its folder, is part of the
key. Its form is the block's header and its own tokens, so an edit in one runs only that one.

| Row or query | Key | Made from | Changes when |
|---|---|---|---|
| `impls` (input) | trait's and head's names | the headers, in a sync | such an impl comes or goes |
| `methods` (input) | head's name, method's name | blocks without a trait | such a method comes or goes |
| `trait_methods` (input) | method's name | traits | a trait gains or loses it |
| `abilities` | struct or enum | `signature`s of its parts, rows of `impls` | it gains or loses one of the four, or a condition |
| `fused_mir` | definition | its `mir`, and that of each callee it fuses | either does |
| `instances` | definition | its `fused_mir` | what it calls with which types |
| `codegen` | definition and **shape** | its `fused_mir`, `signature`s | see below |

- The rows hold names as they are written, since a sync resolves none. So an impl's header names the trait and the type by their own names, not by an alias
  (#108). Two folders with a `User` share a row; the query resolves its entries and drops what the reader can't see.
- A new impl reruns only what looked for that trait and type, also if it found none. **In a signature's hash:** the parameters by position, their bounds and
  `view`, not their names; `type Item`; which methods have a body, but not the body.

**Checking.** A `T` is `TypeKind::Param(n)`, and a struct's kind has type arguments. The types have both since E1, the checker doesn't use them yet. The checker stays one pass. New: a
stack of open calls, so that a closure's parameters get their types before its body is walked. A call substitutes its types into a signature, so its cost is
the size of the signature. **Borrow checking** looks at the generic body once: a `T` is moved, and a `view T` may refer to whatever the parameters do.
Closures are walked where they stand, as loop bodies.

**MIR.** Lowered once, with `T` in the type table. A `T` is never a value but always in a local, unless it is a `Number`. An instance changes only the tables
(types, structs, callees), and no operation, so `copy`, `make` and calls into a local have to accept a type that turns out to fit in a register. One
exception: if a `view T` is a reference, a `ref` of it becomes a read. New, beside a table that says which definition a fused operation comes from:

```text
fn largest<T0: Ordered + Copy>(_0: &[T0]) -> T0? {     // `T0`, `T1` …, by position; `T0.Item` for its associated type
  %5 = call Ordered.less for T0(%3, %4)                // a trait's method for a type: looked up when the table is filled in
  _2 = call Copy.copy for T0(%7)
  %9 = closure first_adult#0(ref mut _4, ref _5)       // a `fn` value of two words: its code, and a record of these addresses
  call %9(%6)                                          // a callee that is a value, followed by its `on_exit`s
```

`first_adult#0` is a body of its own, whose `_0` refers to the record, a struct that the compiler makes. A closure that is fused has neither. `validate` wants
no `T0` outside a body that lists it, and only what its bounds give.

**Shapes: which instances share code.** What a body can notice of a `T` is in its signature, so the shape of a type argument is its size, alignment, marks
such as `secret`, how it is passed, and which values it never has, since `T?` uses one (for a `Number`, exactly which it is); the function that drops it, or
none; and for each bound, the impl. `Vec<User>.push` and `Vec<Order>.push` are one piece of code if both take 32 bytes and drop nothing; all references are
one shape. The shape follows from the signature alone, so no body is read to find it. It is hashed with stable names into the artifact's key, so another
definition, build or worktree finds the same code in the shared cache.

**When an instance is made.** `rok check` makes none. For a build, the instances that ordinary definitions name are collected after checking, then those that
these name, as a phase of its own (query.md). They are sorted by key, so threads change nothing. After an edit only definitions whose `instances` changed are
looked at. A new instance adds a function to the program, which takes a full link today: 1.3 ms at 100,000 lines ([bench](../bench/README.md#link)). **Release
builds** make an instance for each shape too, from the same MIR.

**Debugger.** A shape's code serves several types: which one, the first caller up the stack that isn't generic says. Fused code has source marks of both
definitions, so stepping into a closure works. **Language server.** It keeps an index of each type's impls; a `T`'s methods come from its bounds.

**Errors.** From `R0601` on, but for `R0306` and `R0307`: a type that lacks a trait, with the part that failed; a body that uses what no bound gives; two traits
with the method; two impls for one row, one in the wrong folder, or a blanket one; an impl whose methods differ from the trait's; nothing says what `T` is; a
`break` where a value is needed; a `Seq` function that calls itself, or types without end. Those that an edit can mend have a fix.

## What it costs

- **What types can do by themselves** is asked only where it is used, and its code is made only then, once for each shape. Types that contain each other are
  worked out in one walk over their signatures.
- **Checking:** each call adds a substitution, each bound a lookup. The limit we propose is 10% more time, for 100,000 lines with a tenth of them generic.
- **An edit in a generic body** checks and lowers it once, and makes code for each shape in use, about 1 µs each, so 0.5 ms if there are 500 of them. #109
  asks for one recompile; only tables give that.
- **A field added to `User`** gives it another size, so every function of `Vec<User>` or `Map<_, User>` that the program uses is made again, as is all code
  that holds a `User` by value. With 40 such functions that is about 40 µs by `quick`, estimated from the times above, and the full link for new names. So
  that it stays there: **in a dev build an instance with a type from the code being edited is made by `quick`,** and only the others of an optimized part by
  Cranelift.

## Building it

The milestone's common order: a letter is a lane with files of its own (cases.md).

| Step | What | Files | After |
|---|---|---|---|
| A1, A3, A5, A6 | Words; then `trait` and `impl`, with the cuts; types; closures, type arguments, `for` and `a..b` | `src/syntax`, `src/fmt` | |
| E1 | MIR: type arguments, filling in the tables, `copy` and `make` of any type | `src/mir`, `src/check/types.rs` | |
| H1 | MIR: fusing a call, by hand-written MIR against the interpreter | `src/mir/fuse.rs` | E1 |
| C3 | Methods as definitions, the `methods` row, receivers | `src/query/{db,names}.rs`, `src/check/checker/methods.rs` | A3, folders |
| B7 | Generics without bounds: arguments from a call, `Param`, moves | `src/check/{signature,infer}.rs`, `src/check/checker/calls.rs` | E1, `throws` and `T?` |
| B9 | Traits and bounds, `Copy`, `Number`; what types can do by themselves; trait bodies, `type Item` | `src/check/traits.rs`, `src/check/checker/methods.rs`, `src/query/names.rs` | B7, C3 |
| C6 | Instances and shapes | `src/query/{instances,codegen}.rs` | B9, drops |
| B10, D7 | Closures that are passed down, fused, with their exits; `for` | `src/check/checker/closure.rs`, `src/borrow`, `src/lower/closure.rs` | B9, H1 |
| E5, F4 | Closures that aren't fused | `src/mir`, `src/codegen/quick/call.rs` | the exit number leaves x8 |
| J3 | `Seq`, `Sequence`, then `Iterator`, `Items`, merging | `std/{seq,iter}.rok` | views, H1 |

**Tests.** A counter shows that finding an impl takes one lookup with 10 impls and with 10,000. Generated generic programs answer as with each `T` written
out, and chains as loops, with `break`, `return` and drops, in the interpreter and both back ends. With the check switched off, the interpreter has to stop at
the programs that rules 3 and 4 of Closures refuse.
