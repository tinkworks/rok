//! Re-check time after an edit in one function body of the generated 100k-line program, through the
//! query core (#4): `cargo bench --bench query`. See bench/README.md.
//!
//! A check asks every stage that exists (parse, items, each definition's parse, its signature, its names and its
//! types) for every definition, as a build would. Each run sets the file's new text and
//! checks; the text is made before the clock starts. Prints the minimum and median.

use std::hint::black_box;
use std::time::{Duration, Instant};

mod program;

use program::program;
use rok::query::{DEFAULT_SAMPLE_EVERY, Db, QueryKind, Stats};

const RUNS: usize = 200;
const PATH: &str = "src/main.rok";
const IN: &str = "the path is in the workspace";

fn median(mut samples: Vec<Duration>) -> (Duration, Duration) {
    samples.sort();
    (samples[0], samples[samples.len() / 2])
}

/// How long the check alone takes, once the inputs are up to date.
fn checks(db: &mut Db, a: &str, b: &str, runs: usize) -> Vec<Duration> {
    (0..runs)
        .map(|i| {
            db.set_source(PATH, if i % 2 == 0 { b } else { a }.to_string()).expect(IN);
            let view = db.sync();
            let t = Instant::now();
            black_box(view.check());
            t.elapsed()
        })
        .collect()
}

/// Each edit alternates one function's body between two texts, the second a byte longer, so every
/// item after it moves too.
fn edits(db: &mut Db, a: &str, b: &str, runs: usize) -> Vec<Duration> {
    (0..runs)
        .map(|i| {
            let text = if i % 2 == 0 { b } else { a }.to_string();
            let t = Instant::now();
            db.set_source(PATH, black_box(text)).expect(IN);
            black_box(db.sync().check());
            t.elapsed()
        })
        .collect()
}

fn cold(text: &str, sample_every: u64, threads: usize) -> Duration {
    let text = text.to_string();
    let t = Instant::now();
    let mut db = Db::new();
    db.set_sample_every(sample_every);
    db.set_threads(threads);
    db.set_source(PATH, text).expect(IN);
    black_box(db.sync().check());
    t.elapsed()
}

/// What one edit of `runs` did, on average.
fn print_delta(after: &Stats, before: &Stats, runs: u32) {
    for (kind, s) in after.iter() {
        if kind == QueryKind::Files || kind == QueryKind::DefEntry {
            continue;
        }
        let d = s - before.get(kind);
        println!(
            "  {:<11} ran {:>6}  cut off {:>3}  checked {:>6}  hits {:>6}  time {:>10.3?}",
            kind.name(),
            d.executed / u64::from(runs),
            d.cut_off / u64::from(runs),
            d.verified / u64::from(runs),
            d.hits / u64::from(runs),
            d.estimated_time() / runs
        );
    }
}

fn main() {
    let a = program();
    let mid = 5000;
    let line = format!("let mut x = a * 3 + {mid};");
    assert!(a.contains(&line), "f{mid} is in the program");
    let b = a.replacen(&line, &format!("let mut x = a * 3 + {mid}0;"), 1);

    let mut db = Db::new();
    db.set_source(PATH, a.clone()).expect(IN);
    db.set_threads(1);
    let defs = db.sync().check();
    println!("{} lines, {} bytes, {defs} definitions", a.lines().count(), a.len());

    // What an edit runs, every run timed: the first alone, then the mean of many.
    db.set_sample_every(1);
    for (runs, what, from, to) in [(1u32, "the first edit", &a, &b), (200, "an edit, the mean of 200", &b, &a)] {
        let before = db.stats();
        edits(&mut db, from, to, runs as usize);
        println!("{what}, every run timed (times include the queries a query calls):");
        print_delta(&db.stats(), &before, runs);
        let ran = db.stats().get(QueryKind::DefForm).executed - before.get(QueryKind::DefForm).executed;
        assert_eq!(ran, u64::from(runs), "an edit parses one definition again");
    }

    db.set_sample_every(DEFAULT_SAMPLE_EVERY);
    let all = std::thread::available_parallelism().map_or(1, usize::from);
    for threads in [1, 4, all] {
        db.set_threads(threads);
        edits(&mut db, &a, &b, 10);
        let (min, med) = median(edits(&mut db, &a, &b, RUNS));
        println!("edit and check, {threads:>2} threads:   min {min:>10.3?}  median {med:>10.3?}");
        let (min, med) = median(checks(&mut db, &a, &b, RUNS));
        println!("  of it the check:            min {min:>10.3?}  median {med:>10.3?}");
    }
    for threads in [1, 4, all] {
        for _ in 0..3 {
            cold(&a, DEFAULT_SAMPLE_EVERY, threads);
        }
        let (min, med) = median((0..30).map(|_| cold(&a, DEFAULT_SAMPLE_EVERY, threads)).collect());
        println!("cold check, {threads:>2} threads:       min {min:>10.3?}  median {med:>10.3?}");
    }

    // Monitoring's cost on a cold build: runs alternate between the two settings.
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        on.push(cold(&a, DEFAULT_SAMPLE_EVERY, 1));
        off.push(cold(&a, 0, 1));
    }
    let ((_, on), (_, off)) = (median(on), median(off));
    println!("cold check, 1 thread, one run in {DEFAULT_SAMPLE_EVERY} timed: median {on:.3?}; none timed: median {off:.3?}");
}
