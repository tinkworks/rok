//! The export from MIR's text form: what it writes, and what it refuses. tests/verify.rs has Lean check it.

use super::export;
use crate::mir::{Program, parse};

fn program(text: &str) -> Program {
    parse(text).unwrap_or_else(|e| panic!("{e:?}"))
}

/// The export of every function of a text but those named.
fn lean(text: &str, but: &[&str]) -> Result<String, super::Unsupported> {
    let p = program(text);
    let bodies: Vec<_> = p.bodies.iter().filter(|(d, _)| !but.contains(&p.names[d.0 as usize].as_str())).map(|(d, b)| (*d, b)).collect();
    export(&bodies, &p)
}

#[test]
fn fib_is_one_recursive_definition_whose_arithmetic_may_stop() {
    let text = lean(include_str!("../../tests/mir/fib.mir"), &["main"]).unwrap();
    let want = "
def fib («_0» : i64) : M i64 := do
  if «_0» < 2 then
    return «_0»
  return (← (← fib (← «_0».sub 1)).add (← fib (← «_0».sub 2)))
partial_fixpoint

end Model
";
    assert!(text.ends_with(want), "{text}");
    assert!(text.starts_with("-- A model of rok functions"), "{text}");
    assert!(text.contains("\nimport Rok\nopen Rok\n"), "{text}");
    assert!(text.contains("\nnamespace Model\n"), "{text}");
}

#[test]
fn a_function_that_calls_nothing_is_a_plain_definition() {
    let text = lean("fn id(_0: i64) -> i64 {\n  return _0\n}\n", &[]).unwrap();
    assert!(text.ends_with("def id («_0» : i64) : M i64 := do\n  return «_0»\n\nend Model\n"), "{text}");
}

#[test]
fn a_result_and_a_mut_parameter_are_one_type_in_parentheses() {
    let text = lean(
        "fn bump(_0: &mut i64, _1: i64) -> i64 {
  %0 = load _0.*
  %1 = checked_add %0, _1
  _0.* = %1
  %2 = load _0.*
  return %2
}
",
        &[],
    )
    .unwrap();
    assert!(text.contains("def bump («_0» «_1» : i64) : M (i64 × i64) := do\n"), "{text}");
}

#[test]
fn a_constant_length_says_its_type() {
    let text = lean(
        "fn zeros() -> u64 {
  live _0: &mut [i64]
  %0 = alloc_array 10i64 to &mut [i64]
  _0 = %0
  %1 = len _0
  return %1
}
",
        &[],
    )
    .unwrap();
    assert!(text.contains("let «_0» : Array i64 ← alloc 8 (10 : i64)\n"), "{text}");
}

#[test]
fn what_the_export_doesnt_cover_is_an_error_that_names_it() {
    let refused = |text: &str, but: &[&str]| lean(text, but).unwrap_err();
    let fib = include_str!("../../tests/mir/fib.mir");
    let e = refused(fib, &[]);
    assert_eq!((e.function.as_str(), e.what.as_str()), ("main", "printing: the model has no output yet"));
    assert_eq!(e.to_string(), "`main` can't be exported to Lean yet: printing: the model has no output yet");
    let e = refused("fn fib(i64) -> i64;\n\nfn f() -> i64 {\n  %0 = call fib(1i64)\n  return %0\n}\n", &[]);
    assert_eq!(e.what, "a call of a function whose body isn't exported with it");
    let e = refused("fn s(_0: str) {\n  return\n}\n", &[]);
    assert_eq!(e.what, "strings");
    let e = refused("fn v(_0: i32x4) -> i32x4 {\n  return _0\n}\n", &[]);
    assert_eq!(e.what, "vectors of numbers");
    let e = refused("fn g<T0>(_0: T0) -> T0 {\n  return _0\n}\n", &[]);
    assert_eq!((e.function.as_str(), e.what.as_str()), ("g", "a function with type parameters"));
    let calls = "fn g<T0>(_0: T0) {\n  return\n}\nfn f() {\n  call g<i64>(1i64)\n  return\n}\n";
    assert_eq!(refused(calls, &["g"]).what, "a call of a generic function");
    let holds = "struct S<T0> {T0}\nfn f(_0: S<i64>, _1: S<u64>) {\n  return\n}\n";
    assert_eq!(refused(holds, &[]).what, "a generic struct");
    let set_twice = "fn r(_0: i64) -> i64 {
  live _1: i64
  _1 = _0
  live _2: &i64
  %0 = ref _1
  _2 = %0
  %1 = ref _1
  _2 = %1
  %2 = load _2.*
  return %2
}
";
    assert_eq!(refused(set_twice, &[]).what, "a reference variable that is set more than once");
    let element = "fn e(_0: [i64; 2]) -> i64 {
  live _1: &i64
  %0 = ref _0[1u64]
  _1 = %0
  %1 = load _1.*
  return %1
}
";
    assert_eq!(refused(element, &[]).what, "a reference to an element, kept in a variable");
    let discarded = "fn d(_0: i64) {\n  %0 = ref _0\n  discard %0\n  return\n}\n";
    assert_eq!(refused(discarded, &[]).what, "a reference that is made and never used");
}

/// Two references to one place given to one call, one of them `&mut`, would make a model that does something else:
/// the callee's writes through one aren't seen through the other. Borrow checking refuses such a source, but the MIR
/// text form, and any MIR given to `export`, hasn't been through it.
#[test]
fn two_references_to_one_place_in_one_call_are_refused() {
    let callees = "struct Point {i64, i64}

fn two(_0: &mut i64, _1: &mut i64) -> i64 {
  _0.* = 1i64
  _1.* = 2i64
  %0 = load _0.*
  return %0
}

fn one(_0: &mut i64, _1: &i64) -> i64 {
  _0.* = 1i64
  %0 = load _1.*
  return %0
}

fn whole(_0: &mut i64, _1: &Point) -> i64 {
  _0.* = 1i64
  %0 = load _1.*.0
  return %0
}

fn read(_0: &i64, _1: &i64) -> i64 {
  %0 = load _0.*
  %1 = load _1.*
  %2 = checked_add %0, %1
  return %2
}
";
    let with = |body: &str| {
        let f = format!(
            "fn f(_0: i64, _1: &mut Point) -> i64 {{\n  live _2: i64\n  _2 = _0\n  live _3: [i64; 2]\n  _3 = make(_0, 2i64)\n{body}}}\n"
        );
        lean(&format!("{callees}\n{f}"), &[])
    };
    for body in [
        "  %0 = ref mut _2\n  %1 = ref mut _2\n  %2 = call two(%0, %1)\n  return %2\n",
        "  %0 = ref mut _2\n  %1 = ref _2\n  %2 = call one(%0, %1)\n  return %2\n",
        // A reference kept in a local is its place.
        "  live _4: &mut i64\n  %0 = ref mut _2\n  _4 = %0\n  %1 = ref _2\n  %2 = call one(_4, %1)\n  return %2\n",
        "  live _4: &i64\n  %0 = ref _2\n  _4 = %0\n  %1 = ref mut _2\n  %2 = call one(%1, _4)\n  return %2\n",
        "  %0 = ref mut _1.*.0\n  %1 = ref _1.*.0\n  %2 = call one(%0, %1)\n  return %2\n",
        // One inside the other.
        "  %0 = ref mut _1.*.0\n  %1 = ref _1.*\n  %2 = call whole(%0, %1)\n  return %2\n",
        // Two indexes count as the same element, whatever they are.
        "  %0 = ref mut _3[0u64]\n  %1 = ref mut _3[1u64]\n  %2 = call two(%0, %1)\n  return %2\n",
    ] {
        let e = with(body).expect_err(body);
        assert_eq!((e.function.as_str(), e.what.as_str()), ("f", "two references to one place in one call, one of them `&mut`"), "{body}");
    }
    // Apart, or neither a `&mut`: the model is right.
    let apart = with("  %0 = ref mut _1.*.0\n  %1 = ref mut _1.*.1\n  %2 = call two(%0, %1)\n  return %2\n").unwrap();
    assert!(apart.contains("let («%2», «_1'», «_1''») ← two «_1».f0 «_1».f1\n"), "{apart}");
    let shared = with("  %0 = ref _2\n  %1 = ref _2\n  %2 = call read(%0, %1)\n  return %2\n").unwrap();
    assert!(shared.contains("read «_2» «_2»"), "{shared}");
}

#[test]
fn the_same_bodies_give_the_same_text_in_any_order() {
    let p = program(include_str!("../../tests/mir/structs.mir"));
    let mut bodies: Vec<_> = p.bodies.iter().filter(|(d, _)| p.names[d.0 as usize] != "main").map(|(d, b)| (*d, b)).collect();
    let first = export(&bodies, &p).unwrap();
    bodies.reverse();
    assert_eq!(export(&bodies, &p).unwrap(), first);
    assert!(first.contains("structure Point where\n  f0 : i64\n  f1 : u8\n  f2 : i64\n"), "{first}");
    assert!(first.contains("structure Pair where\n  f0 : Point\n  f1 : Vector Point 2\n  f2 : Bool\n"), "{first}");
    // A field of an element of a field.
    assert!(first.contains("(← load «_0».f1 (← «_2».bounds 2)).f0"), "{first}");
}

#[test]
fn a_function_with_exits_gives_how_it_left() {
    let text = lean(include_str!("../../tests/mir/exits.mir"), &["main"]).unwrap();
    for want in [
        "inductive closure.Out where\n  | ret\n  | exit1\n  | exit2 (carried : i64)\n  deriving Repr\n",
        "def closure («_0» «_1» : i64) : M closure.Out := do",
        "    return .exit2 «_0»",
        "  match out' with\n  | .ret => pure ()\n  | .exit1 =>\n    return .ret .exit1\n  | .exit2 «_3» =>\n    return .ret (.exit2 «_3»)\n",
    ] {
        assert!(text.contains(want), "{want}\n\n{text}");
    }
}

#[test]
fn a_name_that_lean_keeps_for_itself_is_quoted_or_numbered() {
    let mut give = super::lean::tests_taken();
    assert_eq!(give("by"), "«by»");
    assert_eq!(give("by"), "«by₁»");
    assert_eq!(give("len"), "len₁");
    assert_eq!(give("loop0"), "loop0₁");
    assert_eq!(give("x"), "x");
    assert_eq!(give("x"), "x₁");
    for word in
        ["repeat", "matches", "using", "meta", "public", "until", "elab", "initialize", "suffices", "nonrec", "macro_rules", "simproc"]
    {
        assert_eq!(give(word), format!("«{word}»"));
    }
    // Lean reads these as its own only in some places. tests/verify.rs asks Lean for all such words.
    for word in ["assert", "rec", "ensures"] {
        assert_eq!(give(word), format!("«{word}»"));
    }
    // A local without a name in the source is `«_3»`.
    assert_eq!(give("_3"), "_3₁");
    assert_eq!(give("_x3"), "_x3");
}
