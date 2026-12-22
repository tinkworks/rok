//! The shared cache (#13, docs/cache.md) on this machine's disk: `cargo bench --bench cache`. See bench/README.md.
//!
//! Checks the generated 100k-line program and a one-function one without a cache, with an empty one, and
//! with a full one, each run with a database and a cache opened anew, as a process has. Prints medians.

use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

mod program;

use program::program;
use rok::cache::{Cache, Compiler, DEFAULT_CAP};
use rok::query::{Db, QueryKind, Store as _, hash_str};

const RUNS: usize = 31;

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

/// Times each part of a run, which returns as many.
fn parts<const N: usize>(names: [&str; N], mut run: impl FnMut() -> [Duration; N]) {
    run();
    let runs: Vec<_> = (0..RUNS).map(|_| run()).collect();
    for (i, name) in names.iter().enumerate() {
        println!("  {name:<44} {:>10.3?}", median(runs.iter().map(|r| r[i]).collect()));
    }
    println!("  {:<44} {:>10.3?}", "all", median(runs.iter().map(|r| r.iter().sum()).collect()));
}

fn timed<T>(run: impl FnOnce() -> T) -> (T, Duration) {
    let t = Instant::now();
    let out = black_box(run());
    (out, t.elapsed())
}

fn open(root: &Path) -> Cache {
    Cache::open(root, Compiler::named("bench"), DEFAULT_CAP).expect("the bench's folder is private")
}

/// Opens the cache, checks the program and writes what is new. The database's own naming of the compiler, once a
/// process, is timed by `main`.
fn cached(root: &Path, text: &str, threads: usize, found: bool) -> [Duration; 3] {
    let (cache, opened) = timed(|| Arc::new(open(root)));
    let text = text.to_string();
    let (db, checked) = timed(|| {
        let mut db = Db::new();
        db.set_threads(threads);
        db.set_store(cache.clone());
        db.set_source("src/main.rok", text).expect("a path in the workspace");
        db.sync().check();
        db
    });
    let ((), flushed) = timed(|| cache.flush().expect("the bench's folder can be written"));
    let made = db.stats().get(QueryKind::TypeCheck).executed;
    assert_eq!(made == 0, found, "{made} results made");
    [opened, checked, flushed]
}

fn main() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cache-bench");
    let clean = || {
        let _ = fs::remove_dir_all(&dir);
    };
    let exe = std::env::current_exe().and_then(fs::metadata).map_or(0, |m| m.len());
    let far = SystemTime::now() + Duration::from_secs(3600);
    println!("naming the compiler, an executable of {exe} bytes:");
    parts(["read and hash"], || [timed(|| Compiler::of_this_program(far).expect("it can be read")).1]);
    // Once a process.
    let mut db = Db::new();
    db.set_source("a.rok", "fn a() {}\n".into()).expect("a path in the workspace");
    db.set_store(Arc::new({
        clean();
        open(&dir)
    }));
    db.sync().check();

    let all = std::thread::available_parallelism().map_or(1, usize::from);
    let names = ["open", "check", "write"];
    for (what, text) in [("100,000 lines", program()), ("one function", "fn main() -> i64 { 0 }\n".to_string())] {
        for threads in [1, all] {
            println!("{what}, {threads} threads, no cache:");
            parts(["check"], || {
                let text = text.clone();
                [timed(|| {
                    let mut db = Db::new();
                    db.set_threads(threads);
                    db.set_source("src/main.rok", text).expect("a path in the workspace");
                    db.sync().check()
                })
                .1]
            });
            println!("{what}, {threads} threads, an empty cache:");
            parts(names, || {
                clean();
                cached(&dir, &text, threads, false)
            });
            println!("{what}, {threads} threads, everything is in the cache:");
            parts(names, || cached(&dir, &text, threads, true));
        }
    }

    // Without the engine, on one thread: as many results, of the same size.
    let results: Vec<_> = (0..21_052).map(|i| (hash_str(&i.to_string()), [7u8; 200])).collect();
    println!("the store alone, {} results of 200 bytes:", results.len());
    parts(["put", "write", "open", "get"], || {
        clean();
        let cache = open(&dir);
        let ((), put) = timed(|| results.iter().for_each(|(name, bytes)| cache.put(*name, bytes)));
        let ((), written) = timed(|| cache.flush().expect("the bench's folder can be written"));
        let (cache, opened) = timed(|| open(&dir));
        let (found, got) = timed(|| results.iter().filter(|(name, _)| cache.get(*name).is_some()).count());
        assert_eq!(found, results.len());
        [put, written, opened, got]
    });

    // The one function's, in a cache that has the large program's too.
    let large = program();
    clean();
    cached(&dir, &large, all, false);
    let small = "fn main() -> i64 { 0 }\n";
    cached(&dir, small, 1, false);
    println!("one function, its results beside those of 100,000 lines:");
    parts(names, || cached(&dir, small, 1, true));
    println!("one lookup in that cache:");
    let other = hash_str("not there");
    parts(["open", "the first, not there", "the second"], || {
        let (cache, opened) = timed(|| open(&dir));
        [opened, timed(|| cache.get(other)).1, timed(|| cache.get(hash_str("nor this"))).1]
    });
    let size: u64 = walk(&dir);
    println!("the cache then has {size} bytes");
    clean();
}

fn walk(dir: &Path) -> u64 {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|e| if e.path().is_dir() { walk(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) }).sum()
}
