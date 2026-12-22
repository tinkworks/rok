//! What `rok build` does inside its process (#28), part by part: hello world, the 100k-line program from nothing, and that
//! program again after an edit in one body: `cargo bench --bench build`. See bench/README.md, which has the whole processes too.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rok::cli::program::{faults, link};
use rok::link::write;
use rok::query::Db;

mod program;

const HELLO: &str = include_str!("../tests/fixtures/hello.rok");
const MAIN: &str = "fn main() {\n    let mut b = [1, 2, 3, 4];\n    print_i64(f0(5, &mut b));\n}\n";
const PARTS: [&str; 6] = ["parse", "check and lower", "generate", "link", "write", "all"];

/// Builds what the database holds, and how long each part took.
fn build(db: &mut Db, start: Instant, to: &Path) -> [Duration; PARTS.len()] {
    let mut at = start;
    let mut lap = || {
        let before = std::mem::replace(&mut at, Instant::now());
        at - before
    };
    let view = db.sync();
    let parse = lap();
    assert_eq!(faults(view, true), []);
    let check = lap();
    view.generate();
    let generate = lap();
    let image = link(view, "bench").expect("it links");
    let link = lap();
    write(to, &image).expect("it is written");
    let write = lap();
    [parse, check, generate, link, write, start.elapsed()]
}

fn new(threads: usize) -> Db {
    let mut db = Db::new();
    if threads > 0 {
        db.set_threads(threads);
    }
    db
}

fn set(db: &mut Db, path: &str, text: String) {
    db.set_source(path, text).expect("the path is in the workspace");
}

fn report(what: &str, runs: usize, mut one: impl FnMut(usize) -> [Duration; PARTS.len()]) {
    (0..runs.div_ceil(10)).for_each(|i| _ = one(i));
    let all: Vec<_> = (0..runs).map(|i| one(i + runs.div_ceil(10))).collect();
    print!("{what}:");
    for (i, part) in PARTS.iter().enumerate() {
        let mut times: Vec<_> = all.iter().map(|t| t[i]).collect();
        times.sort();
        print!("  {part} {:.3} ms", times[runs / 2].as_secs_f64() * 1e3);
    }
    println!();
}

fn main() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-build");
    fs::create_dir_all(&folder).expect("the folder can be made");
    let to = folder.join("program");
    report("hello world", 1000, |_| {
        let start = Instant::now();
        let mut db = new(0);
        set(&mut db, "hello.rok", HELLO.to_string());
        build(&mut db, start, &to)
    });
    let text = program::program();
    for threads in [1, 4, 8, 16] {
        report(&format!("100k lines, {threads} threads"), 30, |_| {
            let (text, main) = (text.clone(), MAIN.to_string());
            let start = Instant::now();
            let mut db = new(threads);
            set(&mut db, "a.rok", text);
            set(&mut db, "main.rok", main);
            build(&mut db, start, &to)
        });
    }
    println!("{} bytes", fs::metadata(&to).map_or(0, |m| m.len()));
    let edited = text.replacen("a * 3 + 5000;", "a * 3 + 50000;", 1);
    assert_ne!(edited, text);
    let mut db = new(0);
    set(&mut db, "main.rok", MAIN.to_string());
    report("an edit in one body of it", 100, |i| {
        let text = if i % 2 == 0 { &edited } else { &text }.clone();
        let start = Instant::now();
        set(&mut db, "a.rok", text);
        build(&mut db, start, &to)
    });
    fs::remove_dir_all(&folder).expect("the folder can be removed");
}
