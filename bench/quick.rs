//! Times the `quick` back end (#6), from the MIR of the 100k-line program to artifacts, and what `fib` and `sieve` take
//! that it makes, beside rustc's: `cargo bench --bench quick`. See bench/README.md. The second part needs a Mac with
//! Apple silicon, and rustc.

use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rok::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin, SymbolId};
use rok::codegen::arm64::runtime::{self, Rt};
use rok::codegen::quick::Quick;
use rok::link::{DEFAULT_SPARE, Image, Options, write};
use rok::mir::{Body, Program, parse};
use rok::query::DefId;
use rok::target::Target;

mod program;

const RUNS: usize = 200;

/// The functions of bench/program.rs, as bench/mir.rs makes their MIR.
fn mir() -> Program {
    let count = program::program().lines().filter(|l| l.starts_with("fn ")).count();
    let mut text = String::new();
    for i in 0..count {
        let before = i.max(1) - 1;
        write!(
            text,
            "fn f{i}(_0: i64, _1: &mut [i64]) -> i64 {{
  live _2: i64 @3
  %0 = checked_mul _0, 3i64 @3
  %1 = checked_add %0, {i}i64 @3
  _2 = %1 @3
  loop '0 {{ @6
    %2 = gt _2, 0i64 @6
    break '0 unless %2 @6
    %3 = checked_rem _2, 4i64 @9
    %4 = len _1 @9
    %5 = bounds %3, %4 @9
    %6 = checked_rem _2, 4i64 @9
    %7 = len _1 @9
    %8 = bounds %6, %7 @9
    %9 = load _1.*[%8] @9
    %10 = checked_add %9, _2 @9
    _1.*[%5] = %10 @9
    %11 = checked_div _2, 2i64 @12
    %12 = call f{before}(%11, _1) @12
    %13 = checked_sub _2, %12 @12
    _2 = %13 @12
  }} @12
  %14 = eq _2, 0i64 @15
  if %14 {{ @15
    return 1i64 @15
  }} else {{ @15
    return _2 @15
  }} @15
}}
"
        )
        .expect("text takes it");
    }
    parse(&text).expect("it is valid")
}

/// Makes some functions in a new store.
fn functions(names: &[String], bodies: &[(DefId, Body)]) -> Artifacts {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store).expect("it can be made");
    let mut known: Vec<Option<SymbolId>> = vec![None; names.len()];
    let symbols = &mut |store: &mut Artifacts, def: DefId| {
        if let Some(symbol) = known[def.0 as usize] {
            return Ok(symbol);
        }
        let symbol = store.intern(&names[def.0 as usize], Origin::Rok)?;
        known[def.0 as usize] = Some(symbol);
        Ok(symbol)
    };
    for (def, body) in bodies {
        quick.function(&mut store, symbols, *def, body).expect("it is right");
    }
    store
}

/// The best and the middle of some runs, after a few to warm up.
fn sample<T>(runs: usize, mut f: impl FnMut() -> T) -> (Duration, Duration) {
    let mut one = || {
        let t = Instant::now();
        let out = black_box(f());
        let took = t.elapsed();
        drop(out);
        took
    };
    (0..runs.div_ceil(20)).for_each(|_| _ = one());
    let mut all: Vec<_> = (0..runs).map(|_| one()).collect();
    all.sort();
    (all[0], all[runs / 2])
}

fn throughput() {
    let p = mir();
    let count: usize = p.bodies.iter().map(|b| b.1.insts.len()).sum();
    let store = functions(&p.names, &p.bodies);
    let code: usize = store.iter().filter(|a| a.kind == ArtifactKind::Code).map(|a| a.bytes.len()).sum();
    let hot: u32 = store.iter().filter_map(|a| Some(a.epilogues.first()?.end)).sum();
    println!("{} functions, {count} operations: {code} bytes of code, {hot} without the failed checks", p.bodies.len());
    for threads in [1, 2, 4, 8, 12, 16] {
        let (min, median) = sample(RUNS, || {
            let each = p.bodies.len().div_ceil(threads);
            std::thread::scope(|scope| {
                let all: Vec<_> = p.bodies.chunks(each).map(|part| scope.spawn(|| functions(&p.names, part))).collect();
                all.into_iter().map(|t| t.join().expect("it works")).collect::<Vec<_>>()
            })
        });
        println!("  on {threads:>2} threads: min {min:>8.1?}  median {median:>8.1?}");
    }
    let (min, median) = sample(20_000, || functions(&p.names[..2], &p.bodies[1..2]));
    println!("  one function alone, with its store: min {min:.2?}  median {median:.2?}");
}

/// The programs of tests/mir, with larger numbers, and the same in Rust.
const PROGRAMS: [(&str, &str, &str, &str, &str); 4] = [
    (
        "fib(35)",
        include_str!("../tests/mir/fib.mir"),
        "fib(20i64)",
        "fib(35i64)",
        "fn fib(n: i64) -> i64 { if n < 2 { return n; } fib(n - 1) + fib(n - 2) }
fn main() { println!(\"{}\", fib(std::hint::black_box(35))); }",
    ),
    (
        "sieve(50000000)",
        include_str!("../tests/mir/sieve.mir"),
        "sieve(10000i64)",
        "sieve(50000000i64)",
        "fn sieve(n: i64) -> i64 {
    let mut composite = vec![false; (n + 1) as usize];
    let mut count = 0;
    let mut i = 2;
    while i <= n {
        if !composite[i as usize] {
            count += 1;
            let mut j = i * i;
            while j <= n { composite[j as usize] = true; j += i; }
        }
        i += 1;
    }
    count
}
fn main() { println!(\"{}\", sieve(std::hint::black_box(50_000_000))); }",
    ),
    (
        "bodies, 200,000 turns",
        include_str!("../tests/mir/bodies.mir"),
        ", 100i64",
        ", 200000i64",
        "#[derive(Clone, Copy)]
struct Vec3 { x: i64, y: i64, z: i64 }
#[derive(Clone, Copy)]
struct Body { at: Vec3, by: Vec3, mass: i64 }
fn add(a: Vec3, b: Vec3) -> Vec3 { Vec3 { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z } }
fn step(all: &mut [Body]) {
    let mut i = 0;
    while i < all.len() {
        let mut j = 0;
        while j < all.len() {
            if i != j {
                let dx = all[j].at.x - all[i].at.x;
                let dy = all[j].at.y - all[i].at.y;
                let dz = all[j].at.z - all[i].at.z;
                all[i].by.x = all[i].by.x + dx * all[j].mass / 4096;
                all[i].by.y = all[i].by.y + dy * all[j].mass / 4096;
                all[i].by.z = all[i].by.z + dz * all[j].mass / 4096;
            }
            j += 1;
        }
        i += 1;
    }
    let mut k = 0;
    while k < all.len() { all[k].at = add(all[k].at, all[k].by); k += 1; }
}
fn main() {
    let zero = Vec3 { x: 0, y: 0, z: 0 };
    let mut all = [Body { at: zero, by: zero, mass: 1 }; 8];
    for i in 0..8 {
        let n = i as i64;
        all[i] = Body { at: Vec3 { x: n * 1000, y: n * n * 700, z: 5000 - n * 900 }, by: zero, mass: n + 1 };
    }
    for _ in 0..std::hint::black_box(200_000) { step(&mut all); }
    println!(\"{}\", all.iter().map(|b| b.at.x + b.at.y + b.at.z).sum::<i64>());
}",
    ),
    (
        "collatz(1000000)",
        include_str!("../tests/mir/collatz.mir"),
        ", 1000i64",
        ", 1000000i64",
        "fn main() {
    let (mut steps, limit) = (0i64, std::hint::black_box(1_000_000i64));
    let mut i = 1;
    while i < limit {
        let mut n = i;
        while n > 1 {
            if n % 2 == 0 { n /= 2; } else { n = n * 3 + 1; }
            steps += 1;
        }
        i += 1;
    }
    println!(\"{steps}\");
}",
    ),
];

fn link(p: &Program) -> Image {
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
    Image::link(&[&store], &ids, &Options { entry, identifier: "bench", spare: DEFAULT_SPARE, threads: 1 }).expect("it links").0
}

/// How long a program takes, by the best and the middle of ten runs, and what it prints.
fn time(path: &Path) -> (Duration, Duration, Vec<u8>) {
    let output = Command::new(path).output().expect("it starts").stdout;
    let (min, median) = sample(10, || assert!(Command::new(path).output().expect("it starts").status.success()));
    (min, median, output)
}

fn programs() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-quick");
    fs::create_dir_all(&folder).expect("the folder can be made");
    for (what, text, small, large, rust) in PROGRAMS {
        assert_eq!(text.matches(small).count(), 1, "{what}");
        let own = folder.join("rok");
        write(&own, &link(&parse(&text.replace(small, large)).expect("it is valid"))).expect("it is written");
        let (min, median, output) = time(&own);
        println!("{what}: quick min {min:.1?}  median {median:.1?}");
        let source = folder.join("rust.rs");
        fs::write(&source, rust).expect("it is written");
        // `-O0` checks for overflow, as `quick` does, and `-O3` only if it is told to.
        for (how, level, checks) in [("-O0", "0", "on"), ("-O3, with checks", "3", "on"), ("-O3", "3", "off")] {
            let to = folder.join(format!("rust{level}{checks}"));
            let made = Command::new("rustc")
                .args(["--edition=2024", "-C", &format!("opt-level={level}"), "-C", &format!("overflow-checks={checks}"), "-o"])
                .args([&to, &source])
                .status();
            assert!(made.expect("rustc starts").success());
            let (min, median, theirs) = time(&to);
            assert_eq!(theirs, output);
            println!("{what}: rustc {how} min {min:.1?}  median {median:.1?}");
        }
    }
    let hello = parse(include_str!("../tests/mir/hello.mir")).expect("it is valid");
    let path = folder.join("hello");
    let (min, median) = sample(RUNS, || write(&path, &link(&hello)).expect("it is written"));
    println!("hello, from MIR to a signed file: min {min:.1?}  median {median:.1?}, {} bytes", fs::metadata(&path).map_or(0, |m| m.len()));
    fs::remove_dir_all(&folder).expect("the folder can be removed");
}

fn main() {
    throughput();
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        programs();
    }
}
