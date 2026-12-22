//! Name resolution and type checking (#5): `cargo bench --bench check`. See bench/README.md.
//!
//! Times the queries after a definition's own parse (its signature, its names, its types and its borrows), for every
//! definition of the generated 100k-line program, the parses being done; hello world from its text to a
//! checked result; borrow checking alone; and a program whose names nobody defines. Prints the minimum and median.

use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

mod program;

use program::program;
use rok::query::Db;

const PATH: &str = "src/main.rok";
const IN: &str = "the path is in the workspace";
const HELLO: &str = "fn main() {\n    print(\"Hello, world!\");\n}\n";

/// The minimum and median of `runs`, after some to warm up.
fn time(runs: usize, mut run: impl FnMut() -> Duration) -> String {
    for _ in 0..runs / 10 {
        run();
    }
    let mut all: Vec<Duration> = (0..runs).map(|_| run()).collect();
    all.sort();
    format!("min {:>10.3?}  median {:>10.3?}", all[0], all[runs / 2])
}

/// A database with a program in it, and every definition's own parse done.
fn parsed(text: &str, threads: usize) -> Db {
    let mut db = Db::new();
    db.set_threads(threads);
    db.set_source(PATH, text.to_string()).expect(IN);
    let view = db.sync();
    for &file in view.files() {
        for &def in view.items(file).defs.iter() {
            view.def_form(def).expect("no cycle");
        }
    }
    db
}

fn check(text: &str, threads: usize) -> Duration {
    let mut db = parsed(text, threads);
    let view = db.sync();
    let t = Instant::now();
    black_box(view.check());
    t.elapsed()
}

/// Borrow checking alone, of definitions that are type checked.
fn borrows(text: &str, threads: usize) -> Duration {
    let mut db = parsed(text, threads);
    let view = db.sync();
    for def in view.files().iter().flat_map(|&f| view.items(f).defs.iter()) {
        assert!(!view.type_check(*def).expect("no cycle").broken);
    }
    let t = Instant::now();
    black_box(view.check());
    t.elapsed()
}

/// The program with two more references in every function, each made once, used once and lent to a call once: about
/// what a view of two would add (docs/borrow.md, "Short-lived views").
fn with_more_references(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if let Some((start, rest)) = line.split_once("let mut x = a * 3 + ") {
            let _ =
                writeln!(out, "{start}let s = &b[0];\n{start}let t = &b[1];\n{start}let mut x = a * 3 + *s + *t + least(s, t) + {rest}");
        } else {
            let _ = writeln!(out, "{line}");
        }
    }
    out + "fn least(a: &i64, b: &i64) -> i64 {\n    if *a < *b { *a } else { *b }\n}\n"
}

/// The program with each function's `&mut` before its number, which is read through it: every call has a `&mut` that waits for the
/// argument after it (docs/borrow.md, "What arguments may do").
fn with_reads_in_calls(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let line = line.replace("(a: i64, b: &mut [i64])", "(b: &mut [i64], a: i64)").replace("(x / 2, b)", "(b, b[0] / 2)");
        let _ = writeln!(out, "{line}");
    }
    out
}

/// The same lines without any reference in them.
fn with_more_numbers(text: &str) -> String {
    with_more_references(text)
        .replace("= &b[0]", "= b[0]")
        .replace("= &b[1]", "= b[1]")
        .replace("*s + *t", "s + t")
        .replace("(a: &i64, b: &i64)", "(a: i64, b: i64)")
        .replace("if *a < *b { *a } else { *b }", "if a < b { a } else { b }")
}

/// One function with `n` references that are all still needed at its end, and a change to what each refers to
/// a part of, so that every access looks at every reference.
fn many_references(n: usize) -> String {
    let mut out = "fn f(p: &mut [i64]) {\n    let mut x = 1;\n".to_string();
    for i in 0..n {
        let _ = writeln!(out, "    let r{i} = &p[{i}];\n    x += *r{i};");
    }
    for i in 0..n {
        let _ = writeln!(out, "    x += *r{i};");
    }
    out + "    print_i64(x);\n}\n"
}

/// `n` references that a loop gives each to the next: the worst there is, for each round may learn one more step.
fn passed_round(n: usize) -> String {
    let mut out = "fn f(c: bool) {\n".to_string();
    for i in 0..n {
        let _ = writeln!(out, "let x{i} = {i}; let mut r{i} = &x{i};");
    }
    let _ = writeln!(out, "while c {{\nlet t = r{};", n - 1);
    for i in (1..n).rev() {
        let _ = writeln!(out, "r{i} = r{};", i - 1);
    }
    out.push_str("r0 = t;\n}\n");
    for i in 0..n {
        let _ = writeln!(out, "print_i64(*r{i});");
    }
    out + "}\n"
}

fn errors(text: &str) -> usize {
    let mut db = parsed(text, 1);
    let view = db.sync();
    let of = |&file| {
        view.items(file)
            .defs
            .iter()
            .map(|&d| view.type_check(d).expect("no cycle").diagnostics.len() + view.borrow_check(d).expect("no cycle").diagnostics.len())
            .sum::<usize>()
    };
    view.files().iter().map(of).sum()
}

/// Functions that each call ten names, of which there are 20,000, all defined or none.
fn names(defined: bool) -> String {
    let mut out = String::new();
    for i in 0..5000 {
        let _ = write!(out, "fn user{i}() {{ ");
        for j in 0..10 {
            let _ = write!(out, "name{}(); ", (i * 10 + j * 7) % 20_000);
        }
        out.push_str("}\n");
    }
    for i in 0..20_000 {
        let _ = writeln!(out, "fn {}{i}() {{}}", if defined { "name" } else { "other" });
    }
    out
}

fn main() {
    let text = program();
    assert_eq!(errors(&text), 0, "the program has no error");
    println!("{} lines, {} definitions", text.lines().count(), parsed(&text, 1).sync().check());
    for threads in [1, 2, 4, 8, 12, 16] {
        println!("check, {threads:>2} threads:             {}", time(60, || check(&text, threads)));
    }

    for threads in [1, 2, 4, 8, 12, 16] {
        println!("borrow check alone, {threads:>2} threads: {}", time(60, || borrows(&text, threads)));
    }
    for (what, text) in [("references", with_more_references(&text)), ("numbers", with_more_numbers(&text))] {
        assert_eq!(errors(&text), 0);
        println!("with two more {what:>10}, 1 thread: {}", time(60, || borrows(&text, 1)));
    }
    let reads = with_reads_in_calls(&text);
    assert_ne!(reads, text);
    assert_eq!(errors(&reads), 0);
    println!("with reads in calls, 1 thread:  {}", time(60, || borrows(&reads, 1)));
    for n in [100, 300, 600] {
        let text = passed_round(n);
        println!("{n:>4} passed round in a loop, {} error(s): {}", errors(&text), time(10, || borrows(&text, 1)));
    }
    for n in [10_000, 30_000] {
        let one: String = (0..n).map(|i| format!("    let r{i} = &mut p[{i}];\n    *r{i} += x;\n")).collect::<Vec<_>>().concat();
        let text = format!("fn f(p: &mut [i64], x: i64) {{\n{one}}}\n");
        println!("{n:>4} one after the other, {} error(s): {}", errors(&text), time(10, || borrows(&text, 1)));
    }
    for n in [100, 1000, 4000] {
        let text = many_references(n);
        assert_eq!(errors(&text), 0);
        println!("{n:>4} references in one function:  {}", time(20, || borrows(&text, 1)));
    }

    assert_eq!(errors(HELLO), 0);
    let hello = || {
        let text = HELLO.to_string();
        let t = Instant::now();
        let mut db = Db::new();
        db.set_source(PATH, text).expect(IN);
        black_box(db.sync().check());
        t.elapsed()
    };
    println!("hello world, text to checked:   {}", time(1000, hello));

    for defined in [true, false] {
        let text = names(defined);
        assert_eq!(errors(&text), if defined { 0 } else { 50_000 });
        for threads in [1, 8] {
            let what = if defined { "defined" } else { "unknown" };
            println!("50,000 {what} names, {threads} thread(s): {}", time(20, || check(&text, threads)));
        }
    }
}
