# rok: the Lean export

`rok verify` (#19, design point 8) is to turn a rok program into a pure model in [Lean 4](https://lean-lang.org), so that
people can prove things about it, as Aeneas does for safe Rust [O11, O14]. This is its first part, a library in
`src/verify/`: from complete MIR bodies (docs/mir.md) to the text of one Lean file. The command, contracts, and the cache
by definition hash come later; so do contracts: the parser reads `requires` and `ensures` (contracts.md), lowering
drops them, and the export leaves them out.

```lean
def fib (n : i64) : M i64 := do
  if n < 2 then
    return n
  return (← (← fib (← n.sub 1)).add (← fib (← n.sub 2)))
partial_fixpoint
```

`verify::export(bodies, names)` writes the file; every function that one of the bodies calls has to be among them.
`verify::SourceNames` takes the names from the source through the queries, and the MIR text form's `Program` gives the
names of definitions alone. `verify::PRELUDE` is the Lean module `Rok`, which every exported file imports: write it as
`Rok.lean` beside them. The file's definitions are in the namespace `Model` (`verify::NAMESPACE`), so that a function
called `id` or `main`, or a struct called `List`, is the model's own; a proof opens it, or writes `Model.fib`. Something
the export doesn't cover is an `Unsupported` that names it and the function, never a model that does something else.

## Lean

The export is written for and tested with **Lean 4.37.1** (`verify::LEAN_VERSION`), the latest release on 2026-12-22,
and nothing else: no Mathlib, no Lake package. Install it under your home folder with elan:

```bash
curl -sSfL https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh -o elan-init.sh
sh elan-init.sh -y --default-toolchain leanprover/lean4:v4.37.1 --no-modify-path
```

To check a model by hand: `lean -o Rok.olean Rok.lean`, then `LEAN_PATH=. lean Model.lean`.

`scripts/pinned-lean.sh` is the other way, without elan: it downloads the release for x86-64 Linux or arm64 macOS from
GitHub into `target/tools/`, checks its SHA-256, which is in the script, and prints the path of its `lean`.

`tests/verify.rs` takes the `lean` that `ROK_LEAN` names, then looks for Lean 4.37.1 in `~/.elan/toolchains` (or
`$ELAN_HOME`), then for a `lean` on `PATH` that isn't elan's, which could download a toolchain: a test never does. Without
one it skips the part of each test that needs Lean with a message; the export and the interpreter still run. With
`ROK_LEAN` or `ROK_LEAN_RUNS=all` set, a missing Lean, or one of another version, is a failure.

**In CI** the job `rust` installs Lean with that script when the change needs it, and sets both: `[check.lean]` in
`ci-verdict.toml` lists the paths, the export, the MIR and lowering among them. A change elsewhere that changes the export
shows without Lean, since `tests/verify/model.lean` holds the whole model of the test program and a test compares the
export with it: check a new text with Lean before storing it, which makes CI check it too.

What that costs: the archive for x86-64 Linux has 661 MB, and about 3 GB unpacked. On GitHub's Linux runners elan took 9
to 20 s to download and unpack a release, 16 s for 4.37.1: the ten installs in the public log of leanprover/lean-action's
run 50979793577 of 2026-12-22 (`gh run view 50979793577 -R leanprover/lean-action --log`). rok's own step took 12 s in CI run
51081001715 of 2026-12-22. It isn't cached: it would take a good part of what GitHub keeps for a repository, and a download is as quick.

## The model

| rok | Lean |
|---|---|
| a function | a `def` in the monad `M`, in `do` notation; `partial_fixpoint` if it may call itself |
| `i8` … `u64` | `i8` … `u64`: `Word signed bits`, an `Int` and the proof that the type holds it |
| `bool`, `()` | `Bool`, `Unit` |
| a struct | a `structure` with the source's field names |
| `[T; n]`, `&[T]`, `&mut [T]` | `Vector T n`, `Array T`, `Array T` |
| a local, `x = …` | `let mut x`, `x := …` |
| `if`, `while`, `loop` | `if`; a `def f.loop0` for each loop, which runs one turn and calls itself for the next |
| `&T`, `&mut T` | the value it refers to; a `&mut` parameter's last value is given back |
| a stop | `throw` of a `Stop`, in the prelude's arithmetic |

**A stop is a result.** `M α` is `ExceptT Stop Option α`: a run gives a value, `pure v`; stops for a reason,
`throw .overflow`; or never ends, `none`. `Stop` has one case for each of the interpreter's `Why`, with the same numbers:
`overflow`, `divideByZero`, `divideOverflow`, `shift`, `conversion`, `bounds index len` and `arrayLength`. `Rok.report` writes a run in one
line, which is how the tests compare it with the interpreter.

**The integers follow a dev build,** where overflow stops (docs/mir.md, the owner's rule of 2026-12-21). `n.add 1` is
`checked_add`, and `n.wrappingAdd 1` the `wrapping_` form. Dividing by zero stops in both forms; the smallest number divided
by -1 stops with `divideOverflow` in the checked form, in every build, for `rem` as for `div`, and wraps in the
`wrapping_` form; a checked shift by an amount outside `0` to `bits - 1` stops with `shift`, and
otherwise keeps the low bits; `x.convert` stops for a value that doesn't fit, and `x.wrapTo` and `x.clampTo` don't. An index
is checked by `i.bounds (len a)`, as by the MIR's `bounds`. `alloc` stops for a negative length, or one whose elements take
2^63 bytes or more. A release build's model, where `checked_` wraps, is not made yet.

An integer is a number with its bounds, not bits: a proof about one is about `Int`, which `omega` decides. `x < y`
is `x.val < y.val` (`Word.lt_def`).

**A `&mut` is modeled by what the function gives back.** `fn bump(p: &mut Point, by: i64)` is
`def bump (p : Point) («by» : i64) : M Point`, and the call `bump(&mut q, 2)` is `let q' ← bump q 2` and `q := q'`. A
function's result is a tuple of what it returns, if not `()`, and then the last value of each `&mut` parameter, in order:
`fn add_to(a: &mut i64, by: i64) -> i64` is `: M (i64 × i64)`. Aeneas gives a `&mut` parameter's value back the same way;
a borrow that a function returns is a backward continuation there, a function from the new value of what it refers to
[O16]. The 2022 paper had a backward function for each region [O14]. In rok a reference is never returned, nor stored
past the function that made it (design.md, "Data"), so the values at the end of the call are the whole of it: one
function gives both. A `&T` is the value, which the callee can't write. A reference kept in a local is a name for its
place. `alloc_array`'s slice belongs to the local alone.

A call is given no two references that may reach the same place when one of them is `&mut`: `two(&mut y, &y)`, or
`&mut p.x` with `&p`, is an `Unsupported`, since the callee's writes through one would be missed through the other. Two
places may overlap when they are of the same local and no field tells them apart; two indexes count as the same
element. Borrow checking refuses such a call in a source (borrow.md, rules 5 and 6), so it never reaches the MIR from
there; the export refuses it for MIR that hasn't been through borrow checking, such as the text form's.

**A loop** is `def f.loop0`, numbered as the MIR text numbers loops. It takes the locals the loop uses that began
before it, and the `&mut` parameters if it may return, and runs one turn. It gives a `Flow`: `.brk n s` to leave loop
`n`, `.cont n s` to go back to the start of loop `n`, with `s` the locals the loop changes; or `.ret r` when the function
returns `r`. Its caller writes those locals back and does what the case says. A `match` on a `Flow` ends with
`| _ => unreachable`, for the cases that the loop never gives. A turn that never goes back to its start is a plain
`def`.

**A function with exits** (docs/mir.md, "Exits") gives an `f.Out`, `.ret r` or `.exit2 v`, and its call matches on it,
with each `on_exit` region as a case.

**Recursion** is `partial_fixpoint` [O13]: the definition is accepted whether it ends or not, and Lean gives its
equation, `fib n = do …`, as a theorem that `simp only [fib]` or `rw [fib]` unfold. Functions that call each other are in
one `mutual` block; those that don't call themselves are plain `def`s, which proofs unfold most easily. Lean doesn't yet
make the `partial_correctness` induction theorem for a monad built on `Option` such as `M` [O15]: a proof about a loop or a
recursion goes by induction on its own.

**Readable and the same each time.** Names are the source's. One that is a Lean keyword is written `«by»`, and so
is one that Lean reads as its own only in some places, such as `assert` at the start of a line. A test asks Lean for its
keywords and reads the others from its parser's source, so it fails when a new version has one that is missing here. A name that
the prelude or Lean uses gets a number, `len₁`, and so does a field called as a type of its struct's fields, which it would hide; a local without a source name is the MIR's, `«_3»`, and a variable that
is called `_3` is `_3₁`. A value of the MIR is
used once, so it is written where it is used, `(← n.sub 1)`, if nothing happens in between; else it gets the MIR's
number, `let «%3» : i64 ← …`. Lean runs the `(← …)` of a line from the left, the inner ones first, which is the MIR's order.
Definitions come callees first; the same bodies and names give the same text, in any order.

## What is covered

Integers of every width, `bool`, structs, fixed arrays and slices; `if`, `loop`, `while`, `break` and `continue` of any
loop around them, `return`; calls, recursion and mutual recursion; `&` and `&mut` parameters, references to locals,
fields and elements passed to calls; `alloc_array` of numbers or `bool`s; exits and `on_exit`; every way the interpreter can
stop. `tests/verify.rs` exports `fib`, `sieve`, `clamp`, a struct with a `&mut` parameter, arrays, slices, nested loops,
mutual recursion, a result with a `&mut` parameter, two `&mut` to fields that are apart, and the exits of
`tests/mir/exits.mir`, has Lean accept them, runs 853 calls on both sides with the same answers, stops included, and
checks a proof that `clamp`'s result lies between its bounds. It has Lean accept names that Lean has already, such as
`main`, `id`, `List` and `repeat`, and each word that is Lean's own only in some places, as a function, a struct, a
field, a parameter and a variable. It also runs one program under random names, most of them Lean's, the prelude's or the export's
own, and compares it with the interpreter, so that no name hides another.

## What isn't yet

Each is an `Unsupported` that says so:

- printing, and strings: the model has no output;
- vectors of numbers, generic functions and structs;
- a reference that is returned, held in a struct or an array, set more than once, or kept in a local and referring to
  an element; a reference that is made and never used; an array passed as a `&mut` slice; `alloc_array` of structs,
  whose size depends on the target;
- two references given to one call that may reach the same place, one of them `&mut`;
- `if`s and loops more than 64 deep in each other.

Not in the model, by design: running out of time or memory. The interpreter stops at its limits; the model runs on, or
never ends. A program that the interpreter stops with `Steps` or `Memory` has no counterpart.

Next: the `rok verify` command (cli.md), contracts as theorems to prove (#18; lowering drops them today, so the export
has none), a cache by definition hash, a release-build model, and induction theorems for loops.

## What is trusted

A proof about a model says something about the program only as far as these hold:

- **The prelude** (`src/verify/Rok.lean`, 192 lines) says what rok's operations do. `tests/verify.rs` runs it against the
  interpreter, on chosen and random inputs, and that is all that ties them.
- **The export** writes what the MIR does. The same comparison checks it, for the programs in the tests.
- **The MIR** is what the program means: lowering and the interpreter agree with `src/lower/eval.rs` (mir.md).
- **No borrow rule.** The export doesn't count on borrow checking (borrow.md), which MIR from the text form hasn't been
  through: a reference kept in a local is the name of its place, a callee can't write through a `&`, and a call given
  two references that may reach one place, one of them `&mut`, is refused.
- **An index that the MIR uses without `bounds`** is in bounds: `load` and `store` check it again and stop with `bounds`,
  which a right MIR never does.
- **No array has 2^64 elements** or more, so `len` is exact; each comes from `alloc`, which stops before that, or has a
  fixed length.
- **Lean**, its kernel and `partial_fixpoint`.

## Choices

How the main questions were decided, and what was compared. *Open* marks what the owner may decide otherwise.

- **Recursion and loops: `partial_fixpoint`.** `partial def` is opaque, so nothing can be proved about it; `termination_by`
  needs a proof of termination for every loop, which the export can't make; a fuel argument would make every theorem
  carry it, and confuse running out of fuel with never ending. `partial_fixpoint` [O13] accepts any definition in a monad
  built on `Option` and gives its equation.
- **Integers: an `Int` with bounds,** as the Aeneas paper did [O14], rather than Lean's `Int64` and `UInt64` or `BitVec`:
  `omega` proves linear facts about `Int` at once. Bit operations are defined on the two's complement bits. Aeneas today
  holds a `BitVec` of the type's width, `bv : BitVec ty.numBits`, and reads its value from it as a `Nat` or an `Int`
  (`UScalar.val`, `IScalar.val`) [O16].
- **Loops as definitions of their own,** `f.loop0`, rather than a loop combinator in the prelude: each has its own
  equation, and recursion through a combinator would need monotonicity proofs of our own. *Open*: the brief asks for one
  definition for each function; this is one for each function and one for each loop.
- **A file and a prelude module.** *Open*: `Rok.lean` is a module of its own that each file imports, so a proof imports both;
  the other way is one file with the prelude inside.
- **A namespace, `Model`.** *Open*: it keeps the file's names apart from Lean's, so that `main`, `id` or a struct `List`
  is accepted. Its name could instead be the program's or the package's once `rok verify` writes files.
- **Names.** *Open*: a name that is a Lean keyword is quoted, one that the prelude uses gets a number, a value without a
  name is `«%3»`, a loop is `f.loop0` and an exit `.exit2`. All of these are what a person writing proofs types.
