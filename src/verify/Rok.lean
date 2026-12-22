/-!
# Rok

What every file that rok exports to Lean imports: how a rok program stops, its integers, its arrays and its
loops. A file made by `src/verify/` starts with `import Rok` and `open Rok`. docs/verify.md says what each
part stands for and what is trusted.
-/
namespace Rok

/-- Why a program stops itself: the interpreter's `Why`. A stop is a result of the model, not something left out. -/
inductive Stop where
  | overflow
  | divideByZero
  /-- The smallest number of a signed type divided by -1, by `div` or `rem`: it stops in every build. -/
  | divideOverflow
  /-- A shift by less than nothing, or by as many bits as there are or more. -/
  | shift
  | conversion
  | bounds (index len : Nat)
  /-- An array of a negative length, or too long for the address space. -/
  | arrayLength
  deriving Repr, DecidableEq, Inhabited

/-- What a rok function does: gives a value (`pure`), stops for a reason (`throw`), or never ends (`none`).
Running out of time or memory isn't in the model. -/
abbrev M := ExceptT Stop Option

/-- How a turn of a loop ends: it leaves loop `loop`, or goes back to its start, with the locals the loop
changes; or the function returns `result`. A loop's number is its place among the function's loops. -/
inductive Flow (σ ρ : Type) where
  | brk (loop : Nat) (state : σ)
  | cont (loop : Nat) (state : σ)
  | ret (result : ρ)

/-- What follows a case that the loop before it never gives. -/
def unreachable : M α := ExceptT.lift none

/-- The least number of a type, and the first one above the greatest. -/
def lo (signed : Bool) (bits : Nat) : Int := if signed then -2 ^ (bits - 1) else 0
def hi (signed : Bool) (bits : Nat) : Int := if signed then 2 ^ (bits - 1) else 2 ^ bits

theorem lo_le_zero (s : Bool) (b : Nat) : lo s b ≤ 0 := by
  cases s <;> simp [lo]; exact Int.le_of_lt (Int.pow_pos (by decide))

theorem zero_lt_hi (s : Bool) (b : Nat) : 0 < hi s b := by
  cases s <;> simp [hi] <;> exact Int.pow_pos (by decide)

/-- An integer of a rok type: a number and the proof that the type holds it. -/
structure Word (signed : Bool) (bits : Nat) where
  val : Int
  ge : lo signed bits ≤ val
  lt : val < hi signed bits

abbrev i8 := Word true 8
abbrev i16 := Word true 16
abbrev i32 := Word true 32
abbrev i64 := Word true 64
abbrev u8 := Word false 8
abbrev u16 := Word false 16
abbrev u32 := Word false 32
abbrev u64 := Word false 64

namespace Word

variable {s s' : Bool} {b b' : Nat}

theorem ext {x y : Word s b} (h : x.val = y.val) : x = y := by
  cases x; cases y; simp_all

instance : DecidableEq (Word s b) := fun x y =>
  if h : x.val = y.val then isTrue (ext h) else isFalse (fun e => h (e ▸ rfl))

instance : Repr (Word s b) := ⟨fun x p => Repr.addAppParen (repr x.val) p⟩
instance : LT (Word s b) := ⟨fun x y => x.val < y.val⟩
instance : LE (Word s b) := ⟨fun x y => x.val ≤ y.val⟩
instance (x y : Word s b) : Decidable (x < y) := inferInstanceAs (Decidable (x.val < y.val))
instance (x y : Word s b) : Decidable (x ≤ y) := inferInstanceAs (Decidable (x.val ≤ y.val))

theorem lt_def {x y : Word s b} : x < y ↔ x.val < y.val := Iff.rfl
theorem le_def {x y : Word s b} : x ≤ y ↔ x.val ≤ y.val := Iff.rfl

/-- The number of the type that has the same low bits as `x`. -/
def wrap (x : Int) : Word s b :=
  ⟨(x - lo s b) % (hi s b - lo s b) + lo s b,
   by have := zero_lt_hi s b; have := lo_le_zero s b
      have := Int.emod_nonneg (x - lo s b) (b := hi s b - lo s b) (by omega); omega,
   by have := zero_lt_hi s b; have := lo_le_zero s b
      have := Int.emod_lt_of_pos (x - lo s b) (b := hi s b - lo s b) (by omega); omega⟩

/-- A constant. It is written as a number, which keeps its low bits as `wrap` does. -/
instance : OfNat (Word s b) n := ⟨wrap n⟩
instance : Inhabited (Word s b) := ⟨wrap 0⟩

/-- `x` if the type holds it; else the program stops for `why`. -/
def check (why : Stop) (x : Int) : M (Word s b) :=
  if h : lo s b ≤ x ∧ x < hi s b then pure ⟨x, h.1, h.2⟩ else throw why

/-- The nearest number of the type. -/
def nearest (x : Int) : Word s b := wrap (max (lo s b) (min x (hi s b - 1)))

-- Arithmetic that stops when the result doesn't fit, as a dev build does.

def add (x y : Word s b) : M (Word s b) := check .overflow (x.val + y.val)
def sub (x y : Word s b) : M (Word s b) := check .overflow (x.val - y.val)
def mul (x y : Word s b) : M (Word s b) := check .overflow (x.val * y.val)
def neg (x : Word s b) : M (Word s b) := check .overflow (-x.val)

/-- Towards zero. By zero stops, and so does the least number by -1, with `divideOverflow`. -/
def div (x y : Word s b) : M (Word s b) :=
  if y.val = 0 then throw .divideByZero else check .divideOverflow (x.val.tdiv y.val)

/-- With the sign of `x`. It stops where `div` does, and with the same reasons, though the result would fit. -/
def rem (x y : Word s b) : M (Word s b) :=
  if y.val = 0 then throw .divideByZero
  else if lo s b ≤ x.val.tdiv y.val ∧ x.val.tdiv y.val < hi s b then pure (wrap (x.val.tmod y.val))
  else throw .divideOverflow

/-- The low bits of `x` shifted up. An amount outside `0` to `bits - 1` stops. -/
def wrappingShl (x : Word s b) (y : Word s' b') : Word s b := wrap (x.val * 2 ^ (y.val % b).toNat)
/-- Keeps the sign of a signed number. -/
def wrappingShr (x : Word s b) (y : Word s' b') : Word s b := wrap (x.val.fdiv (2 ^ (y.val % b).toNat))

def shl (x : Word s b) (y : Word s' b') : M (Word s b) :=
  if 0 ≤ y.val ∧ y.val < b then pure (x.wrappingShl y) else throw .shift
def shr (x : Word s b) (y : Word s' b') : M (Word s b) :=
  if 0 ≤ y.val ∧ y.val < b then pure (x.wrappingShr y) else throw .shift

-- Arithmetic that keeps the low bits, in every build. Dividing by zero still stops.

def wrappingAdd (x y : Word s b) : Word s b := wrap (x.val + y.val)
def wrappingSub (x y : Word s b) : Word s b := wrap (x.val - y.val)
def wrappingMul (x y : Word s b) : Word s b := wrap (x.val * y.val)
def wrappingNeg (x : Word s b) : Word s b := wrap (-x.val)
def wrappingDiv (x y : Word s b) : M (Word s b) :=
  if y.val = 0 then throw .divideByZero else pure (wrap (x.val.tdiv y.val))
def wrappingRem (x y : Word s b) : M (Word s b) :=
  if y.val = 0 then throw .divideByZero else pure (wrap (x.val.tmod y.val))

-- Bits, in two's complement.

def bits (x : Word s b) : Nat := (x.val % 2 ^ b).toNat
def and (x y : Word s b) : Word s b := wrap (x.bits &&& y.bits : Nat)
def or (x y : Word s b) : Word s b := wrap (x.bits ||| y.bits : Nat)
def xor (x y : Word s b) : Word s b := wrap (x.bits ^^^ y.bits : Nat)
def not (x : Word s b) : Word s b := wrap (-x.val - 1)

-- Conversions to another integer type.

/-- Stops if the type doesn't hold `x`. -/
def convert (x : Word s b) : M (Word s' b') := check .conversion x.val
def wrapTo (x : Word s b) : Word s' b' := wrap x.val
def clampTo (x : Word s b) : Word s' b' := nearest x.val

/-- Stops unless `i`, as a `u64`, is below `len`; else gives it. A negative `i` is never below. -/
def bounds (i : Word s b) (len : u64) : M u64 :=
  let j : u64 := wrap i.val
  if j.val < len.val then pure j else throw (.bounds j.val.toNat len.val.toNat)

end Word

/-- An array, `Array α`, or one of a fixed length, `Vector α n`. -/
class Elems (c : Type) (α : outParam Type) where
  size : c → Nat
  get : (x : c) → (i : Nat) → i < size x → α
  set : (x : c) → (i : Nat) → i < size x → α → c

instance : Elems (Array α) α := ⟨Array.size, fun a i h => a[i], fun a i h v => a.set i v h⟩
instance : Elems (Vector α n) α := ⟨fun _ => n, fun a i h => a[i], fun a i h v => a.set i v h⟩

/-- An element. The index was checked before, so this stops only if the MIR is wrong. -/
def load [Elems c α] (x : c) (i : u64) : M α :=
  if h : i.val.toNat < Elems.size x then pure (Elems.get x _ h) else throw (.bounds i.val.toNat (Elems.size x))

def store [Elems c α] (x : c) (i : u64) (v : α) : M c :=
  if h : i.val.toNat < Elems.size x then pure (Elems.set x _ h v) else throw (.bounds i.val.toNat (Elems.size x))

/-- The length. No array has 2^64 elements or more: each comes from `alloc` or has a fixed length. -/
def len [Elems c α] (x : c) : u64 := Word.wrap (Elems.size x)

/-- `alloc_array`: `n` elements of `size` bytes each, all zero. A negative `n`, or one whose elements
take 2^63 bytes or more, stops. -/
def alloc [Inhabited α] (size : Nat) (n : Word s b) : M (Array α) :=
  if n.val < 0 ∨ size * n.val ≥ 2 ^ 63 then throw .arrayLength else pure (Array.replicate n.val.toNat default)

/-- How a run ended, in one line: `ok` and the value, `stop` and why. -/
def report [Repr α] (m : M α) : String :=
  match m.run with
  | none => "never ends"
  | some (.ok v) => s!"ok {reprStr v}"
  | some (.error e) => s!"stop {reprStr e}"

end Rok
