//! The shared cache (#13, docs/cache.md) on this machine's disk: `cargo bench --bench cache`. See bench/README.md.
//!
//! Checks the generated 100k-line program and a one-function one without a cache, with an empty one, and
//! with a full one, each run with a database and a cache opened anew, as a process has. Prints medians.
//!
//! With `lookups <bytes a result> <misses> <hits>` it does that many in a cache of 2 GiB and nothing else, to be run under
//! `/usr/bin/time -l` for its memory. The first such run makes that cache, and `clean` removes it.
//!
//! With `processes` it starts 1, 4 and 16 copies of itself at once, each a process that checks the 100k-line program on one
//! thread, without a cache, with an empty one they all write, and with a full one, and times them from the start
//! together to the end of the last.

use std::fs;
use std::hint::black_box;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

mod program;

use program::program;
use rok::cache::{Cache, Compiler, DEFAULT_CAP};
use rok::query::{ContentHash, Db, QueryKind, Store, hash_str};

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

/// What an entry of each kind takes, by adding up the bytes that pass.
struct Counting(Arc<Cache>, AtomicU64);

impl Store for Counting {
    fn get(&self, name: ContentHash) -> Option<Vec<u8>> {
        self.0.get(name)
    }

    fn put(&self, name: ContentHash, entry: &[u8]) {
        self.1.fetch_add(entry.len() as u64, Ordering::Relaxed);
        self.0.put(name, entry);
    }
}

/// Asks for each kind of result of every definition on its own, on one thread, with the forms and signatures made
/// before, which are never stored: how long each kind takes, and the bytes put.
fn by_kind(text: &str, store: Option<&Arc<Counting>>) -> ([Duration; 2], [u64; 2]) {
    let mut db = Db::new();
    db.set_threads(1);
    if let Some(store) = store {
        db.set_store(store.clone());
    }
    db.set_source("src/main.rok", text.to_string()).expect("a path in the workspace");
    let view = db.sync();
    let defs: Vec<_> = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied()).collect();
    for &def in &defs {
        black_box((view.def_form(def).is_ok(), view.signature(def).is_ok()));
    }
    let bytes = || store.map_or(0, |s| s.1.load(Ordering::Relaxed));
    let before = bytes();
    let ((), resolve) = timed(|| defs.iter().for_each(|&d| assert!(view.resolve(d).is_ok())));
    let between = bytes();
    let ((), check) = timed(|| defs.iter().for_each(|&d| assert!(view.type_check(d).is_ok())));
    ([resolve, check], [between - before, bytes() - between])
}

fn kinds(dir: &Path, clean: impl Fn()) {
    let text = program();
    let counting = || Arc::new(Counting(Arc::new(open(dir)), AtomicU64::new(0)));
    println!("each kind of result alone, 1 thread, no cache:");
    parts(["resolve", "type_check"], || by_kind(&text, None).0);
    println!("the same, an empty cache, without the write:");
    let mut bytes = [0; 2];
    parts(["resolve", "type_check"], || {
        clean();
        let store = counting();
        let (times, put) = by_kind(&text, Some(&store));
        bytes = put;
        store.0.flush().expect("the bench's folder can be written");
        times
    });
    println!("the same, everything is in the cache:");
    parts(["resolve", "type_check"], || by_kind(&text, Some(&counting())).0);
    println!("bytes put, of resolve and of type_check: {bytes:?}");
}

/// Lookups in a cache of 2 GiB, for the memory they take.
fn lookups(dir: &Path, len: usize, misses: usize, hits: usize) {
    const FULL: u64 = 2 << 30;
    let count = usize::try_from(FULL).expect("64 bits") / (len + 56);
    let dir = dir.join(len.to_string());
    if walk(&dir) < FULL / 10 * 9 {
        let cache = open(&dir);
        let bytes = vec![7; len];
        (0..count).for_each(|i| cache.put(hash_str(&i.to_string()), &bytes));
        cache.flush().expect("the bench's folder can be written");
    }
    let names: Vec<_> = (0..misses).map(|i| hash_str(&format!("not {i}"))).collect();
    let there: Vec<_> = (0..hits).map(|i| hash_str(&(i * (count / hits.max(1))).to_string())).collect();
    let (cache, opened) = timed(|| open(&dir));
    let (none, took) = timed(|| names.iter().all(|n| cache.get(*n).is_none()));
    let (all, hit) = timed(|| there.iter().all(|n| cache.get(*n).is_some()));
    assert!(none && all);
    println!("{} bytes of results of {len}: open {opened:.3?}, {misses} misses {took:.3?}, {hits} hits {hit:.3?}", walk(&dir));
}

fn main() {
    let large = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cache-bench-2gib");
    let args: Vec<_> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        ["clean"] => return fs::remove_dir_all(&large).expect("the cache of 2 GiB"),
        ["lookups", len, misses, hits] => {
            let [len, misses, hits] = [len, misses, hits].map(|n| n.parse().expect("a number"));
            return lookups(&large, len, misses, hits);
        }
        ["processes"] => return processes(),
        ["process", dir] => return process(dir),
        _ => panic!("not `clean`, `processes`, nor `lookups` and three numbers"),
    }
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

    kinds(&dir, clean);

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

/// One of the processes that [`processes`] starts: it checks the program on one thread, with the cache in `dir` unless it
/// is `-`, once its input ends, and says how long that took.
fn process(dir: &str) {
    let text = program();
    let cache = (dir != "-").then(|| Arc::new(open(Path::new(dir))));
    println!("ready");
    std::io::stdin().read_line(&mut String::new()).expect("a line, or the end");
    let ((), took) = timed(|| {
        let mut db = Db::new();
        db.set_threads(1);
        if let Some(cache) = &cache {
            db.set_store(cache.clone());
        }
        db.set_source("src/main.rok", text).expect("a path in the workspace");
        db.sync().check();
        if let Some(cache) = &cache {
            cache.flush().expect("the bench's folder can be written");
        }
    });
    println!("took {}", took.as_nanos());
}

/// Processes at once on one cache: how long until the last is done, and the median of their own times.
fn processes() {
    const ROUNDS: usize = 7;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cache-bench-processes");
    let clean = || {
        let _ = fs::remove_dir_all(&dir);
    };
    let exe = std::env::current_exe().expect("this program");
    // Started and ready, so that they begin at once.
    let round = |n: usize, dir: &str| {
        let mut children: Vec<_> = (0..n)
            .map(|_| {
                let mut child = Command::new(&exe)
                    .args(["process", dir])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .expect("a copy of this program");
                let mut out = BufReader::new(child.stdout.take().expect("piped"));
                let mut line = String::new();
                out.read_line(&mut line).expect("it says it is ready");
                assert_eq!(line.trim(), "ready");
                (child, out)
            })
            .collect();
        let start = Instant::now();
        for (child, _) in &mut children {
            child.stdin.take().expect("piped").write_all(b"go\n").expect("it reads");
        }
        let mut own = Vec::new();
        for (mut child, mut out) in children {
            let mut line = String::new();
            out.read_line(&mut line).expect("it says how long it took");
            let ns = line.trim().strip_prefix("took ").and_then(|n| n.parse().ok()).expect("a time");
            own.push(Duration::from_nanos(ns));
            assert!(child.wait().expect("it ends").success());
        }
        (start.elapsed(), median(own))
    };
    let path = dir.to_str().expect("a path in UTF-8").to_string();
    for n in [1, 4, 16] {
        for (what, cache) in [("no cache", "-"), ("an empty cache", path.as_str()), ("a full cache", path.as_str())] {
            let runs: Vec<_> = (0..ROUNDS)
                .map(|_| {
                    if what == "an empty cache" {
                        clean();
                    } else if what == "a full cache" && !dir.exists() {
                        round(1, cache);
                    }
                    round(n, cache)
                })
                .collect();
            let all = median(runs.iter().map(|r| r.0).collect());
            let each = median(runs.iter().map(|r| r.1).collect());
            let size = if cache == "-" { String::new() } else { format!(", the cache {} bytes", walk(&dir)) };
            println!("{n:>2} processes, {what:<14}: all done after {all:>10.3?}, each {each:>10.3?}{size}");
        }
    }
    clean();
}
