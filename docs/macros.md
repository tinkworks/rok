# rok: macros

Goal 14 of [design.md](design.md): hygienic pattern macros that match and produce typed syntax trees, pure,
cached, formatted, and shown by `rok expand` (#30). This page has the ways a macro could be written, which are
**the owner's to choose**, the decisions other parts of the compiler wait for, and the engine that exists.

What exists is the engine, `src/macros/`: it matches, expands, keeps names apart and says where everything came
from. The language has no macros yet: no grammar, no `rok expand`, no query. Only the tests and a benchmark use it.

## How a macro could look

Three macros in each form: an assert, equality derived for a struct, and a builder. `Eq`, `impl` and closures aren't
in rok yet, and stand here for what they will be.

### A. Rules written as code (recommended)

A macro has a signature like a function's, with the kind of syntax each hole takes. The body is rok with `$` before
each hole. `$( … )*` repeats. A call has a `!`, a derive is an attribute.

```text
macro assert(cond: expr) -> stmts {
    if !$cond { panic(source($cond)); }
}

macro derive Eq(struct $T { $($field: $F),* }) -> items {
    impl Eq for $T {
        fn eq(a: &$T, b: &$T) -> bool {
            $( if a.$field != b.$field { return false; } )*
            true
        }
    }
}

macro build(T: name, { $($field:name = $value:expr;)* }) -> expr {
    $T { $($field: $value),* }
}

assert!(x > 1);

#[derive(Eq)]
struct Point { x: i64, y: i64 }

let p = build!(Point, { x = 1; y = 2; });
```

- **For:** reads at once to a Rust programmer (later goal 4). The kinds are in the signature, as rok asks of every
  signature (goal 13). One look at a call says that it is a macro.
- **Against:** `$` and `$( … )*` are a second notation inside rok. A macro with several forms needs several
  signatures of the same name.

### B. `match` over syntax

A macro is a function from syntax to syntax. Patterns and results are quoted.

```text
macro assert(call: syntax) -> syntax {
    match call {
        '(($cond:expr)) => '{ if !$cond { panic(source($cond)); } },
        '(($cond:expr, $why:expr)) => '{ if !$cond { panic($why); } },
    }
}

macro Eq(item: syntax) -> syntax {
    match item {
        '{ struct $T:name { $($field:name: $F:type),* } } => '{ impl Eq for $T { … } },
    }
}
```

- **For:** several forms are the arms of one `match`, and ordinary code can stand between the pattern and the result,
  which makes it one feature with compile-time functions (#31).
- **Against:** the signature says nothing: `syntax -> syntax`. What a macro takes and makes is known only from its
  body. Expanding one needs the interpreter (#16), so macros would wait for it and cost more. Quotes are new too.

### C. Ordinary functions with a kind of parameter

No new form at all: a compile-time function whose parameters are syntax, called without a mark.

```text
const fn assert(cond: Expr) -> Stmts {
    quote { if !cond { panic(source(cond)); } }
}

const fn derive_eq(T: Struct) -> Items {
    quote { fn eq(a: &T, b: &T) -> bool { each f in T.fields { if a.f != b.f { return false; } } true } }
}

assert(x > 1);
derive_eq(Point);
```

- **For:** the smallest language, close to Zig's. No `$`.
- **Against:** a call doesn't show that it is a macro, so a reader, an LLM and the parser can't tell that `x > 1`
  may not run, or run twice. In `quote`, `cond` is a hole because of a declaration far away. Finding the calls needs
  name resolution, which is what the next section wants to avoid.

**Recommendation: A**, with B's several arms if they turn out to be needed: `macro assert { (cond: expr) -> stmts { … }
(cond: expr, why: expr) -> stmts { … } }`. The engine takes any number of rules, and nothing in it depends on the
choice. Computing in a macro is then #31's: a compile-time function called from the template.

## What others get wrong

| | For tools | For compile time |
|---|---|---|
| Rust `macro_rules!` [M1] | A call's content is loose tokens, which needn't be Rust: an editor can't format it, and guesses at completion inside it. A fragment passed on to a second macro is opaque there: `$l:expr` no longer matches `3`. Only locals and labels are hygienic; a function is looked up at the call. A macro defines any name, so name resolution has to expand first, to a fixed point. | Tokens are parsed again in each expansion. Parsing without lookahead makes tricks such as eating one token per recursion common, which are quadratic. Procedural macros are programs built first and run again on every build [R4]. |
| Swift [M2, M3] | The best of the four: arguments are type checked before expansion, and an attached macro declares the names it makes. But it may declare `arbitrary`, and then lookup in that scope has to expand it. Names made by a macro aren't hygienic: `makeUniqueName` has to be called by hand. | A macro is a separate program linked to the parser library, swift-syntax. One user reports 20 s more for a debug build and over 4 minutes for a release build (**claim**, [M4]). |
| Racket `syntax-parse` [M5] | The best errors: syntax classes name what was expected, and the error of the rule that got furthest is shown. But any macro can change what the rest of a module means, so nothing is known without running them all. | Expansion is running arbitrary code, module by module, and a new language is a feature. |
| Zig `comptime` [M6] | No macros, so nothing to expand, but also nothing to show: what a type made by `comptime` holds is known only by evaluating it. Function bodies that nothing uses are only parsed, so an editor finds fewer errors. | The evaluator runs in semantic analysis, and a loop is stopped by a quota of 1,000 backwards branches that code raises for itself. |

What rok takes: from Swift, names known from outside; from Racket, kinds for holes, and the furthest error; from
Zig, compile-time functions for what isn't a pattern. What it leaves out: tokens, and separate programs.

## To settle early

These touch the parser, the query core and the checker, and each is **open** until the owner decides. The engine takes
the strict answer to each, because it can be relaxed later without breaking a program.

### 1. When macros expand, and which names they may define

**Proposed: a macro defines only names that are written in its call.** Then a file's names are known from its text and
the macros' signatures, and no body has to be expanded to resolve a name in another definition.

- *In a body.* A call in a function is expanded by a query of that function, between parsing it and resolving it. It
  can't change what any other definition sees. `signature` never reads it, so an edit in a macro's template runs again
  only the bodies that call it.
- *Between items.* A derive makes items. The query core makes keys only in a sync ([query.md](query.md)), so these are
  a phase: parse, find the calls between items, match them, add rows for the names, go on. Because a name comes from the
  call, matching the pattern is enough to know it, and the new item's body is expanded only if something asks. The
  engine refuses a macro whose template names an item itself.
- *No rounds.* Rust expands and resolves until nothing changes, because a macro can define a macro or an import. Here
  a macro can't make a macro, so one phase is enough. If a derive's result needs another derive, that is one more
  phase and one more barrier for each level.

What it costs: no `helper` functions that a macro makes for itself, and no names glued from others (`Point` to
`PointBuilder`): the call has to say `PointBuilder`. A trait `impl` has no name, so derives don't need any.

The alternative is Swift's: the signature lists patterns of names (`names: $T + Builder`). It can be added later.
Any name at all, Rust's way, makes every lookup that fails wait for every macro in scope: **not recommended**.

### 2. How a call is recognized without expanding anything

The parser may use nothing but the text: it runs on several threads, on pieces cut at lines that start with `fn` or
`struct` ([syntax.md](syntax.md)). Two rules keep that:

- **What is in a call parses as ordinary rok.** The arguments are expressions, blocks, types or items, in rok's own
  grammar, before anyone knows which macro it is. So the tree is complete without the macro, `rok fmt` formats
  a call like any other code, and a missing bracket is one error in one item. This gives up languages inside macros,
  such as SQL or HTML without quotes.
- **A call has a mark of its own**, such as form A's `name!( … )`. Without one, `assert(x)` is a macro or a function
  depending on names in other files. The parser would still work, but each body would need the names of all
  macros before resolution starts, and adding a macro named `max` would change what every `max(a, b)` means.

What this asks of `src/syntax`: a rule for items inside a call. A block given to a macro may not hold `fn` or `struct`,
or a cut could land there: the same check as for nested functions. A template that holds items has them in
braces, inside a `macro` item, so **`macro` must be a third keyword to cut at, and a line in it that starts with `fn` a
bad cut**. The piece before such a cut ends in an open `macro`, which its parser knows, as it does for an open comment.

### 3. Hygiene, with shadowing

rok shadows as Rust does: `let x = x + 1;` makes a second `x`. So a template's `let tmp` in the middle of a function would
silently capture the caller's `tmp` after it. **Proposed: full hygiene for local variables, and a template's other
names mean what they mean where the macro is written.**

- A variable is its text and its **mark**: 0 for the program, and a new number for each expansion, on every name its
  template wrote. What came through a hole keeps its mark. `tmp` with mark 0 and `tmp` with mark 3 are two variables,
  and shadowing works within one mark as it always does.
- One number is enough, and not a set as in Racket, because a macro can't make a macro: each name is written once.
- A name that isn't a local variable in its template is looked up outside: a function of that name is
  not hidden by a caller's variable. Until rok has modules all files share one set of names, so "where the macro is
  written" and "at the call" are the same place. With modules, the mark gives the macro, and so its module.
- A macro that should define a variable for its caller takes the name through a hole: `bind(x, 1)`.
- Field names, and names of types and items, aren't local variables and have no hygiene.

Not covered, and **open**: `break`, `continue` and `return`. A template's `return` leaves the caller's function, which an
assert or `?` wants. A caller's `break` inside a loop that the template wrote leaves the template's loop, as in Rust. An
error would be safer, but `repeat(3, { if done { break; } })` may be what people want.

## The engine

```text
Macro::new(name, makes, rules)          a macro, or what is wrong with it
Macros::expand(tree, text, items, cache)       the calls in some items, replaced
Macros::expand_items(name, tree, text, items, cache)   items given to a derive
Expanded                                a text, its Tree, the errors, and where each node was written
```

- **A macro is checked once, by itself.** Until there is a grammar a rule is two pieces of ordinary rok and a list of the
  names in them that are holes: an expression, a type, a name, a statement or an item. The comment `/*each*/` before an
  element of a list repeats it. A hole in the wrong place, one that is missing, or two repetitions
  that don't belong together are errors of the macro, not of a call.
- **Matching** goes down the pattern's tree and the call's together. A list has at most one repeated element, so
  there is one way to fit, and no backtracking. Rules are tried in order. If none fits, the error is where the rule that
  got furthest stopped: `` `assert` expects an expression here, not `)` `` at the `)`.
- **Trees go into trees.** `a + b` in the hole of `$e * 2` is the product of a sum. The text gets `(a + b) * 2`, and
  parentheses only where the parser would otherwise read another tree. `finish` parses its own text and compares: if
  the tree isn't the one that was built, that is an error, never a wrong program.
- **Names that clash get new ones** in the text, `tmp_1`, so that the rest of the compiler, a debugger and a reader of
  `rok expand` need no marks. A name without a clash stays. The program's own variable is renamed only when a template
  uses its name for a function.
- **Every token and node knows where it was written:** the program or a template, the span there, and the calls on
  the way. After `rok fmt` too: the nodes keep their ids. The debugger needs exactly this map, once
  MIR refers to nodes.
- **Limits.** 128 expansions that templates wrote, one from another, and 1,048,576 tokens for one call of the program,
  those that were replaced again counted too. Both numbers are proposals.
- **A call that fails stays in the tree** and the others are expanded, so an editor still sees the rest.
- **Comments** in a call aren't in what it expands to.

## Caching

The owner asked for a cache per call site. What a call becomes is kept as a recipe: which pieces of the call go where in
the template. Its key is a BLAKE3 hash of the macro and of the call's tokens and tree, without its position,
spacing or marks. So moving a function or formatting it expands nothing again. New names and parentheses depend on
what is around the call, and are done after.

**Measured: for a pattern macro this saves little.** 10,000 calls in 2,500 functions ([bench](../bench/README.md)):

| For each call | Time |
|---|---|
| Match it and fill in the template, no cache | 1.0 µs |
| Take it from the cache | 0.8 µs |
| The same, not in the cache yet: look, expand and keep | 1.5 µs |
| All of the expansion, with names, parentheses, text and tree, no cache | 2.9 µs |
| The same, every call from the cache | 2.8 µs |

Matching is about as cheap as hashing the call to look it up, and the first build pays half as much again. What
pays is the level above: expansion as a **query of the definition**, keyed like `def_parse`. A function that didn't
change then costs nothing, instead of 2.8 µs a call. All 10,000 calls again, from nothing, are 29 ms.

**Proposed, and open:** pattern macros are cached by definition only, and the cache by call is used where a template runs
code in the interpreter (#31), which costs more than a hash. "An unchanged call is never expanded again" then holds
for calls in unchanged definitions, and in a changed one for the expensive calls. The engine has both ways: the cache is
an argument that can be left out.

## Tests

`src/macros/tests.rs` has one test for each behavior, and `src/macros/tests/props.rs` random ones from fixed seeds:

- any expression in any hole of any template, called anywhere, gives the tree that putting trees into trees gives, and
  formats, with the same nodes at the same places;
- `id(e)` in place of any expressions, inside each other too, gives the program back token for token: no parentheses
  too many and no new name;
- programs and macros over three names, compared with the same ones in which every name was first renamed by who wrote
  it, so that none can clash: every name has to mean the same variable or the same thing outside;
- matching against a slow matcher that tries every length of every repetition;
- macros without an end, or with a result that doubles, are errors; damaged programs never panic.

## Still to do for #30

- The grammar, once chosen, in `src/syntax`; then definitions read from it instead of from `Macro::new`.
- `rok expand`, and expansion as a query between `def_parse` and `resolve`, with the phase for items.
- Spans of errors from later stages, taken through the map.
- A way to write a call's own text, as `source($cond)` above, for an assert that shows its condition.
- An optional hole, holes of literals, and a choice between forms inside a pattern.

## Sources

Read on 2026-12-21. [R4] is in [inspiration.md](inspiration.md).

| Tag | Source |
|---|---|
| M1 | The Rust Reference, "Macros by example", https://doc.rust-lang.org/reference/macros-by-example.html |
| M2 | Swift Evolution SE-0382, "Expression macros", https://github.com/swiftlang/swift-evolution/blob/main/proposals/0382-expression-macros.md |
| M3 | Swift Evolution SE-0389, "Attached macros", https://github.com/swiftlang/swift-evolution/blob/main/proposals/0389-attached-macros.md |
| M4 | Swift forums, "Macro adoption concerns around SwiftSyntax", https://forums.swift.org/t/macro-adoption-concerns-around-swiftsyntax/66588 |
| M5 | Racket documentation, "Parsing syntax: introduction", https://docs.racket-lang.org/syntax/stxparse-intro.html |
| M6 | Zig 0.15.1 language reference, https://ziglang.org/documentation/0.15.1/ |
