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
