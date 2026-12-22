-- A model of rok functions, exported from their MIR. docs/verify.md says what it covers and what is trusted.
import Rok
open Rok

set_option linter.unusedVariables false

namespace Model

structure Point where
  x : i64
  y : i64
  deriving Repr, Inhabited, DecidableEq

def fib (n : i64) : M i64 := do
  if n < 2 then
    return n
  return (← (← fib (← n.sub 1)).add (← fib (← n.sub 2)))
partial_fixpoint

def clamp (x low high : i64) : M i64 := do
  if x < low then
    return low
  if x > high then
    return high
  return x

def sieve.loop1 (n : i64) (composite : Array Bool) (i j : i64) : M (Flow (Array Bool × i64) i64) := do
  let mut composite := composite
  let mut j := j
  unless j ≤ n do return .brk 1 (composite, j)
  composite ← store composite (← j.bounds (len composite)) true
  j ← j.add i
  sieve.loop1 n composite i j
partial_fixpoint

def sieve.loop0 (n : i64) (composite : Array Bool) (count i : i64) : M (Flow (Array Bool × i64 × i64) i64) := do
  let mut composite := composite
  let mut count := count
  let mut i := i
  unless i ≤ n do return .brk 0 (composite, count, i)
  if !(← load composite (← i.bounds (len composite))) then
    count ← count.add 1
    let mut j : i64 ← i.mul i
    match ← sieve.loop1 n composite i j with
    | .brk 1 (composite', j') =>
      composite := composite'
      j := j'
    | _ => unreachable
  i ← i.add 1
  sieve.loop0 n composite count i
partial_fixpoint

def sieve (n : i64) : M i64 := do
  let mut composite : Array Bool ← alloc 1 (← n.add 1)
  let mut count : i64 := 0
  let mut i : i64 := 2
  match ← sieve.loop0 n composite count i with
  | .brk 0 (composite', count', i') =>
    composite := composite'
    count := count'
    i := i'
  | _ => unreachable
  return count

def arith (a b : i64) : M i64 := do
  let q : i64 ← a.div b
  let r : i64 ← a.rem b
  let s : i64 ← (← a.shl (b.and 63)).shr (1 : i64)
  return (← (← (← q.mul 3).sub r).add s)

def shift (a b : i64) : M i64 := do
  return (← a.shl b)

def narrow (a : i64) : M i64 := do
  let u : u64 ← (a.convert : M u64)
  return (← (← (u.convert : M i64)).add 1)

def pick (a i : i64) : M i64 := do
  let xs : Vector i64 4 := #v[a, (← a.add 1), (← a.mul 2), 7]
  return (← load xs (← i.bounds 4))

def total.loop0 (xs : Array i64) (sum i : i64) : M (Flow (i64 × i64) i64) := do
  let mut sum := sum
  let mut i := i
  unless i < (← ((len xs).convert : M i64)) do return .brk 0 (sum, i)
  sum ← sum.add (← load xs (← i.bounds (len xs)))
  i ← i.add 1
  total.loop0 xs sum i
partial_fixpoint

def total (xs : Array i64) : M i64 := do
  let mut sum : i64 := 0
  let mut i : i64 := 0
  match ← total.loop0 xs sum i with
  | .brk 0 (sum', i') =>
    sum := sum'
    i := i'
  | _ => unreachable
  return sum

def sum3 (a b : i64) : M i64 := do
  let xs : Vector i64 3 := #v[a, b, (← a.sub b)]
  return (← total xs.toArray)

def bump.loop0 (p : Point) («by» i : i64) : M (Flow (Point × i64) Point) := do
  let mut p := p
  let mut i := i
  if i = «by» then
    return .ret p
  if i > 3 then
    return .brk 0 (p, i)
  p := { p with y := (← p.y.mul 2) }
  i ← i.add 1
  bump.loop0 p «by» i
partial_fixpoint

def bump (p : Point) («by» : i64) : M Point := do
  let mut p := p
  p := { p with x := (← p.x.add «by») }
  let mut i : i64 := 0
  match ← bump.loop0 p «by» i with
  | .brk 0 (p', i') =>
    p := p'
    i := i'
  | .ret r' => return r'
  | _ => unreachable
  p := { p with y := (← p.y.add 1) }
  return p

def moved (x «by» : i64) : M i64 := do
  let mut p : Point := { x := x, y := 1 }
  let p' ← bump p «by»
  p := p'
  return (← p.x.sub p.y)

mutual

def even (n : i64) : M Bool := do
  if n = 0 then
    return true
  return (← odd (← n.sub 1))
partial_fixpoint

def odd (n : i64) : M Bool := do
  if n = 0 then
    return false
  return (← even (← n.sub 1))
partial_fixpoint

end

def add_to (a «by» : i64) : M (i64 × i64) := do
  let mut a := a
  a := (← a.add «by»)
  return (a, a)

def added (x «by» : i64) : M i64 := do
  let mut y : i64 := x
  let («%1», y') ← add_to y «by»
  y := y'
  let r : i64 := «%1»
  return (← (← r.mul 3).add y)

def zeros (i : i64) : M i64 := do
  let mut xs : Array i64 ← alloc 8 (10 : i64)
  xs ← store xs (← i.bounds (len xs)) i
  return (← (← load xs (← i.bounds (len xs))).add 1)

def two (a b : i64) : M (i64 × i64 × i64) := do
  let mut a := a
  let mut b := b
  a := 1
  b := 2
  return (a, a, b)

def apart (x : i64) : M i64 := do
  let mut p : Point := { x := x, y := 5 }
  let («%2», p', p'') ← two p.x p.y
  p := { p with x := p' }
  p := { p with y := p'' }
  let r : i64 := «%2»
  return (← (← (← r.mul 100).add (← p.x.mul 10)).add p.y)

def first_over.loop1 (limit i found j : i64) : M (Flow (i64 × i64) i64) := do
  let mut found := found
  let mut j := j
  unless j < 10 do return .brk 1 (found, j)
  if (← i.mul j) > limit then
    found ← (← i.mul 10).add j
    return .brk 1 (found, j)
  j ← j.add 1
  first_over.loop1 limit i found j
partial_fixpoint

def first_over.loop0 (limit i found : i64) : M (Flow (i64 × i64) i64) := do
  let mut i := i
  let mut found := found
  unless i < 10 do return .brk 0 (i, found)
  let mut j : i64 := 0
  match ← first_over.loop1 limit i found j with
  | .brk 1 (found', j') =>
    found := found'
    j := j'
  | _ => unreachable
  if found ≥ 0 then
    return .brk 0 (i, found)
  i ← i.add 1
  first_over.loop0 limit i found
partial_fixpoint

def first_over (limit : i64) : M i64 := do
  let mut i : i64 := 0
  let mut found : i64 ← (0 : i64).sub 1
  match ← first_over.loop0 limit i found with
  | .brk 0 (i', found') =>
    i := i'
    found := found'
  | _ => unreachable
  return found

end Model
