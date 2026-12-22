# rok: macros

Goal 14 of [design.md](design.md): hygienic pattern macros that match and produce typed syntax trees, pure, cached,
formatted, and shown by `rok expand` (#30). This page has the form the owner chose on 2026-12-21 beside the two others,
what is still open, and the engine that exists.

What exists is the engine, `src/macros/`: it matches, expands, keeps names apart and says where everything came
from. The language has no macros yet: no grammar, no `rok expand`, no query. Only the tests and a benchmark use it.

## The form

A macro looks like a function over pieces of code. Its signature says what kind of syntax each piece is and what the
macro makes. A call has a `!`.

```text
macro assert(cond: expr) -> stmts {
    if !$cond { stop(); }
}

assert!(total == 10);
```

The owner chose this form: typed parts, and a call with `!`. Decided too, on 2026-12-22: a `$` before a piece in the body; only ordinary rok code in a
call; a macro defines only names that are written in its call; and a `break` or `continue` that a call and a template would share is an error for now.
What follows from here on is a proposal, unless it says decided.

### The two others

The same macro as **a function from syntax to syntax**, which takes its argument apart with rok's `when`, and as **an
ordinary compile-time function** that is given syntax:

```text
macro assert(call: syntax) -> syntax {
    when call {
        `($cond: expr)` -> `if !$cond { stop(); }`
        `($cond: expr, $code: expr)` -> `if !$cond { exit($code); }`
    }
}

const fn assert(cond: Expr) -> Stmts {
    quote { if !cond { stop(); } }
}
```

| | Typed parts (chosen) | A function with `when` | A compile-time function |
|---|---|---|---|
| The signature says what goes in and comes out, as goal 13 asks | yes | no: `syntax -> syntax` | yes |
| New notation | `macro`, `$x`, `$( … )*` | `macro`, `$x`, quotes. `when` and `->` are rok's | `quote`. No `$`: whether `cond` is a piece depends on the signature |
| Several forms of one macro | several signatures of a name (open) | the cases of one `when`: the shortest of the three | several functions of a name, which rok doesn't have |
| Code between the call and the result | not in it: a compile-time function, called from the template (#31) | anywhere in the body | anywhere in the body |
| Waits for the interpreter (#16) | no, but a macro that calls such a function does | yes | yes |
| A reader sees at the call that it is a macro | yes, by the `!` | yes, with the same `!` | no: it looks like any function |
| In the engine | patterns, templates, hygiene, places | those, and quotes as values of running code | hygiene and places; no patterns |

The two others are strongest where a macro computes, such as a table from a list, and they make one feature of macros
and compile-time functions. The chosen form is strongest where a macro is only a shape, which can work before there
is an interpreter. The engine can fill in a pattern and a template, and that is what the chosen form needs; for the
others it would be one part of several.

### Its parts

- **Kinds of pieces:** `expr` (decided), and `type`, `name`, `stmt` and `item`.
- **What it makes:** `stmts` (decided), in place of a statement that is only the call; `expr`, wherever a call can be;
  and `items`, between items.

The rest of the notation is **open**. This is the proposal, with a derive and a builder. `Check` stands for any trait;
`==` and printing need no derive, since structs have them by themselves ([design.md](design.md)):

```text
macro Check(struct $T { $($field: $F),* }) -> items {
    impl Check for $T {
        fn check(&self) -> bool {
            $( if !self.$field.check() { return false; } )*
            true
        }
    }
}

macro build(T: name, { $($field:name = $value:expr;)* }) -> expr {
    $T { $($field: $value),* }
}

#[derive(Check)]
struct Point { x: i64, y: i64 }

let p = build!(Point, { x = 1; y = 2; });
```

- **`$` before a piece in the body** (decided). Without it, whether `cond` is a piece or a variable depends on the signature.
- **`$( … )*` for a list,** with its separator before the `*`, as in Rust.
- **A pattern as a parameter,** where a piece has a shape: a struct, or a block of assignments.
- **`#[derive(…)]`,** or another way to give an item to a macro.
- **Several forms of one macro,** such as an `assert` with a message: several macros of the same name, tried in order.

The engine has what all of these need: pieces with kinds, lists in lists, and several rules for a name. `impl` and
`self` aren't in rok yet. Code that runs inside a macro is not in the engine, and comes with compile-time functions
(#31).

## What others get wrong

| | For tools | For compile time |
|---|---|---|
| Rust `macro_rules!` [M1] | A call's content is loose tokens, which needn't be Rust: an editor can't format it, and guesses at completion inside it. An expression passed on to a second macro is opaque there: `$l:expr` no longer matches `3`. (`ident`, `lifetime` and `tt` still match.) Only locals and labels are hygienic; a function is looked up at the call. A macro defines any name, so name resolution has to expand first, to a fixed point. | Tokens are parsed again in each expansion. Parsing without lookahead makes tricks such as eating one token per recursion common, which are quadratic. Procedural macros are programs built first and run again on every build [R4]. |
| Swift [M2, M3] | The best of the four: arguments are type checked before expansion, and an attached macro declares the names it makes. But it may declare `arbitrary`, and then lookup in that scope has to expand it. Names made by a macro aren't hygienic: `makeUniqueName` has to be called by hand. | A macro is a separate program linked to the parser library, swift-syntax, which each project had to build first. In 2023 a user reported 20 s more for a debug build and over 4 minutes for a release build (**claim**, [M4]). Since Swift 6.2 its package manager can use a prebuilt one, which removes that step [M7]. The macro itself is still built and run as a program. |
| Racket `syntax-parse` [M5] | The best errors: syntax classes name what was expected, and the error of the rule that got furthest is shown. But any macro can change what the rest of a module means, so nothing is known without running them all. | Expansion is running arbitrary code, module by module, and a new language is a feature. |
| Zig `comptime` [M6] | No macros, so nothing to expand, but also nothing to show: what a type made by `comptime` holds is known only by evaluating it. A container level variable is analyzed only once something uses it, so an error in one that nothing uses stays unseen. | The evaluator runs in semantic analysis, and a loop is stopped by a quota of 1,000 backwards branches that code raises for itself. |

What rok takes: from Swift, names known from outside; from Racket, kinds for holes, and the furthest error; from
Zig, compile-time functions for what isn't a pattern. What it leaves out: tokens, and separate programs.

## To settle early

These touch the parser, the query core and the checker. What isn't marked as decided is **open** until the owner
decides. The engine takes the strict answer to 1 and 3, because it can be relaxed later without breaking a program. It
doesn't have 2 yet: there, a call looks like a function's.

### 1. When macros expand, and which names they may define

**Decided: a macro defines only names that are written in its call.** Then a file's names are known from its text and
the macros' signatures, and no body has to be expanded to resolve a name in another definition.

- *In a body.* A call in a function is expanded by a query of that function, between parsing it and resolving it. It
  can't change what any other definition sees: a parameter keeps its name (below), and the engine refuses a call
  outside a function's body, such as in the length of an array in a signature or a struct, or in a contract. So
  `signature` needs no expansion, and an edit in a macro's template runs again only the bodies that call it.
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

- **What is in a call parses as ordinary rok** (decided). The arguments are expressions, blocks, types or items, in rok's own
  grammar, before anyone knows which macro it is. So the tree is complete without the macro, `rok fmt` formats
  a call like any other code, and a missing bracket is one error in one item. This gives up languages inside macros,
  such as SQL or HTML without quotes. Those come from libraries that read an `f"…"` ([text-libraries.md](text-libraries.md)).
- **A call has a mark of its own**, the `!` of `name!( … )` (decided). Without one, `assert(x)` is a macro or a function
  depending on names in other files. The parser would still work, but each body would need the names of all
  macros before resolution starts, and adding a macro named `max` would change what every `max(a, b)` means.

What this asks of `src/syntax`: a rule for items inside a call. A block given to a macro may not hold `fn` or `struct`,
or a cut could land there: the same check as for nested functions. A template that holds items has them in
braces, inside a `macro` item, so **a line that starts with the word `macro` must be a third place to cut at, and a line in it that starts with `fn` a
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
- **A parameter keeps its name.** Calls may name it (#118), and it is part of the signature's hash. So if a template uses
  a function `log` inside a function with a parameter `log`, there is no name left for the function, and that is an error
  at the template's `log` that asks to rename the parameter. Any other variable gets a new name instead. Once a
  path can name something outside, the expansion can use that and the error can go.
- Field names, and names of types and items, aren't local variables and have no hygiene.
- **Names in `f"{x}"`** are to be variables and pieces like any other. For that each value has to be ordinary tokens and
  nodes, with places of their own, and the text around it tokens of a kind that isn't `Str`. The lexer doesn't have such
  strings yet (#103).

**`break`, `continue` and `return`:** a template's `return` leaves the caller's function, which an assert or `?`
wants. A `break` or `continue` that a call and a template would share is an error for now (decided), as in the engine: a caller's in a loop the
template wrote, or a template's in the caller's loop. Rust lets the caller's leave the template's loop, and
`repeat!(3, { if done { break; } })` may be what people want. It can be allowed later, not taken back.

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
  uses its name for something outside, such as a function, and a parameter never.
- **Every token and node knows where it was written:** the program or a template, the span there, and the calls on
  the way. Parentheses that were added have the place of what is in them. After `rok fmt` too: the nodes keep their ids,
  and a comma it adds has the place of the token before. The debugger needs exactly this map, once
  MIR refers to nodes.
- **Limits.** 128 expansions that templates wrote, one from another. For all the calls of one definition together,
  1,048,576 tokens and 16,777,216 bytes of text. Every expansion counts, also one that is then expanded again, and what
  is outside the calls doesn't. The numbers are proposals.
- **Time** grows with what the expansions write. A call is expanded where it stands, so what is around it is gone
  through once, however many expansions follow in it. A piece in ten calls, one inside the other, is written ten times,
  because each macro may look into its argument. Measured in
  [bench](../bench/README.md): 0.15 to 0.22 µs for each token that comes out, for 82 thousand tokens and for 4.9 million.
- **A call that fails stays in the tree** and the others are expanded, so an editor still sees the rest. Past a limit,
  the calls after it in that definition stay too, under the one error. Where the result has no right text, such as a
  function hidden by a parameter, the whole definition isn't expanded. The errors of the calls in it are still reported.
- **A statement stays one.** An `if` with an `else` that ends the block it is given in is a statement to a `stmt` piece.
  Where it would become the value of the block it is put in, it gets a `;`. So do a block and a `loop`.
- **Comments** aren't in the text the engine makes, those outside the calls neither.

## Caching

Goal 14 proposes a cache for each call site. What a call becomes is kept as a recipe: which pieces of the call go where in
the template. Its key is a BLAKE3 hash of the macro and of the call's tokens and tree, without its position,
spacing or marks. So moving a function or formatting it expands nothing again. New names and parentheses depend on
what is around the call, and are done after.

**Measured: for a pattern macro this saves little.** 10,000 calls in 2,500 functions ([bench](../bench/README.md)):

| For each call | Time |
|---|---|
| Match it and fill in the template, no cache | 1.1 µs |
| Take it from the cache | 0.8 µs |
| The same, not in the cache yet: look, expand and keep | 1.7 to 1.8 µs |
| All of the expansion, with names, parentheses, text and tree, no cache | 3.2 to 3.3 µs |
| The same, every call from the cache | 2.8 to 3.0 µs |

Hashing the call to look it up takes most of what matching it does, and the first build pays half as much again. What
pays is the level above: expansion as a **query of the definition**, keyed like `def_parse`. A function that didn't
change then costs nothing, instead of 2.8 to 3.0 µs a call. All 10,000 calls again, from nothing, are 32 to 33 ms.

**Proposed, and open:** pattern macros are cached by definition only, and the cache by call is used where a template runs
code in the interpreter (#31), which costs more than a hash. "An unchanged call is never expanded again" then holds
for calls in unchanged definitions, and in a changed one for the expensive calls. The engine has both ways: the cache is
an argument that can be left out.

## Tests

`src/macros/tests.rs` has one test for each behavior, and `src/macros/tests/props.rs` random ones from fixed seeds:

- any expression in any hole of any template, called anywhere, gives the tree that putting trees into trees gives, and
  formats, with the same nodes at the same places, or is refused if it is outside a body;
- `id(e)` in place of any expressions, inside each other too, gives the program back token for token: no parentheses
  too many and no new name;
- a key that differs for each part of a call; 128 expansions deep and not 129; and each limit with its own message;
- programs and macros over three names, compared with the same ones in which every name was first renamed by who wrote
  it, so that none can clash: every name has to mean the same variable or the same thing outside;
- matching against a slow matcher that tries every length of every repetition;
- macros without an end, or with a result that doubles, are errors; damaged programs never panic.

## Next

The pull requests that finish #30, in order:

1. **The grammar** in `src/syntax`: the `macro` item, calls with `!`, and pieces with `$`, once the open notation above
   is settled. With it, the new place to cut a file for parallel parsing, and `rok fmt` for all three. `Macro::new`
   then reads a `macro` item instead of two texts with `/*each*/`.
2. **Expansion as a query** of a definition, between parsing and name resolution (`def_parse` and `resolve`), and after
   it the phase that adds rows for the names of items.
3. **`rok expand`** and its MCP tool: the formatted expansion of a definition or of one call.
4. **Errors and the debugger.** Every later error in expanded code is shown at the call, with the template's line and
   the calls between. The debugger steps into a template through the same map. An assert that shows its condition
   needs a way to write a piece's own text.
5. **Macros that run code,** through the engine for compile-time functions (#31), with the cache for each call.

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
| M7 | Swift blog, "Swift 6.2 Released", https://www.swift.org/blog/swift-6.2-released/ |
