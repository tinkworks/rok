//! Times functions that run while compiling (#31), and the same functions as native code of the `quick` back end:
//! `cargo bench --bench comptime`. See bench/README.md. The native part needs a Mac with Apple silicon.

use std::fs;
use std::hint::black_box;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use rok::artifact::{ArtifactId, Artifacts, Origin};
use rok::codegen::arm64::runtime::{self, Rt};
use rok::codegen::quick::Quick;
use rok::comptime::{Call, Ran, Value, run};
use rok::link::{DEFAULT_SPARE, Image, Options, write};
use rok::mir::{Limits, parse, print};
use rok::query::{Db, DefId, Namespace, View};
use rok::target::Target;

const PATH: &str = "main.rok";
const LIMITS: Limits = Limits { steps: u64::MAX, memory: 1 << 30 };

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
fn endless() -> i64 { let mut x = 1; while true { x = x ^ 1; } x }
";

/// The programs that run each function natively, `TIMES` times over.
const NATIVE: [(&str, u32, &str); 3] = [
    ("table", 200, "let t = table(); sum = (sum + i64(t[i * 97 % 65536])) % 1000003;"),
    ("squares", 1000, "let t = squares(); sum = (sum + t[i * 97 % 65536]) % 1000003;"),
    ("parsed", 2000, "let f = parsed(text); sum = (sum + f.total + i) % 1000003;"),
];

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

/// Compiles and links a program with `quick`, and gives how long it takes, by the best and the middle of ten runs.
fn native(text: &str) -> (Duration, Duration) {
    let mut db = db(text);
    let view = db.sync();
    let bodies: Vec<_> = defs(view).into_iter().filter_map(|d| Some((d, view.mir(d).expect("no cycle").body()?.clone()))).collect();
    let bodies: Vec<_> = bodies.iter().map(|(d, b)| (*d, b)).collect();
    let p = parse(&print(&bodies, &|d| view.def_key(d).name.to_string())).expect("it is valid");
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store).expect("it can be made");
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
    for (def, body) in &p.bodies {
        quick.function(&mut store, symbols, *def, body).expect("it is right");
    }
    let main = store.intern("main", Origin::Rok).expect("a name");
    runtime::add_to(&mut store, main, quick.used()).expect("they are right");
    let entry = store.intern(Rt::Start.name(), Origin::Rok).expect("a name");
    let ids: Vec<ArtifactId> = store.ids().collect();
    let options = Options { entry, identifier: "bench", spare: DEFAULT_SPARE, threads: 1 };
    let image = Image::link(&[&store], &ids, &options).expect("it links").0;
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-comptime");
    fs::create_dir_all(&folder).expect("the folder can be made");
    let path = folder.join("rok");
    write(&path, &image).expect("it is written");
    let took = sample(10, || timed(|| assert!(Command::new(&path).output().expect("it starts").status.success())));
    fs::remove_dir_all(&folder).expect("the folder can be removed");
    took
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
    let names = NATIVE.map(|n| n.0);
    let mut interpreted = Vec::new();
    for (name, call) in names.iter().zip(&calls) {
        let (value, steps) = go(call);
        let (min, median) = sample(20, || timed(|| go(call)));
        let each = median.as_secs_f64() * 1e9 / steps as f64;
        println!("{name}: {steps} steps, {} bytes; min {min:.2?}  median {median:.2?}, {each:.1} ns a step", value.bytes().len());
        interpreted.push(median);
    }
    let one = call("one", vec![]);
    println!("one: median {:.2?}", sample(2000, || timed(|| go(&one))).1);
    for steps in [1_000_000, 20_000_000, 100_000_000] {
        let endless = Call { limits: Limits { steps, ..LIMITS }, ..call("endless", vec![]) };
        println!("endless, {steps} steps: median {:.2?}", sample(5, || timed(|| run(&view, &endless))).1);
    }

    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        for ((name, times, body), interpreted) in NATIVE.iter().zip(&interpreted) {
            let program = |n: u32| {
                let text = if *name == "parsed" { "let text = input();" } else { "" };
                format!("{TEXT}fn main() {{ {text} let mut sum = 0; let mut i = 0; while i < {n} {{ {body} i += 1; }} print_i64(sum); }}\n")
            };
            // Without what starting a process takes.
            let (many, one) = (native(&program(times + 1)).1, native(&program(1)).1);
            let each = many.saturating_sub(one) / *times;
            println!("{name}: natively {each:.2?}, so {:.0} times faster", interpreted.as_secs_f64() / each.as_secs_f64());
        }
    }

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
