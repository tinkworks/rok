# rok: contracts

A contract says what a function needs from its callers (`requires`) and what it promises them (`ensures`).
`rok test` checks contracts on every generated input, a normal build drops them, and `rok verify` (#19)
will export them to Lean ([design.md](design.md), requirement 8).

**Built:** the syntax (#18). A function with a contract is resolved, type-checked and lowered to MIR as if the contract
weren't there, and no command says anything about what is in one: `requires amuont > 0` is accepted everywhere.
**Not built:** checking the conditions (next), evaluating them (#17) and exporting them (#19). What is
decided, and by whom: [Decided](#decided).

```rok
fn clamp(x: i64, low: i64, high: i64) -> i64
    requires low <= high
    ensures low <= result && result <= high
    ensures result == x || x < low || x > high
{
    if x < low {
        low
    } else if x > high {
        high
    } else {
        x
    }
}

fn deposit(balance: &mut i64, amount: i64)
    requires amount > 0
    requires *balance <= 9_223_372_036_854_775_807 - amount
    ensures *balance == old(*balance) + amount
{
    *balance += amount;
}
```

## Syntax

```text
fn       = 'fn' ident '(' params ')' ('->' type)? requires* ensures* block
requires = 'requires' cond
ensures  = 'ensures' cond
cond     = expr, without a struct literal outside parentheses, and not starting with `{`
```

- **One condition a clause.** Each has a span of its own, so a failure names the one that was false.
  `requires a > 0, b > 0` is an error that says to write `requires` again.
- **`requires` before `ensures`,** and both after the return type: one way to write it. The other orders
  are errors, but the parser goes on and keeps every clause in the tree.
- **A `{` opens the body,** as after an `if`: a struct literal or a block in a condition needs parentheses.
- **`requires` and `ensures` stay usable as names.** They are clause words only where a clause can start: after
  the parameters, the return type or another clause. No name can follow any of these, so nothing is ambiguous
  and no program changes its meaning. `fn requires(ensures: i64) requires ensures > 0 {}` is valid. The two stay
  that way: they are among the words that are special only in their place ([syntax.md](syntax.md), "Words").
- **In the tree** each clause is a `Requires` or `Ensures` node of the `Fn`, between the signature and the
  `Block`. The word is an `Ident` token, so the lexer knows nothing about contracts.
- **Pieces** ([syntax.md](syntax.md), "In pieces") are unaffected: no clause contains `fn` or `struct`, and one
  left unfinished ends at the next item's keyword, with an error.

In a body, `requires a > 0;` gets an error that says where the clause goes. `requires (a > 0);` there is a call to
a function named `requires`, so only name resolution can report it.

### With `needs` and `throws`

Capabilities and errors come later, but the owner has chosen how they look. All together, in one fixed order: types,
`needs`, `throws`, `requires`, `ensures`.

```text
fn append(log: &mut Log, note: Note) -> u64 needs Fs, Clock throws IoError
    requires note.text.len() > 0
    ensures result == old(log.count)
    ensures log.count == old(log.count) + 1
{
    let at = now();
    write(log.file, note, at)?;
    log.count += 1;
    log.count - 1
}
```

The grammar has room, because the four words work alike: each comes after a complete type, name or condition,
where no name can follow. `needs A, B throws E` ends its list at the first name without a comma before it, so
that list can't have a trailing comma. One thing for the design of function types: in `-> fn(i64) -> i64 throws E`
the `throws` could belong to either function. Contracts don't have this problem, since a type has none.

`?` isn't allowed in a condition: a contract has nowhere to pass an error on to. A call that can throw has to be
handled in place, as in `parse(text) else 0`.

## Meaning

**Where it is checked.** In the function itself, not at its calls, so every caller is covered and no caller's
code changes.

1. At entry, before the body, the `requires` are evaluated in order, up to the first false one. So a later one may
   rely on an earlier one: `requires i < xs.len()`, then `requires xs[i] > 0`.
2. Then the parameters' values that an `ensures` may still ask for are kept ([below](#values-at-entry)).
3. At each normal return (`return` or the end of the body) the `ensures` are evaluated in order, once the
   result is known and the function's locals are dropped.

An `ensures` says nothing about a call that throws. A promise about errors could get a clause of
its own later. A call that stops the program or never ends keeps no promise either; whether that is an error of its own
is under [Stops](#stops).

**Names in a condition.** Those of the parameters and of the file, not the body's locals. In an `ensures`:

- `result` is the value returned, and with `throws E` the value when nothing was thrown. In a function that returns nothing it is
  an error. It hides any function of that name, and a parameter named `result` is an error in a function with
  an `ensures`. In a `requires` it is an ordinary name.
- If the function returns a reference to part of a parameter, `*result` is what it holds at the return, before the
  caller writes through it. What the caller writes later, and what the parameter holds after that, no clause can say
  yet: a question for #19.
- **A parameter passed by value means the value the caller passed,** even if the body changes its `mut` copy: the
  caller never sees the copy. A parameter behind `&mut` means what it holds at the end.
- `old(e)` is `e` with every parameter as it was at entry, so it is needed only for what is behind `&mut`. It hides any
  function named `old`. In a `requires`, `old` is an ordinary name; if there is no such function, the error says
  that everything there is a value at entry already.

### Values at entry

**`old(e)` is computed where the condition reaches it, on the values that were kept at entry.** So a stop in `e` counts only
if the condition uses it. This contract is true for an empty slice, because `||` never reaches `old(xs[0])`:

```rok
fn first_or_zero(xs: &mut [i64]) -> i64
    ensures xs.len() == 0 || result == old(xs[0])
{
    if xs.len() == 0 {
        0
    } else {
        xs[0]
    }
}
```

`e` is pure, so when it is computed can't change its value. `result` and the variable of a closure around it are plain
values in it: `old(xs[i])` works.

- **In `rok test`:** the function copies, at entry, what the `old`s read: `*balance` for `old(*balance)`, one field for
  `old(log.count)`, all of `xs` for `old(xs[0])`, since the index may not be valid. At the return, `e` is ordinary
  code that reads the copy. Nothing has to catch a stop, which rok couldn't do: a panic aborts. The price is a copy as
  long as the slice at every call, in the test build only.
- **In Lean:** the model of a function already takes the values at entry as its arguments and returns the new ones.
  `old(e)` is `e` over the arguments, and `*xs` outside `old` is the returned value. An `ensures` is exported as "the
  condition gives `ok true`", with `&&`, `||` and `if` computing only the side they take, as when it runs.

A parameter passed by value is kept in the same way if an `ensures` names it and the body changes or moves it. Structs and
arrays of simple data up to 64 bytes copy by themselves anyway (the owner's choice, [types.md](types.md)). A larger one is
moved, and so is one that owns memory, such as a list: the test build then makes a full copy at entry, as
`old` does. A type that can't be copied, such as a lock, is an error there. The part about owned memory is to be
confirmed when owned heap types exist.

A parameter that only a condition reads counts as used: taking it out would break the contract. *Built.*

**What a condition may do.** It is a `bool` expression that changes nothing: no assignment to anything outside it,
no `&mut`, and no `return`, `break` or `continue` that leaves it. It may call only pure functions.

**A pure function** has a signature with no `needs` and no `&mut` parameter. That is enough,
because capabilities are passed as parameters: a function can't use one, or call a function that does,
unless its own signature says so. (A function type that needs one has to say so too.) So the check
reads the callee's signature and never its body: an edit in a body can't make a contract ill-typed or impure. It can
change what the contract says ([The hash](#the-hash-and-what-an-edit-costs)). A pure function may still have `mut`
locals, stop or run for ever.
Until capabilities exist, the built-in `print`, `print_i64`, `debug` and `alloc_array` have to be listed as impure by
name, and whatever calls them found by reading bodies. So the first version of the check should allow only operators,
`len`, `copy` and `old`.

**Contracts are off inside a condition,** as in Eiffel. Otherwise `ensures result == f(x)` on `f` itself would
never end. What that misses, a condition that calls a function outside its `requires`, is for `rok verify` to find.

It is built as two versions of a function, not as a switch at run time. The *checked* one checks its own clauses and
calls checked functions; the *plain* one is the normal build's code and calls plain functions. A body calls checked
versions and a condition calls plain ones. So a helper without a contract, called from both, checks in one and not
in the other. Its two versions are one artifact, linked twice with other callees, unless callees are inlined
into it. Only what conditions can reach is linked twice. A function value keeps the version it was made with, so one
passed as an argument and called in a condition still checks. The alternative, a flag in each task that every
check reads, needs no second version but makes all checked code slower and gives the runtime something to keep.

**Whose fault it is.** A false `ensures` is the function's bug. A false `requires` is the caller's: `rok test`
reports the call. If the input came straight from the generator, there is no caller to blame, so the input
is thrown away and another one made. A test that throws away nearly everything must fail, not pass.

**`secret` values.** A condition must be a plain `bool`, so one that depends on a secret is a type error. A failure
report shows values by the logging rules.

### Stops

An index out of bounds, a division by zero and other panics stop the program in every build. Overflow stops it in dev
builds, in the interpreter and always under `rok test`; in a release build it wraps. Conditions run only under `rok test`,
so there overflow stops them, as it stops the bodies. `rok verify` uses that rule too: a function proved never to
overflow does the same in a release build.

| What stops | `rok test` | `rok verify` |
|---|---|---|
| the body, after every `requires` was true | the test fails | must prove that it can't |
| a `requires` | the test fails and names the clause; the input is not thrown away | must prove that it can't, given the clauses before it |
| an `ensures`, or an `old` that it uses | the test fails and names the clause | must prove that it can't |

- **The body.** Otherwise a function that always stops would keep any promise. Without its second `requires`, `deposit`
  above fails on `deposit(i64::MAX, 1)`, and that is a real mistake: the contract must say which balances it
  takes. A function that is meant to stop on some inputs excludes them with a `requires`.
- **A `requires`** such as `a + b > 0`, on two large numbers, is neither true nor false. Throwing the input away
  would hide that the contract has no answer there, and a caller would meet it later as a stop. Only a `requires` that is
  *false* on the generator's own input throws it away. The price is that such a condition has to be written with
  care, with an earlier clause that rules the large values out.
- **An `ensures`** such as `result == (a + b) / 2` stops for large inputs even if the body is right. Dafny and Verus
  avoid this with whole numbers of any size in conditions. rok could too, but then `a + b` would mean one thing in a
  condition and another in the body.

A condition or body that never ends would hang the test, so the test runner (#17) needs a time limit for each input.

## Quantifiers, later

"Every element is positive" needs no syntax of its own. Iteration is internal and takes closures, so it is a call,
which `rok test` can run and `rok verify` can translate to a Lean `∀`:

```text
ensures (0..result.len()).all(|i| result[i] >= 0)
```

A quantifier over a whole type can't be run. If #19 needs one, it can be a function that only `rok verify`
accepts, such as `forall(|i: i64| …)`: still a call, so no word has to be reserved now. Loop invariants
aren't needed at first either: Aeneas turns a loop into a recursive function, and the invariant is stated in the Lean
proof. If they come, `while cond invariant cond {` has room for the same reason that contracts do.

## In each kind of build

| Command | Contracts |
|---|---|
| `rok build`, `rok run`, dev and release | parsed, then dropped: no check, no code |
| `rok check` | type-checked, so a mistake is an error. Today it finds syntax errors only, in contracts as elsewhere |
| `rok test` | type-checked and checked at run time, in every function the test reaches |
| `rok lsp` | type-checked, so a mistake shows in the editor |
| `rok verify` | type-checked and exported; never evaluated |

**A mistake in a contract.** A syntax error fails every build. A type error, or a name that doesn't exist, will be an
error in the editor, `rok check`, `rok test` and `rok verify`, as one in a test is, while `rok build` still builds: it
accepts `fn f(a: i64) requires a = 1 {}` and `requires amuont > 0`. That is this project's choice, not one the owner
was asked about. Checking contracts in `rok build` too would find a renamed field sooner, but every contract would
make builds slower, and #18 asks for a normal build whose time and output don't change.

**What "doesn't change" covers.** Adding, editing or removing a contract in a normal build leaves these as they were:

- the machine code and data of every function, the edited one included, and so what the program does and how fast;
- the work for every other definition: no caller is checked or compiled again.

It doesn't cover:

- **Debug line tables.** Their offsets count from the start of the definition, and the clauses come before the body, so
  the body's offsets move, as they do after a comment. The table is an artifact apart from the code, and is made again. An
  executable that contains it differs in that part. For the code to stay the same, a stop must find its line in the table,
  not in a number compiled into the function.
- **The edited definition's own stages.** It is parsed, resolved and type-checked again. Its typed body and MIR name
  nodes of the tree, for error positions and line tables, and a clause moves the `NodeId` of every node after it. So
  an added clause changes both, and what reads them runs again and makes the same code. Numbering
  the body's nodes from its first one would stop it at the type check. That isn't done yet.
- **An unused parameter.** One that only a condition reads is used, so taking that contract away makes it an error, as
  taking away any last use does.
- **Parsing the clauses.** A program without contracts parses no slower than before: 4.39 to 4.40 ms against 4.48 to
  4.59 ms, the median of lex and parse in three alternating runs of `cargo bench --bench parse` (100,000 lines;
  2026-12-21, Apple M3 Max, 1-minute load 11 to 13), so the difference is noise.

Code with checks is another artifact than code without, so for a function that has a contract, "checked" must be part of
the artifact's name in the cache. A function without one has the same code in both, but for what is inlined into it.

## The hash, and what an edit costs

The issue puts the contract in the hash of the definition's signature. That is right for whoever relies on it:
`rok verify` proves a caller from its callees' contracts. A normal build doesn't rely on it.

So there are two parts, and a hash over both for whoever needs it. The first is built: the `signature` query
(`src/check/signature.rs`) holds types only, so a contract changes no signature and a caller isn't checked again.

| Part | Holds | Read by |
|---|---|---|
| `signature` | the types of the parameters and the result; later `needs` and `throws` | every caller's type check |
| `contract`, not built | the `requires` and `ensures` clauses, checked | the function's own checks in `rok test`, `rok verify` for it and its callers, `rok check`, `rok lsp` |

The definition's published signature hash covers both parts, as the issue asks.

**What a contract says also depends on the functions its conditions call.** After an edit in the body of `is_sorted`,
`ensures is_sorted(result)` promises something else, though no clause and no signature changed. So neither hash above
may name a proof or a test result alone. Whatever proves or runs a contract also reads **the bodies of the functions
its conditions call, and of those they call, and so on**, and the types they use:

- `rok test`, for a result it reuses: all the code the test can reach, conditions included.
- `rok verify`, for a function's proof: its own body and contract; the contract of each function it calls; and for one that
  has no contract, that function's body in turn, as if it were part of this one: the contracts of what *it* calls, the
  bodies of those without one, and so on. Each contract comes with the bodies its conditions reach.

```text
fn f(a: i64) -> i64 ensures result > 0 { h(a) }
fn h(a: i64) -> i64 { g(a) }                       // no contract: f's proof reads this body
fn g(a: i64) -> i64 ensures result > 0 { … }       // and this contract, though f never calls g
```

Two queries give these as hashes. `contract_meaning` covers a function's clauses and the bodies its conditions reach.
`proof_inputs` covers the function's body, its own `contract_meaning`, the bodies of the functions without a contract that it
reaches through others without one, and the `contract_meaning` of every function with one that any of these
bodies calls. **A proof is named by `proof_inputs`,** never by the clauses or the signature alone. Both walk the calls
and collect a set, instead of asking themselves for each callee, so recursion is no cycle. A normal build asks for
neither.

A *dependent* below is a function whose `proof_inputs` has that contract: a caller, directly or through functions without
a contract. Editing a contract costs:

- **A normal build:** the edited definition runs again, as after any edit in it, and its code comes out the same. No
  caller is touched.
- **`rok test`:** that function is compiled again, not its callers, and the tests that reach it run again.
- **`rok verify`:** that function and its dependents are proved again. Giving a function its first contract, or
  taking its last one away, does the same: its dependents then read a contract in place of a body, or the reverse.

And editing the body of a function that conditions call, such as `is_sorted`: a normal build compiles that function
alone, and `rok verify` proves again every function whose contract reaches it, and their dependents.

## Layout, for `rok fmt`

Each clause goes on a line of its own, one level deeper than `fn`, even if everything would fit on one line. The `{` then
gets its own line at the level of `fn`, as it does after any header whose last line is indented (docs/fmt.md), and
an empty body is `{}` there. `needs` and `throws` stay on the signature's line. A condition that is too wide
breaks before its operators, one level deeper than its clause. The examples above are laid out this way.

**`rok fmt` doesn't do this yet.** It treats clauses as part of the signature's line, `fn f(a: i64) requires a > 0 {`,
and breaks a longer one at whichever operator comes last. That keeps every token and comment and is a fixed point,
which its property tests check on generated contracts, so nothing is lost. But it undoes the layout above, and a
block inside a condition can leave a line that is too long. It has to learn the layout before contracts are used.

## Alternatives

| Question | Chosen | Others, and why not |
|---|---|---|
| Where the clauses go | after the signature | Attributes above it (`#[requires(…)]`, as Kani and Rust's own experiment): apart from the types they talk about, and rok has no attributes. Calls at the start of the body (.NET's Code Contracts): hides a promise to callers in the part callers don't read. |
| Several conditions | one a clause, repeated | A comma list (Verus): shorter, but there are then two ways to write it, and a clause is no longer one line in a diff. `&&` still works; a failure then names the whole condition. |
| The result | `result` | A named return, such as `-> (r: i64)` (Verus; Dafny's is alike): reads well, but gives every signature a second form. A closure, `ensures \|r\| r > 0` (Rust's experiment, Kani): noise in every clause. `result` is what Creusot and Prusti use. |
| The value at entry | `old(e)` | `e@pre` (OCL): new punctuation. `ghost let` before the clauses: more to learn. `old` is what Eiffel, Dafny, Verus, Prusti and Kani use. |
| A by-value parameter in `ensures` | the value passed in | Its last value: exposes a local to callers, and `ensures result > n` would change meaning when the body changes `n`. |
| Words | only at a clause's place | Keywords: nothing gained in the grammar, and four good names lost. |

## Decided

The owner, 2026-12-21:

- Clauses go under the first line, one condition a line.
- `result` for the value returned and `old(x)` for the value at entry.

This project, without asking the owner, who can change any of it:

1. `requires` before `ensures`, and a clause for each condition.
2. A contract that doesn't type-check is an error in the editor, `rok check`, `rok test` and `rok verify`, and
   `rok build` still builds.
3. A stop in the body after every `requires` was true fails `rok test`, and `rok verify` must prove that there is none.
   Otherwise a function that always stops keeps every promise.
4. A `requires` that stops on a generated input, such as an overflow in `a + b > 0`, is reported, and the input is not
   thrown away.
5. Contracts are off inside a condition, as in Eiffel.
6. A by-value parameter in an `ensures` means the value the caller passed.
7. An edited contract doesn't check callers again in a normal build.
