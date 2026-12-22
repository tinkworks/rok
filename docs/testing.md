# Property and model tests

`rok test` will run tests that say what must hold for every value (#17). rok can't run programs yet, so
`src/testing/` holds the part that doesn't need that: an engine that finds a failing case, shrinks it and saves
it. The model for it is tear [O10] in [inspiration.md](inspiration.md): the ideas, not its code.

**Open** marks what the owner decides. Everything under Syntax is open.

## The engine

A `Test` is what the engine drives: "run on these choices, and say pass, fail or skip". `Property` and `Model`
are the two kinds. The body of a `Property` is a Rust closure for now; later it calls the compiled property.

- **Choices, not values** (`tape.rs`). A value is made from a sequence of choices, each a number from 0, the
  simplest, to a maximum. The engine changes only choices and makes the value again, so a shrunk value is always
  one that the type allows.
- **A group for each value.** A plain sequence has a weakness: remove one choice and all later ones mean
  something else. Here a value reads only its own group. What it leaves is dropped, and what is missing is 0. So
  every tape is valid, an empty group is the simplest value of any type, and an edit in one value leaves the others.
- **Edge cases** are in how a choice is picked, not in what it means: small numbers, the lowest and highest,
  those around a power of two, and numbers the case already has, for bugs that need two equal ones. The first
  case is the simplest there is. Lists grow with the case's number, to 64 items at most.
- **Limits.** A tape has at most 16,384 entries, so a type such as `[i64; 1000000]` is reported as too large.

### Shrinking

A case is simpler with fewer choices, or with as many and a lower one at the first difference. The steps, in
`shrink.rs`: empty a value, delete items (all, halves, down to one), lower a number. Where those are stuck: change
equal numbers together, change two near ones with the same sum or difference, sort a list's items, join two lists,
exchange two numbers, delete two items, and delete an item while lowering a number by one.

- **It ends.** Every accepted step is simpler, and no tape runs twice. It also stops at a number of runs and at a
  time; the report then says that a simpler case may exist.
- **It is stable.** The same seed gives the same result, unless the time limit stops it.
- **It stays at one bug.** A step counts only if the case fails at the same place: a file and line, without values.

How good it is, measured on properties and models with a planted bug whose simplest case is known (`planted.rs`),
with 1,000 seeds each and up to 1,000 cases a seed. On an Apple M3 Max on 2026-12-21, load average 11, with
`cargo test --release planted_table -- --ignored --nocapture`:

- **The 21 bugs the steps were chosen with,** 17 properties and 4 models: 20 were found with every seed and one with
  992 of 1,000. Each one found was shrunk to the simplest case. That took 10 to 458 runs of the test at the median,
  and 971 at most. This says that the steps work, not how they do on other bugs.
- **9 bugs written afterwards,** for which no step was added or changed. They showed that quick steps could keep
  slow ones from running for ever; that was fixed, and this is the result with the fix:

| Planted bug | Found, of 1,000 | Shrunk to the simplest | Runs to shrink: median | most |
|---|---|---|---|---|
| not its own reverse | 1000 | 1000 | 18 | 83 |
| five different in lists | 1000 | 1000 | 315 | 530 |
| two small sums that wrap | 1000 | 513 | 218 | 4097 |
| two that point at each other | 1000 | 170 | 174 | 636 |
| close but not equal | 1000 | 1000 | 65 | 325 |
| a product above a limit | 1000 | 706 | 107 | 198 |
| a missing value before one | 1000 | 1000 | 18 | 38 |
| a transfer to itself | 1000 | 731 | 165 | 377 |
| a cache that forgets a use | 1000 | 1000 | 259 | 402 |

Where it misses, no single step leads on. The result is still small: `[0, 0, 3, 2]` for `[1, 0]`, `a = 11, b = 91` for
`a = 1, b = 1001`, and `deposit(1, 1); transfer(1, 1, 1)` for the same with account 0.

### A run

Saved failures run first. If one still fails, that is the result. Otherwise new cases run until one fails, enough
passed, or the time is up. The report always has the seed; the same seed gives the same cases.

A run that tested nothing is never a pass. These have their own results:

- **Too many skipped:** `requires` threw away 10 cases for each that passed, or 100 at the start.
- **Out of time** before one case passed. With some passed it is a pass, and the report says how many.
- **No value:** the types are too large, or an enum has no variants.
- **Flaky:** the failing case did something else when it ran again.

A case that hangs or crashes is for whoever runs it: a panic aborts in rok, so `rok test` runs cases in a child
process, and reports a crash or a timeout as a failure with its own place.

### Types

`shape.rs` has its own small description of a type, so the engine doesn't depend on `src/check`. Filling it is one
function over the checker's types, in the lane that has both:

| rok | Shape | Simplest |
|---|---|---|
| `bool` | `Bool` | `false` |
| `i64`, `u64`; 8, 16 and 32 bits later | `Int`, from the scalar's kind and bits | 0, then by distance from 0 |
| a struct | `Struct`: its name, and its fields in the order they are declared | every field's simplest |
| `[T; N]` | `Array`, with `N` as checked | every item's simplest |
| `[T]`, `&[T]`, `&mut [T]` | `Slice` | `[]` |
| `&T`, `&mut T` | the shape of `T`; the test owns the value | that of `T` |
| an enum, `Option` | `Enum`: its variants as declared, but `None` first | the first variant |

Not built, and how they fit:

- **Floats:** whole numbers first, by distance from 0, then fractions, then infinities and NaN.
- **Strings:** a list of characters, with `a` as the simplest and edge cases such as quotes, `\0` and text of
  several bytes a character.
- **Types that contain themselves,** once there is `Box`: a shape names another by index, and depth has a limit.
- **Types with rules of their own,** such as a sorted list: a function that makes one, used in place of the shape.

### Models

A model test runs a list of operations on the real thing and on a simple reference, and compares them after each
one. An operation whose `requires` doesn't hold is left out, and the case goes on. Shrinking removes operations as
it removes items of any list. A failing case reads `push(0); push(1); get(1)`.

### Saved failures

One text file for each property:

```text
rok saved failures 1
property shop::total_is_small

case prices = [1001]
failed the total is 1001
at shop.rok:3
seed 0
choices ([1 (1001 0)] [0])
```

`choices` is what runs again, and `case` is the check on it. If the types changed so that the choices give another
case, the entry is **stale**: the case it gives now still runs, and a failure of it is a new failure, but a pass
isn't reported as fixed. A change that keeps the case, such as `i64` to `u64` here, keeps the entry valid.

A failure that passes now stays in the file and keeps running. A file that can't be read is an error, because its
failures didn't run. File names are different for any two properties, also where `A` and `a` are the same name.

**Open: where the files are.**

1. **`rok-failures/` beside the project file, in Git** (recommended). A colleague and CI replay what one person
   found, and a fixed bug stays tested. It adds files to commits.
2. In the build folder, ignored by Git. Nothing to commit, but each worktree and CI starts without them.
3. In the shared cache. All worktrees of one machine have them, but the cache is swept, and CI has none.

**Open: whether a fixed failure is removed.** Recommended: it stays until someone deletes it, as a regression test.

**Open: the defaults.** `Config` has proposals: 1,000 cases, 5 s a property, 10 skips for each pass, and 10,000 runs
or 5 s to shrink.

**Open: the seed.** Recommended: made from the property's name, so that a run depends only on the source and mek
can reuse its result, with `--seed random` for a search. A new seed each time finds more over the weeks, but an
unrelated change can then turn CI red.

## Syntax

Two alternatives, on paper only. In both, a parameter's type says how its values are made, `requires` filters
them, and a test fails if its value is `false` or a check in it fails. Nothing in a test is compiled outside
`rok test`. Both need calls to functions that rok doesn't have yet, such as `len`.

### A: `property` and `model` are items (recommended)

```rust
property division_and_rest(a: i64, b: i64)
    requires b != 0 && !(b == -1 && a < -9223372036854775807)
{
    a / b * b + a % b == a
}

model queue_is_a_list {
    real: Queue = queue_new();
    reference: List = list_new();

    op push(x: i64) requires reference.len < 4 {
        queue_push(&mut real, x);
        list_push(&mut reference, x);
    }

    op pop() requires reference.len > 0 {
        queue_pop(&mut real) == list_pop_front(&mut reference)
    }

    check { real.len == reference.len }
}
```

The fields are made anew for each case. `check` runs after every operation, and an `op` without a value only has to
get through.

- **For:** it reads as what it is, and there is one way to write it. `requires` is the clause of #18, in the same
  place. The compiler knows a test from its first word, so a build skips it without looking inside.
- **Against:** new syntax for the parser, `rok fmt` and editors.
- **`property`, `model`, `op` and `check` stay ordinary names elsewhere.** They mean this only where an item, or a
  part of a model, starts. Only `fn` and `struct` can stand there today, so no program changes its meaning; `model` in
  particular is too common a name to take.
- The parser cuts a file into pieces at lines that start with `fn` or `struct` ([syntax.md](syntax.md)). A model
  has `op` and not `fn` inside, so no cut falls in one.

### B: marked functions

```rust
#[property]
fn division_and_rest(a: i64, b: i64) -> bool
    requires b != 0 && !(b == -1 && a < -9223372036854775807)
{
    a / b * b + a % b == a
}

#[model]
struct QueueIsAList { real: Queue, reference: List }

#[start(QueueIsAList)]
fn start() -> QueueIsAList { QueueIsAList { real: queue_new(), reference: list_new() } }

#[op(QueueIsAList)]
fn push(m: &mut QueueIsAList, x: i64) -> bool requires m.reference.len < 4 {
    queue_push(&mut m.real, x);
    list_push(&mut m.reference, x);
    true
}
```

- **For:** familiar from Rust and tear. A test is a function, so tools that know functions know tests, and one test
  can call another.
- **Against:** rok has no attributes, so this adds a general feature for one use. A model is spread over functions
  that only a name ties together, and a misspelled one is an operation that silently never runs.

**Recommendation: A.** The owner asked for tests the compiler understands and for one way to write things, and a model
is much shorter in A. If attributes come for another reason, B's `property` is still not needed.

## Next

1. The parser and `rok fmt` for the chosen syntax, and the checker's types turned into shapes.
2. `rok test` itself: the compiled property as the body, in a child process, and `--seed` and `--json`.
3. `requires` and `ensures` of functions as checks (#18).
4. Literals of the property and of what it calls as edge cases: `x == 123456` is out of reach for random numbers.
5. A fake clock through capabilities, and tasks run in many orders, once rok has them.
