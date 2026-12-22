//! Macros written by hand, one behavior each. Random ones are in `props`.

mod props;

use super::*;
use crate::syntax::{Kind, NodeId, Span, Tree, parse};

pub(super) fn hole(name: &str, kind: HoleKind) -> Hole<'_> {
    Hole { name, kind }
}

fn expr(name: &str) -> Hole<'_> {
    hole(name, HoleKind::Expr)
}

pub(super) fn tree(text: &str) -> Tree {
    let t = parse(text).unwrap();
    assert_eq!(t.diagnostics(), [], "{text}");
    t
}

/// A macro with one rule.
fn one(name: &str, makes: Makes, holes: &[Hole], pattern: &str, template: &str) -> Macro {
    Macro::new(name, makes, &[RuleText { holes, pattern, template }]).unwrap()
}

fn macros(list: Vec<Macro>) -> Macros {
    let mut all = Macros::default();
    for m in list {
        all.add(m).unwrap();
    }
    all
}

fn expand(m: &Macros, text: &str) -> Expanded {
    let t = tree(text);
    m.expand(&t, text, &t.items(), None).unwrap().expect("a call")
}

/// The formatted expansion of a text without an error.
fn shown(m: &Macros, text: &str) -> String {
    let e = expand(m, text);
    assert_eq!(e.errors, []);
    e.formatted().unwrap().text
}

/// The one error of a text, and the piece of the program it is at.
fn error<'a>(m: &Macros, text: &'a str) -> (String, &'a str) {
    let e = expand(m, text);
    assert_eq!(e.errors.len(), 1, "{:?}", e.errors);
    assert_eq!(e.errors[0].at.file, File::Source);
    let Span { start, end } = e.errors[0].at.span;
    (e.errors[0].message.clone(), &text[start as usize..end as usize])
}

fn assert_macro() -> Macro {
    let holes = [expr("cond"), expr("code")];
    Macro::new(
        "assert",
        Makes::Stmts,
        &[
            RuleText { holes: &holes[..1], pattern: "assert(cond)", template: "if !cond { fail(1); }" },
            RuleText { holes: &holes, pattern: "assert(cond, code)", template: "if !cond { fail(code); }" },
        ],
    )
    .unwrap()
}

/// Until there are traits, the function's name comes from the call: an empty function before the struct.
fn eq_macro() -> Macro {
    one(
        "eq",
        Makes::Items,
        &[hole("name", HoleKind::Name), hole("T", HoleKind::Name), hole("field", HoleKind::Name), hole("F", HoleKind::Type)],
        "fn name() {} struct T { /*each*/ field: F }",
        "fn name(a: &T, b: &T) -> bool { /*each*/ if a.field != b.field { return false; } true }",
    )
}

fn swap_macro() -> Macro {
    let holes = [expr("a"), expr("b")];
    one("swap", Makes::Stmts, &holes, "swap(a, b)", "let tmp = a; a = b; b = tmp;")
}

#[test]
fn an_assert_keeps_the_meaning_of_its_condition() {
    let m = macros(vec![assert_macro()]);
    let text = "fn f(x: i64) { assert(x > 1); assert(ok(x), 7); }";
    let expected = "\
fn f(x: i64) {
    if !(x > 1) {
        fail(1);
    }
    if !ok(x) {
        fail(7);
    }
}
";
    assert_eq!(shown(&m, text), expected);
}

#[test]
fn a_derive_compares_every_field() {
    let m = macros(vec![eq_macro()]);
    let text = "fn same() {}\nstruct P { x: i64, y: [bool; 3] }\nstruct Q {}";
    let t = tree(text);
    let e = m.expand_items("eq", &t, text, &t.items()[..2], None).unwrap().formatted().unwrap();
    let expected = "\
fn same(a: &P, b: &P) -> bool {
    if a.x != b.x {
        return false;
    }
    if a.y != b.y {
        return false;
    }
    true
}
";
    assert_eq!(e.text, expected);
    // No field is a repetition too.
    let text = "fn same() {}\nstruct Q {}";
    let e = m.expand_items("eq", &tree(text), text, &tree(text).items(), None).unwrap();
    assert_eq!(e.formatted().unwrap().text, "fn same(a: &Q, b: &Q) -> bool {\n    true\n}\n");
}

#[test]
fn a_builder_nests_repetitions() {
    let holes = [hole("T", HoleKind::Name), hole("field", HoleKind::Name), hole("F", HoleKind::Type), hole("make", HoleKind::Name)];
    let m = macros(vec![one(
        "news",
        Makes::Items,
        &holes,
        "fn make() {} /*each*/ struct T { /*each*/ field: F }",
        "fn make(all: i64) { /*each*/ new(T { /*each*/ field: zero(field, all) }); }",
    )]);
    let text = "fn make() {} struct A { x: i64, y: u64 } struct B {} struct C { z: bool }";
    let e = m.expand_items("news", &tree(text), text, &tree(text).items(), None).unwrap().formatted().unwrap();
    let expected = "\
fn make(all: i64) {
    new(A { x: zero(x, all), y: zero(y, all) });
    new(B {});
    new(C { z: zero(z, all) });
}
";
    assert_eq!(e.text, expected);
}

#[test]
fn a_variable_of_the_template_is_not_the_callers() {
    let m = macros(vec![swap_macro()]);
    let text = "fn f(mut tmp: i64, mut other: i64) { swap(tmp, other); }";
    let expected = "\
fn f(mut tmp: i64, mut other: i64) {
    let tmp_1 = tmp;
    tmp = other;
    other = tmp_1;
}
";
    assert_eq!(shown(&m, text), expected);
    // Without a clash the name stays.
    assert!(shown(&m, "fn f(mut a: i64, mut b: i64) { swap(a, b); }").contains("let tmp = a;"));
    // Two calls are two variables, and a new name is not one in use.
    let twice = shown(&m, "fn f(mut a: i64, mut b: i64) { swap(a, b); swap(a, tmp_1); }");
    assert!(twice.contains("let tmp_2 = a;") && twice.contains("let tmp_3 = a;"), "{twice}");
}

fn log_macro() -> Macro {
    one("log", Makes::Expr, &[expr("x")], "log(x)", "print_i64(x)")
}

#[test]
fn a_function_the_template_calls_is_not_the_callers_variable() {
    let text = "fn f() -> P { let print_i64 = 1; log(print_i64); P { print_i64 } }";
    let expected = "\
fn f() -> P {
    let print_i64_1 = 1;
    print_i64(print_i64_1);
    P { print_i64: print_i64_1 }
}
";
    assert_eq!(shown(&macros(vec![log_macro()]), text), expected);
}

/// The one error for a text of one item that stays as it is.
fn refused(m: &Macros, text: &str) -> Error {
    let mut e = expand(m, text);
    assert_eq!((e.errors.len(), e.tree.tokens().len()), (1, tree(text).tokens().len()), "{:?}", e.errors);
    e.errors.remove(0)
}

#[test]
fn a_parameter_keeps_its_name() {
    // A call may name it: `f(print_i64: 1)`.
    let m = macros(vec![log_macro(), swap_macro(), one("let_a", Makes::Stmts, &[], "let_a()", "let a = 1; g(a);")]);
    let e = refused(&m, "fn f(print_i64: i64) { log(1); }");
    let why = "`print_i64` here is something outside the function, whose parameter `print_i64` hides it: rename the parameter";
    assert_eq!((e.message.as_str(), &e.at.file), (why, &File::Template { name: "log".into(), rule: 0 }));
    assert_eq!((e.at.span, e.trace.len()), (Span { start: 0, end: 9 }, 1));
    // The template's own variable gives way, and so does one of the program that isn't the parameter's.
    assert_eq!(shown(&m, "fn f(a: i64) { let_a(); }"), "fn f(a: i64) {\n    let a_1 = 1;\n    g(a_1);\n}\n");
    // A template's function has parameters too.
    let holes = [hole("name", HoleKind::Name), hole("p", HoleKind::Name), expr("e")];
    let m = macros(vec![one("make", Makes::Items, &holes, "fn name(p: i64) { e; }", "fn name(p: i64, a: i64) { g(e); }")]);
    let run = |text: &str| m.expand_items("make", &tree(text), text, &tree(text).items(), None);
    assert_eq!(run("fn f(b: i64) { let a = 1; }").unwrap_err().message, "`make` expects an expression with `;` here, not a `let`");
    assert!(run("fn f(b: i64) { b; }").unwrap().text.contains("a : i64"));
    assert_eq!(run("fn f(b: i64) { a(b); }").unwrap_err().message, why.replace("print_i64", "a"));
    assert_eq!(run("fn f(a: i64) { a; }").unwrap_err().message, "this makes two parameters named `a`");
}

#[test]
fn an_ignored_value_stays_ignored() {
    let m = macros(vec![one("ignore", Makes::Stmts, &[expr("e")], "ignore(e)", "let _ = e;")]);
    assert_eq!(shown(&m, "fn f() { let _ = g(); ignore(h()); }"), "fn f() {\n    let _ = g();\n    let _ = h();\n}\n");
}

#[test]
fn a_break_leaves_a_loop_of_who_wrote_it() {
    let m = macros(vec![
        one("repeat", Makes::Stmts, &[hole("s", HoleKind::Stmt)], "repeat({ /*each*/ s; })", "loop { /*each*/ s; }"),
        one("stop", Makes::Stmts, &[], "stop()", "break;"),
        one("once", Makes::Stmts, &[expr("e")], "once(e)", "loop { e; break; }"),
    ]);
    let ending = "is in a loop that someone else wrote: a macro's template and its call can't leave each other's loops";
    assert_eq!(refused(&m, "fn f() { repeat({ if a { break; } }); }").message, format!("this `break` {ending}"));
    assert_eq!(refused(&m, "fn f() { repeat({ continue; }); }").message, format!("this `continue` {ending}"));
    assert_eq!(refused(&m, "fn f() { while a { stop(); } }").message, format!("this `break` {ending}"));
    let own = shown(&m, "fn f() { repeat({ while a { break; } }); once(g()); }");
    assert_eq!(own.matches("break;").count(), 2);
}

#[test]
fn a_name_the_caller_gives_is_the_callers() {
    let holes = [hole("v", HoleKind::Name), expr("e")];
    let m = macros(vec![one("bind", Makes::Stmts, &holes, "bind(v, e)", "let t = e; let v = t;")]);
    assert_eq!(
        shown(&m, "fn f(t: i64) -> i64 { bind(x, t); x + t }"),
        "fn f(t: i64) -> i64 {\n    let t_1 = t;\n    let x = t_1;\n    x + t\n}\n"
    );
}

#[test]
fn parentheses_go_in_only_where_the_tree_needs_them() {
    let m = macros(vec![
        one("double", Makes::Expr, &[expr("e")], "double(e)", "e * 2"),
        one("call", Makes::Expr, &[expr("e")], "call(e)", "e(1)"),
        one("pick", Makes::Expr, &[expr("c"), expr("v")], "pick(c, v)", "if c { v } else { 0 }"),
        one("sum", Makes::Expr, &[expr("a"), expr("b")], "sum(a, b)", "a + b"),
        one("id", Makes::Expr, &[expr("e")], "id(e)", "e"),
        one("back", Makes::Expr, &[expr("e")], "back(e)", "return e"),
    ]);
    for (call, result) in [
        ("x = double(a + b);", "x = (a + b) * 2;"),
        ("x = double(a * b);", "x = a * b * 2;"),
        ("x = double(-a);", "x = -a * 2;"),
        ("x = -double(a);", "x = -(a * 2);"),
        ("x = a - sum(b, c);", "x = a - (b + c);"),
        ("x = sum(a, b) - c;", "x = a + b - c;"),
        ("x = double(return a);", "x = (return a) * 2;"),
        ("x = sum(a, return b) + c;", "x = a + (return b) + c;"),
        ("x = call(-a);", "x = (-a)(1);"),
        ("call({ a });", "({ a })(1);"),
        ("id({ a }) + 1;", "({ a }) + 1;"),
        ("id(a = b);", "a = b;"),
        ("x = id(a = b) == c;", "x = (a = b) == c;"),
        ("while id(P { a: 1 }) == b { }", "while (P { a: 1 }) == b {}"),
        ("while f(id(P { a: 1 })) { }", "while f(P { a: 1 }) {}"),
        ("while pick(P { a: 1 }, 2) { }", "while if (P { a: 1 }) { 2 } else { 0 } {}"),
        // In a condition, `return {` would be a `return` without a value, and the body.
        ("if back({ 1 }) { }", "if return ({ 1 }) {}"),
        ("if back({ a } + 1) { }", "if return ({ a } + 1) {}"),
        ("x = back({ 1 });", "x = return { 1 };"),
    ] {
        let text = shown(&m, &format!("fn f() {{ {call} }}"));
        let line: Vec<&str> = text.lines().map(str::trim).collect();
        let result: String = result.split_whitespace().collect();
        let line: String = line[1..line.len() - 1].concat().split_whitespace().collect();
        assert_eq!(line, result, "{call}");
    }
}

#[test]
fn a_call_that_does_not_fit_says_where() {
    let m =
        macros(vec![assert_macro(), swap_macro(), one("let_it", Makes::Stmts, &[hole("v", HoleKind::Name)], "let_it(v, 1)", "let v = 1;")]);
    let says = |s: &str, at: &'static str| (s.to_string(), at);
    assert_eq!(error(&m, "fn f() { assert(); }"), says("`assert` expects an expression here, not `)`", ")"));
    // Both rules take two arguments at most: the second got further.
    assert_eq!(error(&m, "fn f() { assert(a, 2, b + 1); }"), says("`assert` expects `)` here, not an operator", "b + 1"));
    assert_eq!(error(&m, "fn f() { let_it(a.b, 1); }"), says("`let_it` expects a name here, not a field access", "a.b"));
    assert_eq!(error(&m, "fn f() { let_it(a, 2); }"), says("`let_it` expects `1` here, not `2`", "2"));
    assert_eq!(
        error(&m, "fn f() { let x = swap(a, b); }"),
        says("`swap` makes statements, so its call has to be a statement, with a `;`", "swap")
    );
}

/// Every node a call can have has a name, so that no message says "something else".
#[test]
fn every_kind_of_node_is_described() {
    let all = "fn f(a: [i64; 2], b: &[i64]) -> bool requires a[0] == 1 ensures result { let x = -a[0] + (1); ; g(S { x }).y; \
        let _ = [1, 2]; let _ = [1; 2]; if x == 1 { return true; } while true { break; } loop { continue; } true } struct S { x: i64 }";
    let t = tree(all);
    for n in (0..t.len()).map(|n| t.kind(NodeId(u32::try_from(n).unwrap()))) {
        assert_ne!(super::matching::describe(n), "something else", "{n:?}");
    }
    let m = macros(vec![one("mk", Makes::Items, &[hole("n", HoleKind::Name), expr("e")], "fn n(p: i64) requires e {}", "fn n() { e; }")]);
    for (text, found) in [("fn n(p: i64) {}", "a block"), ("fn n(p: i64) ensures p == 1 {}", "an `ensures` clause")] {
        let e = m.expand_items("mk", &tree(text), text, &tree(text).items(), None).unwrap_err();
        assert_eq!(e.message, format!("`mk` expects a `requires` clause here, not {found}"));
    }
}

#[test]
fn only_a_few_of_many_rules_are_named() {
    let holes: Vec<String> = (0..500).map(|i| format!("m({i})")).collect();
    let rules = |n: usize| holes[..n].iter().map(|pattern| RuleText { holes: &[], pattern, template: "0" }).collect::<Vec<_>>();
    for (n, wanted) in [(4, "`0` or `1` or `2` or `3`"), (5, "`0` or `1` or `2` or `3`, among others,")] {
        let m = macros(vec![Macro::new("m", Makes::Expr, &rules(n)).unwrap()]);
        assert_eq!(error(&m, "fn f() { m(a); }").0, format!("`m` expects {wanted} here, not `a`"));
    }
    // Those of a rule that got less far aren't among them.
    let mut some = rules(500);
    some.push(RuleText { holes: &[], pattern: "m(a, 1)", template: "0" });
    let m = macros(vec![Macro::new("m", Makes::Expr, &some).unwrap()]);
    assert_eq!(error(&m, "fn f() { m(a, 2); }").0, "`m` expects `1` here, not `2`");
}

#[test]
fn an_item_that_can_not_be_written_leaves_the_others_alone() {
    let m = macros(vec![log_macro(), assert_macro(), one("stop", Makes::Stmts, &[], "stop()", "break;")]);
    let text = "fn a() { log(1); }
fn b(print_i64: i64) { assert(); log(2); }
fn c() { while x { stop(); } }
fn d() { assert(y); }
fn e(z: i64) { log(z); assert(); }";
    let e = expand(&m, text);
    let said: Vec<&str> = e.errors.iter().map(|e| e.message.split_inclusive(' ').next().unwrap()).collect();
    // In the order of the text, whether a call or a whole item is refused.
    assert_eq!(said, ["`assert` ", "`print_i64` ", "this ", "`assert` "], "{:?}", e.errors);
    // An item says the same by itself.
    let t = tree(text);
    let alone = |i: usize| m.expand(&t, text, &t.items()[i..=i], None).unwrap().unwrap().errors;
    assert_eq!((0..5).flat_map(alone).collect::<Vec<_>>(), e.errors);
    let expected = "\
fn a() {
    print_i64(1);
}

fn b(print_i64: i64) {
    assert();
    log(2);
}

fn c() {
    while x {
        stop();
    }
}

fn d() {
    if !y {
        fail(1);
    }
}

fn e(z: i64) {
    print_i64(z);
    assert();
}
";
    let shown = e.formatted().unwrap();
    assert_eq!(shown.text, expected);
    // Each token still knows where it was written.
    let places: Vec<_> = (0..shown.tree.tokens().len()).filter(|&t| shown.tree.token_text(&shown.text, t) == "log").collect();
    let [log] = places[..] else { panic!("{places:?}") };
    assert_eq!(shown.token_place(log).span.start as usize, text.find("log(2)").unwrap());
}

/// A contract is outside the body: a call in it is refused, and its names are those of the parameters and the result.
#[test]
fn a_contract_is_left_as_it_is() {
    let bind = one("bind", Makes::Stmts, &[expr("e")], "bind(e)", "let result = e; g(result);");
    let m = macros(vec![one("id", Makes::Expr, &[expr("e")], "id(e)", "e"), bind]);
    let text = "fn f(a: i64) -> i64 requires id(a) > 0 ensures result > a { a }";
    let why = "`id` can't be called here: what is outside a function's body has to be readable without expanding it";
    assert_eq!(error(&m, text), (why.to_string(), "id"));
    let text = "fn f(a: i64) -> i64 requires a > 0 ensures result > a { let result = a; bind(result); result }";
    let body = "let result = a ; let result_1 = result ; g ( result_1 ) ; result }";
    let written = expand(&m, text).text;
    assert!(written.contains("requires a > 0 ensures result > a {") && written.ends_with(body), "{written}");
}

#[test]
fn a_call_that_fails_stays_and_the_others_are_expanded() {
    let m = macros(vec![assert_macro()]);
    let e = expand(&m, "fn f() { assert(); assert(a); }");
    assert_eq!(e.errors.len(), 1);
    assert_eq!(e.formatted().unwrap().text, "fn f() {\n    assert();\n    if !a {\n        fail(1);\n    }\n}\n");
}

#[test]
fn derive_errors_name_the_field() {
    let holes = [hole("name", HoleKind::Name), hole("x", HoleKind::Name)];
    let m = macros(vec![one("ints", Makes::Items, &holes, "struct name { /*each*/ x: i64 }", "fn name() { /*each*/ use_it(x); }")]);
    let text = "struct P { a: i64, b: [i64], c: i64 }";
    let e = m.expand_items("ints", &tree(text), text, &tree(text).items(), None).unwrap_err();
    assert_eq!(e.message, "`ints` expects `i64` here, not a slice type");
    assert_eq!(&text[e.at.span.start as usize..e.at.span.end as usize], "[i64]");
}

fn too_big(limit: usize, unit: &str) -> String {
    format!("with this, the macros in one definition expand to more than {limit} {unit}")
}

#[test]
fn an_endless_macro_is_an_error() {
    let m = macros(vec![
        one("again", Makes::Expr, &[expr("e")], "again(e)", "again(e + 1)"),
        one("ping", Makes::Expr, &[], "ping()", "pong()"),
        one("pong", Makes::Expr, &[], "pong()", "ping()"),
        one("grow", Makes::Expr, &[expr("e")], "grow(e)", "f(grow(e), grow(e))"),
    ]);
    let deep = |name: &str| format!("`{name}` still expands to more calls after 128 expansions");
    for (call, message) in [("again(0)", deep("again")), ("ping()", deep("ping")), ("grow(0)", deep("grow"))] {
        let e = expand(&m, &format!("fn f() {{ {call}; }}"));
        assert_eq!(e.errors.len(), 1);
        let error = &e.errors[0];
        assert_eq!(error.message, message);
        // The last step is the call in the program.
        let Some(Step { call: Place { file: File::Source, span }, .. }) = error.trace.last() else { panic!("{error:?}") };
        assert_eq!((span.start as usize, span.end as usize), (9, 9 + call.len()));
    }
}

#[test]
fn templates_may_call_each_other_128_deep() {
    let names: Vec<String> = (0..=129).map(|i| format!("m{i}")).collect();
    let chain = names.windows(2).map(|w| one(&w[0], Makes::Expr, &[], &format!("{}()", w[0]), &format!("{}()", w[1])));
    let m = macros(chain.collect());
    assert_eq!(shown(&m, "fn f() { m1(); }"), "fn f() {\n    m129();\n}\n");
    assert_eq!(expand(&m, "fn f() { m0(); }").errors[0].message, "`m128` still expands to more calls after 128 expansions");
}

/// A call that is `2^n` calls of `g`, none of which a template wrote.
fn twice(n: usize, inner: &str) -> String {
    format!("{}{inner}{};", "twice(".repeat(n), ")".repeat(n))
}

fn twice_macro() -> Macros {
    macros(vec![one("twice", Makes::Expr, &[expr("e")], "twice(e)", "g(e, e)")])
}

#[test]
fn a_result_that_doubles_is_stopped_by_its_size() {
    let m = twice_macro();
    assert_eq!(expand(&m, &format!("fn f() {{ {} }}", twice(10, "0"))).errors, []);
    assert_eq!(expand(&m, &format!("fn f() {{ {} }}", twice(60, "0"))).errors[0].message, too_big(MAX_WORK, "tokens"));
}

#[test]
fn the_limit_is_for_a_definition_and_not_for_a_call() {
    let m = twice_macro();
    let call = twice(12, "0");
    let one = format!("fn f() {{ {call} }}\n");
    assert_eq!(expand(&m, &one).errors, []);
    // One error, where the limit was reached, and the calls after it are left.
    let e = expand(&m, &format!("fn f() {{ {} }}", call.repeat(60)));
    assert_eq!(e.errors.iter().map(|e| e.message.clone()).collect::<Vec<_>>(), [too_big(MAX_WORK, "tokens")]);
    assert!(e.text.contains("twice") && e.text.contains("g ("));
    assert!(e.tree.tokens().len() < MAX_WORK);
    // Each definition has its own.
    assert_eq!(expand(&m, &one.repeat(60)).errors, []);
}

#[test]
fn the_limit_counts_bytes_too() {
    let e = expand(&twice_macro(), &format!("fn f() {{ {} }}", twice(14, &format!("\"{}\"", "x".repeat(16_000)))));
    assert_eq!(e.errors.iter().map(|e| e.message.clone()).collect::<Vec<_>>(), [too_big(MAX_BYTES, "bytes")]);
    assert!(e.text.len() < 20_000);
}

/// What is around a call isn't gone through again for each expansion in it. If it were, this would be 128 times
/// 80,000 tokens, over the limit.
#[test]
fn a_chain_of_calls_does_not_pay_for_what_is_around_it() {
    let names: Vec<String> = (0..=127).map(|i| format!("m{i}")).collect();
    let mut all: Vec<Macro> =
        names.windows(2).map(|w| one(&w[0], Makes::Expr, &[], &format!("{}()", w[0]), &format!("{}()", w[1]))).collect();
    all.push(one("list", Makes::Expr, &[expr("e")], "list(/*each*/ e)", "[/*each*/ e, m0()]"));
    let text = format!("fn f() {{ let x = list({}); }}", "a, ".repeat(40_000));
    let e = expand(&macros(all), &text);
    assert_eq!(e.errors, []);
    assert!(e.text.contains(", a , m127 ( ) ]"));
}

/// A call in a call in a call, side by side too: each is put where it was, and a name in a piece stays the program's.
#[test]
fn calls_in_calls_go_where_they_were() {
    let m = macros(vec![
        one("two", Makes::Expr, &[expr("a"), expr("b")], "two(a, b)", "[id(b), a, id(id(a))]"),
        one("id", Makes::Expr, &[expr("a")], "id(a)", "a"),
        one("skip", Makes::Stmts, &[], "skip()", ""),
        one("both", Makes::Stmts, &[expr("a")], "both(a)", "skip(); g(id(a)); skip(); g(two(a, 0));"),
    ]);
    let flat = |text: &str| shown(&m, text).split_whitespace().collect::<String>();
    assert_eq!(flat("fn f() { x = two(id(1), two(2, 3)) + id(4); }"), "fnf(){x=[[3,2,2],1,1]+4;}");
    assert_eq!(flat("fn f() { skip(); a; both(id(5)); skip(); b; }"), "fnf(){a;g(5);g([0,5,5]);b;}");
}

/// Other definitions read a signature and a struct, and must not have to expand anything for it.
#[test]
fn a_call_outside_a_body_is_refused() {
    let m = macros(vec![
        one("id", Makes::Expr, &[expr("e")], "id(e)", "e"),
        one("make", Makes::Items, &[hole("n", HoleKind::Name)], "fn n() {}", "fn n(a: [i64; id(3)]) { id(4); }"),
    ]);
    let why = "`id` can't be called here: what is outside a function's body has to be readable without expanding it";
    for (text, left) in [
        ("fn f(a: [i64; id(3)]) { id(4); }", "fn f(a: [i64; id(3)]) {\n    4;\n}\n"),
        ("fn f() -> [i64; id(3)] { let a: [i64; id(5)] = g(); a }", "let a: [i64; 5] = g();"),
        ("struct S { a: [i64; id(3)] }", "a: [i64; id(3)]"),
        ("fn g() { id(1); } struct S { a: [i64; id(3)] } fn h() { id(2); }", "fn h() {\n    2;\n}"),
    ] {
        assert_eq!(error(&m, text), (why.to_string(), "id"), "{text}");
        let result = expand(&m, text).formatted().unwrap().text;
        assert!(result.contains(left) && result.contains("id(3)"), "{result}");
    }
    let text = "fn f() {}";
    assert_eq!(m.expand_items("make", &tree(text), text, &tree(text).items(), None).unwrap_err().message, why);
}

/// Every use of a name is another expansion's. A list of them, searched for each, took a minute here.
#[test]
fn a_name_that_many_expansions_wrote_is_found_at_once() {
    let holes = [expr("e")];
    let m = macros(vec![one("t", Makes::Expr, &holes, "t(e)", "{ let x = e; x }")]);
    let text = format!("fn f(x: i64) {{ {} }}", "t(x);".repeat(60_000));
    let e = expand(&m, &text);
    assert_eq!(e.errors, []);
    assert!(e.text.contains("let x_60000 = x ;"), "{}", &e.text[e.text.len() - 80..]);
}

#[test]
fn an_expansion_can_nest_too_deep_for_the_parser() {
    let m = macros(vec![one("id", Makes::Expr, &[expr("e")], "id(e)", "[e]")]);
    let text = format!("fn f() {{ {}id({}0); }}", "-".repeat(100), "-".repeat(100));
    let t = tree(&text);
    assert!(m.expand(&t, &text, &t.items(), None).is_ok());
    let deep = macros(vec![one("deep", Makes::Expr, &[expr("e")], "deep(e)", &format!("{}e", "-".repeat(100)))]);
    let text = format!("fn f() {{ deep({}0); }}", "-".repeat(200));
    assert_eq!(refused(&deep, &text).message, "this expands to something that isn't rok: nested too deeply");
}

#[test]
fn every_node_knows_where_it_was_written() {
    let outer = one("check", Makes::Stmts, &[expr("c")], "check(c)", "assert(c == 0);");
    let m = macros(vec![assert_macro(), outer]);
    let text = "fn f(x: i64) { check(x + 1); }";
    let e = expand(&m, text).formatted().unwrap();
    assert!(e.text.contains("if !(x + 1 == 0) {"), "{}", e.text);
    let slice = |s: Span, of: &str| of[s.start as usize..s.end as usize].to_string();
    let mut found = Vec::new();
    for i in 0..e.tree.len() {
        let node = NodeId(u32::try_from(i).unwrap());
        let here = slice(e.tree.span(node), &e.text);
        let place = e.node_place(node);
        let trace = e.node_trace(node);
        let steps: Vec<&str> = trace.iter().map(|s| &*s.name).collect();
        match (e.tree.kind(node), here.as_str()) {
            (Kind::BinExpr, "x + 1") => {
                assert_eq!((place.file, slice(place.span, text).as_str()), (File::Source, "x + 1"));
                assert_eq!(steps, [""; 0]);
                found.push(1);
            }
            (Kind::BinExpr, "x + 1 == 0") => {
                assert_eq!(place.file, File::Template { name: "check".into(), rule: 0 });
                assert_eq!(slice(place.span, "assert(c == 0);"), "c == 0");
                assert_eq!(steps, ["check"]);
                found.push(2);
            }
            (Kind::IfExpr, _) => {
                assert_eq!(place.file, File::Template { name: "assert".into(), rule: 0 });
                assert_eq!(steps, ["assert", "check"]);
                let last = &trace[1].call;
                assert_eq!(slice(last.span, text), "check(x + 1)");
                found.push(3);
            }
            _ => {}
        }
    }
    assert_eq!(found, [1, 2, 3]);
    // Tokens too, with the commas and line breaks of the layout.
    for t in 0..e.tree.tokens().len() {
        let place = e.token_place(t);
        if place.file == File::Source && e.tree.tokens().kind(t) == Kind::Int {
            assert_eq!(slice(place.span, text), "1");
        }
    }
}

#[test]
fn an_unchanged_call_is_not_expanded_again() {
    let m = macros(vec![assert_macro(), swap_macro()]);
    let mut cache = Cache::default();
    let mut run = |text: &str| {
        let t = tree(text);
        let e = m.expand(&t, text, &t.items(), Some(&mut cache)).unwrap().unwrap();
        assert_eq!(e.text, expand(&m, text).text, "with and without a cache");
        let counts = (cache.hits, cache.misses);
        (cache.hits, cache.misses) = (0, 0);
        counts
    };
    assert_eq!(run("fn f(a: i64) { assert(a > 1); swap(a, b); }"), (0, 2));
    // Moved, spaced otherwise, in another function and with a clash: the same calls.
    assert_eq!(run("fn g(tmp: i64) {\n\n  let x = 1; swap( a,b );  assert(a>1); }"), (2, 0));
    assert_eq!(run("fn f(a: i64) { assert(a > 2); swap(a, b); }"), (1, 1));
}

#[test]
fn a_macro_changed_is_another_in_the_cache() {
    let mut cache = Cache::default();
    let text = "fn f() { m(1); }";
    for (template, misses) in [("e + 1", 1), ("e + 2", 2), ("e + 1", 2)] {
        let m = macros(vec![one("m", Makes::Expr, &[expr("e")], "m(e)", template)]);
        let e = m.expand(&tree(text), text, &tree(text).items(), Some(&mut cache)).unwrap().unwrap();
        assert!(e.text.contains(&template[2..]), "{}", e.text);
        assert_eq!(cache.misses, misses);
    }
}

#[test]
fn an_item_without_calls_costs_nothing_and_one_with_errors_is_refused() {
    let m = macros(vec![assert_macro()]);
    let text = "fn f() { g(1); } fn g() { assert(a) assert(b); } fn h() { assert(c); }";
    let t = parse(text).unwrap();
    assert!(m.expand(&t, text, &t.items()[0..1], None).unwrap().is_none());
    assert_eq!(m.expand(&t, text, &t.items()[1..2], None).unwrap_err().message, "expected `;`");
    assert!(m.expand(&t, text, &t.items()[2..3], None).unwrap().is_some());
    assert!(m.expand(&t, text, &[], None).is_err());
}

#[test]
fn a_faulty_macro_is_refused_where_it_is_wrong() {
    use HoleKind::{Expr, Name, Stmt, Type};
    let holes = [hole("e", Expr), hole("es", Expr), hole("fs", Expr), hole("n", Name), hole("t", Type), hole("s", Stmt)];
    let check = |names: &[&str], makes, pattern: &str, template: &str| {
        let holes: Vec<Hole> = names.iter().map(|n| *holes.iter().find(|h| h.name == *n).unwrap()).collect();
        let e = Macro::new("m", makes, &[RuleText { holes: &holes, pattern, template }]).unwrap_err();
        let of = if e.in_template { template } else { pattern };
        format!("{} @ {}", e.message, &of[e.span.start as usize..e.span.end as usize])
    };
    let expr = |names: &[&str], pattern: &str, template: &str| check(names, Makes::Expr, pattern, template);
    assert_eq!(expr(&["e"], "m()", "1"), "the pattern doesn't have the hole `e` @ ");
    assert_eq!(expr(&["e", "e"], "m(e)", "1"), "two holes are named `e` @ ");
    assert_eq!(expr(&["e"], "m(e, e)", "1"), "`e` is twice in the pattern @ e");
    assert_eq!(expr(&["e"], "k(e)", "1"), "the pattern has to be a call, `m(…)` @ k(e)");
    // The parser's own message.
    let missing = parse("fn f() { let x = m(e\n; }").unwrap().diagnostics()[0].message;
    assert_eq!(expr(&["e"], "m(e", "1"), format!("{missing} @ "));
    assert_eq!(expr(&["e"], "m(e)", "e e"), "expected `;` @ e");
    assert_eq!(expr(&["e"], "m(e)", "1; let y = 2"), "expected one expression @ 1; let y = 2");
    assert_eq!(expr(&["e"], "m(e)", "x.e"), "`e` is an expression, which can't stand here @ e");
    assert_eq!(
        expr(&["es"], "m(/*each*/ es)", "es + 1"),
        "`es` repeats, so it has to be in an element with `/*each*/` for its repetition @ es"
    );
    assert_eq!(
        expr(&["es", "fs"], "m(/*each*/ es, /*each*/ fs)", "1"),
        "a list can have one repeated element: where would the first end? @ fs"
    );
    assert_eq!(
        expr(&["es", "fs"], "m([/*each*/ es], [/*each*/ fs])", "g(/*each*/ es + fs)"),
        "`es` and `fs` repeat separately in the pattern, so not together here @ es + fs"
    );
    assert_eq!(expr(&["e"], "m(e)", "g(/*each*/ e)"), "no hole in this repeats, so how often is it? @ e");
    assert_eq!(expr(&["e"], "m(1 + /*each*/ e)", "1"), "every `/*each*/` goes right before an element of a list @ /*each*/");
    assert_eq!(check(&["e"], Makes::Stmts, "m(e)", "let x = e; x"), "the last statement needs a `;` @ let x = e; x");
    assert_eq!(check(&["n"], Makes::Items, "struct n {}", "fn helper() {}"), "an item's name has to come from the call @ helper");
    assert_eq!(expr(&["t"], "m(t)", "1"), "`t` is a type, which can't stand here @ t");
    assert_eq!(expr(&["s"], "m({ s; })", "s"), "`s` is a statement, which can't stand here @ s");
    let deep = "(".repeat(200) + "1" + &")".repeat(200);
    assert!(Macro::new("m", Makes::Expr, &[RuleText { holes: &[], pattern: "m()", template: &deep }]).is_ok());
    let long = format!("1{}", " + 1".repeat(1000));
    assert_eq!(expr(&[], "m()", &long).split(" @").next(), Some("a macro may nest 256 levels deep"));
}

#[test]
fn a_long_chain_in_a_call_does_not_overflow_the_stack() {
    let m = macros(vec![assert_macro()]);
    let text = format!("fn f() {{ assert(x{}); }}", " + x".repeat(50_000));
    assert_eq!(expand(&m, &text).errors, []);
}

#[test]
fn an_if_at_the_end_of_a_block_is_a_statement_too() {
    let m = macros(vec![one("twice", Makes::Stmts, &[hole("s", HoleKind::Stmt)], "twice({ /*each*/ s; })", "{ /*each*/ s; } /*each*/ s;")]);
    let text = shown(&m, "fn f() { twice({ g(); if a { h(); } }); k(); }");
    let part = "g();\n        if a {\n            h();\n        }\n";
    assert_eq!(text, format!("fn f() {{\n    {{\n        {part}    }}\n    {}    k();\n}}\n", part.replace("\n    ", "\n")));
}

#[test]
fn a_statement_that_becomes_the_last_is_not_a_value() {
    let holes = [hole("s", HoleKind::Stmt)];
    let m = macros(vec![one("first", Makes::Stmts, &holes, "first({ /*each*/ s; 0 })", "loop { /*each*/ s; }")]);
    let text = shown(&m, "fn f() { first({ g(); if a { 1 } else { 2 } 0 }); }");
    assert_eq!(
        text,
        "fn f() {\n    loop {\n        g();\n        if a {\n            1\n        } else {\n            2\n        };\n    };\n}\n"
    );
}

#[test]
fn a_statement_from_the_end_of_a_block_is_not_a_value_either() {
    let m = macros(vec![
        one("once", Makes::Stmts, &[hole("s", HoleKind::Stmt)], "once({ /*each*/ s; })", "/*each*/ s;"),
        one("forever", Makes::Stmts, &[hole("s", HoleKind::Stmt)], "forever({ /*each*/ s; })", "loop { /*each*/ s; }"),
    ]);
    let flat = |text: &str| shown(&m, text).split_whitespace().collect::<Vec<_>>().join(" ");
    for (piece, end) in
        [("if a { 1 } else { 2 }", ";"), ("{ 7 }", ";"), ("loop { break 3 }", ";"), ("if a { g(); }", ""), ("while a { g(); }", "")]
    {
        assert_eq!(flat(&format!("fn f() -> i64 {{ once({{ {piece} }}); }}")), format!("fn f() -> i64 {{ {piece}{end} }}"));
        assert_eq!(
            flat(&format!("fn f() -> i64 {{ forever({{ {piece} }}); 1 }}")),
            format!("fn f() -> i64 {{ loop {{ {piece}{end} }} 1 }}")
        );
    }
}

#[test]
fn a_stray_token_after_an_item_is_not_its_error() {
    let m = macros(vec![assert_macro()]);
    let run = |text: &str| {
        let t = parse(text).unwrap();
        m.expand(&t, text, &t.items()[..1], None).map(|e| e.is_some()).map_err(|e| e.message)
    };
    assert_eq!(run("fn f() { assert(a); }\n) fn h() {}"), Ok(true));
    assert_eq!(run("fn f() { assert(a); if a { }\nfn h() {}"), Err("expected `}`".to_string()));
    assert_eq!(run("fn f() { assert(a);"), Err("expected `}`".to_string()));
    assert!(run("struct S { a: i64\nfn h() {}").is_err());
}

#[test]
fn a_comma_has_its_own_place() {
    let m = macros(vec![assert_macro()]);
    let long = "a_long_name_for_an_argument";
    let text = format!("fn f() {{ assert(g({long}, {long}, {long}, {long})); g(a, b,); }}");
    let e = expand(&m, &text).formatted().unwrap();
    let commas = (0..e.tree.tokens().len()).filter(|&t| e.tree.tokens().kind(t) == Kind::Comma);
    let places: Vec<&str> = commas.map(|t| e.token_place(t).span).map(|s| &text[s.start as usize..s.end as usize]).collect();
    // `rok fmt` broke the first list and put a comma at its end, and took the last one out of the second.
    assert_eq!(places, [",", ",", ",", long, ","], "{}", e.text);
}
