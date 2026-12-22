//! Release builds (#115) against rustc `-O3`, on x86-64 Linux: the run time of `fib(35)` and a sieve up to 5×10⁷, and
//! the time `rok build --release` takes for hello world and the 100,000-line program of `program.rs`, whole processes.
//! `cargo bench --bench cranelift`; it needs rustc. See bench/README.md and docs/cranelift.md.
//!
//! The rok programs are those of tests/fixtures, built by the `rok` of this build; the Rust ones are the same functions,
//! as bench/quick.rs has them, and the 100,000 lines written in Rust.
#![expect(clippy::unwrap_used, reason = "a benchmark stops at what is wrong")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

mod program;

fn tmp() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cranelift-bench");
    fs::create_dir_all(&dir).unwrap();
    dir
}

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

const HELLO: &str = "fn main() { println!(\"Hello, world!\"); }";

/// The last function of the 100,000 lines, which calls the one before it, and so on: so every function is reached, and
/// rustc can't leave any out.
fn last(program: &str) -> String {
    let at = program.rfind("fn f").unwrap() + 3;
    let len = program[at + 1..].find('(').unwrap() + 1;
    program[at..at + len].to_string()
}

/// The fastest and the median of `runs` runs, after one, and what the first printed.
fn timed(runs: usize, mut command: impl FnMut() -> Command) -> (Duration, Duration, String) {
    let first = command().output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            let done = command().output().unwrap();
            let took = start.elapsed();
            assert!(done.status.success(), "{done:?}");
            took
        })
        .collect();
    times.sort();
    (times[0], times[runs / 2], String::from_utf8(first.stdout).unwrap())
}

/// rustc at `-O3`, which wraps on overflow as a release build of rok does. The chain of 9,000 calls of the 100,000 lines
/// overflows its stack of 8 MiB (rustc 1.100.1 ends by `SIGSEGV`), so it gets 1 GiB.
fn rustc(source: &Path, out: &Path) -> Command {
    let mut c = Command::new("rustc");
    c.args(["--edition=2024", "-C", "opt-level=3", "-o"]).args([out, source]).env("RUST_MIN_STACK", (1u64 << 30).to_string());
    c
}

/// `rok build --release` of `files` in `dir`. The program is named by the first.
fn rok(dir: &Path, files: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rok"));
    c.args(["build", "--release"]).args(files).current_dir(dir);
    c
}

fn main() {
    if !cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        eprintln!("release builds are made only on x86-64 Linux");
        std::process::exit(2);
    }
    let dir = tmp();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for name in ["hello", "fib", "sieve"] {
        fs::copy(fixtures.join(format!("{name}.rok")), dir.join(format!("{name}.rok"))).unwrap();
    }
    let large = program::program();
    let last = last(&large);
    fs::write(dir.join("large.rok"), &large).unwrap();
    fs::write(dir.join("main.rok"), format!("fn main() {{\n    let mut b = [1, 2, 3, 4];\n    print_i64({last}(5, &mut b));\n}}\n"))
        .unwrap();
    // The same in Rust: an index is a `usize` there.
    let rust = format!(
        "#![allow(dead_code)]\n{}\nfn main() {{ let mut b = [1i64, 2, 3, 4]; println!(\"{{}}\", {last}(5, &mut b)); }}\n",
        large.replace("b[x % 4]", "b[(x % 4) as usize]")
    );
    for (name, source) in [("fib", FIB), ("sieve", SIEVE), ("hello", HELLO), ("large", rust.as_str())] {
        fs::write(dir.join(format!("{name}.rs")), source).unwrap();
    }

    println!("Run time, {} runs after one:\n", 10);
    println!("| Program | rok --release: fastest | median | rustc -O3: fastest | median | rok / rustc, medians |");
    println!("|---|---|---|---|---|---|");
    for (what, name) in [("fib(35)", "fib"), ("sieve(50000000)", "sieve")] {
        assert!(rok(&dir, &[&format!("{name}.rok")]).output().unwrap().status.success());
        let ours = dir.join("build").join(name);
        let theirs = dir.join(format!("{name}-rustc-O3"));
        assert!(rustc(&dir.join(format!("{name}.rs")), &theirs).status().unwrap().success());
        let (rok_min, rok_median, rok_out) = timed(10, || Command::new(&ours));
        let (rustc_min, rustc_median, rustc_out) = timed(10, || Command::new(&theirs));
        assert_eq!(rok_out, rustc_out, "{what}");
        let ratio = rok_median.as_secs_f64() / rustc_median.as_secs_f64();
        println!("| `{what}` | {rok_min:.1?} | {rok_median:.1?} | {rustc_min:.1?} | {rustc_median:.1?} | {ratio:.2} |");
    }

    println!("\nCompile time, whole processes: rok {} runs after one, rustc 3 after one:\n", 30);
    println!("| Program | rok build --release: fastest | median | bytes | rustc -O3: fastest | median | bytes |");
    println!("|---|---|---|---|---|---|---|");
    for (what, name, files) in [("hello world", "hello", &["hello.rok"][..]), ("100,000 lines", "large", &["large.rok", "main.rok"])] {
        let (rok_min, rok_median, _) = timed(30, || rok(&dir, files));
        let ours = fs::metadata(dir.join("build").join(name)).unwrap().len();
        let theirs = dir.join(format!("{name}-rustc-O3"));
        let (rustc_min, rustc_median, _) = timed(3, || rustc(&dir.join(format!("{name}.rs")), &theirs));
        let size = fs::metadata(&theirs).unwrap().len();
        println!("| {what} | {rok_min:.1?} | {rok_median:.1?} | {ours} | {rustc_min:.1?} | {rustc_median:.1?} | {size} |");
    }
}
