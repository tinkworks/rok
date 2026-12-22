//! Lowering typed bodies to MIR (#5): `cargo bench --bench lower`. See bench/README.md.
//!
//! Times the MIR of every definition of the generated 100k-line program, type checking being done; hello world from its
//! text to its output in the interpreter; and what an edit in one body of the large program costs up to its MIR.
//! Prints the minimum and median.

use std::hint::black_box;
use std::time::{Duration, Instant};

mod program;

use program::program;
use rok::mir::{Limits, run};
use rok::query::{Db, DefId, Namespace, View};
use rok::target::Target;

const PATH: &str = "src/main.rok";
const IN: &str = "the path is in the workspace";
const HELLO: &str = include_str!("../tests/fixtures/hello.rok");

/// The minimum and median of `runs`, after some to warm up.
fn time(runs: usize, mut run: impl FnMut() -> Duration) -> String {
    for _ in 0..runs / 10 {
        run();
    }
    let mut all: Vec<Duration> = (0..runs).map(|_| run()).collect();
    all.sort();
    format!("min {:>10.3?}  median {:>10.3?}", all[0], all[runs / 2])
}

fn defs(view: View<'_>) -> impl Iterator<Item = DefId> {
    view.files().iter().flat_map(move |&f| view.items(f).defs.iter().copied())
}

/// A database with a program in it, type checked.
fn checked(text: &str, threads: usize) -> Db {
    let mut db = Db::new();
    db.set_threads(threads);
    db.set_source(PATH, text.to_string()).expect(IN);
    db.sync().check();
    db
}

fn lower(text: &str, threads: usize) -> Duration {
    let mut db = checked(text, threads);
    let view = db.sync();
    let t = Instant::now();
    black_box(view.lower());
    t.elapsed()
}

/// Hello world from its text: to its MIR, and to its output.
fn hello(steps: &mut Vec<Duration>) -> Duration {
    let text = HELLO.to_string();
    let t = Instant::now();
    let mut db = Db::new();
    db.set_source(PATH, text).expect(IN);
    let view = db.sync();
    let main = defs(view).find(|&d| view.def_key(d).ns == Namespace::Value && view.def_key(d).name == "main").expect("it has a main");
    assert!(view.mir(main).expect("no cycle").body().is_some());
    steps.push(t.elapsed());
    let ran = run(&view, &Target::AARCH64_MACOS, Limits::default(), main, &[]);
    let took = t.elapsed();
    assert_eq!(ran.output, b"Hello, world!\n");
    took
}

fn main() {
    let text = program();
    let mut db = checked(&text, 1);
    let view = db.sync();
    view.lower();
    let bodies: Vec<_> = defs(view).filter_map(|d| view.mir(d).expect("no cycle").body()).collect();
    let insts: usize = bodies.iter().map(|b| b.insts.len()).sum();
    let bytes: usize = bodies.iter().map(|b| b.bytes()).sum();
    let lines = text.lines().count();
    println!("{lines} lines, {} functions lowered, {insts} operations, {} bytes a line", bodies.len(), bytes / lines);
    for threads in [1, 2, 4, 8, 16] {
        println!("lower, {threads:>2} threads:               {}", time(60, || lower(&text, threads)));
    }

    let mut steps = Vec::new();
    println!("hello world, text to output:     {}", time(1000, || hello(&mut steps)));
    steps.sort();
    println!("hello world, text to MIR:        min {:>10.3?}  median {:>10.3?}", steps[0], steps[steps.len() / 2]);

    // One number in one body.
    let mut n = 0u64;
    let edit = || {
        n += 1;
        let text = text.replacen("let mut x = a * 3 + 50;", &format!("let mut x = a * 3 + {};", 1_000_000 + n), 1);
        let t = Instant::now();
        db.set_source(PATH, text).expect(IN);
        black_box(db.sync().lower());
        t.elapsed()
    };
    println!("an edit in one body, 1 thread:   {}", time(60, edit));
}
