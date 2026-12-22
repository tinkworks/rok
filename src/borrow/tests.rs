//! What no program in tests/check can say, and the judge: generated programs run in a machine that watches
//! every access.

use std::collections::BTreeMap;

use super::machine::Machine;
use super::written::{COMMON, written};
use super::*;
use crate::lower;
use crate::lower::tests::function;
use crate::query::{Db, View};

/// The definitions of a program, where `Owner` stands in for a type that owns memory: there is none yet.
struct Standin<'v>(View<'v>, DefId);

impl<'v> Structs<'v> for Standin<'v> {
    fn signature(&mut self, def: DefId) -> Result<&'v Sig, Cycle> {
        self.0.signature(def)
    }

    fn owns(&self, def: DefId) -> bool {
        self.0.def_key(def).name == "Owner"
    }
}

impl<'v> Env<'v> for Standin<'v> {
    fn name(&self, def: DefId) -> &'v str {
        self.0.def_key(def).name
    }

    fn ast(&mut self) -> Result<Option<Ast<'v>>, Cycle> {
        Ok(self.0.def_form(self.1)?.ast())
    }
}

/// Its unused results and variables say so, for this isn't about them.
fn db(text: &str) -> Db {
    lower::tests::db(&[text])
}

thread_local! {
    pub(super) static FEW: std::cell::Cell<usize> = const { std::cell::Cell::new(FEW_ARGS) };
    /// The steps that calls with many arguments took in this thread.
    pub(super) static CROWD_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The errors in the function `name`: codes, and the text each is at, as the test wrote it.
fn errors(view: View<'_>, name: &str) -> Vec<String> {
    let def = function(view, name);
    let typed = view.type_check(def).unwrap();
    let said: Vec<_> = typed.diagnostics.iter().map(|d| view.show(def, d).unwrap().main.message).collect();
    let text = &view.parse_file(view.files()[0]).unwrap().text;
    assert!(!typed.broken, "{said:?} in {}", &**text);
    let found = check(typed, &mut Standin(view, def)).unwrap();
    if typed.body().is_some_and(|b| b.exprs().len() < 2_000) {
        // A call's arguments are looked at all at once if they are many. That says what looking at each by itself does.
        FEW.set(0);
        let at_once = check(typed, &mut Standin(view, def)).unwrap();
        FEW.set(FEW_ARGS);
        assert_eq!(at_once.diagnostics, found.diagnostics, "{}", &**text);
    }
    assert_eq!(found.broken, !found.diagnostics.is_empty());
    let show = |d| {
        let shown = view.show(def, d).unwrap();
        let at = &text[shown.main.span.start as usize..shown.main.span.end as usize];
        let written: String =
            at.split_inclusive(|c: char| !c.is_ascii_alphanumeric() && c != '_').map(|w| w.trim_start_matches('_')).collect();
        format!("{} {written}", shown.code.as_str())
    };
    found.diagnostics.iter().map(show).collect()
}

const NONE: [&str; 0] = [];

/// The errors in a function with this body and these parameters.
fn body(params: &str, body: &str) -> Vec<String> {
    let mut db = db(&format!("{COMMON}fn f({params}) {{ {body} }}"));
    errors(db.sync(), "f")
}

#[test]
fn a_large_value_is_moved_and_a_small_one_is_copied() {
    for (text, want) in [
        ("let o = big(1); eat(o); eat(o);", &["R0304 o"][..]),
        ("let o = big(1); look(&o); eat(o);", &NONE),
        ("let o = big(1); eat(o); look(&o); eat(o);", &["R0304 o"]),
        // It is moved if anything in it is.
        ("let b = Both { o: big(1), n: 1 }; let _c = b; print_i64(b.n);", &["R0304 b.n"]),
        ("let b = [big(1), big(2)]; let _c = b; let _d = b;", &["R0304 b"]),
        ("let p = P { a: 1, b: 2, c: [3, 4] }; let _q = p; let _r = p; print_i64(p.a);", &NONE),
        // On one way, and the next time round.
        ("let o = big(1); if c { eat(o); } eat(o);", &["R0304 o"]),
        ("let o = big(1); if c { eat(o); return; } eat(o);", &NONE),
        ("let o = big(1); while c { eat(o); }", &["R0304 o"]),
        ("let mut o = big(1); while c { eat(o); o = big(2); }", &NONE),
        ("let mut o = big(1); while c { eat(o); if c { continue; } o = big(2); }", &["R0304 o"]),
        // Given another, which only a `mut` can be.
        ("let o = big(1); eat(o); o = big(2); look(&o);", &["R0301 o"]),
        // Out of a part, or from behind a reference.
        ("let b = Both { o: big(1), n: 1 }; eat(b.o);", &["R0305 b.o"]),
        ("let o = big(1); let r = &o; eat(*r);", &["R0305 *r"]),
        ("let os = [big(1), big(2)]; eat(os[0]);", &["R0305 os[0]"]),
        ("let os = [big(1); 2]; look(&os[1]);", &NONE),
        ("eat(Both { o: big(1), n: 1 }.o);", &NONE),
        ("let o = big(1); let r = &o; eat(o); look(r);", &["R0306 o"]),
    ] {
        assert_eq!(body("c: bool", text), want, "{text}");
    }
}

/// What runs only sometimes gives nothing for sure, and what always runs takes away for sure.
#[test]
fn what_a_condition_does_is_done_on_the_ways_that_run_it() {
    for (text, want) in [
        ("let x: i64; if c && { x = 1; true } {} print_i64(x);", &["R0303 x"][..]),
        ("let x: i64; if c || { x = 1; true } {} print_i64(x);", &["R0303 x"]),
        ("let x: i64; if { x = 1; c } && c {} print_i64(x);", &NONE),
        ("let a = 1; let r: &i64; if c || { r = &a; true } {} print_i64(*r);", &["R0303 r"]),
        ("let mut a = 1; let r = &a; if c && { a = 2; true } {} print_i64(*r);", &["R0306 a"]),
        ("let o = big(1); if c && eat(o) == 1 {} look(&o);", &["R0304 o"]),
        // The condition runs even if the body never comes round.
        ("let o = big(1); while eat(o) == 1 { return; } look(&o);", &["R0304 o"]),
        ("let x: i64; while { x = 1; c } { return; } print_i64(x);", &NONE),
        ("let mut a = 1; let r = &a; while { a = 2; c } { return; } print_i64(*r);", &["R0306 a"]),
    ] {
        assert_eq!(body("c: bool", text), want, "{text}");
    }
}

/// Two `&mut`s that are both in use refer to different things, whichever each of them has.
#[test]
fn references_may_trade_places() {
    let params = "c: bool, n: i64, a: &mut [i64], b: &mut [i64]";
    let common = "row(x, y); x[0] = 1; y[0] = x[0];";
    for (text, want) in [
        (format!("let mut x = a; let mut y = b; let mut i = 0; while i < n {{ {common} let t = x; x = y; y = t; i += 1; }}"), &NONE[..]),
        (
            format!("let mut x = alloc_array(n); let mut y = alloc_array(n); while c {{ {common} let t = x; x = y; y = t; }} {common}"),
            &NONE,
        ),
        (format!("let mut x = a; let mut y = b; if c {{ x = b; y = a; }} {common}"), &NONE),
        (format!("let x: &mut [i64]; let y: &mut [i64]; if c {{ x = a; y = b; }} else {{ x = b; y = a; }} {common}"), &NONE),
        (
            format!(
                "let mut p = [1]; let mut q = [2]; let mut x: &mut [i64] = &mut p; let mut y: &mut [i64] = &mut q; while c {{ {common} let t = x; x = y; y = t; }}"
            ),
            &NONE,
        ),
        // Each of the two is the other's here on one way.
        ("let mut x = a; let mut y = b; if c { y = x; } x[0] = 1; y[0] = 1;".into(), &["R0306 x[0]"]),
        ("let mut x = a; let mut y = b; while c { x[0] = 1; y[0] = 1; y = x; }".into(), &["R0306 x[0]"]),
        ("let mut x = a; let mut y = b; while c { row(x, y); let t = x; x = y; y = x; t[0] = 1; }".into(), &["R0306 x"]),
        // What they refer to is still theirs alone.
        (
            "let mut p = [1]; let mut x: &mut [i64] = &mut p; let mut y = b; while c { let t = x; x = y; y = t; p[0] = 1; }".into(),
            &["R0306 p[0]"],
        ),
    ] {
        let mut db = db(&format!(
            "{COMMON} fn row(from: &mut [i64], to: &mut [i64]) {{ to[0] = from[0]; from[0] = 1; }} fn f({params}) {{ {text} }}"
        ));
        assert_eq!(errors(db.sync(), "f"), want, "{text}");
    }
}

/// References passed round in a loop, each to the next.
fn rotating(n: usize, mutable: bool) -> String {
    let m = if mutable { "&mut " } else { "&" };
    let mut text = String::new();
    for i in 0..n {
        text += &format!("let mut x{i} = {i}; let mut r{i} = {m}x{i};\n");
    }
    text += "while c {\n";
    text += &format!("let t = r{};\n", n - 1);
    for i in (1..n).rev() {
        text += &format!("r{i} = r{};\n", i - 1);
    }
    text + "r0 = t;\n}\n" + &(0..n).map(|i| format!("print_i64(*r{i});\n")).collect::<Vec<_>>().concat()
}

/// `r` may refer to `n` things, and what it refers to is changed `m` times while `k` references to another part are needed.
fn two_fields(n: usize, k: usize, m: usize) -> String {
    let lines = |n: usize, line: &dyn Fn(usize) -> String| (0..n).map(line).collect::<Vec<_>>().concat();
    "let mut r = &mut *q;\n".to_string()
        + &lines(n, &|i| format!("let mut x{i} = P {{ a: 1, b: 1, c: [1, 1] }}; if c {{ r = &mut x{i}; }}\n"))
        + &lines(k, &|i| format!("let s{i} = &r.a;\n"))
        + &lines(m, &|_| "r.b = 1;\n".into())
        + &lines(k, &|i| format!("print_i64(*s{i});\n"))
}

#[test]
fn a_function_that_takes_too_long_to_check_says_so() {
    assert_eq!(body("c: bool", &rotating(60, false)), NONE);
    assert_eq!(body("c: bool", &rotating(60, true)), NONE);
    for mutable in [false, true] {
        assert_eq!(body("c: bool", &rotating(600, mutable)), ["R0309 f"]);
    }
    // Looking and finding nothing is work, too: one field is read through many references to many things, and another changed.
    assert_eq!(body("c: bool, q: &mut P", &two_fields(50, 10, 50)), NONE);
    assert_eq!(body("c: bool, q: &mut P", &two_fields(700, 50, 700)), ["R0309 f"]);
    // What a call returns may come from each reference that it was given, and they are put together one by one.
    for (n, want) in [(20, &NONE[..]), (1500, &["R0309 f"][..])] {
        let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<Vec<_>>();
        let (own, args) = (each(&|i| format!("let y{i} = {i};\n")).concat(), each(&|i| format!("&y{i}")).join(", "));
        let text = own + &rotating(60, false).replace("while c {\n", &format!("while c {{\nlet _ = any({args});\n"));
        let params = each(&|i| format!("p{i}: &i64")).join(", ").replacen("p0", "p", 1).replace(" p", " _p");
        let mut db = db(&format!("fn any({params}) -> &i64 {{ p }} fn f(c: bool) {{ {text} }}"));
        assert_eq!(errors(db.sync(), "f"), want, "{n} references");
    }
    // So is passing over the arguments before, in call after call, and comparing each that has an error with all others.
    let each = |n: usize, one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
    for (n, m, calls, last) in [(5_000, 1, 2, None), (5_000, 1, 9, Some("R0309 f")), (3_000, 3_000, 1, Some("R0309 f"))] {
        let params = each(n, &|i| format!("p{i}: &mut i64, ")) + &each(m, &|i| format!("v{i}: i64, "));
        let own = each(n, &|i| format!("let mut x{i} = 1;\n"));
        let values = if m == 1 { "*q".into() } else { each(m, &|i| format!("{{ x{i} = 2; 1 }}, ")) };
        let call = format!("many({}{values});\n", each(n, &|i| format!("&mut x{i}, "))).repeat(calls);
        let mut db = db(&format!("fn many({params}) {{ }} fn f(q: &mut i64) {{ {own} {call} *q = 1; }}"));
        let found = errors(db.sync(), "f");
        assert!(found.iter().map(String::as_str).find(|e| e.starts_with("R0309")) == last, "{n} references, {calls} calls");
        assert_eq!(found.is_empty(), last.is_none());
    }
    // One after the other is no work, however many.
    let one: String = (0..20_000).map(|i| format!("let r{i} = &mut p[{i}]; *r{i} += 1;\n")).collect::<Vec<_>>().concat();
    assert_eq!(body("p: &mut [i64]", &one), NONE);
}

/// A call with thousands of `&mut`s: each is told from all others at once, also if they are parts of one thing.
#[test]
fn a_call_may_be_given_thousands_of_references() {
    let n = 5_000;
    let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<Vec<_>>();
    let params = each(&|i| format!("p{i}: &mut i64, ")).concat();
    let fields = each(&|i| format!("a{i}: i64, ")).concat();
    let own = each(&|i| format!("let mut x{i} = {i};\n")).concat();
    let (variables, parts) = (each(&|i| format!("&mut x{i}, ")).concat(), each(&|i| format!("&mut w.a{i}, ")).concat());
    let last = n - 1;
    for (args, want) in [
        (format!("{variables}*q"), vec![]),
        (format!("{parts}*q"), vec![]),
        (format!("{parts}w.a7"), vec![]),
        (format!("{variables}{{ x7 = 1; 1 }}"), vec!["R0306 x7".to_string()]),
        (format!("{}*q", variables.replacen(&format!("&mut x{last}"), "&mut x7", 1)), vec!["R0306 &mut x7".into()]),
        (format!("{}*q", parts.replacen(&format!("&mut w.a{last}"), "&mut w.a7", 1)), vec!["R0306 &mut w.a7".into()]),
    ] {
        let mut db =
            db(&format!("struct W {{ {fields} }} fn many({params} v: i64) {{ }} fn f(w: &mut W, q: &mut i64) {{ {own} many({args}); }}"));
        assert_eq!(errors(db.sync(), "f"), want, "{}", &args[args.len() - 30..]);
    }
}

/// Looking at all arguments at once is given up when it takes too many steps, before they are done, and looking at each says the same.
#[test]
fn a_call_with_a_long_chain_of_references_is_looked_at_one_by_one() {
    let (n, deep) = (1_000, 100);
    let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
    let types = "struct D0 { a: i64 }\n".to_string()
        + &(1..=deep).map(|i| format!("struct D{i} {{ a: D{} }}\n", i - 1)).collect::<Vec<_>>().concat();
    let params = each(&|i| format!("p{i}: &mut i64, "));
    let chain = each(&|i| match i {
        0 => format!("let r0 = &mut w{};\n", ".a".repeat(deep + 1)),
        _ => format!("let r{i} = &mut *r{};\n", i - 1),
    });
    let call = format!("many({}*q);\n", each(&|i| format!("r{i}, ")));
    let run = |few: usize, calls: usize| {
        let calls = call.repeat(calls);
        let mut db = db(&format!("{types} fn many({params} v: i64) {{ }} fn f(w: &mut D{deep}, q: &mut i64) {{ {chain} {calls} }}"));
        FEW.set(few);
        CROWD_STEPS.set(0);
        let found = errors(db.sync(), "f");
        FEW.set(FEW_ARGS);
        (found, CROWD_STEPS.get())
    };
    let (one_by_one, none) = run(usize::MAX, 1);
    assert_eq!((one_by_one.len(), none), (n - 1, 0));
    let (found, steps) = run(FEW_ARGS, 1);
    assert!(found == one_by_one, "{} errors, the first {:?}", found.len(), found.first());
    // All of it would be 50 million. One reference more than the limit is a hundred.
    let most = MOST_CROWD_STEPS..MOST_CROWD_STEPS + 2 * deep;
    assert!(most.contains(&steps), "{steps}");
    // Once for a function, not once for each call.
    let (_, steps) = run(FEW_ARGS, 3);
    assert!(steps < MOST_CROWD_STEPS + 6 * deep, "{steps}");
}

/// Each place that an expression can be in, with one in it that has an error of its own. rok#123 passed over the
/// whole of a function whose value was weakened.
#[test]
fn an_error_is_found_wherever_it_is_written() {
    let common = format!("{COMMON} fn shared(x: &i64, y: &i64) -> i64 {{ *x + *y }} fn slice(x: &[i64]) -> i64 {{ x[0] }}");
    let int = "{ let a = 1; a = 2; a }";
    let exact = "{ let a = 1; a = 2; print_i64(a); r }";
    // `NUM` is an integer, `REF` the `&mut i64` called `r`.
    let places = [
        // The function's value: as it is, weakened, and through blocks, branches and loops.
        ("-> &mut i64", "REF"),
        ("-> &i64", "REF"),
        ("-> &i64", "{ REF }"),
        ("-> &i64", "if c { REF } else { r }"),
        ("-> &i64", "if c { r } else { REF }"),
        ("-> &i64", "if c { r } else if d { REF } else { r }"),
        ("-> &i64", "loop { break REF; }"),
        ("-> &i64", "return REF;"),
        ("-> &i64", "if c { return REF; } r"),
        ("-> &[i64]", "let i = NUM; q.c[i] = 1; &mut q.c"),
        ("-> &i64", "let i = NUM; print_i64(i); r"),
        ("-> i64", "NUM"),
        ("-> P", "P { a: NUM, b: 1, c: [1, 2] }"),
        // Arguments, weakened or not.
        ("", "print_i64(shared(REF, &1));"),
        ("", "print_i64(shared(&1, REF));"),
        ("", "mix(REF, &1);"),
        ("", "print_i64(slice(&mut [1, NUM]));"),
        ("", "print_i64(shared(if c { REF } else { r }, &1));"),
        ("", "print_i64(shared(loop { break REF; }, &1));"),
        ("", "print_i64(NUM);"),
        ("", "let b: &mut [i64] = alloc_array(NUM); b[0] = 1;"),
        // Statements.
        ("", "let b: &i64 = REF; print_i64(*b);"),
        ("", "let b: &i64; b = REF; print_i64(*b);"),
        ("", "let b: &i64 = if c { REF } else { r }; print_i64(*b);"),
        ("", "NUM;"),
        ("", "q.a = NUM;"),
        ("", "q.c[NUM] = 1;"),
        ("", "q.a += NUM;"),
        ("", "q.c[NUM] += 1;"),
        ("", "*REF = 1;"),
        ("", "return; NUM;"),
        // In other expressions.
        ("", "print_i64(P { a: 1, b: NUM, c: [1, 2] }.b);"),
        ("", "print_i64(P { a: 1, b: 1, c: [NUM; 2] }.c[0]);"),
        ("", "print_i64([1, 2][NUM]);"),
        ("", "print_i64((&[1, 2])[NUM]);"),
        ("", "print_i64(*&NUM);"),
        ("", "print_i64(*REF);"),
        ("", "print_i64(-NUM + 1);"),
        ("", "print_i64(1 + NUM);"),
        ("", "print_i64(i64(u64(NUM)));"),
        ("", "print_i64(if NUM == 1 { 1 } else { 2 });"),
        ("", "print_i64(if c && NUM == 1 { 1 } else { 2 });"),
        ("", "print_i64(if c || d || NUM == 1 { 1 } else { 2 });"),
        ("", "if c { NUM; }"),
        ("", "if c { } else if NUM == 1 { }"),
        ("", "while NUM == 1 { }"),
        ("", "while c { NUM; }"),
        ("", "loop { NUM; if c { continue; } break; }"),
    ];
    for (ret, text) in places {
        let text = text.replace("NUM", int).replace("REF", exact);
        let mut db = db(&format!("{common} fn f(c: bool, d: bool, q: &mut P, r: &mut i64) {ret} {{ {text} }}"));
        let found = errors(db.sync(), "f");
        // Some say another thing about `r` too.
        assert!(found.contains(&"R0301 a".to_string()), "{ret} {{ {text} }}: {found:?}");
    }
}

/// The programs of the review of rok#102 that were let through.
#[test]
fn what_leaves_a_function_weakened_is_looked_at_too() {
    let of = |text: &str| errors(db(text).sync(), "f");
    assert_eq!(of("fn f(x: &mut i64) -> &i64 { let a = 1; a = 2; let b: i64; print_i64(a + b); x }"), ["R0301 a", "R0303 b"]);
    assert_eq!(of("fn f(a: [i64; 2]) -> &[i64] { &a }"), ["R0308 &a"]);
    assert_eq!(of("fn f(mut a: i64) -> &i64 { &mut a }"), ["R0308 &mut a"]);
    assert_eq!(of("fn f(mut a: i64) -> &i64 { let r = &mut a; r }"), ["R0308 r"]);
    assert_eq!(of("fn f(mut a: [i64; 2]) -> &mut [i64] { let r = &mut a; r }"), ["R0308 r"]);
    assert_eq!(of("fn f(x: &mut [i64; 2]) -> &[i64] { x }"), NONE);
    // It ends twice, which is one mistake.
    assert_eq!(of("fn f() -> &i64 { { let x = 1; &x } }"), ["R0308 &x"]);
}

#[test]
fn copy_and_len_take_nothing_away() {
    for (text, want) in [
        ("let o = big(1); eat(o.copy()); eat(o);", &NONE[..]),
        ("let o = big(1); eat(o); eat(o.copy());", &["R0304 o"]),
        ("let b = Both { o: big(1), n: 1 }; eat(b.o.copy()); let r = &b; eat(r.o.copy()); eat(b.o.copy());", &NONE),
        ("let a = [1; 9]; let n = a.len(); let b = a; print_i64(n + b.len());", &NONE),
        ("let a = [1; 9]; let b = a; print_i64(a.len() + b[0]);", &["R0304 a"]),
        // They read what they are of, and are done then.
        ("let mut p = P { a: 1, b: 2, c: [3, 4] }; let r = &mut p; let q = p.copy(); r.a = q.a;", &["R0306 p"]),
        ("let mut p = P { a: 1, b: 2, c: [3, 4] }; let r = &mut p; let q = r.copy(); r.a = q.a; p.b = r.c.len();", &NONE),
        ("let mut a = [1, 2]; let r = &mut a; r[r.len() - 1] = 3; a[0] = a.len();", &NONE),
        ("let x: [i64; 2]; print_i64(x.len());", &["R0303 x"]),
    ] {
        assert_eq!(body("", text), want, "{text}");
    }
}

/// Rule 6 of docs/borrow.md: a `&mut` that is an argument excludes other uses from when the call begins.
#[test]
fn arguments_may_read_what_the_call_changes() {
    let params = "c: bool, p: &mut P, mut r: &mut i64, other: &mut i64, xs: &mut [i64]";
    for (text, want) in [
        // A variable, a field, an element, and what a `&mut` refers to.
        ("let mut x = 1; put(&mut x, x);", &NONE[..]),
        ("let mut x = 1; put(&mut x, x * 2 + get(&x));", &NONE),
        ("let mut q = *p; put(&mut q.a, q.a + q.b + q.c[0]); all(&mut q, q, q.a);", &NONE),
        ("put(r, *r); put(&mut *r, *r); put(&mut p.a, p.a + p.c[1]); all(p, *p, p.b); all(p, p.copy(), get(&p.a));", &NONE),
        ("fill(xs, xs.len(), xs[0]); put(&mut xs[xs.len() - 1], xs[0]); fill(&mut p.c, p.c.len(), p.c[1]);", &NONE),
        // Nested, in branches, and on the way out.
        ("put(r, bump(other, *r)); put(r, if c && *r > 1 { *r } else { 2 });", &NONE),
        ("put(r, { let s = &*r; let t = s; *t + *s });", &NONE),
        ("put(r, { let mut i = 0; while i < *r { i += *r; } i });", &NONE),
        ("while c { put(r, if *r > 1 { break } else { *r }); put(r, if *r > 1 { continue } else { *r }); }", &NONE),
        ("put(r, if *r > 1 { return; } else { *r }); *r = 1;", &NONE),
        ("let s = &*r; put(r, *s);", &NONE),
        // What is read may not be kept until the call or after it.
        ("let mut x = 1; mix(&mut x, &x);", &["R0306 &x"]),
        ("mix(r, r);", &["R0306 r"]),
        ("mix(&mut p.a, part(p));", &["R0306 p"]),
        ("mix(&mut p.a, &p.b);", &NONE),
        ("let mut s = &*r; put(r, { s = &*r; 1 }); print_i64(*s);", &["R0306 r"]),
        ("let s = &*r; put(r, 1); print_i64(*s);", &["R0306 r"]),
        ("let s = &*r; put(r, *s); print_i64(*s);", &["R0306 r"]),
        // A change inside a change, whatever makes it.
        ("put(r, bump(r, 1) * 2);", &["R0306 r"]),
        ("let mut x = 1; put(&mut x, bump(&mut x, 1) * 2);", &["R0306 &mut x"]),
        ("let mut x = 1; put(&mut x, { x = 2; x });", &["R0306 x"]),
        ("let mut x = 1; put(&mut x, { x += 2; x });", &["R0306 x"]),
        ("let mut x = 1; put(&mut x, { let y = &mut x; *y = 1; 1 });", &["R0306 &mut x"]),
        ("put(r, if c { *r = 1; 1 } else { 2 });", &["R0306 *r"]),
        ("if c && bump(r, bump(r, 1)) > 1 { }", &["R0306 r"]),
        ("while bump(r, bump(r, 1)) > 1 { }", &["R0306 r"]),
        ("two(&mut p.a, &mut p.a); two(&mut p.a, &mut p.b); pair(r, 1, r, *r);", &["R0306 &mut p.a", "R0306 r"]),
        // One is a part of the other, whichever comes first.
        ("part2(p, &mut p.a, 1, *r); part2(&mut *p, other, p.b, *r);", &["R0306 &mut p.a"]),
        ("part1(&mut p.a, p, 1, *r);", &["R0306 p"]),
        ("let mut o = big(1); put(&mut o.h, eat(o));", &["R0306 o"]),
        // Only the way that the reference was borrowed can still read.
        ("let mut x = 1; let s = &mut x; put(s, x);", &["R0306 x"]),
        ("let mut x = 1; let s = &mut x; put(&mut x, *s);", &["R0306 &mut x"]),
        ("let s = &mut *r; put(s, *r);", &["R0306 *r"]),
        ("put(at(xs, 0), xs[0]);", &["R0306 xs[0]"]),
        ("put(&mut *at(xs, 0), xs[0]);", &["R0306 xs[0]"]),
        ("put(if c { r } else { other }, *r);", &["R0306 *r"]),
        // Another reference in the variable: what it was before is still what the call changes.
        ("put(r, { r = other; *r });", &NONE),
        ("put(r, { r = other; 1 }); *r = 1;", &NONE),
        ("put(r, { if c { r = other; } *r });", &NONE),
        ("let s = &*r; put(r, { r = other; 1 }); print_i64(*s);", &["R0306 r"]),
        ("let s = &*r; put(r, { if c { r = other; } 1 }); print_i64(*s);", &["R0306 r"]),
        ("let mut s = &*other; put(r, { s = &*r; r = other; 1 }); print_i64(*s);", &["R0306 r"]),
    ] {
        let mut db = db(&format!(
            "{COMMON} fn at(xs: &mut [i64], i: i64) -> &mut i64 {{ &mut xs[i] }} fn part1(x: &mut i64, p: &mut P, n: i64, m: i64) {{ *x = n; p.a = m; }}
             fn part2(p: &mut P, x: &mut i64, n: i64, m: i64) {{ *x = n; p.a = m; }} fn f({params}) {{ {} }}",
            text.replace("all(", "let _ = all(").replace("fill(", "let _ = fill(").replace("pair(", "let _ = pair(")
        ));
        assert_eq!(errors(db.sync(), "f"), want, "{text}");
    }
}

/// `x.len()` reads what is in no element, and only that.
#[test]
fn a_length_can_be_read_while_an_element_is_borrowed() {
    for (text, want) in [
        ("let r = &mut a[0]; *r = a.len(); *r += 1;", &NONE[..]),
        ("let r = &mut xs[0]; while xs.len() > *r { *r += 1; }", &NONE),
        ("let r = &mut p.c[1]; *r = p.c.len(); *r += 1;", &NONE),
        ("let r = &mut ps[0].c[1]; *r = ps.len() + ps[1].c.len(); *r += 1;", &NONE),
        ("two(&mut xs[0], &mut p.c[xs.len() - 1]);", &NONE),
        // All of it is borrowed, or could be by what is known.
        ("let r = &mut a; let n = a.len(); r[0] = n;", &["R0306 a"]),
        ("let r = &mut *xs; let n = xs.len(); r[0] = n;", &["R0306 xs"]),
        ("let r = &mut *p; let n = p.c.len(); r.a = n;", &["R0306 p.c"]),
        ("let r = &mut ps[0]; let n = ps[1].c.len(); r.a = n;", &["R0306 ps[1].c"]),
        ("let r = at(xs, 0); *r = xs.len(); *r += 1;", &["R0306 xs"]),
        // Nothing but the length, and `copy()` is no length.
        ("let r = &mut a[0]; let b = a.copy(); *r = b[0];", &["R0306 a"]),
        ("let r = &mut a[0]; let b = &a; *r = b.len();", &["R0306 &a"]),
        ("let r = &mut xs[0]; *r = count(xs); *r += 1;", &["R0306 xs"]),
        // It needs a value, and a reference that is still good.
        ("let b = [1; 9]; let c = b; print_i64(b.len() + c[0]);", &["R0304 b"]),
        ("let r: &[i64] = &a; a[0] = 1; print_i64(r.len());", &["R0306 a[0]"]),
        ("let r = &mut a[{ a = [1, 2]; a.len() - 1 }]; *r = a.len(); *r = 1;", &NONE),
    ] {
        let mut db = db(&format!(
            "{COMMON} fn at(xs: &mut [i64], i: i64) -> &mut i64 {{ &mut xs[i] }} fn count(xs: &[i64]) -> i64 {{ xs.len() }}
             fn f(xs: &mut [i64], p: &mut P, ps: &mut [P]) {{ let mut a = [1, 2]; {text} print_i64(a[0]); }}"
        ));
        assert_eq!(errors(db.sync(), "f"), want, "{text}");
    }
}

/// The text after every fix that the errors offer, one after the other, and the errors that are left.
fn fixed(text: &str) -> (String, usize) {
    let mut text = text.to_string();
    for _ in 0..10 {
        let mut db = Db::new();
        db.set_source("a.rok", text.clone()).unwrap();
        let view = db.sync();
        let defs = view.items(view.files()[0]).defs.iter();
        let all = |d| view.type_check(d).unwrap().diagnostics.iter().chain(&view.borrow_check(d).unwrap().diagnostics);
        let shown: Vec<_> = defs.flat_map(|&d| all(d).map(move |e| view.show(d, e).unwrap())).collect();
        let Some(fix) = shown.iter().find_map(|s| s.fix.clone()) else { return (text, shown.len()) };
        for e in fix.edits.iter().rev() {
            text.replace_range(e.span.start as usize..e.span.end as usize, &e.message);
        }
    }
    panic!("it never ends: {text}")
}

#[test]
fn a_change_inside_a_change_is_fixed_with_two_lines() {
    let common = "struct P { a: i64, b: i64 }
fn put(x: &mut i64, v: i64) { *x = v; }
fn bump(x: &mut i64, v: i64) -> i64 { *x += v; *x }
fn add(p: &mut P, n: u64) -> u64 { p.a += i64(n); n }
fn three(a: i64, x: &mut i64, v: i64) -> i64 { *x = v; a }
fn all(x: &mut i64, p: P) { *x = p.a; }
fn made(x: &mut i64) -> P { *x = 1; P { a: 1, b: 2 } }
";
    let whole = |body: &str| {
        format!("{common}fn main() {{\n    let mut s = 1;\n    let mut p = P {{ a: 1, b: 2 }};\n{body}    print_i64(s + p.a + p.b);\n}}\n")
    };
    for (body, want) in [
        ("    put(&mut s, bump(&mut s, 1) * 2);\n", "    let value = bump(&mut s, 1) * 2;\n    put(&mut s, value);\n"),
        ("    let n = 3; put(&mut s, bump(&mut s, n));\n", "    let n = 3; let value = bump(&mut s, n); put(&mut s, value);\n"),
        ("    let r = &mut s;\n    put(r, bump(r, 1));\n", "    let r = &mut s;\n    let value = bump(r, 1);\n    put(r, value);\n"),
        // Its type is said where the function's parameter said it.
        ("    let _ = add(&mut p, { p.a = 2; 3 });\n", "    let value: u64 = { p.a = 2; 3 };\n    let _ = add(&mut p, value);\n"),
        ("    all(&mut s, made(&mut s));\n", "    let value: P = made(&mut s);\n    all(&mut s, value);\n"),
        // A comment that says `value` takes no name, and a variable does.
        ("    put(&mut s, bump(&mut s, 1)); // value\n", "    let value = bump(&mut s, 1);\n    put(&mut s, value); // value\n"),
        (
            "    let value = 2;\n    put(&mut s, bump(&mut s, value));\n",
            "    let value = 2;\n    let value2 = bump(&mut s, value);\n    put(&mut s, value2);\n",
        ),
        // From the inside out.
        (
            "    put(&mut s, bump(&mut s, bump(&mut s, 1)));\n",
            "    let value = bump(&mut s, 1);\n    let value2 = bump(&mut s, value);\n    put(&mut s, value2);\n",
        ),
        (
            "    p.b = 1 + bump(&mut p.a, bump(&mut p.a, 1));\n",
            "    let value = bump(&mut p.a, 1);\n    p.b = 1 + bump(&mut p.a, value);\n",
        ),
        (
            "    if bump(&mut s, bump(&mut s, 1)) > 1 {\n        s = 1;\n    }\n",
            "    let value = bump(&mut s, 1);\n    if bump(&mut s, value) > 1 {\n        s = 1;\n    }\n",
        ),
    ] {
        assert_eq!(fixed(&whole(body)), (whole(want), 0));
    }
    // Nothing is offered where the argument would run earlier than something that could notice, or not as often.
    for body in [
        "    let _ = three(s, &mut s, bump(&mut s, 1));\n",
        "    let _ = three(bump(&mut p.a, 1), &mut s, bump(&mut s, 1));\n",
        "    p.a = s + bump(&mut s, bump(&mut s, 1));\n",
        "    p.a += bump(&mut p.a, bump(&mut p.a, 1));\n",
        "    while bump(&mut s, bump(&mut s, 1)) < 9 {}\n",
        "    if s > 1 && bump(&mut s, bump(&mut s, 1)) > 1 {}\n",
        "    if s > 1 {} else if bump(&mut s, bump(&mut s, 1)) > 1 {}\n",
        "    (put(&mut s, bump(&mut s, 1)));\n",
        "    let mut xs = [1, 2]; let mut i = 0; put(&mut xs[i], { i = 1; xs[i] = 3; i });\n",
        "    let mut t = 2; let mut r = &mut s; put(r, { *r = 1; r = &mut t; *r });\n",
        "    let r = &mut s; put(r, { s = 2; 1 });\n",
    ] {
        assert_eq!(fixed(&whole(body)), (whole(body), 1), "{body}");
    }
}

/// The message says to do something before the call only where that does the same, and before the statement only if that does.
#[test]
fn a_move_that_changes_the_meaning_is_not_advised() {
    const LINE: &str = "out before the call, into a variable";
    const BLOCK: &str = "out right before the call, into a variable, in a block around both";
    const ORDER: &str = "one call can't do both in this order: right before it, work its values and indexes out into variables";
    const ALONE: &str = "one call can't do both: do this in a statement of its own";
    for (text, advised) in [
        ("put(&mut s, bump(&mut s, 1) * 2);", LINE),
        ("p = 1 + bump(&mut s, bump(&mut s, 1));", LINE),
        // It only reads, and so does what is before it.
        ("let mut i = 0; i += 1; put(&mut xs[i], *&mut xs[0]);", LINE),
        // On a line before, it would run once, or before another change, or although the call doesn't.
        ("while bump(&mut s, bump(&mut s, 1)) < 9 {}", BLOCK),
        ("let _ = bump(&mut s, 1) + bump(&mut s, bump(&mut s, 1));", BLOCK),
        ("if s > 0 && bump(&mut s, bump(&mut s, 1)) > 1 {}", BLOCK),
        // `s` would be read, and the element found, after it was changed; `k` would be another reference.
        ("let _ = three(s, &mut s, bump(&mut s, 1));", ORDER),
        ("let _ = three(bump(&mut p, 1), &mut s, bump(&mut s, 1));", ORDER),
        ("let mut i = 0; put(&mut xs[i], { i = 1; xs[i] = 3; i });", ORDER),
        ("let mut k = &mut s; let _ = bump(k, { k = same(k); *k });", ALONE),
        ("let mut k = &mut s; let _ = bump(k, { *k = 1; let j = k; k = &mut p; *j });", ALONE),
        // What a reference reads is copied: before the statement, right before the call, or after what changes it.
        ("let _ = both(1, &mut s, &s);", "copy what it reads into a variable before the call, and lend that"),
        (
            "if p > 0 && both(1, &mut s, &s) > 1 {}",
            "copy what it reads into a variable right before the call, in a block around both, and lend that",
        ),
        (
            "let _ = both(bump(&mut s, 1), &mut s, &s);",
            "work the values before this out into variables, in the same order, then copy what this reads",
        ),
        ("let _ = both(1, &mut s, &mut s);", "pass it one reference to the whole"),
    ] {
        let mut db = db(&format!(
            "{COMMON} fn same(x: &mut i64) -> &mut i64 {{ x }} fn three(a: i64, x: &mut i64, v: i64) -> i64 {{ *x = v; a }}
             fn both(a: i64, x: &mut i64, y: &i64) -> i64 {{ *x = *y; a }}
             fn f() {{ let mut s = 1; let mut p = 2; let mut xs = [1, 2]; {text} print_i64(s + p + xs[0]); }}"
        ));
        let view = db.sync();
        let def = function(view, "f");
        let typed = view.type_check(def).unwrap();
        assert!(!typed.broken, "{text}");
        let found = check(typed, &mut Standin(view, def)).unwrap().diagnostics;
        assert!(!found.is_empty(), "{text}");
        assert!(found[0].message.contains(advised), "{text}: {}", found[0].message);
    }
}

/// Finding the words and the fix takes steps in proportion to the function, however many errors it has.
#[test]
fn thousands_of_errors_are_worded_in_steps_that_grow_with_the_function() {
    let steps = |params: &str, text: &str, count: usize| {
        let found = body(params, text);
        assert_eq!(found.len(), count);
        report::STEPS.get()
    };
    // Changes inside changes, places that are needed again after what is worked out, and changes in one argument.
    let nested = |n: usize| "let _ = bump(&mut s, bump(&mut s, 1) * 2);\n".repeat(n);
    let looped = |n: usize| {
        let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
        each(&|i| format!("let mut x{i} = 1; let mut r{i} = &x{i};\n"))
            + "while c {\n"
            + &each(&|i| format!("print_i64(*r{i});\n"))
            + &each(&|i| format!("x{i} = 2;\n"))
            + "}\n"
    };
    for (params, make) in [("mut s: i64", &nested as &dyn Fn(usize) -> String), ("c: bool", &looped)] {
        let (few, many) = (steps(params, &make(100), 100), steps(params, &make(1600), 1600));
        assert!(many > 1600 && many < few * 17, "{few} steps for 100 errors and {many} for 1600");
        // Past a limit no more fixes are made, which would hide that each takes too many.
        assert!(few < 100 * 100, "{few} steps for 100 errors");
    }
}

/// Neither do many arguments of one call that each have an error, or calls in calls.
#[test]
fn a_call_with_many_errors_is_worded_in_steps_that_grow_with_it() {
    let steps = |n: usize, nested: bool| {
        let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
        let params = each(&|i| format!("p{i}: &mut i64, ")) + &each(&|i| format!("v{i}: i64, "));
        let own = each(&|i| format!("let mut x{i} = 1;\n"));
        let args = each(&|i| format!("&mut x{i}, ")) + &each(&|i| format!("{{ x{i} = 2; 1 }}, "));
        // In the second no argument can go to a line before, so there is no fix.
        let call = if nested { format!("if c && many({args}) > 1 {{}}") } else { format!("let _ = many({args});") };
        let mut db = db(&format!("fn many({params}) -> i64 {{ 1 }} fn f(c: bool) {{ {own} {call} }}"));
        assert_eq!(errors(db.sync(), "f").len(), n);
        report::STEPS.get()
    };
    for nested in [false, true] {
        let (few, many) = (steps(100, nested), steps(1_000, nested));
        assert!(many > 1_000 && many < few * 11, "{few} steps for 100 errors and {many} for 1000");
        assert!(few < 100 * 60, "{few} steps for 100 errors");
    }
}

/// An argument that is copied into each of its errors' fixes stops being copied.
#[test]
fn fixes_do_not_copy_a_long_argument_for_ever() {
    let n = 1_000;
    let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
    let params = each(&|i| format!("p{i}: &mut i64, "));
    let own = each(&|i| format!("let mut x{i} = 1;\n"));
    let args = each(&|i| format!("&mut x{i}, "));
    let long = format!("/* {} */", "long ".repeat(4_000));
    let changes = each(&|i| format!("x{i} = 2; "));
    let mut db = db(&format!("fn many({params} v: i64) {{ }} fn f() {{ {own} many({args}{{ {long} {changes} 1 }}); }}"));
    let view = db.sync();
    let def = function(view, "f");
    let found = check(view.type_check(def).unwrap(), &mut Standin(view, def)).unwrap().diagnostics;
    let copied: usize = found.iter().filter_map(|d| view.show(def, d).unwrap().fix).flat_map(|f| f.edits).map(|e| e.message.len()).sum();
    assert_eq!(found.len(), n);
    assert!(copied > 1 << 20 && copied < 5 << 20, "{copied}");
}

/// Applying what the errors offer leaves no error that offers something.
#[test]
fn a_fix_makes_its_error_go_away() {
    for (program, fixes) in
        [(include_str!("../../tests/check/err/borrow_moved.rok"), 5), (include_str!("../../tests/check/err/borrow_mut.rok"), 6)]
    {
        let mut text = program.to_string();
        let mut applied = 0;
        loop {
            let mut db = Db::new();
            db.set_source("a.rok", text.clone()).unwrap();
            let view = db.sync();
            let all = view.items(view.files()[0]).defs.iter();
            let fix = all
                .flat_map(|&d| view.borrow_check(d).unwrap().diagnostics.iter().map(move |e| (d, e)))
                .find_map(|(d, e)| view.show(d, e).unwrap().fix);
            let Some(fix) = fix else { break };
            applied += 1;
            assert!(applied <= fixes, "{text}");
            for e in fix.edits.iter().rev() {
                text.replace_range(e.span.start as usize..e.span.end as usize, &e.message);
            }
        }
        assert_eq!(applied, fixes, "{text}");
    }
}

/// Rule 2 of docs/borrow.md: whether a parameter of this type can be used twice.
#[test]
fn what_is_copied_takes_up_to_64_bytes_with_its_padding() {
    let copied = |ty: &str| {
        let structs = "struct Gap { a: bool, b: i64, c: bool } struct Tail { x: i64, b: bool } struct Two { t: Tail, c: bool }
            struct Full { a: [i64; 8] } struct Over { a: [i64; 8], b: bool } struct Flags { a: [i64; 7], b: [bool; 8] }
            struct Empty {} struct Owner { x: i64 } struct Holds { a: bool, o: Owner }";
        let mut db = db(&format!("{structs} fn f(x: {ty}) {{ let _a = x; let _b = x; }}"));
        errors(db.sync(), "f").is_empty()
    };
    for ty in
        ["i64", "&[i64]", "[i64; 8]", "[bool; 64]", "Full", "Flags", "[Tail; 4]", "[Two; 2]", "[Gap; 2]", "[Empty; 1000]", "[[i64; 0]; 9]"]
    {
        assert!(copied(ty), "{ty}");
    }
    // A `Gap` and a `Two` take 24 bytes, a `Tail` 16.
    for ty in ["[i64; 9]", "[bool; 65]", "Over", "[Tail; 5]", "[Two; 3]", "[Gap; 3]", "[[bool; 9]; 8]", "Owner", "Holds", "[Owner; 1]"] {
        assert!(!copied(ty), "{ty}");
    }
}

#[test]
fn a_size_that_no_number_holds_is_said_to_be_large() {
    let mut db = db("fn f(x: [i64; 18446744073709551615]) { let _a = x; let _b = x; }");
    let view = db.sync();
    let found = view.borrow_check(function(view, "f")).unwrap();
    assert!(found.diagnostics[0].message.contains("takes more than 2^64 bytes"), "{:?}", found.diagnostics);
}

#[test]
fn structs_that_nest_deep_or_share_much_are_counted_at_once() {
    let mut text = "struct S0 { x: bool } struct E0 {}".to_string();
    for i in 1..3000 {
        text += &format!("struct S{i} {{ x: S{} }} struct E{i} {{ x: E{}, y: E{} }}", i - 1, i - 1, i - 1);
    }
    let mut db = db(&(text + "fn f(s: S2999, e: E2999) { let _a = s; let _b = s; let _c = e; let _d = e; }"));
    assert_eq!(errors(db.sync(), "f"), NONE);
}

#[test]
fn what_owns_memory_is_moved_however_small_and_is_not_offered_a_copy() {
    let mut db = db("struct Owner { x: i64 } fn f(a: Owner) { let _b = a; let _c = a; let _d = [Owner { x: 1 }; 2]; }");
    let view = db.sync();
    assert_eq!(errors(view, "f"), ["R0304 a", "R0305 Owner { x: 1 }"]);
    let def = function(view, "f");
    let found = check(view.type_check(def).unwrap(), &mut Standin(view, def)).unwrap();
    assert!(found.diagnostics.iter().all(|d| d.fix.is_none() && d.message.contains("`Owner` owns memory")), "{found:?}");
}

/// Rule 10 of docs/borrow.md, which lowering follows too.
#[test]
fn a_let_keeps_the_value_that_it_refers_to() {
    for (text, want) in [
        ("let r = &5; print_i64(*r);", &NONE[..]),
        ("let r = &mut 5; *r += 1; print_i64(*r);", &NONE),
        ("let r: &[i64] = &[1, 2]; print_i64(r[0] + r[1]);", &NONE),
        ("let r = &P { a: 1, b: 2, c: [3, 4] }.c[1]; print_i64(*r);", &NONE),
        ("let r = &*&5; print_i64(*r);", &NONE),
        ("let r = { print_i64(1); &5 }; print_i64(*r);", &NONE),
        ("let r = if c { &5 } else if d { &6 } else { &7 }; print_i64(*r);", &NONE),
        ("while c { let r = &5; print_i64(*r); }", &NONE),
        // For the rest of the block, and no longer.
        ("let a = 1; let mut s = &a; { let r = &5; s = r; print_i64(*s); } print_i64(*s);", &["R0307 &5"]),
        ("let a = 1; let mut s = &a; while c { print_i64(*s); let r = &5; s = r; }", &["R0307 &5"]),
        ("let a = 1; let mut s = &a; loop { let r = &5; s = r; break; } print_i64(*s);", &["R0307 &5"]),
        // Not in a call, nor where a `break` or an assignment gives it.
        ("let r = part(&P { a: 1, b: 2, c: [3, 4] }); print_i64(*r);", &["R0307 &P { a: 1, b: 2, c: [3, 4] }"]),
        ("let r = loop { break &5; }; print_i64(*r);", &["R0307 &5"]),
        ("let r: &i64; r = &5; print_i64(*r);", &["R0307 &5"]),
        ("let r = &*{ &5 }; print_i64(*r);", &["R0307 &5"]),
        ("let r = { let x = 5; &x }; print_i64(*r);", &["R0307 &x"]),
    ] {
        assert_eq!(body("c: bool, d: bool", text), want, "{text}");
    }
}

/// Each is what a mistake in the checker would let through.
#[test]
fn what_a_reference_was_made_from_is_known_on_every_way() {
    for (text, want) in [
        // `r` is made from `s` in the end, not the other way round.
        ("let mut r = x; let s = &mut *r; r = &mut *s; *s = 1; *r = 2;", &["R0306 *s"][..]),
        ("let mut r = x; let s = &mut *r; *s = 1; *r = 2;", &NONE),
        (
            "let mut r = y; let mut s = y2; if c { r = &mut *x; s = &mut *r; } else { s = &mut *x; r = &mut *s; } *s = 1; *r = 2;",
            &["R0306 *s"],
        ),
        ("let mut n = x; let mut l = y; while c { l = &mut *n; if c { *n = 1; } *l = 2; n = l; }", &["R0306 *n"]),
        // Of the two fields that `r` may refer to, `s` was made from the second.
        (
            "let mut p = P { a: 1, b: 2, c: [1, 1] }; let mut z = 0; let mut r = &mut p.a; let mut s = &mut z; \
             if c { r = &mut p.b; s = &mut *r; } *r = 5; print_i64(*s);",
            &["R0306 *r"],
        ),
        // A place is needed after what runs between finding and using it, whatever named its reference last.
        ("let mut a = 1; let r = &mut a; *r += { *r = 0; a };", &["R0306 a"]),
        ("let mut a = 1; let r = &mut a; *r = { *r = 0; print_i64(a); 2 };", &["R0306 a"]),
        ("let mut a = [1, 2]; let r = &mut a; r[{ r[0] = 0; print_i64(a[0]); 1 }] = 3;", &["R0306 a[0]"]),
        ("let mut a = [1, 2]; let r = &mut a; print_i64(r[{ r[0] = 0; a[0] = 1; 1 }]);", &["R0306 a[0]"]),
        // What is needed in an inner loop is needed again when the outer one comes round.
        ("let mut a = 1; let r = &a; while c { while c { print_i64(*r); } a = 2; }", &["R0306 a"]),
        ("let mut a = 1; while c { let r = &a; while c { print_i64(*r); } a = 2; }", &NONE),
        // An index that gives the variable another reference.
        (
            "let mut a = [1]; let mut b = [2]; let mut r = &mut a; r[{ r = &mut b; 0 }] = 1; print_i64(r[0]);",
            &["R0306 r[{ r = &mut b; 0 }]"],
        ),
        // What a `break` leaves is gone.
        ("let a = 1; let mut r = &a; loop { let b = 1; r = &b; break; } print_i64(*r);", &["R0307 &b"]),
        ("let a = 1; let mut r = &a; loop { let b = 1; r = &b; if c { r = &a; break; } } print_i64(*r);", &NONE),
    ] {
        assert_eq!(body("c: bool, x: &mut i64, y: &mut i64, y2: &mut i64", text), want, "{text}");
    }
}

#[test]
fn a_body_that_type_checking_did_not_finish_is_refused_and_nothing_is_said() {
    for text in ["fn f() { g(1); } fn g(x: Nothing) {}", "fn f(x: i64) { let y: S = h(); } struct S { x: Nothing } fn h() -> S { h() }"] {
        let mut db = db(text);
        let view = db.sync();
        let found = view.borrow_check(function(view, "f")).unwrap();
        assert!(found.broken && found.diagnostics.is_empty(), "{text}");
    }
}

#[test]
fn a_loop_inside_loops_is_walked_a_few_times_and_not_twice_for_each() {
    // Each level gives a variable of its own another reference, so each start learns something from its end.
    let depth = 60;
    let mut text = "let mut a = 1; ".to_string();
    for i in 0..depth {
        text += &format!("let mut r{i} = &a; ");
    }
    for i in 0..depth {
        text += &format!("while c {{ let x{i} = 1; r{i} = &x{i}; ");
    }
    text += "a = 2;";
    text += &"}".repeat(depth);
    assert_eq!(body("c: bool", &text), NONE);
    let text = text + &format!("print_i64(*r{});", depth - 1);
    assert_eq!(body("c: bool", &text), [format!("R0307 &x{}", depth - 1)]);
}

#[test]
fn long_chains_take_no_stack() {
    let sum = "x".to_string() + &" + x".repeat(50_000);
    assert_eq!(body("x: i64", &format!("print_i64({sum});")), NONE);
    let ifs = "if x == 1 { y = 1; } else ".repeat(20_000) + "{ y = 2; }";
    assert_eq!(body("x: i64", &format!("let y: i64; {ifs} print_i64(y);")), NONE);
}

/// No program that is accepted breaks a rule in any of its runs, and what is refused breaks one often enough
/// to say that the two look at the same things.
#[test]
fn what_is_accepted_breaks_no_rule_when_it_runs() {
    judge(0..3000);
}

/// The same with many more programs: `cargo test --release --lib borrow -- --ignored --nocapture`.
#[test]
#[ignore = "takes minutes"]
fn what_is_accepted_breaks_no_rule_when_it_runs_at_length() {
    judge(1_000_000..2_000_000);
}

/// Whether a call in it has an argument that is a `&mut`, and a later one that names the variable in that.
fn reads_what_a_call_changes(body: &Body) -> bool {
    let names = |e: ExprId| {
        let (mut out, mut todo) = (Vec::new(), vec![e]);
        while let Some(e) = todo.pop() {
            let kind = body.expr(e).kind;
            out.extend(if let ExprKind::Local(l) = kind { Some(l) } else { None });
            body.parts(kind, |p| todo.push(p));
        }
        out
    };
    let changes = |&a: &ExprId| matches!(body.types.kind(body.expr(a).ty), TypeKind::Ref { mutable: true, .. });
    body.exprs().iter().any(|e| {
        let ExprKind::Call { args, .. } = e.kind else { return false };
        let args = body.list(args);
        args.iter().enumerate().any(|(i, a)| changes(a) && args[i + 1..].iter().any(|&b| names(b).iter().any(|l| names(*a).contains(l))))
    })
}

fn judge(seeds: std::ops::Range<u64>) {
    const RUNS: u64 = 40;
    let (mut accepted, mut refused, mut spared, mut reads) = (0, 0, 0, 0);
    // By the error's code: how many functions with that one error alone broke a rule, and how many none.
    let mut alone: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut broke: BTreeMap<String, u32> = BTreeMap::new();
    let mut weak: BTreeMap<String, u32> = BTreeMap::new();
    for seed in seeds {
        let text = written(seed);
        let mut db = db(&text);
        let view = db.sync();
        // Where a reference is weakened: what is around it.
        for def in ["g", "f"].map(|name| function(view, name)) {
            let body = view.type_check(def).unwrap().body().unwrap();
            let weakened = |e: ExprId| matches!(body.expr(e).kind, ExprKind::Coerce(_));
            if weakened(body.root) {
                *weak.entry("root".into()).or_default() += 1;
            }
            for e in body.exprs() {
                let kind = format!("{:?}", e.kind);
                let name = kind.split([' ', '(']).next().unwrap_or_default();
                body.parts(e.kind, |p| {
                    if weakened(p) {
                        *weak.entry(name.to_string()).or_default() += 1;
                    }
                });
                if let ExprKind::Coerce(of) = e.kind {
                    let kind = format!("{:?}", body.expr(of).kind);
                    *weak.entry(format!("of {}", kind.split([' ', '(']).next().unwrap_or_default())).or_default() += 1;
                }
            }
        }
        // `f` calls `g`, so it is judged only if `g` is right.
        for name in ["g", "f"] {
            let errors = errors(view, name);
            let broken = (0..RUNS).find_map(|i| Machine::run(view, function(view, name), i));
            if errors.is_empty() {
                reads += u32::from(reads_what_a_call_changes(view.type_check(function(view, name)).unwrap().body().unwrap()));
                assert!(broken.is_none(), "seed {seed}, `{name}`: {broken:?}\n{text}");
                accepted += 1;
                continue;
            }
            refused += 1;
            spared += u32::from(broken.is_none());
            if let Some(b) = broken {
                *broke.entry(format!("{b:?}")).or_default() += 1;
            }
            if let [only] = &errors[..] {
                let n = alone.entry(only[..5].to_string()).or_default();
                *if broken.is_none() { &mut n.1 } else { &mut n.0 } += 1;
                if broken.is_none() && std::env::var_os("SPARED").is_some() {
                    println!("SPARED {name} {only}\n{}", &text[COMMON.len()..]);
                }
            }
            break;
        }
    }
    println!("accepted {accepted}; refused {refused}, {spared} of which broke no rule in {RUNS} runs");
    println!("{reads} of the accepted have a call with a `&mut` and a later argument that uses the same variable");
    println!("rules broken by refused functions: {broke:?}");
    println!("with one error alone, how many broke a rule and how many none: {alone:?}");
    println!("where a reference is weakened: {weak:?}");
    for place in ["root", "Let", "Assign", "Call", "Return", "of Block", "of If", "of Loop", "of Call", "of Ref", "of Local"] {
        assert!(weak.get(place).is_some_and(|&n| n > 10), "{place}: {weak:?}");
    }
    assert!(accepted > 1000 && refused > 1000 && reads > 100, "{accepted} {refused} {reads}");
    assert!(broke.len() == 4 && broke.values().all(|&n| n > 10), "{broke:?}");
}
