# Property and model tests

`rok test` will run tests that say what must hold for every value (#17). It isn't built yet: `src/testing/` holds
the part that needs no compiled program, an engine that finds a failing case, shrinks it and saves it. The model for it is tear [O10] in [inspiration.md](inspiration.md): the ideas, not its code.

The owner decided on 2026-12-21:

- **`property` is a keyword of its own:** `property name(…) requires …`. That `model` works the same way is our
  reading.
- **Saved failures stay in the project for good:** a readable file in `rok-failures/`, committed, kept until
  someone deletes it.
- **Each run has the same inputs, and a nightly search has others.**

**Open** marks what is still to decide.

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
- **Limits.** A tape has at most 16,384 choices and starts of groups, so a type such as `[i64; 1000000]` is reported
  as too large. Ending a group or a list is always possible: a case that fails as the tape gets full has failed.

### Shrinking

A case is simpler with fewer choices, or with as many and a lower one at the first difference. The steps, in
`shrink.rs`: empty a value, delete items (all, halves, down to one), lower a number. Where those are stuck: change
equal numbers together, change two near ones with the same sum or difference, sort a list's items, join two lists,
exchange two numbers, delete two items, and delete an item while lowering a number by one.

- **It ends.** Every accepted step is simpler, and no tape runs twice. It also stops at a number of runs and at a
  time; the report then says that a simpler case may exist. A single run of the test isn't cut short.
- **It is stable.** The same seed gives the same result, unless the time limit stops it.
- **It stays at one bug.** A step counts only if the case fails at the same place: a file and line, without values.

How good it is, measured on properties and models with a planted bug whose simplest case is known (`planted.rs`),
with 1,000 seeds each and up to 1,000 cases a seed. On an Apple M3 Max on 2026-12-21, load average 11, with
`cargo test --release planted_table -- --ignored --nocapture`:

- **The 21 bugs the steps were chosen with,** 17 properties and 4 models: 20 were found with every seed and one with
  988 of 1,000. Each one found was shrunk to the simplest case. That took 10 to 472 runs of the test at the median,
  and 968 at most. This says that the steps work, not how they do on other bugs.
- **9 bugs written afterwards,** for which no step was added or changed. They showed that quick steps could keep
  slow ones from running for ever; that was fixed, and this is the result with the fix:

| Planted bug | Found, of 1,000 | Shrunk to the simplest | Runs to shrink: median | most |
|---|---|---|---|---|
| not its own reverse | 1000 | 1000 | 19 | 88 |
| five different in lists | 1000 | 1000 | 313 | 537 |
| two small sums that wrap | 1000 | 510 | 212 | 958 |
| two that point at each other | 1000 | 154 | 180 | 636 |
| close but not equal | 1000 | 1000 | 65 | 325 |
| a product above a limit | 1000 | 732 | 102 | 198 |
| a missing value before one | 1000 | 1000 | 18 | 35 |
| a transfer to itself | 1000 | 733 | 169 | 412 |
| a cache that forgets a use | 1000 | 1000 | 254 | 415 |

Where it misses, no single step leads on. In these the result is still small: `[0, 0, 3, 2]` for `[1, 0]`,
`a = 16, b = 63` for `a = 1, b = 1001`, and `deposit(1, 1); transfer(1, 1, 1)` for the same with account 0. A number
that must leave a certain remainder can stay large: steps go by powers of two and multiples of 2 to 8, so
`a > 100 && a % 37 == 5` rarely ends at 116.

### A run

Saved failures run first, all of them, whatever the time limit is. If some still fail, the first is the result, and the
report says how many do. Otherwise new cases run until one fails, enough
passed, or the time is up.

**The inputs** come from the property's name and a seed. An ordinary run has seed 0, so its cases depend only on the
source: an unrelated change can't turn CI red, and mek can reuse the result. Only the time limit can end two runs at
different cases. The nightly search runs the same tests with another seed each night, such as the date, and saves what
it finds in the same folder: once that is committed, ordinary runs have it. The report always has the seed, which repeats
that night's cases. `rok test` needs a flag for it, and CI a scheduled job, once there is a `rok test`.

A run that tested nothing is never a pass. These have their own results:

- **Too many skipped:** `requires` threw away 10 cases for each that passed, or 100 at the start. Cases that couldn't
  be made, because they were too large, count too, and the report names them apart.
- **Out of time** before one case passed. With some passed it is a pass, and the report says how many.
- **No value:** no case passed, and the types are too large or an enum has no variants.
- **No cases** were asked for.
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

Each failure has a small text file of its own in `rok-failures/`, beside the project file. This one is
`shop.total_is_small.cc91d2e3ea85438c.txt`:

```text
rok saved failure 1
property shop::total_is_small
case prices = [1001]
failed the total is 1001
at shop.rok:3
choices ([1 (1001 0)] [0])
hash 3ea939534009ff0d
```

`choices` is what runs again, and `case` is the check on it. If the types changed so that the choices give another
case, the failure is **stale**: the case it gives now still runs, and a failure of it is a new failure, but a pass
isn't reported as fixed. A change that keeps the case, such as `i64` to `u64` here, keeps it valid.

- **Nothing is removed.** A failure that passes now stays and keeps running, as a regression test. To remove one, delete
  its file.
- **A run lists the folder once** and reads a property's files when the property runs. For 500 properties with 5,000 files
  that took 0.13 s in all, and 3.0 s when each property listed the folder (a debug build on an Apple M3 Max, 2026-12-22,
  load average 13, a test that isn't kept).
- **A damaged file is an error,** because its failure didn't run. `hash` covers `case` and `choices`, so a file that was
  cut short or edited isn't taken for one whose types changed. `failed` and `at` may be edited, and lines that start
  with `#` are comments. A whole file that is missing can't be noticed: that is how one is removed.
- **Nothing is lost when two save at once.** A file's name has a hash of its text, and rok never writes it again. So two
  runs, or two branches, write different files or the same one, and Git merges them without a conflict.
- **The same case is one failure,** also when two branches found it with the check in different lines. Both files stay,
  and it runs once. To remove it, delete both.
- **A run that is killed while it saves** leaves a file that ends in `.tmp`. It is never read, and a run that starts a
  minute later or more removes it. A newer one stays, since its run may still be saving. A run that was stopped for so
  long that its file is gone saves again.
- **File names** start differently for any two properties, also where `A` and `a` are the same name. They end in `.txt`,
  because many projects tell Git to ignore names such as `bank.o`. The start has at most 150 bytes: a longer one is cut and
  ends with a hash of the property's name, as in `=h0123456789abcdef=`. The whole name is in the file.
  Before 2026-12-22 it wasn't cut: such a file is now an error of its property, which says how the name has to start.
- **A file that someone renamed still runs,** if its name starts as the property's do and ends in `.txt`, as
  `shop.total_is_small.2.txt` or `shop.total_is_small.TXT` does. If the name says one property and the file another, it runs
  for neither: it is an error of one of them or of both, or among the files that no property gets. A damaged file is an error
  of each property that its name may mean.
- **What no property gets is named.** `Folder::unused` lists the files that belong to no property, as after a property was
  renamed; saved failures whose names don't end in `.txt`; and what can't be read, such as a folder. `rok test` must report
  them. Other files, such as a README, are the project's own.
- **No folder is no failures,** but a `rok-failures` that is a link to nothing, as when a disk isn't there, is an error.

`saved_model.rs` runs this code on a file system in memory and tries thousands of orders in which runs save, list the folder,
are killed or are stopped for a minute. `tests/testing.rs` does it with real processes.

**Open: the defaults.** `Config` has proposals: 1,000 cases, 5 s a property, 10 skips for each pass, and 10,000 runs
or 5 s to shrink.

## Syntax

On paper only: it needs the parser, and calls to functions that rok doesn't have yet, such as `len`. A parameter's
type says how its values are made, `requires` filters them, and a test fails if its value is `false` or a check in it
fails. Nothing in a test is compiled outside `rok test`.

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

- `requires` is the clause of #18, in the same place. The compiler knows a test from its first word, so a build skips
  it without looking inside.
- **`property`, `model`, `op` and `check` stay ordinary names elsewhere** (our reading). They are keywords only where
  an item, or a part of a model, starts. Only `fn` and `struct` can stand there today, so no program changes its
  meaning; `model` in particular is too common a name to take.
- The parser cuts a file into pieces at lines that start with `fn` or `struct` ([syntax.md](syntax.md)). A model
  has `op` and not `fn` inside, so no cut falls in one.

## Next

1. The parser and `rok fmt` for this syntax, and the checker's types turned into shapes.
2. `rok test` itself: the compiled property as the body, in a child process, `--json`, and the seed for the
   nightly search.
3. `requires` and `ensures` of functions as checks (#18).
4. Literals of the property and of what it calls as edge cases: `x == 123456` is out of reach for random numbers.
5. A fake clock through capabilities, and tasks run in many orders, once rok has them.
