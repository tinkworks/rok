//! Times functions that run while compiling (#31): `cargo bench --bench comptime`. See docs/comptime.md.

use std::hint::black_box;
use std::time::{Duration, Instant};

use rok::comptime::{Call, Limits, Ran, Value, run};
use rok::query::{Db, DefId, Namespace, View};
use rok::target::Target;

const PATH: &str = "main.rok";
const LIMITS: Limits = Limits { steps: u64::MAX, memory: 1 << 30, depth: 1 << 20 };

/// A table of 65,536 checksums, and a parser of lines such as `width = 640` over 4,096 characters.
const TEXT: &str = "fn table() -> [u64; 65536] {
    let mut table = [0u64; 65536];
    let mut i = 0;
    while i < 65536 {
        let mut x = u64(i);
        let mut bit = 0;
        while bit < 8 {
            if x & 1 == 1 { x = (x >> 1) ^ 0xA001; } else { x = x >> 1; }
            bit += 1;
        }
        table[i] = x;
        i += 1;
    }
    table
}
fn squares() -> [i64; 65536] {
    let mut table = [0; 65536];
    let mut i = 0;
    while i < 65536 { table[i] = i * i; i += 1; }
    table
}
struct Found { lines: i64, wrong: i64, names: i64, total: i64 }
fn input() -> [i64; 4096] {
    let line = [119, 105, 100, 116, 104, 32, 61, 32, 54, 52, 48, 10, 97, 61, 55, 10];
    let mut text = [0; 4096];
    let mut i = 0;
    while i < 4096 { text[i] = line[i % 16]; i += 1; }
    text
}
fn is_letter(c: i64) -> bool { c >= 97 && c <= 122 || c == 95 }
fn is_digit(c: i64) -> bool { c >= 48 && c <= 57 }
fn blanks(text: &[i64], from: i64) -> i64 {
    let mut i = from;
    while i < text.len() && text[i] == 32 { i += 1; }
    i
}
fn read(text: &[i64]) -> Found {
    let mut found = Found { lines: 0, wrong: 0, names: 0, total: 0 };
    let mut i = 0;
    while i < text.len() {
        i = blanks(text, i);
        let start = i;
        while i < text.len() && is_letter(text[i]) { found.names = (found.names * 31 + text[i]) % 1000003; i += 1; }
        let named = i > start;
        i = blanks(text, i);
        let equals = i < text.len() && text[i] == 61;
        if equals { i = blanks(text, i + 1); }
        let digits = i;
        let mut number = 0;
        while i < text.len() && is_digit(text[i]) { number = number * 10 + text[i] - 48; i += 1; }
        if named && equals && i > digits { found.total += number; } else { found.wrong += 1; }
        while i < text.len() && text[i] != 10 { i += 1; }
        i += 1;
        found.lines += 1;
    }
    found
}
fn parsed(text: [i64; 4096]) -> Found { read(&text) }
fn one() -> i64 { 1 }
fn deep(n: i64) -> i64 { if n == 0 { 0 } else { deep(n - 1) + 1 } }
fn endless() -> i64 { let mut x = 1; while true { x = x ^ 1; } x }
";

fn sample(runs: usize, mut f: impl FnMut() -> Duration) -> (Duration, Duration) {
    (0..runs.div_ceil(10)).for_each(|_| _ = f());
    let mut all: Vec<_> = (0..runs).map(|_| f()).collect();
    all.sort();
    (all[0], all[runs / 2])
}

fn timed<T>(f: impl FnOnce() -> T) -> Duration {
    let t = Instant::now();
    let out = black_box(f());
    let took = t.elapsed();
    drop(out);
    took
}

fn defs(view: View<'_>) -> Vec<DefId> {
    let defs: Vec<_> = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied()).collect();
    for &d in &defs {
        let wrong = &view.type_check(d).expect("no cycle").diagnostics;
        assert!(wrong.is_empty(), "{:?}: {wrong:?}", view.def_key(d));
    }
    defs
}

fn db(text: &str) -> Db {
    let mut db = Db::new();
    db.set_threads(1);
    db.set_source(PATH, text.to_string()).expect("the path is in the workspace");
    db
}

fn find(view: View<'_>, name: &str) -> DefId {
    *defs(view).iter().find(|&&d| view.def_key(d).ns == Namespace::Value && view.def_key(d).name == name).expect("it is there")
}

fn main() {
    let mut db = db(TEXT);
    let view = db.sync();
    let call = |name: &str, args: Vec<Value>| Call { def: find(view, name), args, target: Target::AARCH64_MACOS, limits: LIMITS };
    let go = |call: &Call| -> (Value, u64) {
        let Ran { result, steps } = run(&view, call);
        (result.expect("it returns"), steps)
    };
    let input = go(&call("input", vec![])).0;
    let calls = [call("table", vec![]), call("squares", vec![]), call("parsed", vec![input])];
    for (name, call) in ["table", "squares", "parsed"].iter().zip(&calls) {
        let (value, steps) = go(call);
        let (min, median) = sample(20, || timed(|| go(call)));
        let each = median.as_nanos() * 10 / u128::from(steps);
        println!(
            "{name}: {steps} steps, {} bytes; min {min:.2?}  median {median:.2?}, {}.{} ns a step",
            value.bytes().len(),
            each / 10,
            each % 10
        );
    }
    let one = call("one", vec![]);
    println!("one: median {:.2?}", sample(2000, || timed(|| go(&one))).1);
    for steps in [1_000_000, 20_000_000, 100_000_000] {
        let endless = Call { limits: Limits { steps, ..LIMITS }, ..call("endless", vec![]) };
        println!("endless, {steps} steps: median {:.2?}", sample(5, || timed(|| run(&view, &endless))).1);
    }

    println!("9,999 calls inside each other: median {:.2?}", sample(100, || timed(|| go(&call("deep", vec![Value::i64(9_998)])))).1);

    // As a query: the first time, and when nothing or something else changed.
    let mut fresh = self::db(&format!("{TEXT}fn other(n: i64) -> i64 {{ n }}\n"));
    let table = find(fresh.sync(), "table");
    let key = Call { def: table, args: vec![], target: Target::AARCH64_MACOS, limits: LIMITS };
    let id = fresh.call(key.clone());
    println!("the query for table: {:.2?} the first time", timed(|| fresh.sync().comptime(id).is_ok()));
    println!("  again: median {:.2?}", sample(1000, || timed(|| fresh.sync().comptime(id).is_ok())).1);
    let mut n = 0;
    let edited = sample(1000, || {
        n += 1;
        fresh.set_source(PATH, format!("{TEXT}fn other(n: i64) -> i64 {{ n + {n} }}\n")).expect("the path is in the workspace");
        let view = fresh.sync();
        timed(|| view.comptime(id).is_ok())
    });
    println!("  after an edit of another function: median {:.2?}", edited.1);
    println!("  the key of the call: median {:.2?}", sample(1000, || timed(|| fresh.call(key.clone()))).1);
}
