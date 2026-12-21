# rok: contracts

A contract says what a function needs from its callers (`requires`) and what it promises them (`ensures`).
`rok test` checks contracts on every generated input, a normal build drops them, and `rok verify` (#19)
will export them to Lean ([design.md](design.md), requirement 8).

**Built:** the syntax (#18). **Not built:** everything a contract means. That needs types (#5) and the
property tests (#17), so no command checks a contract yet. The choices below are recommendations until the owner
decides ([For the owner](#for-the-owner)).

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
  and no program changes its meaning. `fn requires(ensures: i64) requires ensures > 0 {}` is valid.
- **In the tree** each clause is a `Requires` or `Ensures` node of the `Fn`, between the signature and the
  `Block`. The word is an `Ident` token, so the lexer knows nothing about contracts.
- **Pieces** ([syntax.md](syntax.md), "In pieces") are unaffected: no clause contains `fn` or `struct`, and one
  left unfinished ends at the next item's keyword, with an error.

In a body, `requires a > 0;` gets an error that says where the clause goes. `requires (a > 0);` there is a call to
a function named `requires`, so only name resolution can report it.

### With `needs` and `fails`

Capabilities and errors come later, but the owner has chosen how they look. All together, in one fixed order: types,
`needs`, `fails`, `requires`, `ensures`.

```text
fn append(log: &mut Log, note: Note) -> u64 needs Fs, Clock fails IoError
    requires note.len > 0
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
where no name can follow. `needs A, B fails E` ends its list at the first name without a comma before it, so
that list can't have a trailing comma. One thing for the design of function types: in `-> fn(i64) -> i64 fails E`
the `fails` could belong to either function. Contracts don't have this problem, since a type has none.

`?` isn't allowed in a condition: a contract has nowhere to pass an error on to.

## Meaning

**Where it is checked.** In the function itself, not at its calls, so every caller is covered and no caller's
code changes.

1. At entry, before the body, the `requires` are evaluated in order, up to the first false one. So a later one may
   rely on an earlier one: `requires i < xs.len()`, then `requires xs[i] > 0`.
2. Then every `old(…)` is evaluated and kept.
3. At each normal return (`return` or the end of the body) the `ensures` are evaluated in order, once the
   result is known and the function's locals are dropped.

An `ensures` says nothing about a call that doesn't return normally: one that panics, runs for ever, or fails
through `fails E`. A promise about failures could get a clause of its own later.

**Names in a condition.** Those of the parameters and of the file, not the body's locals. In an `ensures`:

- `result` is the value returned, and with `fails E` the value of a success. In a function that returns nothing it is
  an error. It hides any function of that name, and a parameter named `result` is an error in a function with
  an `ensures`. In a `requires` it is an ordinary name.
- **A parameter passed by value means the value the caller passed,** even if the body changes its `mut` copy: the
  caller never sees the copy. A parameter behind `&mut` means what it holds at the end.
- `old(e)` is the value of `e` at entry, so it is needed only for what is behind `&mut`. `e` may use parameters but not
  `result` or the variable of a closure around it: `old(xs)[i]`, not `old(xs[i])`. The value is copied, contents
  included. That costs time and memory, but only under `rok test`.

Open until owned heap types exist: a `Vec` passed by value and moved away in the body is gone when an `ensures`
names it. Either it is copied at entry, as `old` does, or that is an error.

**What a condition may do.** It is a `bool` expression that changes nothing: no assignment to anything outside it,
no `&mut`, and no `return`, `break` or `continue` that leaves it. It may call only pure functions.

**A pure function** has a signature with no `needs`, no `&mut` parameter and no `fails`. That is enough,
because capabilities are passed as parameters: a function can't use one, or call a function that does,
unless its own signature says so. (A function type that needs one has to say so too.) So the check
reads the callee's signature and never its body, and an edit in a body
can't make a contract invalid. A pure function may still have `mut` locals, panic or run for ever.
Until capabilities exist, the built-in `print`, `print_i64` and `alloc_array` have to be listed as impure by
name, and whatever calls them found by reading bodies. So #5 should allow only operators, `len` and `old` at first.

**A condition that panics,** through overflow or an index out of bounds, is a failed check, reported as such.

**Conditions don't check contracts.** While one is evaluated, the contracts of the functions it calls are off, as in
Eiffel. Otherwise `ensures result == f(x)` on `f` itself would never end. What that misses, a condition that calls a
function outside its `requires`, is for `rok verify` to find.

**Whose fault it is.** A false `ensures` is the function's bug. A false `requires` is the caller's: `rok test`
reports the call. If the input came straight from the generator, there is no caller to blame, so the input
is thrown away and another one made. A test that throws away nearly everything must fail, not pass.

**`secret` values.** A condition must be a plain `bool`, so one that depends on a secret is a type error. A failure
report shows values by the logging rules.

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
| `rok test` | type-checked and checked at run time, in every function the test reaches |
| `rok lsp` | type-checked, so a mistake shows in the editor |
| `rok verify` | type-checked and exported; never evaluated |

Parsing is the one cost left in a normal build. A program without contracts parses no slower than before: 4.39 to
4.40 ms against 4.48 to 4.59 ms, the median of lex and parse in three alternating runs of
`cargo bench --bench parse` (100,000 lines; 2026-12-21, Apple M3 Max, 1-minute load 11 to 13), so the difference
is noise. A syntax error in a contract fails every build; a type error
in one fails `rok test`, `rok lsp` and `rok verify`, as one in a test does. The alternative, type-checking contracts in
`rok build` too, finds a renamed field sooner but makes builds slower with every contract, and #18 asks
for a normal build whose time and output don't change.

Code with checks is another artifact than code without. For a function that has a contract, "checked" must be part
of the artifact's name in the cache; one without a contract has the same code in both.

## The hash, and what an edit costs

The issue puts the contract in the hash of the definition's signature. That is right for whoever relies on it:
`rok verify` proves a caller from its callees' contracts. A normal build doesn't rely on it.

**Today** (`src/query/queries.rs`) the signature is every token before the body, so clauses are in it with no
change there. Once a caller's type check reads its callees' signatures, an edit to a contract would type-check
every caller again. Their results come out the same, so nothing after that runs, but the work
grows with the number of callers, in a build that then drops the contract.

**Recommended,** for #5, when signatures become types: two queries, and a hash over both.

| Part | Holds | Read by |
|---|---|---|
| `signature` | parameters, return type, `needs`, `fails` | every caller's type check |
| `contract` | the `requires` and `ensures` clauses | the function's own checks in `rok test`, `rok verify` for it and its callers, `rok lsp` |

The definition's published signature hash covers both parts, as the issue asks. Editing a contract then costs:

- **A normal build:** the edited definition is parsed and checked again, as after any edit in it, and its code comes
  out the same. No caller is touched.
- **`rok test`:** that function is compiled again, not its callers, and the tests that reach it run again.
- **`rok verify`:** that function and its direct callers are proved again.

## Layout, for `rok fmt`

Each clause goes on a line of its own, one level deeper than `fn`, even if everything would fit on one line. The `{` then
gets its own line at the level of `fn`, as it does after any header whose last line is indented (docs/fmt.md), and
an empty body is `{}` there. `needs` and `fails` stay on the signature's line. A condition that is too wide
breaks before its operators, one level deeper than its clause. The examples above are laid out this way.

**`rok fmt` doesn't do this yet.** It treats clauses as part of the signature's line, `fn f(a: i64) requires a > 0 {`,
and breaks a longer one at whichever operator comes last. That keeps every token and comment and is a fixed point,
which its property tests check on generated contracts, so nothing is lost. But it undoes the layout above, and a
block inside a condition can leave a line that is too long. It has to learn the layout before contracts are used.

## Alternatives

| Question | Recommended | Others, and why not |
|---|---|---|
| Where the clauses go | after the signature | Attributes above it (`#[requires(…)]`, as Kani and Rust's own experiment): apart from the types they talk about, and rok has no attributes. Calls at the start of the body (.NET's Code Contracts): hides a promise to callers in the part callers don't read. |
| Several conditions | one a clause, repeated | A comma list (Verus): shorter, but there are then two ways to write it, and a clause is no longer one line in a diff. `&&` still works; a failure then names the whole condition. |
| The result | `result` | A named return, such as `-> (r: i64)` (Verus; Dafny's is alike): reads well, but gives every signature a second form. A closure, `ensures \|r\| r > 0` (Rust's experiment, Kani): noise in every clause. `result` is what Creusot and Prusti use. |
| The value at entry | `old(e)` | `e@pre` (OCL): new punctuation. `ghost let` before the clauses: more to learn. `old` is what Eiffel, Dafny, Verus, Prusti and Kani use. |
| A by-value parameter in `ensures` | the value passed in | Its last value: exposes a local to callers, and `ensures result > n` would change meaning when the body changes `n`. |
| Words | only at a clause's place | Keywords: nothing gained in the grammar, and four good names lost. |

## For the owner

1. **One condition a clause,** `requires` before `ensures`, after `needs` and `fails`. Recommended: yes. Built this
   way, since an error can be allowed later but not the other way round.
2. **`result` and `old(…)`,** and a by-value parameter in an `ensures` means what the caller passed.
   Recommended: yes. Nothing is built that depends on it.
3. **A type error in a contract doesn't fail `rok build`,** only `rok test`, `rok lsp` and `rok verify`.
   Recommended: yes, as for tests.
4. **An edited contract doesn't check callers again in a normal build:** two queries, one published hash.
   Recommended: yes.
5. **Contracts are off while a condition is evaluated,** as in Eiffel. Recommended: yes.
