//! Programs from their text to what they do in the interpreter, against Rust and against eval.rs.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::eval::{End, Eval, V, bytes, value};
use super::*;
use crate::borrow::written;
use crate::check::{Code as CheckCode, SigKind, Ty, TypeKind};
use crate::mir::{Code, Limits, Run, Stop, Why, print, run, validate, validate_calls};
use crate::query::{Db, Namespace, View};
use crate::target::Target;
use crate::testgen::{Rng, typed};

/// A program in which what nobody uses says so: `f(1);` as `let _ = f(1);`, and an unused `x` as `_x`, everywhere.
pub(crate) fn db(files: &[impl AsRef<str>]) -> Db {
    let mut db = Db::new();
    db.set_threads(1);
    let mut files: Vec<String> = files.iter().map(|f| f.as_ref().to_string()).collect();
    loop {
        for (i, text) in files.iter().enumerate() {
            db.set_source(&format!("m{i}.rok"), text.clone()).unwrap();
        }
        let view = db.sync();
        let (mut edits, mut names) = (Vec::new(), HashSet::new());
        for def in defs(view).filter(|&d| view.def_key(d).ns == Namespace::Value) {
            for d in &view.type_check(def).unwrap().diagnostics {
                let shown = view.show(def, d).unwrap();
                let file = view.files().iter().position(|&f| f == shown.main.file).unwrap();
                let at = shown.main.span;
                match d.code {
                    CheckCode::UnusedValue => edits.push((file, at.start as usize)),
                    CheckCode::UnusedVariable => drop(names.insert(files[file][at.start as usize..at.end as usize].to_string())),
                    _ => {}
                }
            }
        }
        if edits.is_empty() && names.is_empty() {
            return db;
        }
        edits.sort_unstable();
        edits.iter().rev().for_each(|&(file, at)| files[file].insert_str(at, "let _ = "));
        for text in &mut files {
            *text = renamed(text, &|name| names.contains(name));
        }
    }
}

/// A text with a `_` before some of its names.
pub(super) fn renamed(text: &str, which: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::new();
    for word in text.split_inclusive(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        let name = word.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        out.push_str(if which(name) { "_" } else { "" });
        out.push_str(word);
    }
    out
}

pub(super) fn defs(view: View<'_>) -> impl Iterator<Item = DefId> {
    view.files().iter().flat_map(move |&f| view.items(f).defs.iter().copied())
}

pub(crate) fn function(view: View<'_>, name: &str) -> DefId {
    defs(view).find(|&d| view.def_key(d).ns == Namespace::Value && view.def_key(d).name == name).unwrap()
}

/// The MIR of what borrow checking refuses only because a `&mut` is still needed. What such a program does is as well
/// defined as any's, and it says more about the order in which things are read and written than a right one can.
struct Unasked<'v> {
    bodies: HashMap<DefId, crate::mir::Body>,
    view: View<'v>,
}

impl<'v> Unasked<'v> {
    fn new(view: View<'v>) -> Self {
        let mut bodies = HashMap::new();
        for d in defs(view) {
            let borrows = view.borrow_check(d).unwrap();
            let harmless = |code| matches!(code, CheckCode::StillBorrowed | CheckCode::NotMut);
            if !borrows.diagnostics.is_empty()
                && borrows.diagnostics.iter().all(|d| harmless(d.code))
                && let Some(body) = view.type_check(d).unwrap().body()
                && let Ok(body) = lower(body, d, &mut |d| view.signature(d)).unwrap().0
            {
                bodies.insert(d, body);
            }
        }
        Unasked { bodies, view }
    }
}

impl Code for Unasked<'_> {
    fn body(&self, def: DefId) -> Option<&crate::mir::Body> {
        self.bodies.get(&def).or_else(|| self.view.body(def))
    }
}

/// Runs a function of a program in the interpreter and by eval.rs. Whether it returned, or `None` if one of them had
/// enough before it came to an end. They print, return and stop alike, and nothing uses storage that has ended.
fn agree(view: View<'_>, code: &dyn Code, def: DefId, args: Vec<V>) -> Option<bool> {
    let sig = view.signature(def).unwrap();
    let SigKind::Fn { params, ret } = &sig.kind else { panic!("no function") };
    let as_bytes = |ty, v: &V| {
        let mut out = Vec::new();
        bytes(view, &sig.types, ty, v, &mut out);
        out
    };
    let given: Vec<Vec<u8>> = params.iter().zip(&args).map(|(p, v)| as_bytes(p.ty, v)).collect();
    let given: Vec<&[u8]> = given.iter().map(Vec::as_slice).collect();
    let limits = Limits { steps: 50_000, memory: 8 << 20 };
    let ran = run(code, &Target::AARCH64_MACOS, limits, def, &given);
    let mut eval = Eval::new(view, code);
    let want = eval.run(def, args);
    let debugged = String::from_utf8(ran.debugged.lines(|d| view.def_key(d).name)).unwrap();
    let (found, printed) = (ran.result, String::from_utf8(ran.output).unwrap());
    let text = || view.files().iter().map(|&f| view.parse_file(f).unwrap().text.to_string()).collect::<String>();
    let same = match (&found, &want) {
        (Err(Stop::Steps { .. } | Stop::Memory { .. }), _) | (_, Err(End::Limit)) => {
            let n = printed.len().min(eval.output.len());
            assert_eq!(printed[..n], eval.output[..n], "{}", text());
            return None;
        }
        (Ok(found), Ok(want)) => *found == as_bytes(*ret, want),
        (&Err(Stop::Panic { why, def, node }), &Err(End::Stop(w, d, n))) => (why, def, node) == (w, d, n),
        (Err(Stop::NoBody(d)), Err(End::NoBody(e))) => d == e,
        _ => false,
    };
    assert!(
        same && printed == eval.output && debugged == eval.debugged,
        "{:?}: {found:?} after {printed:?}, not {want:?} after {:?}\n{}\n{}",
        view.def_key(def),
        eval.output,
        text(),
        print(&[(def, code.body(def).unwrap())], &|d| view.def_key(d).name.to_string())
    );
    Some(found.is_ok())
}

/// Recursion in eval.rs takes more stack than a test's thread has.
fn with_stack(work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(256 << 20).spawn(work).unwrap().join().unwrap();
}

/// Runs `main` of a program that has no error.
fn start(text: &str) -> Run {
    let mut db = db(&[text]);
    let view = db.sync();
    for d in defs(view) {
        let checked = view.type_check(d).unwrap();
        assert!(!checked.broken, "{:?}\n{text}", checked.diagnostics);
        let borrows = view.borrow_check(d).unwrap();
        assert!(!borrows.broken, "{:?}\n{text}", borrows.diagnostics);
        if view.def_key(d).ns == Namespace::Value {
            assert_eq!(view.mir(d).unwrap().0.as_ref().map(validate), Ok(Ok(())), "{text}");
        }
    }
    run(&view, &Target::AARCH64_MACOS, Limits::default(), function(view, "main"), &[])
}

/// What a program prints, which must end by returning.
fn output(text: &str) -> String {
    let ran = start(text);
    assert_eq!(ran.result, Ok(Vec::new()), "{text}");
    String::from_utf8(ran.output).unwrap()
}

/// What a program prints before it stops, and why it does.
fn stopped(text: &str) -> (String, Why) {
    let ran = start(text);
    let Err(Stop::Panic { why, .. }) = ran.result else { panic!("{:?}\n{text}", ran.result) };
    (String::from_utf8(ran.output).unwrap(), why)
}

/// The MIR of a program's functions, without nodes.
fn mir(text: &str) -> String {
    let mut db = db(&[text]);
    let view = db.sync();
    let bodies: Vec<_> = defs(view).filter_map(|d| Some((d, view.body(d)?))).collect();
    let text = print(&bodies, &|d| view.def_key(d).name.to_string());
    let mut parts = text.split(" @");
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |s, part| s + part.trim_start_matches(|c: char| c.is_ascii_digit()))
}

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../../tests/fixtures/", $name))
    };
}

#[test]
fn hello_world_runs_from_its_text() {
    assert_eq!(output(fixture!("hello.rok")), "Hello, world!\n");
}

/// The programs of bench/, smaller, and what the same in Rust says.
#[test]
fn fib_and_sieve_print_what_rust_does() {
    fn fib(n: i64) -> i64 {
        if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
    }
    let primes = (2..=10_000).filter(|n| (2..*n).take_while(|d| d * d <= *n).all(|d| n % d != 0)).count();
    assert_eq!(output(&fixture!("fib.rok").replace("35", "18")), format!("{}\n", fib(18)));
    assert_eq!(output(&fixture!("sieve.rok").replace("50_000_000", "10_000")), format!("{primes}\n"));
}

/// The MIR that was written by hand to say what lowering should give (docs/mir.md).
#[test]
fn hello_world_and_fib_become_the_mir_written_by_hand() {
    let by_hand = |text: &str| text.lines().filter(|l| !l.starts_with("//")).map(|l| l.to_string() + "\n").collect::<String>();
    assert_eq!(mir(fixture!("hello.rok")), by_hand(include_str!("../../tests/mir/hello.mir")));
    assert_eq!(mir(&fixture!("fib.rok").replace("35", "20")), by_hand(include_str!("../../tests/mir/fib.mir")));
}

#[test]
fn structs_and_arrays_are_values() {
    #[derive(Clone, Copy)]
    struct Point {
        x: i64,
        y: i64,
    }
    #[derive(Clone, Copy)]
    struct Line {
        from: Point,
        to: Point,
        dotted: [bool; 3],
    }
    fn turned(l: Line) -> Line {
        Line { to: l.from, dotted: [l.dotted[2], l.dotted[1], l.dotted[0]], from: l.to }
    }
    let text = "struct Point { x: i64, y: i64 }
struct Line { from: Point, to: Point, dotted: [bool; 3] }
fn moved(mut p: Point, by: i64) -> Point { p.x += by; p }
fn turned(l: Line) -> Line { Line { to: l.from, dotted: [l.dotted[2], l.dotted[1], l.dotted[0]], from: l.to } }
fn change(l: &mut Line) { l.to = moved(l.from, 100); l.dotted[1] = true; *l = turned(*l); }
fn show(l: &Line) {
    print_i64(l.from.x); print_i64(l.from.y); print_i64(l.to.x); print_i64(l.to.y);
    print(if l.dotted[0] { \"yes\" } else { \"no\" });
    print(if l.dotted[1] && !l.dotted[2] { \"yes\" } else { \"no\" });
}
fn main() {
    let a = Point { y: 2, x: 1 };
    let b = moved(a, 10);
    let mut l = Line { from: a, to: b, dotted: [false, false, true] };
    let before = l;
    show(&l);
    change(&mut l);
    show(&l);
    show(&before);
    show(&turned(before));
    let mut ps = [a; 3];
    ps[1] = b;
    ps[2] = ps[1];
    ps[1].x = 7;
    let mut qs = ps;
    qs[0] = ps[2];
    print_i64(ps[0].x); print_i64(ps[1].x); print_i64(ps[2].x); print_i64(qs[0].x);
}";
    let moved = |p: Point, by| Point { x: p.x + by, ..p };
    let mut want = String::new();
    let mut show = |l: Line| {
        let yes = |x| if x { "yes" } else { "no" };
        let (a, b) = (l.from, l.to);
        let _ = write!(want, "{}\n{}\n{}\n{}\n{}\n{}\n", a.x, a.y, b.x, b.y, yes(l.dotted[0]), yes(l.dotted[1] && !l.dotted[2]));
    };
    let a = Point { x: 1, y: 2 };
    let before = Line { from: a, to: moved(a, 10), dotted: [false, false, true] };
    show(before);
    show(turned(Line { to: moved(before.from, 100), dotted: [false, true, true], ..before }));
    show(before);
    show(turned(before));
    assert_eq!(output(text), want + "1\n7\n11\n11\n");
}

/// Numbers in the order they are printed. `p` prints its argument and gives it back.
fn order(body: &str) -> String {
    output(&program(body)).trim_end().replace('\n', " ")
}

fn program(body: &str) -> String {
    format!(
        "struct S {{ a: i64, b: i64, c: [i64; 2] }}
fn p(x: i64) -> i64 {{ print_i64(x); x }}
fn t(x: i64) -> bool {{ print_i64(x); true }}
fn f(x: i64) -> bool {{ print_i64(x); false }}
fn two(x: i64, y: i64) -> i64 {{ print_i64(x * 10 + y); x }}
fn set(x: &mut i64, to: i64) -> i64 {{ *x = to; to }}
fn at(xs: &mut [i64], i: i64) -> &mut i64 {{ print_i64(i); &mut xs[i] }}
fn sum(s: S) -> i64 {{ s.a + s.b + s.c[0] + s.c[1] }}
fn main() {{
    {body}
}}"
    )
}

#[test]
fn everything_runs_from_left_to_right() {
    for (body, want) in [
        ("p(1) + p(2) * p(3) - p(4);", "1 2 3 4"),
        ("two(p(1), two(p(2), p(3)));", "1 2 3 23 12"),
        ("let mut a = [0; 9]; a[p(1)] = p(2); a[p(3)] += p(4);", "1 2 3 4"),
        ("let mut a = [[0; 3]; 3]; a[p(1)][p(2)] = a[p(0)][p(1)] + p(5);", "1 2 0 1 5"),
        ("sum(S { b: p(1), c: [p(2), p(3)], a: p(4) });", "1 2 3 4"),
        ("let mut a = [0; 9]; *at(&mut a, p(1)) = p(2); *at(&mut a, p(3)) *= p(4);", "1 1 2 3 3 4"),
        ("let a = [p(1), p(2), p(3)][p(0)]; p(a);", "1 2 3 0 1"),
        ("let x = f(1) && t(2) || t(3) && f(4) || t(5);", "1 3 4 5"),
        ("if t(1) || t(2) { p(3); } if f(4) & t(5) { p(6); } else if !t(7) { p(8); } else { p(9); }", "1 3 4 5 7 9"),
        ("p(1) == p(2) && t(3); p(1) != p(2) && t(3);", "1 2 1 2 3"),
        // What is read before something writes to it is what it was.
        ("let mut x = 1; p(x + { x = 5; x });", "6"),
        ("let mut x = 1; p(x + set(&mut x, 5) + x);", "11"),
        ("let mut x = 1; two(x, set(&mut x, 5));", "15"),
        ("let mut x = 1; x += set(&mut x, 5); p(x);", "6"),
        ("let mut x = 1; x += { x = 7; 1 }; p(x);", "2"),
        ("let mut a = [1, 2]; a[0] += { a[0] = 7; 1 }; p(a[0]);", "2"),
        ("let mut i = 0; let mut a = [0; 3]; a[i] = { i = 2; 9 }; p(a[0]); p(a[i]);", "9 0"),
        ("let mut i = 1; let a = [[1, 2], [3, 4]]; p(a[i][{ i = 0; i }]);", "3"),
        ("let mut s = S { a: 1, b: 2, c: [3, 4] }; p(sum(s) - sum({ s.c = [0, 0]; s }));", "7"),
        (
            "let mut s = S { a: 1, b: 2, c: [3, 4] }; s = S { a: s.b, b: s.a, c: [s.c[1], s.c[0]] }; two(s.a, s.b); two(s.c[0], s.c[1]);",
            "21 43",
        ),
        ("let mut c = [1, 2]; let d = [c, { c = [5, 6]; c }]; two(d[0][0], d[1][0]);", "15"),
        // `&&` doesn't write to what it is assigned to before it is done.
        ("let mut x = 1; let s = S { b: x, a: { x = 5; x }, c: [x, { x = 6; x }] }; two(s.a, s.b); two(s.c[0], s.c[1]); p(x);", "51 56 6"),
        ("let mut b = false; b = t(1) && b; if b { p(9); } b = f(2) || !b; if b { p(3); }", "1 2 3"),
    ] {
        assert_eq!(order(body), want, "{body}");
    }
    // The reference that a place starts at is found first, too. Borrow checking refuses these for now.
    for (body, want) in [
        ("let mut a = [1]; let mut b = [2]; let mut r = &mut a; r[0] = { r = &mut b; 8 }; two(a[0], b[0]);", "82"),
        ("let mut a = [1, 1]; let mut b = [2, 2]; let mut r = &mut a; r[{ r = &mut b; 1 }] += 5; two(a[1], b[1]);", "62"),
        ("let mut a = 1; let mut b = 2; let mut r = &mut a; *r += { r = &mut b; 4 }; two(a, b);", "52"),
    ] {
        let mut db = db(&[program(body)]);
        let view = db.sync();
        let main = function(view, "main");
        assert!(view.body(main).is_none(), "{body}");
        let ran = run(&Unasked::new(view), &Target::AARCH64_MACOS, Limits::default(), main, &[]);
        assert_eq!((ran.result, String::from_utf8(ran.output).unwrap().trim_end()), (Ok(Vec::new()), want), "{body}");
    }
}

#[test]
fn len_and_copy_do_what_they_do_in_rust() {
    for (body, want) in [
        ("let a = [1, 2, 3]; p(a.len());", "3"),
        ("p([p(1), p(2)].len());", "1 2 2"),
        ("let a = [[0; 3]; 2]; two(a.len(), a[1].len());", "23"),
        ("let xs: &mut [bool] = alloc_array(p(4)); p(xs.len() - 1);", "4 3"),
        ("let xs: &[i64] = &[]; p(xs.len());", "0"),
        ("let mut a = [1, 2, 3]; let mut i = 0; let mut sum = 0; while i < a.len() { sum += a[i]; i += 1; } p(sum);", "6"),
        ("let mut a = [5, 6]; let r = &mut a; r[r.len() - 1] = 7; two(a[0], a[1]);", "57"),
        ("let s = S { a: 1, b: 2, c: [3, 4] }; let mut q = s.copy(); q.a = 9; q.c[0] = 8; two(q.a, q.c[0]); two(s.a, s.c[0]);", "98 13"),
        ("let mut s = S { a: 1, b: 2, c: [3, 4] }; let c = s.c.copy(); s.c[0] = 9; two(c[0], s.c[0]);", "39"),
        ("let mut a = [[1, 2], [3, 4]]; let r = &mut a; let row = r[p(1)].copy(); r[1] = [5, 6]; two(row[0], a[1][0]);", "1 35"),
        ("let mut s = S { a: 1, b: 2, c: [3, 4] }; let r = &mut s; let q = r.copy(); r.a = 5; two(q.a, r.a); p(sum(r.copy()));", "15 14"),
        ("let mut x = 1; p(x.copy() + { x = 5; x });", "6"),
        ("let mut c = [1, 2]; let d = [c.copy(), { c = [5, 6]; c }]; two(d[0][0], d[1][0]);", "15"),
        ("let x = p(3).copy() + 4.copy(); p(x);", "3 7"),
        ("let a = [1, 2]; let mut i = 0; p(at(&mut a.copy(), { i = 1; i }).copy());", "1 2"),
        ("p(sum(S { a: 1, b: 2, c: [3, 4] }.copy()));", "10"),
        // Nobody wants what these give, but it is still computed, and nothing else is.
        ("let _ = p(1); let _ = S { a: p(2), b: p(3), c: [0; 2] }; let _: i64 = p(4) + 1; let _ = 5; p(6);", "1 2 3 4 6"),
        ("let mut x = 1; let _ = &mut x; let _ = { x = 2; x }; let _ = if t(x) { p(3) } else { 4 }; p(x);", "2 3 2"),
        ("let _ = &[p(1), 2]; let _ = loop { break p(2); }; let _ = [1, 2].len();", "1 2"),
    ] {
        assert_eq!(order(body), want, "{body}");
    }
    assert_eq!(stopped(&program("let _ = [1, 2][p(2)];")), ("2\n".into(), Why::Bounds { index: 2, len: 2 }));
    // The length of an array in a variable is known, and one of a slice is read where it is used.
    assert_eq!(mir("fn f(a: [i64; 3]) -> i64 { a.len() }"), "fn f(_0: [i64; 3]) -> i64 {\n  return 3i64\n}\n");
    assert_eq!(
        mir("fn f(a: &[i64]) -> i64 { a.len() }"),
        "fn f(_0: &[i64]) -> i64 {\n  %0 = len _0\n  %1 = checked_convert %0 to i64\n  return %1\n}\n"
    );
    assert_eq!(refused("fn f() -> i64 { let a: [i64; 3]; a.len() }"), "no body");
}

#[test]
fn control_flow_goes_where_it_should() {
    for (body, want) in [
        ("let mut i = 0; while i < 3 { i += 1; if i == 2 { continue; } p(i); }", "1 3"),
        ("let mut i = 0; let x = loop { i += 1; if i == 4 { break i * 2; } if i > 9 { break 0; } }; p(x);", "8"),
        ("p(loop { let y = p(3); loop { break; } break if t(1) { y } else { 0 }; });", "3 1 3"),
        ("let x = if f(1) { 2 } else if t(3) { 4 } else { 5 }; p(x);", "1 3 4"),
        ("let s = loop { break S { a: 1, b: 2, c: [3; 2] }; }; p(sum(s) + { let y = 1; y });", "10"),
        ("p(1) + { return; 1 }; p(2);", "1"),
        ("two(p(1), if t(2) { return } else { 3 }); p(4);", "1 2"),
        ("while t(1) { two(p(2), break); } let u = {}; u; let v = p(3); v;", "1 2 3"),
        ("let x: i64; if t(1) { x = 2; } else { x = 3; } p(x);", "1 2"),
        ("let mut x: i64; loop { x = p(1); if x == 1 { break; } } let y: S; y = S { a: x, b: 1, c: [1, 1] }; p(sum(y));", "1 4"),
        ("let x: i64; let y: i64; if t(1) && t(2) { x = 1; } else { return; } while true { y = x; p(y); break; } p(x);", "1 2 1 1"),
        // A temporary lives as long as its statement, and a variable as its block.
        ("let mut i = 0; while i < 3 { let r = i; i += *at(&mut [r, 1, 2], 1); }", "1 1 1"),
    ] {
        assert_eq!(order(body), want, "{body}");
    }
    let valued = "fn sign(x: i64) -> i64 { if x < 0 { return -1; } else if x == 0 { 0 } else { 1 } }
fn find(xs: &[i64], x: i64) -> i64 { let mut i = 0; loop { if xs[i] == x { break i; } i += 1; } }
fn biggest(a: &mut i64, b: &mut i64) -> &mut i64 { if *a > *b { a } else { b } }
fn main() {
    print_i64(sign(-5)); print_i64(sign(0)); print_i64(sign(5)); print_i64(find(&[4, 5, 6], 6));
    let mut a = 1; let mut b = 2; *biggest(&mut a, &mut b) = 7; print_i64(a * 10 + b);
}";
    assert_eq!(output(valued), "-1\n0\n1\n2\n17\n");
}

#[test]
fn what_does_not_fit_stops_the_program_after_what_came_before() {
    let main = |body: &str| format!("fn p(x: i64) -> i64 {{ print_i64(x); x }}\nfn main() {{ let mut a = [1, 2]; {body} }}");
    for (body, before, why) in [
        ("p(p(1) + 9223372036854775807);", "1\n", Why::Overflow),
        ("p(1) / (p(2) - 2);", "1\n2\n", Why::DivideByZero),
        ("p(-9223372036854775808) / p(-1);", "-9223372036854775808\n-1\n", Why::DivideOverflow),
        ("let mut x = p(-9223372036854775808); x %= p(-1); p(x);", "-9223372036854775808\n-1\n", Why::DivideOverflow),
        ("-(p(-9223372036854775808));", "-9223372036854775808\n", Why::Overflow),
        ("p(1) << p(64);", "1\n64\n", Why::Shift),
        ("u64(p(-1));", "-1\n", Why::Conversion),
        ("a[p(2)];", "2\n", Why::Bounds { index: 2, len: 2 }),
        // The index is checked before the value runs.
        ("a[p(-1)] = p(1);", "-1\n", Why::Bounds { index: u64::MAX, len: 2 }),
        // An index that is known to be past the end is no error yet: it stops the program there.
        ("p(1); a[2];", "1\n", Why::Bounds { index: 2, len: 2 }),
        ("a[2] = p(1);", "", Why::Bounds { index: 2, len: 2 }),
        ("a[18446744073709551615u64] += p(1);", "", Why::Bounds { index: u64::MAX, len: 2 }),
        ("a[-1] = 1;", "", Why::Bounds { index: u64::MAX, len: 2 }),
        ("p(1); let r = &mut a[2];", "1\n", Why::Bounds { index: 2, len: 2 }),
        ("let e = [0; 0]; e[0];", "", Why::Bounds { index: 0, len: 0 }),
        ("let b = [[1], [2]]; b[1][1];", "", Why::Bounds { index: 1, len: 1 }),
        ("(&a)[2];", "", Why::Bounds { index: 2, len: 2 }),
        ("let s: &[i64] = &a; s[2];", "", Why::Bounds { index: 2, len: 2 }),
        ("let s: &mut [bool] = alloc_array(p(-1));", "-1\n", Why::ArrayLength),
        ("a[1] += p(9223372036854775807);", "9223372036854775807\n", Why::Overflow),
    ] {
        assert_eq!(stopped(&main(body)), (before.to_string(), why), "{body}");
    }
}

/// `docs/mir.md`: a register that calls may lose can keep a variable that no call after its first value is in the way of.
#[test]
fn a_variable_begins_after_the_calls_that_give_its_value() {
    let mut db = db(&["fn g(x: i64) -> i64 { x }\nfn f() -> i64 { let x = g(1) + { let y = g(2); y }; let z = g(x); x + z }"]);
    let view = db.sync();
    let body = view.body(function(view, "f")).unwrap();
    assert_eq!(body.locals.iter().map(|l| l.crosses_call).collect::<Vec<_>>(), [false, true, false], "y, x and z");
}

#[test]
fn what_nobody_uses_leaves_nothing_behind() {
    let mir = mir("fn f(s: &[i64], c: bool) {\n1; \"x\"; s; c; s[0]; }\n");
    assert_eq!(
        mir,
        "fn f(_0: &[i64], _1: bool) {\n  %0 = len _0\n  %1 = bounds 0i64, %0\n  %2 = load _0.*[%1]\n  discard %2\n  return\n}\n"
    );
}

/// Neither a chain of operators nor one of `else if`s is recursion.
#[test]
fn long_chains_are_lowered_and_run_in_a_small_stack() {
    let n = 100_000;
    let main = |body: String| format!("fn main() {{ let mut x = 1; {body} print_i64(x); }}");
    for (body, want) in [
        (format!("x = 1{};", " + 1".repeat(n)), "100001\n"),
        (format!("x = 1{} + x;", " + 1".repeat(n)), "100002\n"),
        (format!("if x == 1{} {{ x = 2; }}", " && x == 1".repeat(n)), "2\n"),
        (format!("if x == 0{} {{ x = 2; }}", " || x == 0".repeat(n)), "1\n"),
        (format!("if x == 0 {{}}{} else {{ x = 3; }}", " else if x == 2 {}".repeat(n)), "3\n"),
        (format!("x = if x == 0 {{ 1 }}{} else {{ 4 }};", " else if x == 2 { 3 }".repeat(n)), "4\n"),
        ("x = x + 1; ".repeat(1000), "1001\n"),
    ] {
        let mut db = db(&[main(body)]);
        let view = db.sync();
        let limits = Limits { memory: 1 << 30, ..Limits::default() };
        let ran = run(&view, &Target::AARCH64_MACOS, limits, function(view, "main"), &[]);
        assert_eq!((ran.result, String::from_utf8(ran.output).unwrap()), (Ok(Vec::new()), want.to_string()));
    }
    let deep = |open: &str, x: &str, close: &str| format!("x = {}{x}{};", open.repeat(80), close.repeat(80));
    for body in [deep("(", "1", ")"), deep("{ ", "1", " }"), deep("if x == 1 { ", "1", " } else { 2 }"), deep("loop { break ", "1", " }")] {
        assert_eq!(output(&main(body)), "1\n");
    }
}

/// Why `f` has no MIR.
fn refused(text: &str) -> &'static str {
    let mut db = db(&[text]);
    let view = db.sync();
    match view.mir(function(view, "f")).unwrap().0.as_ref().unwrap_err() {
        Refused::NoBody => "no body",
        Refused::TooDeep(_) => "too deep",
        Refused::TooDeepHere(_) => "too deep here",
        Refused::TooLarge => "too large",
        Refused::Mistake(_) => "a mistake",
    }
}

#[test]
fn what_has_an_error_or_uses_one_is_never_lowered() {
    assert_eq!(refused("fn f() -> i64 { true }"), "no body");
    assert_eq!(refused("fn f() { 1 + }"), "no body");
    // An error in another's body is not this one's.
    assert_eq!(mir("fn f() { g(); }\nfn g() { true + 1; }").lines().next(), Some("fn f() {"));
    // It has none itself, but what it uses does.
    let uses = |text: &str| assert_eq!(refused(text), "no body", "{text}");
    uses("fn f() { g(1); }\nfn g(x: What) {}");
    uses("struct S { x: S }\nfn f(s: &S) {}");
    uses("struct A { x: [B; 2] }\nstruct B { x: C }\nstruct C { x: B }\nfn f(s: &A) {}");
    uses("fn f() { g(); }\nfn g() -> A { g() }\nstruct A { b: B }\nstruct B { a: A }");
    uses("struct S { x: i64, x: bool }\nfn f(s: S) -> S { s }");
    uses("struct S { x: What }\nfn f(s: &S) {}");
    uses("fn f() { let x = return; let y = &x; }");
}

#[test]
fn what_borrow_checking_refuses_is_never_lowered() {
    for unset in [
        "let x: i64; print_i64(x);",
        "let x: i64; if c { x = 1; } print_i64(x);",
        "let x: i64; while c { x = 1; } print_i64(x);",
        "let x: i64; loop { if c { break; } x = 1; } print_i64(x);",
        "let x: i64; if c && { x = 1; c } {} print_i64(x);",
        "let x: i64; x += 1;",
        "let x: [i64; 2]; x[0] = 1;",
        "let x: i64; let r = &x;",
        "let x: i64; if c { x = 1; } else if c { x = 2; } print_i64(x);",
    ] {
        assert_eq!(refused(&format!("fn f(c: bool) {{ {unset} }}")), "no body", "{unset}");
    }
    for shared in ["*r = [1];", "r[0] = 1;", "r[0] += 1;", "let q = &mut r[0];"] {
        assert_eq!(refused(&format!("fn f(r: &[i64; 1]) {{ {shared} }}")), "no body", "{shared}");
    }
    assert_eq!(mir("fn f(r: &mut i64) { return; *r = 1; let x: i64; x; }"), "fn f(_0: &mut i64) {\n  return\n}\n", "never reached");
}

/// `n` structs in each other with `arrays` around each, the type of the outermost, and a way from it to the number inside.
fn nested(n: usize, arrays: usize) -> (String, String, String) {
    let around = |x: &str| "[".repeat(arrays) + x + &"; 1]".repeat(arrays);
    let structs =
        (1..n).fold("struct S0 { x: i64 }\n".to_string(), |s, i| s + &format!("struct S{i} {{ x: {} }}\n", around(&format!("S{}", i - 1))));
    let way = (".x".to_string() + &"[0]".repeat(arrays)).repeat(n - 1) + ".x";
    (structs, format!("S{}", n - 1), way)
}

#[test]
fn a_type_may_be_so_deep_and_no_deeper() {
    let max = usize::try_from(MAX_NESTING).unwrap();
    let program = |n, arrays, user: &dyn Fn(&str, &str) -> String| {
        let (structs, outermost, way) = nested(n, arrays);
        structs + &user(&outermost, &way)
    };
    // What refers to the outermost one is a type, too.
    let by_reference = |ty: &str, way: &str| format!("fn f(s: &{ty}) -> i64 {{ s{way} + s{way} }}");
    let by_value = |ty: &str, _: &str| format!("fn f() {{ g(); }}\nfn g() -> {ty} {{ loop {{}} }}");
    for (n, arrays, user) in
        [(max - 1, 0, &by_reference as &dyn Fn(&str, &str) -> String), (max, 0, &by_value), (51, 4, &by_reference), (2, 200, &by_reference)]
    {
        assert!(mir(&program(n, arrays, user)).contains("fn f("), "{n} of {arrays}");
    }
    for (n, arrays, user) in [
        (max, 0, &by_reference as &dyn Fn(&str, &str) -> String),
        (max + 1, 0, &by_value),
        (52, 4, &by_reference),
        (60, 200, &by_reference),
        (5_000, 0, &by_value),
    ] {
        assert!(refused(&program(n, arrays, user)).starts_with("too deep"), "{n} of {arrays}");
    }
}

/// Types that nobody wrote are as limited, and what is found names the type.
#[test]
fn an_inferred_type_may_be_no_deeper() {
    let lets = |n: usize| (1..=n).map(|i| format!("let a{i} = [a{}]; ", i - 1)).collect::<Vec<_>>().concat();
    let max = usize::try_from(MAX_NESTING).unwrap();
    assert!(mir(&format!("fn f() {{ let a0 = 1; {} }}", lets(max))).contains("fn f("));
    for n in [max + 1, 5_000] {
        let text = format!("fn f() {{ let a0 = 1; {} }}", lets(n));
        let mut db = db(&[&text]);
        let view = db.sync();
        let f = function(view, "f");
        let Err(Refused::TooDeepHere(node)) = view.mir(f).unwrap().0 else { panic!("{n} deep") };
        let (_, span) = view.node_span(f, node).unwrap();
        assert!(text[span.start as usize..].starts_with(&format!("let a{} =", max + 1)));
    }
    let (structs, outermost, _) = nested(max + 1, 0);
    let mut db = db(&[format!("{structs}fn f() {{ g(); }}\nfn g() -> {outermost} {{ loop {{}} }}")]);
    let view = db.sync();
    let Err(Refused::TooDeep(def)) = view.mir(function(view, "f")).unwrap().0 else { panic!("it isn't too deep") };
    assert_eq!(view.def_key(def).name, outermost);
}

/// Rust's rule for the values that a `let` borrows, and what `f` prints.
#[test]
fn what_a_let_borrows_lives_as_long_as_its_variable() {
    for (body, want) in [
        ("let r = &5; p(*r);", "5"),
        ("let r = &mut 5; *r += 1; p(*r);", "6"),
        ("let r: &mut [i64] = &mut [1, 2, 3]; r[0] = 7; two(r[0], r[2]);", "73"),
        ("let r = &mut [1, 2, 3]; r[0] = p(7); two(r[0], r[2]);", "7 73"),
        ("let r = &S { a: 1, b: 2, c: [3, 4] }; p(sum(*r));", "10"),
        ("let r = &S { a: 1, b: 2, c: [3, 4] }.c; two(r[0], r[1]);", "34"),
        ("let r = &mut S { a: 1, b: 2, c: [3, 4] }.c[p(1)]; *r = 9; p(*r);", "1 9"),
        ("let r = &*&5; p(*r);", "5"),
        ("let r = &(&S { a: 1, b: 2, c: [3, 4] }).c[0]; p(*r);", "3"),
        ("let r = { let x = p(1); &(x + 1) }; p(*r);", "1 2"),
        ("let r = if t(1) { &p(2) } else { &p(3) }; p(*r);", "1 2 2"),
        ("let r = if f(1) { &2 } else if f(3) { &4 } else { p(5); &6 }; p(*r);", "1 3 5 6"),
        ("let mut i = 0; let mut sum = 0; while i < 3 { let r = &mut [i, i]; r[0] += 1; sum += r[0] * 10 + r[1]; i += 1; } p(sum);", "63"),
        ("let r = &{ let q = &7; *q + 1 }; let s = &9; two(*r, *s);", "89"),
        ("let r = &(if t(1) { 2 } else { 3 } + { let q = &p(4); *q }); p(*r);", "1 4 6"),
        // A temporary of the same statement that isn't borrowed by the `let` itself ends with it.
        ("let x = *at(&mut [5, 6], 1); p(x);", "1 6"),
        ("let r = &*at(&mut [5, 6], 1); p(*r);", "gone"),
        // Kept for longer than what they refer to, and not used after that.
        ("let r = &*at(&mut [5, 6], 1); p(2);", "1 2"),
        ("let a = 1; let mut r = &a; p(*r); { let b = 2; r = &b; p(*r); } r = &a; p(*r);", "1 2 1"),
        ("let r: &[i64] = { let mut b = [1, 2]; &mut b }; p(3);", "3"),
        ("let r = at(&mut [5, 6], 1); p(*r);", "gone"),
        ("let r = loop { break &5; }; p(*r);", "gone"),
        ("let r = { let x = 1; &x }; p(*r);", "gone"),
        ("let mut r = &1; r = &2; p(*r);", "gone"),
        ("let r: &i64; r = &2; p(*r);", "gone"),
        ("let a = 1; let mut r = &a; { let b = 2; r = &b; } p(*r);", "gone"),
        ("let a = 1; let mut r = &a; { let b = 2; let q = &b; r = q; } p(*r);", "gone"),
        ("let a = 1; let mut r = &a; { let b = &2; r = b; } p(*r);", "gone"),
        ("let a = 1; let mut r = &a; loop { let b = 2; let mut q = &a; loop { r = q; q = &b; if t(1) { break; } } break; } p(*r);", "gone"),
        ("p(*{ let x = 1; &x });", "gone"),
        ("p(*{ &1 });", "gone"),
        ("p(*loop { let x = 1; break &x; });", "gone"),
        // These don't.
        ("let a = 1; let b = 2; let mut r = &a; if t(3) { r = &b; } p(*r);", "3 2"),
        ("let mut a = [1, 2]; { let r = at(&mut a, 1); *r = 5; } p(a[1]);", "1 5"),
        ("let a = 1; let r = { let q = &a; q }; p(*r);", "1"),
        ("let a = 1; let r = loop { let q = &a; break q; }; p(*r);", "1"),
    ] {
        if want == "gone" {
            let text = program(body).replace("fn f(x", "fn no(x").replace("fn main()", "fn f()");
            assert_eq!(refused(&text), "no body", "{body}");
        } else {
            assert_eq!(order(body), want, "{body}");
        }
    }
    for (body, why) in [
        ("fn f(a: &i64) -> &i64 { a }", ""),
        ("fn f(a: &i64) -> &i64 { let mut r = a; loop { r = f(r); if *r > 0 { return r; } } }", ""),
        ("fn f() -> &mut [i64] { let a: &mut [i64] = alloc_array(3); a }", "from no parameter"),
        ("fn f(a: &mut [i64; 2]) -> &mut i64 { &mut a[1] }", ""),
        ("fn f(a: i64) -> &i64 { &a }", "gone"),
        ("fn f() -> &i64 { &5 }", "gone"),
        // Weakened on the way out: the function's value isn't its block then.
        ("fn f(a: [i64; 2]) -> &[i64] { &a }", "gone"),
        ("fn f(a: i64) -> &i64 { &mut a }", "gone"),
        ("fn f(a: i64) -> &i64 { let r = &mut a; r }", "gone"),
        ("fn f(mut a: [i64; 2]) -> &mut [i64] { let r = &mut a; r }", "gone"),
        ("fn f(a: i64) -> &i64 { return &mut a; }", "gone"),
        ("fn f(a: i64, c: bool) -> &i64 { if c { &mut a } else { return &mut a; } }", "gone"),
        ("fn f(a: i64) -> &i64 { loop { break &mut a; } }", "gone"),
        ("fn f(a: i64) -> &i64 { { { &*&mut a } } }", "gone"),
        ("fn f(a: [i64; 2]) -> &[i64] { let r: &[i64] = loop { break { &mut a }; }; &*r }", "gone"),
        ("fn f(a: &mut [i64; 2]) -> &[i64] { let r = if a[0] > 0 { &mut *a } else { a }; { r } }", ""),
        ("fn f(a: &i64) -> &i64 { let b = 1; let mut r = a; let r: &i64 = { &mut 5 }; r }", "gone"),
        ("fn f() -> &i64 { let r = &5; return r; }", "gone"),
        ("fn f(a: &i64) -> &i64 { let b = 1; let mut r = a; loop { if *r > 0 { return r; } r = &b; } }", "gone"),
        ("fn f(a: &i64) -> &i64 { let b = 1; if *a > 0 { a } else { &b } }", "gone"),
        ("fn f(a: &i64) -> &i64 { let b = 1; g(a, &b) }\nfn g(a: &i64, b: &i64) -> &i64 { a }", "gone"),
    ] {
        if why.is_empty() {
            assert!(mir(body).starts_with("fn f("), "{body}");
        } else {
            assert_eq!(refused(body), "no body", "{body}: {why}");
        }
    }
}

/// Statements and expressions in which any part may write to what another reads: directly, through a reference, or
/// in a function that is called. They end, and nearly all return.
struct Writes(Rng, usize, bool);

impl Writes {
    /// One of these texts, each `I`, `B`, `P`, `Q` and `T` in it being an integer, a `bool`, an integer variable, a
    /// struct and statements of their own.
    fn text(&mut self, depth: usize, simple: usize, all: &[&'static str]) -> String {
        let picked = self.0.pick(if depth == 0 { &all[..simple] } else { all });
        let mut out = String::new();
        for c in picked.chars() {
            match c {
                'I' => out += &self.int(depth.saturating_sub(1)),
                'B' => out += &self.boolean(depth.saturating_sub(1)),
                'P' => out += self.0.pick(&["x", "y", "a[0]", "a[1]", "s.a", "s.c[1]", "r[0]"]),
                'Q' => out += &self.strukt(depth.saturating_sub(1)),
                'R' => out += &self.reference(depth.saturating_sub(1)),
                'T' => out += &self.statement(depth.saturating_sub(1)),
                c => out.push(c),
            }
        }
        out
    }

    fn int(&mut self, depth: usize) -> String {
        let all = [
            "1",
            "2",
            "x",
            "y",
            "s.b",
            "P",
            "P",
            "a[(I) & 1]",
            "r[(I) & 1]",
            "s.c[(I) & 1]",
            "p(I)",
            "set(&mut P, I)",
            "two(I, I)",
            "sum(Q)",
            "(P).copy()",
            "(Q).copy().b",
            "r.len()",
            "({ T I })",
            "({ T P })",
            "(if B { I } else { I })",
            "(loop { T break I; })",
            "(I + I)",
            "(I - I)",
            "(P + I)",
            "(P - I + P)",
            "[I, P, I][(I) & 1]",
            "(Q).c[(I) & 1]",
            "*at(&mut a, (I) & 1)",
            "(if B { return; } else { I })",
        ];
        self.text(depth, 6, &all)
    }

    fn boolean(&mut self, depth: usize) -> String {
        self.text(
            depth,
            3,
            &["b", "true", "(x < y)", "(P < I)", "(I == I)", "(B && B)", "(B || B)", "(B & B)", "({ T b })", "(!B)", "(b && B || B)"],
        )
    }

    fn strukt(&mut self, depth: usize) -> String {
        self.text(
            depth,
            1,
            &[
                "s",
                "(S { a: I, b: I, c: a })",
                "(S { c: [I, I], b: P, a: I })",
                "({ T s })",
                "(if B { Q } else { s })",
                "same(Q)",
                "s.copy()",
            ],
        )
    }

    /// To an `i64`: often to something that ends too early.
    fn reference(&mut self, depth: usize) -> String {
        let all = [
            "&k",
            "w",
            "&a[0]",
            "&(I)",
            "&*(R)",
            "pick(R, R)",
            "&(Q).c[(I) & 1]",
            "{ T R }",
            "{ let z = I; T &z }",
            "{ let z = R; T z }",
            "(if B { R } else { R })",
            "(loop { T if B { break R; } break R; })",
        ];
        self.text(depth, 3, &all)
    }

    /// To some `i64`s, mostly by a type that has to be weakened.
    fn slice(&mut self, depth: usize) -> String {
        const ALL: &[&str] = &[
            "r",
            "&*r",
            "&mut *r",
            "&a",
            "&mut a",
            "&mut c",
            "{ T r }",
            "{ T &mut c }",
            "if B { &mut c } else { &mut a }",
            "return r;",
            "&s.c",
        ];
        self.text(depth, 3, ALL)
    }

    fn statement(&mut self, depth: usize) -> String {
        let refers = [
            "w = R; ",
            "w = R; ",
            "p(*w); ",
            "p(*(R)); ",
            "let v = R; T p(*v); ",
            "{ let z = I; let mut v = w; T v = &z; T p(*v); } ",
            "{ let mut v = R; T v = R; T w = v; } ",
            "loop { let z = &(I); let mut v = R; T if B { w = v; break; } v = z; T p(*v); break; } ",
        ];
        if self.2 && depth > 0 && self.0.chance(50) {
            return self.text(depth, 1, &refers);
        }
        let all = [
            "x = 3; ",
            "a[0] = 4; ",
            "P = I; ",
            "P = I; ",
            "P += I; ",
            "a[(I) & 1] = I; ",
            "r[(I) & 1] -= I; ",
            "s = Q; ",
            "s.c = [I, I]; ",
            "a = (Q).c; ",
            "a = [P, P]; ",
            "b = B; ",
            "b = B && B; ",
            "r = &mut a; ",
            "r = &mut c; ",
            "*at(r, (I) & 1) = I; ",
            "p(I); ",
            "if B { T } ",
            "if B { T } else if B { T } else { T } ",
            "loop { T if B { break; } T break; } ",
            "let x = I; p(x); ",
            "{ let mut s = Q; T s.a = I; p(sum(s)); } ",
            "c[(I) & 1] = I; ",
            "x = loop { T if B { break I; } break P; }; ",
            "x = if B { I } else { P }; ",
            "(Q); ",
        ];
        self.1 += 1;
        self.text(if self.1 > 60 { 0 } else { depth }, 2, &all)
    }

    /// Every other one keeps references.
    fn program(seed: u64) -> String {
        let mut it = Writes(Rng(seed), 0, seed % 2 == 1);
        // What a function returns may be its own.
        let own = if it.2 {
            let (one, all) = (it.statement(2) + &it.reference(2), it.statement(2) + &it.slice(2));
            let (one, all) = (one.replace("return;", "return w;"), all.replace("return;", "return r;"));
            let locals = "let mut x = 1; let mut y = 2; let mut b = true; let mut c = [7, 8]; let mut s = S { a: 1, b: 2, c: a };";
            format!(
                "fn own(mut w: &i64, k: i64, mut a: [i64; 2], mut r: &mut [i64]) -> &i64 {{ {locals} {one} }}
fn some(mut w: &i64, k: i64, mut a: [i64; 2], mut r: &mut [i64]) -> &[i64] {{ {locals} {all} }}
"
            )
        } else {
            String::new()
        };
        let calls = if it.2 { "p(*own(w, y, a, &mut c)); two(some(w, x, c, r)[0], some(w, x, c, &mut a)[1]); " } else { "" };
        let body: String = (0..6).map(|_| it.statement(3) + "\n    ").collect();
        format!(
            "struct S {{ a: i64, b: i64, c: [i64; 2] }}
{own}fn p(x: i64) -> i64 {{ print_i64(x); x }}
fn two(x: i64, y: i64) -> i64 {{ print_i64(x); print_i64(y); x }}
fn set(x: &mut i64, to: i64) -> i64 {{ *x = to; to }}
fn at(xs: &mut [i64], i: i64) -> &mut i64 {{ print_i64(i); &mut xs[i] }}
fn sum(s: S) -> i64 {{ two(s.a, s.b) + two(s.c[0], s.c[1]) }}
fn same(s: S) -> S {{ s }}
fn pick(x: &i64, y: &i64) -> &i64 {{ if *x > *y {{ x }} else {{ y }} }}
fn main() {{
    let mut x = 1; let mut y = 2; let mut b = true; let mut a = [5, 6]; let mut c = [7, 8];
    let mut s = S {{ a: 1, b: 2, c: [3, 4] }}; let mut r: &mut [i64] = &mut c; let k = 9; let mut w = &k;
    {body}{calls}p(*w); p(x + y); sum(s); two(a[0], a[1]); two(c[0], c[1]); two(r[0], r[1]);
}}"
        )
    }
}

/// Most of these are refused, since they change what is still borrowed: here they are lowered all the same.
#[test]
fn what_is_written_while_operands_wait_changes_none_of_them() {
    with_stack(|| {
        let (mut returned, mut gone, mut right) = (0, 0, 0);
        for seed in 0..800 {
            let text = Writes::program(seed);
            let mut db = db(&[&text]);
            let view = db.sync();
            let code = Unasked::new(view);
            let functions = || defs(view).filter(|&d| view.def_key(d).ns == Namespace::Value);
            if functions().any(|d| code.body(d).is_none()) {
                gone += 1;
                continue;
            }
            right += i32::from(functions().all(|d| view.body(d).is_some()));
            for d in functions() {
                assert_eq!(validate(code.body(d).unwrap()), Ok(()), "{text}");
            }
            returned += i32::from(agree(view, &code, function(view, "main"), Vec::new()) == Some(true));
        }
        println!("{returned} returned, {gone} use what is gone, {right} are right");
        assert!(returned > 300 && gone > 50, "{returned} returned, {gone} use what is gone");
    });
}

/// Every generated function that can be called from outside does in the interpreter what eval.rs says it does: what it
/// prints and returns, where and why it stops. None uses storage that has ended.
#[test]
fn generated_programs_do_what_a_walk_over_their_text_does() {
    with_stack(|| {
        let (mut returned, mut stopped, mut lowered, mut refused) = (0, 0, 0, 0);
        for seed in 0..300 {
            let mut db = db(&typed(seed).files);
            let view = db.sync();
            let code = Unasked::new(view);
            let mut rng = Rng(seed);
            for def in defs(view) {
                let sig = view.signature(def).unwrap();
                let SigKind::Fn { params, .. } = &sig.kind else { continue };
                let Some(body) = code.body(def) else {
                    // The generator writes `u64(-1)` now and then, which is an error at once.
                    refused += i32::from(!view.type_check(def).unwrap().broken);
                    continue;
                };
                lowered += 1;
                assert_eq!(validate(body), Ok(()));
                assert_eq!(validate_calls(body, &|d| code.body(d)), Ok(()));
                if params.iter().any(|p| matches!(sig.types.kind(p.ty), TypeKind::Ref { .. })) {
                    continue;
                }
                for _ in 0..3 {
                    let mut scalar = |ty: Ty| match (ty, rng.below(4)) {
                        (Ty::BOOL, _) => rng.next() % 2,
                        (_, 0) => rng.next(),
                        _ => rng.next() % 5,
                    };
                    let args = params.iter().map(|p| value(view, &sig.types, p.ty, &mut scalar)).collect();
                    match agree(view, &code, def, args) {
                        Some(true) => returned += 1,
                        Some(false) => stopped += 1,
                        None => {}
                    }
                }
            }
        }
        println!("{lowered} lowered, {refused} refused; {returned} returned, {stopped} stopped");
        assert!(
            lowered > 500 && returned > 500 && stopped > 50,
            "{lowered} lowered, {refused} refused; {returned} returned, {stopped} stopped"
        );
    });
}

/// Random programs full of references and moves: what borrow checking accepts is lowered to valid MIR and does what
/// eval.rs says, and nothing in it uses storage that has ended or was moved out of.
#[test]
fn what_borrow_checking_accepts_runs_as_written() {
    with_stack(|| run_accepted(0..4000));
}

/// The same with many more: `cargo test --release --lib lower -- --ignored --nocapture`.
#[test]
#[ignore = "takes minutes"]
fn what_borrow_checking_accepts_runs_as_written_at_length() {
    with_stack(|| run_accepted(1_000_000..2_000_000));
}

fn run_accepted(seeds: std::ops::Range<u64>) {
    let (mut accepted, mut refused, mut returned, mut stopped, mut limited, mut moves) = (0, 0, 0, 0, 0, 0);
    for seed in seeds {
        let text = written::written(seed) + written::START;
        let mut db = db(&[&text]);
        let view = db.sync();
        let functions = || defs(view).filter(|&d| view.def_key(d).ns == Namespace::Value);
        for d in functions() {
            assert!(!view.type_check(d).unwrap().broken, "seed {seed}\n{text}");
        }
        if functions().any(|d| view.borrow_check(d).unwrap().broken) {
            refused += 1;
            continue;
        }
        accepted += 1;
        for d in functions() {
            let body = view.mir(d).unwrap().0.as_ref().unwrap_or_else(|e| panic!("seed {seed}: {e:?}\n{text}"));
            assert_eq!(validate(body), Ok(()), "seed {seed}\n{text}");
            assert_eq!(validate_calls(body, &|d| view.body(d)), Ok(()), "seed {seed}\n{text}");
        }
        let f = function(view, "f");
        moves += i32::from(print(&[(f, view.body(f).unwrap())], &|d| view.def_key(d).name.to_string()).contains("move "));
        for way in 0..8 {
            let args = vec![V::Bits(way & 1), V::Bits(way >> 1 & 1), V::Bits(way >> 2), V::Bits((seed + way) % 4)];
            match agree(view, &view, function(view, "start"), args) {
                Some(true) => returned += 1,
                Some(false) => stopped += 1,
                None => limited += 1,
            }
        }
    }
    println!("{accepted} programs accepted, {moves} with moves, {refused} refused");
    println!("of the runs, {returned} returned, {stopped} stopped the program, {limited} took too long");
    assert!(accepted > 300 && returned > 2000 && moves > 30, "{accepted} accepted, {returned} returned, {moves} with moves");
}

/// A variable that is moved into an operand and given another value while that waits: the first is what is used.
#[test]
fn what_was_moved_is_what_the_variable_held_then() {
    let big = "struct Big { n: i64, rest: [i64; 8] }
fn big(n: i64) -> Big { Big { n: n, rest: [0; 8] } }
fn both(a: Big, n: i64, b: Big) { print_i64(a.n); print_i64(n); print_i64(b.n); }";
    let printed = |body: &str| output(&format!("{big}\nfn main() {{ let mut o = big(1); {body} }}")).trim_end().replace('\n', " ");
    assert_eq!(printed("both(o, { o = big(2); 3 }, o);"), "1 3 2");
    assert_eq!(printed("let two = [o, { o = big(2); big(5) }, o]; print_i64(two[0].n * 100 + two[1].n * 10 + two[2].n);"), "152");
    assert_eq!(printed("o = o; print_i64(o.n);"), "1");
    assert_eq!(printed("let mut i = 0; while i < 3 { let p = o; o = big(p.n + 1); i += 1; } print_i64(o.n);"), "4");
    let mut db = db(&[format!("{big}\nfn f(o: Big) -> Big {{ let p = o; p }}\nfn g(o: [i64; 8]) -> [i64; 8] {{ let p = o; p }}")]);
    let view = db.sync();
    let of = |name| print(&[(function(view, name), view.body(function(view, name)).unwrap())], &|_| "x".into());
    assert!(of("f").contains("_1 = move _0"), "{}", of("f"));
    assert!(!of("g").contains("move _0"), "{}", of("g"));
}

/// docs/borrow.md, "Which values a `let` keeps": one that isn't, in a condition or on the right of `&&`, ends before
/// what that decides begins.
#[test]
fn a_temporary_in_a_condition_ends_before_what_it_decides() {
    let common = "fn is(x: &i64) -> bool { *x == 5 }\nfn go() {}";
    for (body, then) in [
        ("if is(&5) { go(); }", "call go()"),
        ("if c { } else if is(&5) { go(); }", "call go()"),
        ("while is(&5) { go(); }", "call go()"),
        ("let b = c && is(&5); go(); b;", "call go()"),
        ("if c || is(&5) { go(); }", "call go()"),
        ("if is(&{ go(); 5 }) { }", "if"),
    ] {
        let text = mir(&format!("fn f(c: bool) {{ {body} }}\n{common}"));
        let f = text.split("\nfn ").next().unwrap();
        // The local that holds the 5.
        let set = f.lines().find(|l| l.trim_end().ends_with("= 5i64")).unwrap_or_else(|| panic!("{f}"));
        let local = set.trim().split(' ').next().unwrap();
        let at = |what: &str| f.rfind(what).unwrap_or_else(|| panic!("no {what} in {f}"));
        assert!(at(&format!("dead {local}")) < at(then), "{body}\n{f}");
    }
}
