//! Times what the Cranelift back end makes (#115) against rustc `-O3`: `fib(35)` and a sieve up to 5×10⁷, on x86-64
//! Linux. `cargo bench --bench cranelift`; it needs rustc and the system's `cc`. See bench/README.md and docs/cranelift.md.
//!
//! The programs are tests/mir/fib.mir and tests/mir/sieve.mir with their numbers raised, linked as tests/cranelift.rs
//! links them, and the same functions in Rust, as bench/quick.rs has them.
#![expect(clippy::unwrap_used, reason = "it shares tests/cranelift/harness.rs with the tests, and stops at what is wrong as they do")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rok::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin};
use rok::codegen::cranelift::{Cranelift, DataRef, Error, X86_64_LINUX};
use rok::mir::{Limits, Program, Stop, Why, parse, run};
use rok::query::DefId;

#[expect(dead_code, reason = "the tests use the rest")]
#[path = "../tests/cranelift/harness.rs"]
mod harness;

const RUNS: usize = 10;

fn tmp() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

/// A program of tests/mir with one number in place of another.
fn program(name: &str, from: &str, to: &str) -> Program {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mir").join(format!("{name}.mir"));
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{name}.mir has {from}");
    parse(&text.replace(from, to)).unwrap()
}

/// The same functions in Rust, as bench/quick.rs has them.
const FIB: &str = "fn fib(n: i64) -> i64 { if n < 2 { return n; } fib(n - 1) + fib(n - 2) }
fn main() { println!(\"{}\", fib(std::hint::black_box(35))); }";

const SIEVE: &str = "fn sieve(n: i64) -> i64 {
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
fn main() { println!(\"{}\", sieve(std::hint::black_box(50_000_000))); }";

/// The fastest and the median of `RUNS` runs, after one, and what it printed.
fn timed(mut command: impl FnMut() -> Command) -> (Duration, Duration, String) {
    let first = command().output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let mut times: Vec<Duration> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            let done = command().output().unwrap();
            let took = start.elapsed();
            assert!(done.status.success());
            took
        })
        .collect();
    times.sort();
    (times[0], times[RUNS / 2], String::from_utf8(first.stdout).unwrap())
}

/// Rust at `-O3`, which wraps on overflow as a release build of rok does.
fn rustc(name: &str, source: &str, dir: &Path) -> PathBuf {
    let (src, out) = (dir.join(format!("{name}.rs")), dir.join(format!("{name}-rustc-O3")));
    fs::write(&src, source).unwrap();
    let status = Command::new("rustc").args(["--edition=2024", "-C", "opt-level=3", "-o"]).args([&out, &src]).status().unwrap();
    assert!(status.success(), "rustc {}", src.display());
    out
}

fn main() {
    // The back end makes x86-64 code and the harness writes it as ELF for the system's `cc`.
    if !cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        eprintln!("the Cranelift benchmark needs x86-64 Linux: its code is x86-64 and it is linked as ELF");
        std::process::exit(2);
    }
    let programs = [program("fib", "fib(20i64)", "fib(35i64)"), program("sieve", "sieve(10000i64)", "sieve(50000000i64)")];
    let exe = harness::linked("bench", &[("fib.".into(), &programs[0]), ("sieve.".into(), &programs[1])]).unwrap_or_else(|e| panic!("{e}"));
    let dir = harness::folder();
    println!("| Program | Cranelift: fastest | median | rustc -O3: fastest | median | Cranelift / rustc, medians |");
    println!("|---|---|---|---|---|---|");
    for (i, (what, name, source)) in [("fib(35)", "fib", FIB), ("sieve(50000000)", "sieve", SIEVE)].into_iter().enumerate() {
        let (rok_min, rok_median, rok_out) = timed(|| {
            let mut c = Command::new(&exe);
            c.arg(i.to_string());
            c
        });
        let theirs = rustc(name, source, &dir);
        let (rustc_min, rustc_median, rustc_out) = timed(|| Command::new(&theirs));
        assert_eq!(rok_out, rustc_out, "{what}");
        let ratio = rok_median.as_secs_f64() / rustc_median.as_secs_f64();
        println!("| `{what}` | {rok_min:.1?} | {rok_median:.1?} | {rustc_min:.1?} | {rustc_median:.1?} | {ratio:.2} |");
    }
}
