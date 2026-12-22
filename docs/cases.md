# rok: values with cases

One design for three things: enums and `when` (#104), values that may be missing (#106), and calls that can fail (#107). Nothing of it
is built. They are one design because the compiler needs one thing for all of them: to know which case a value is in,
branch on it, and use the parts of that case only there.

```rok
enum Payment {
    Card(number: i64, bank: Bank),
    Cash,
}

enum LoadError { NotFound, BadLine(line: i64) }

fn find(users: &[User], id: i64) -> &User? {         // a reference to a user, or `none`
    let mut i = 0;
    while i < users.len() {
        if users[i].id == id { return &users[i]; }
        i += 1;
    }
    none
}

fn load(path: &str) -> Config fails LoadError {      // a `Config`, or it fails with a `LoadError`
    let text = read(path)?;                          // `read` fails with a `LoadError` too: passed on
    if text.is_empty() { fail LoadError.BadLine(line: 1) }
    parse(&text)?
}
```

Rules are marked as in [types.md](types.md): **owner** (decided 2026-12-21 or 22), **ours**, **refusal** (an error now, can be allowed
later without breaking a program) or **open** (a question at the end; the text follows our recommendation). *(owner)* stands behind what design.md already has.

## Rules

### Enums

1. **Declaring.** `enum Name { … }`, cases separated by commas. A case may have parts, each with a name and a type (*owner*). Two cases
   of one name, a case without a capital first letter, and an enum that contains itself without a `Box` or `Vec` between are errors. An enum
   without cases is a *refusal*.
2. **Making one** is written with the enum's name and the parts' names: `Payment.Cash`, `Payment.Card(number: 42, bank: home)`. *Owner.* The short name,
   `Cash`, works only in a pattern of a `when`, where the parts go by position. A part without its name is an error with a fix. *Ours.*
3. **Copied or moved** as a struct is (owner): copied by itself if simple and at most 64 bytes. An enum counts as its largest case, and `T?` as `T`:
   which case it is isn't counted, so `User?` is copied exactly when `User` is. *Ours.*
4. `==` works on enums whose cases have no parts. Others wait for traits (#109). *Refusal.*

### `when`

5. **The form** is the owner's: `when x { pattern if condition -> value … }` or `when { condition -> value … }`. It is an expression, and its
   arms' types join as those of an `if` do. **As a statement it has to cover every case too.** An arm ends at a line break, as design.md says.
6. **A pattern** is one of:

   | Pattern | Fits |
   |---|---|
   | `Cash`, `Card(a, _)`, `Card(_, Gold(level))` | a case, and its parts by position, each a name, `_` or a pattern |
   | `none`, `ok(user)` | a missing value; one that is there |
   | `ok(c)`, `NotFound`, `LoadError(e)` | after a call that can fail: its result, one case of a failure, or the whole failure |
   | `7`, `-1`, `true` | that number or `bool`. A range follows when slices have settled how one is written |
   | `Cash, Voucher(_)` | any of these. Each has to name the same variables, with the same types (*owner*). Inside a case the comma separates parts, so write two arms there |

   A name with a capital first letter is a case, any other is a new variable (*owner*). At the top of an arm a variable is an error: `else` is
   for the rest (design.md: a bare name there is a case). So a misspelt case can't become a variable that takes everything.
   Patterns for structs, strings and floats are a *refusal*: use a condition.
7. **A variable named after another part is an error**: `Card(bank, number)`. The two are swapped. *Ours.*
8. **Covering.** What no arm takes is an error that names it, as deep as needed: `missing: Card(_, Gold(_))`. An arm with an `if`
   covers nothing (owner). An arm that can never run is an error too, and so is an `else` with nothing left for it. *Ours: "unused is an
   error", carried over.* So adding a case shows every place that has to change; an `else` hides that, and `rok fix` never adds one.
9. **Numbers** are covered by an `else`, unless the values listed are all there are, as for `bool` or a `u8` by ranges. `when { … }` needs an `else`
   unless its result is `()`: the compiler doesn't reason about conditions. *Ours.*
10. **Order.** The value is worked out once, then the first arm from the top that fits runs. A condition runs only if its pattern fits.
    **Until an arm is chosen, the value counts as borrowed with `&`.** So a condition that changes it, moves it or lends it as `&mut` is `R0306`, also if the value would
    be copied. Without that, `Card(_, _) if { p = Payment.Cash; false } -> 0` would let the next arm read a part that is gone. *Ours.*
11. **What an arm's names are.** *Ours:*
    - `when payment { … }`: the parts themselves. One that is copied by itself is copied. If any arm names a part that has to be moved, `payment` is moved, in every arm.
    - `when &payment { … }`: small simple parts are copied, others are `&`. `payment` stays. The same if `payment` is a `&` already, such as a parameter.
    - `when &mut payment { Card(number, _) -> *number += 1 … }`: every name is a `&mut` to its part.
    - In a condition the names can be read and not moved, for a later arm may still need the value.

### Missing values

12. **`T?` is `none` or a `T`.** `?` binds last: `&User?` is a reference that may be missing, `&(User?)` one to a value that may be. *Ours; the slicing and iterator
    examples in docs/borrow.md (#123) read it so.* The type grammar gets parentheses.
13. **A `T` is accepted where a `T?` is wanted**, since nothing is lost, also between the arms of an `if`: `if c { user } else { none }` is a `User?`.
    `let x = none;` alone is an error that asks for a type. A `User` given to a generic's `x: T?` makes `T` a `User`. *Ours.*
14. **`x else y`** is what `x` holds, or `y`, which runs only then. `y` may leave: `let user = find(id) else return;` (owner). It binds less than every
    operator but `=`, and to the right: `a else b else c`. `else` followed by `->` always starts the last arm of a `when`.
15. **`if let user = x { … } else { … }`** (owner), and `while let` (*ours*), name what is there for the block. After `let` comes only a name; for more, `when`.
    `if let u = &mut x.user` gives a `&mut` to the value inside, as in rule 11. *Joining it with `&&` is a refusal.*
16. **Using a `T?` as a `T` is an error at the use**, with the three ways out as fixes. There is no smart cast: `if x == none { return }` is refused with a hint. #106
    asks that the check holds after a `return` and is lost when the value may change. A new name does both: `user` is a plain `User`
    for good, and changing `x` later doesn't touch it. *Ours, from the owner's choice of `if let` and `else`.*
17. **`T??`** can come from generics, as in `map.get(key)` of a `Map<K, User?>`, and keeps its two levels, unlike in Kotlin: "no entry" isn't "an entry
    without a user". `none` is then the outer one. *Ours.*

### Failures

18. **`fails` lists enums**, separated by commas, after the result and `needs`: `-> Config needs Fs fails LoadError, NetError`. *Open (2).*
    A list is written out, never inferred. The same one twice is an error.
19. **`fail x`** leaves the function with a failure. `x` has to be of a listed type, or it is an error whose fix adds it to the first line. *Open (1).* It has the
    type `!`, so it fits anywhere: `let user = find(id) else fail LoadError.NotFound;`
20. **A call that can fail is handled where it stands** (owner), in one of three ways; else it is an error:
    - `load(path)?` passes on whatever fails. Each type the callee lists has to be in this function's list. Nothing is converted.
    - `load(path) else default()` drops the failure. `y` as in rule 14.
    - `when load(path) { ok(c) -> c … }` covers `ok` and every case of every listed enum. If two have a case of one name, write
      `LoadError.NotFound`. `LoadError(e)` takes a whole enum, to wrap it: `LoadError(e) -> fail AppError.Load(cause: e)`.
21. **`?` stands right after a call and nowhere else.** On a type it is a type, on a call it passes a failure on; no place can hold both. On a value that may be missing it is
    an error that suggests `else return none`. *Refusal.*
22. **A call that can fail and may find nothing**, `-> User? fails DbError`: `find(id)? else return` says both. `find(id) else …` is refused, as it doesn't say which
    of the two it means. `when` takes `ok(none)`, `ok(ok(user))` and the failures.
23. **In a closure that is only passed down, `?` and `fail` leave the function around it,** as `return` does (owner's rule for `return`):
    `users.each(|u| save(u)?)` passes on `save`'s failure, and `each` needs no `fails`. A stored closure has a list of its own.
24. **`fn main() fails LoadError`** is an error until the owner has said what then happens. *Open (3).* Until then `main` handles every failure itself.

### One into another

| From | To | Write |
|---|---|---|
| `T` | `T?` | nothing |
| `T?` | `T` | `x else y`, `if let` |
| `T?` | a failure | `x else fail LoadError.NotFound` |
| a failing call | `T?` | `load(path) else none` |
| a failing call | another failure | `when load(path) { ok(c) -> c  LoadError(e) -> fail AppError.Load(cause: e) }` |
| a failing call | an enum of your own | `when load(path) { ok(c) -> Loaded.Yes(config: c)  LoadError(e) -> Loaded.No(why: e) }` |

There is no `Result` type. A failure is a way out of a call and not a value, so it can't be stored or forgotten. A library can add such an enum once there are generics.

## In memory

**An unused bit pattern** is one that no value of a type has. Each type has at most one run of them, written as (offset, width, first, how many):

| Type | Unused |
|---|---|
| `bool` | 2 to 255 |
| `&T`, `&mut T`, `Box`, a slice's or a `Vec`'s address | 0. So an empty one needs an address too, never 0 (for #111) |
| an enum with a tag | the tags after its last |
| a struct | the longest run among its fields', the first if equal |
| `[T; n]` | that of its first element |
| numbers, anything marked `secret`, what a lock or an atomic holds | none: a test for `none` would read the secret, or race |

**`T?`** has its value at offset 0. If `T` has an unused pattern, the first one is `none`, and what is left over belongs to `T?`.
Else a byte right after the value says it: 0 for `none`, 1 for a value.

**An enum** where one case has parts and the others have none works in the same way, if there are enough unused patterns: `none`-like patterns in the order of the cases.
Else it has a tag, the number of the case in the order declared: one byte up to 256 cases, two above. Each case's parts lie from offset 0
in the order written, as a struct's fields do, and **the tag goes in the first byte that every case leaves free,** in the gaps too (looked for in the first 64 bytes, else after the longest case).

| | Bytes | How |
|---|---|---|
| `Cash`, `Voucher`, … without parts | 1 | the tag |
| `&User?`, `Box<User>?`, `bool?`, `Payment?` | as without `?` | an unused pattern |
| `i64?` | 16 | 8, the byte, and padding |
| `Card(number: i64, foreign: bool)`, `Cash` | 16 | the tag is in byte 9; put first, it would take 24 |
| `Card(foreign: bool, number: i64)`, `Cash` | 16 | the tag is in byte 1 |

- That a value is at offset 0 whether or not there is a tag has two uses: `&(T?)` becomes `&T?` without arithmetic, and a generic's body can treat both alike.
- The gaps *inside* a part that is a struct aren't used, for a write through `&mut` to that part writes them. Swift has to keep every write out of them [C1].
- Padding, and the bytes of a case that aren't its own, are zero in the interpreter; compiled code may leave anything there. So nothing compares or hashes a value's bytes.
- `alloc_array` gives zeros, which may be no value: it refuses types that own memory, or hold a reference, an enum or a `T?`.

**In registers** the calling convention stays as it is: up to 16 bytes in one or two, the bytes as they are in memory. So `&User?` is one register, `i64?` two, and an enum
without parts one, widened as a number is.

## Exits: what `fails` is

**In a signature** a list of types, in the order written. It joins the hash. So a new type in the list checks every caller again; a new *case* in a listed
enum does too, through the enum's signature, but only the callers that name its cases or depend on its size make other code.

**In the MIR** it is what [mir.md](mir.md) has: the function's exits 1, 2, … carry the listed types, one exit for each.
A function with a `fn` parameter that isn't fused has one exit more, after those, which carries nothing (#109). So several failures need no union type, no conversion and no second tag.

```text
fn setup(_0: &str) -> i64 exits (LoadError, NetError) {
  %0 = call load(_0)                  // exits (LoadError)
  on_exit 1, _1: LoadError {
    exit 1, move _1                   // `?`: drops go before this line
  }
  …
```

- `fail x` works out `x`, drops what the function holds, the last made first, then is `exit k, x`. `?` drops the same. Temporaries of a call that is half worked out,
  as `make()` in `f(make(), load()?)`, are locals, and so are dropped too.
- `load(p) else y` is a `loop` that both ways leave by `break`: the call sets the result, the exit's region drops the failure and works out `y`.
- An `ensures` holds when a function returns, not when it fails (for #18).

**In registers** x2 is 0, or the exit's number; what the exit carries goes where a result would, in x0 and x1 or in memory. Today `quick` uses x8, which Cranelift can't return: it
has x0 to x7. `quick` should see one more pair ahead: an `on_exit` whose region is only the same `exit` of the same value is `cbnz x2` straight to the epilogue, since everything is in place.

**What it costs when nothing fails.** Two functions, each called once a round, the inner one with a test that never holds. Best of 15, twice, on an Apple
M3 Max with rustc 1.100.1, 2026-12-21, load 10 to 12 (`bench/rules/fails.rs`; its first lines say how to run it):

| Way | A round |
|---|---|
| can't fail, no test (written by hand) | 1.37 ns |
| **the number in a register**, x8 when this was measured, or the carry flag in its place (by hand) | 1.37 to 1.38 ns |
| Rust `-O`, `Result<u64, E>`, `E` an enum of two cases | 3.08 to 3.09 ns: rustc returns this one through memory |
| Rust `-O`, `Result<[u64; 5], E>`; the 40 bytes by address and the number apart, as rok does it | 4.06 to 4.08 ns; 3.95 to 3.97 ns |

So the test can't be measured here, and we keep a register: the flag gains nothing, and a drop between would lose it. That x2 costs the same is assumed, not measured. The code by hand shows what the convention costs, not what `quick`
makes: #107's measurement against Rust has to be done again with its output. A failure over 16 bytes makes each caller give an address, so keep failures small.

## `when` in the compiler

### Is everything covered?

One walk over the arms answers three questions: what is missing, which arm never runs, and in what order to test. It looks at one part at a time, from the left: it
sorts the arms by the case they name there, puts an arm that names none under each of them, and goes on inside each group; the cases nobody names are one
group more. Numbers are cut into pieces at the ends of the patterns. An arm with a condition is marked as reached and doesn't end its group.

This is Maranget's usefulness check as a decision tree [C2]. The problem is NP-complete, which rustc's source says of its own check too [C3], and Swift's gives up on some large
switches [C4]. So **the bound is a number of steps, not a time:** a step is one arm looked at in one group, and at 100,000 the `when` is an error of its own (`R0406`): "too many combinations:
split it into smaller ones". An `else` wouldn't help. It is the same on every machine, and it bounds the code that is made too, since the code follows the groups.

A prototype, `bench/rules/cover.rs`, agrees with trying every value on 300,000 random `when`s, on what is missing and on which arms never run. Best of 50, same machine and
day, load 10 to 12:

| `when` | Steps | Time |
|---|---|---|
| 100 cases, one arm each; 1,000 cases | 401; 4,001 | 4.9 µs; 49 µs |
| 100 cases with two parts, each also with a condition | 701 | 18 µs |
| two values of 100 cases, the 100 equal pairs, and `else` | 1,505 | 45 µs |
| 1,000 numbers and `else` | 9,005 | 83 µs |
| made to be hard: 16 `bool`s compared in pairs | 46,571 | 0.86 ms |
| the same with 24 | over 1,000,000 | 18 ms at that many |

So 100,000 steps are about 2 ms at worst, and 11 times what the largest ordinary one here needs.

A `when` reads the signatures of the enums in it, never a body. So one definition is still checked by itself.

### Into few branches

The groups become the code. The MIR gets a branch with many ways, because a chain of `if`s hides from a back end what it is, and MSL, WGSL and SPIR-V all have one:

```text
  %0 = case _0                        // which case a value is in, as a number
  switch %0 {
  of 0 {                              // Card
    _2 = load _0@0.0                  // part 0 of case 0, a number. One that owns: `_3 = move _0@0.1`
    …
  }
  of 1, 2 { … }
  else { … }
  }
```

| New in the MIR | Does |
|---|---|
| types `enum E` and `T?` | `Body::enums` has the parts of each case and how many cases there are; cases without parts aren't listed. In the MIR `T?` is case 0 `none`, case 1 the value |
| `%0 = case p` | the case that a place holds. The back end knows if that is a tag or an unused pattern |
| `_1 = make 0(x, y)` | a value of that case; `1 as E` is a constant one, where no case has parts |
| the step `@0` in a place | goes into a case. The interpreter stops if the value is in another: that is a bug in the compiler |
| `switch x {`, `of a..b, c {`, `else {` | one region is entered. Without `else` the validator wants all cases of the type named |
| `validate` at `dead _0` | after `case _0`, it knows in the region of case *k* that `_0` is that case, until something writes to `_0`. There `_0` is empty once every part of *k* that owns was moved out, or if *k* has none. In a region for several cases that holds for each of them. Elsewhere `_0` needs its `drop` |

- **What is a value:** an enum without parts and `&T?` in one word, `&[T]?` and `&str?` in two. **What owns is always in a local**, `Box<T>?` too, since a value never owns (#111): else a way out before its use would lose the drop. Others, `i64?` too, are locals, as a struct is. If iterators show that `i64?` costs too much in dev builds,
  it can become a value of two words.
- **An arm is written once.** One that a single group reaches is in that region. If several do, as an `else` after an arm with a condition, those regions fall out of
  the `switch`, and the arm comes after it. If there are several such arms, a local holds which, and a second `switch` picks. The names of such an arm get their values before the region is left, while the case is known.
- **A condition that fails** goes on with the next arm of its group: each such arm is a `loop` that is left by `break`.
- **`quick` picks the way** from the labels: up to 8, one comparison after the other; more, and at least a quarter of the range used, a table; else a search by halves.
  The table holds distances from itself and lies after the function's code, so it needs no relocation.

Finding the arm and adding one number, a case at a time from a list of a million, best of 25, same machine, day and load (`bench/rules/when.rs`):

| Cases | Any case: one by one | halves | table | One case 9 times of 10: one by one | halves | table |
|---|---|---|---|---|---|---|
| 4 | **4.10** ns | 4.94 | 5.37 | **0.89** ns | 1.20 | 1.17 |
| 8 | **4.87** | 6.93 | 5.69 | 1.32 | 1.45 | **1.28** |
| 16 | **5.78** | 9.07 | 6.11 | 1.92 | 1.64 | **1.33** |
| 32 | 7.07 | 11.04 | **6.29** | 3.11 | 1.85 | **1.31** |
| 100 | 11.83 | 13.74 | **6.31** | 7.80 | 2.16 | **1.39** |

A wrong guess of the processor costs more than a few comparisons, so halves, which guess wrong more often, only make sense where a table would be mostly empty.

## At each stage

| Stage | What is new |
|---|---|
| Lexer | keywords `enum`, `when`, `none`, `fails`, `fail`; the token `?`. `ok` is an ordinary name, special only in a pattern |
| Parser | the grammar below. `enum` starts an item, so it is a place to cut a file into pieces, as `fn` is |
| Definition's hash | **a line break can end an arm, so the hash of the form has to count where each arm begins.** Without that, `A -> f` with `(b) -> …` on the next line and `A -> f(b) -> …` would have equal tokens |
| `rok fmt` | one arm a line, no `;` or `,` after it, `->` with one space on each side and never lined up |
| `resolve` | the names of types. A case is looked up by the checker, in the type that it has, so `resolve` lists none and a new case resolves nothing again |
| `signature` | an enum's: its cases in order, with the names and types of their parts. A function's: its `fails` |
| `type_check` | patterns become a tree with types, `when` has its groups, `T` into `T?` is a `Coerce`. `none` is a `T?` with `T` unknown: the one unknown that a type may have already |
| `borrow_check` | rules 10 and 11. An arm is one side of a branch. In `when payment` that moves, `payment` holds nothing afterwards. A name for a part is a reference into the value, as `&p.x` is. A failure can't hold a reference, nor can an enum, until there are `view enum`s |
| `mir` | reads the signatures of the enums in the types it uses, as of structs |
| Drops (#111) | in an arm the case is known, so its parts are dropped without a test: those named at the arm's end, those behind `_` too. Elsewhere one function for each enum tests the tag, then drops |
| Debugger | shows `Card(number: 5, …)`: numbers from the layout, names from the signature. It stops at an arm's value, and `step` goes from the `when` to the arm that was taken |
| Language server | "add the missing cases" on `when`, the type of each name, go to a case, and at a `?` which failures it passes on |

```text
item     = fn | struct | enum
fn       = 'fn' ident '(' … ')' ('->' type)? ('needs' …)? ('fails' type (',' type)*)? block
enum     = 'enum' ident '{' (case (',' case)* ','?)? '}'
case     = ident ('(' ident ':' type (',' ident ':' type)* ','? ')')?
type     = type0 '?'*                    type0 is today's `type`, or '(' type ')'
assign   = otherwise (assign_op assign)?
otherwise = or ('else' otherwise)?       not when `->` follows the `else`
postfix  = … | '?'
atom     = … | when | 'none' | 'fail' expr
cond     = expr | 'let' 'mut'? ident '=' expr
when     = 'when' cond? '{' arm* '}'
arm      = ((pattern (',' pattern)* ('if' expr)?) | expr | 'else') '->' expr
pattern  = '_' | ident | (ident '.')* ident ('(' pattern (',' pattern)* ','? ')')? | '-'? int | 'true' | 'false' | 'none'
```

A type `&T?` is `(&T)?`: `type0` reads `&` and then another `type0`. The parser takes any expression as a pattern's
stand-in where it can't tell, and says what is wrong. A case's full name has at most three parts, as `pay.LoadError.NotFound` with its folder.

### Errors

| Code | When | Fix |
|---|---|---|
| `R0401` | a case is missing in a `when` | adds an arm for each, with `_` as its value: an error of its own that says which type goes there |
| `R0402` | an arm never runs | removes it |
| `R0403` | an enum has no such case, or one is a variable at the top of an arm | the nearest name, or `else` |
| `R0404` | a pattern has too many or too few parts, or two swapped names | `_` for the missing |
| `R0405`, `R0406` | the patterns of one arm name different variables; too many combinations to check | |
| `R0411` | a value that may be missing is used as if it were there | `else`, `if let` or `when` |
| `R0412` | nothing says what `none` is a missing one of | a type for the `let` |
| `R0421` | a call that can fail isn't handled | `?` if the failure is listed, else both changes together |
| `R0422` | `?` or `fail` with what the first line doesn't list | adds it to the first line |
| `R0413`, `R0423` | `else` or `if let` on what is never missing; `?` on what can't fail | removes it |
| `R0424` | `else` on a call that can both fail and find nothing | `?` before the `else` |

Adding to a function's `fails` breaks its callers, so `rok fix` changes one function and shows the callers that follow; it doesn't go through the program.

## What it costs to compile

- **Signatures and hashes:** a few bytes for each case and each failure. No query is added. The layout of an enum is worked out from the body's own tables, once for each body that uses it.
- **An edit to an enum** checks again every definition that uses it. A private one is used in one module; for the kinds of a syntax tree it may be hundreds of functions.
  A new last case without parts changes neither a tag nor an offset, but the MIR says how many cases there are, so a function that only passes the type on is lowered and compiled again, and gets the same code.
- **MIR:** a `?` is 2 or 3 operations of 16 bytes and a local. This is the part to watch, for real programs have many: count them in the first ones.
- **Generics (#109):** the unused pattern is part of `T`'s shape, so each shape's code tests for `none` as if it knew `T`. No table, no call.

## Compared, where it changed a choice

- **Kotlin** joins values with a comma and covers all cases only if `when` gives a value; an arm with commas can't have a condition [C5]. We take the comma, and cover always, as the owner said. It loses a level of `T??` in generics, which is why rule 17 keeps it.
- **Rust** also uses unused patterns; its tag is in front and it reorders fields to fill the gap. rok lays out fields as written, so it moves the tag instead. In Rust a misspelt case in a `match` becomes a variable, with a warning; rules 6 and 7 make it an error.
  `?` converts through `From`, which takes a search for an impl at each `?` and hides which failure becomes which.
- **Swift** passes an error in a register of its own that the caller sets to 0 and a call keeps [C6], so a function that can't fail can stand in for one that can. It costs every caller the instruction and the register.
  rok's callee sets the number, so such a function needs a small wrapper when it is passed as one that can fail; that is rare.
- **Zig** can infer a function's errors. Its manual lists the price: such a function is generic, and recursion doesn't work [C7]. In rok a signature never depends on a body, which keeps edits cheap. So the list is written.

Sources, read 2026-12-21: [C1] [Swift's type layout](https://github.com/swiftlang/swift/blob/main/docs/ABI/TypeLayout.rst). [C2] Maranget, [Warnings for pattern matching](http://moscova.inria.fr/~maranget/papers/warn/index.html), as rustc cites it.
[C3] [rustc's check](https://github.com/rust-lang/rust/blob/main/compiler/rustc_pattern_analysis/src/usefulness.rs). [C4] [Swift giving up on a `switch`](https://forums.swift.org/t/switch-emits-contradictory-diagnostics/77463). [C5] [Kotlin's `when`](https://kotlinlang.org/docs/control-flow.html).
[C6] [Swift's calling convention](https://github.com/swiftlang/swift/blob/main/docs/ABI/CallingConvention.rst), the option of a callee-save register. [C7] [Zig's inferred error sets](https://ziglang.org/documentation/master/#Inferred-Error-Sets).

## What the neighbors have to agree with

- **Generics (#109):** a type's shape holds its unused pattern (offset, width, first, how many). `fails` lists types and no type parameter at first; rule 23 is why `each` needs none. A trait's method and its impl list the same failures in the same order, since the exit's number is part of the call.
- **Memory (#111):** the address in a `Box`, `Vec` or `String` is never 0, also when empty. A drop comes before each `exit`. Nothing moves out from behind a reference: there `replace(&mut x.user, none)` takes the value. The move of a part and the rule at `dead` are its operations, with the row on `validate` above.
- **Modules (#108):** a `pub` enum shows all its cases. A new case then breaks other projects' `when`s, which is the rule working; a mark for "more may come" can be added with packages.
- **Error codes:** `R04` is this document's; the capabilities' move to `R05`.
- **Tasks (goal 15):** a cancelled wait fails with an ordinary enum, listed like any other.

## The order to build it in

The five designs of this milestone share one order, so that no two pull requests meet in a file. The letters are its lanes: A grammar, B checker, D borrow
checking and lowering, E MIR, F `quick`, J tools. These are the ones this document asks for. Paths are under `src/`.

| | Pull request | Files | Waits for |
|---|---|---|---|
| A1 | The words and `?`, with those of the other designs | `syntax/{kind,lexer,string}.rs` | #126, #94 |
| A3, A4, A5 | `enum`; `fails`; `T?` and `(T)` | `syntax/parser/` and `fmt/`: `items.rs`; `first_line.rs`; `types.rs` | A1, and A2, which splits the parser |
| A6 | `else`, `fail`, `?` after a call | `parser/exprs.rs`, `fmt/exprs.rs` | A2 |
| A7 | `when`, patterns, `if let`; where arms begin, in the form's hash | `parser/patterns.rs`, `fmt/patterns.rs`, `query/text.rs` | A2 |
| B1 | The walk that checks covering, with its bound and the test against every value | `check/cover.rs` | |
| B5 | Enums in signatures, making one, `when` | `check/{signature,cases,when}.rs` | A7, B1, B4 (`needs`) |
| B6 | `fails`, then `T?` | `check/{signature,fails,missing}.rs` | A6, B5 |
| E2 | Enum types, `T?`, `case`, `make`, `@`, `switch`; layouts, interpreter, generator | `mir/` | E1 (type arguments) |
| F1 | The exit's number moves from x8 to x2 | `codegen/quick/{convention,call,region}.rs` | |
| F2 | `case`, `make`, `switch` by comparisons, search and table | `quick/cases.rs`, `arm64/asm.rs` | E2 |
| D3 | Borrow checking of arms and conditions, lowering of `when`. **Enums run** (#104) | `borrow/`, `lower/when.rs` | B5, E2, F2 |
| D5 | `else`, `if let`, `fail`, `?`. **Missing values and failures run** (#106, #107) | `lower/{missing,fails}.rs`, `borrow/` | D4 (drops), B6, F1 |
| J6 | Fixes, language server, debugger | `lsp/`, `debug/` | what each shows |

E3, `drop` and the move of a part, brings the row on `validate`; until then no enum may own.

Tests that matter most: a `when` in generated programs, run in the interpreter, in the emulator and by walking the typed body, as lowering is tested now; layouts against a second, slow way to find a free byte; no two cases of any generated type with the same bytes; a condition that changes its value is refused; and with #111 a model that counts drops on each way out.

## Questions for the owner

Each shows in nearly every program, so it is hard to change later. We recommend the first option of each.

1. **How does a function say that it fails?**
   (a) `fail LoadError.NotFound`: matches `fails` in the first line, and stands out when reading. One more reserved word.
   (b) `return LoadError.NotFound`: no new word, but a reader has to know the types to see that it is a failure.
   (c) `throw LoadError.NotFound`: known from other languages, where it means jumping through functions, which rok doesn't do.
2. **What stands after `fails`?**
   (a) Names of enums: `fails LoadError, NetError`. The first line stays short, and a new kind of failure is added in one place. You have to declare the enum first.
   (b) The cases themselves: `fails NotFound, Denied`. Nothing to declare, and it says exactly what can happen; but deep in a program the lists get long, and a new failure changes every first line above it.
   (c) Both: most flexible, and two ways to write one thing.
3. **What happens when `main` fails?** Nearly every tool wants `fn main() needs Fs fails LoadError`, so that `load(path)?` works there too.
   (a) It may. The program prints the failure to the error output, `error: LoadError.BadLine(line: 3)`, and ends with the number 1. Short tools stay short, and a script sees that something went wrong. The text is for a programmer, not for a user of the tool, and `secret` and private parts show as hidden.
   (b) It may not: `main` handles everything itself, as `load(path) else { print("can't read it"); return 1 }`. Every message is written on purpose; every small program has those lines.
   (c) It may, and each failure can choose its own text and number. Good for finished tools; one more thing to declare, and it can be added to (a) later.

The owner answered four more on 2026-12-22, each as we recommended: how a case is made (rule 2), that a capital first letter means a case (6), that parts have names (1), and the comma between cases that share an arm (6).
