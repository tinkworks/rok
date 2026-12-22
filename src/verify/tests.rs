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
}
