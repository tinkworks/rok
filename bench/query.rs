//! Re-check time after an edit in one function body of the generated 100k-line program, through the
//! query core (#4): `cargo bench --bench query`. See bench/README.md.
//!
//! A check asks every stage that exists (parse, items, each definition's parse, and the placeholder
//! stages after it) for every definition, as a build would. Each run sets the file's new text and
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

/// Each edit alternates one function's body between two texts, the second a byte longer, so every
/// item after it moves too.
fn edits(db: &mut Db, a: &str, b: &str, runs: usize) -> Vec<Duration> {
    (0..runs)
        .map(|i| {
            let text = if i % 2 == 0 { b } else { a }.to_string();
            let t = Instant::now();
            db.set_source(PATH, black_box(text)).expect(IN);
            black_box(db.check());
            t.elapsed()
        })
        .collect()
}

fn cold(text: &str, sample_every: u64) -> Duration {
    let text = text.to_string();
    let t = Instant::now();
    let mut db = Db::new();
    db.set_sample_every(sample_every);
    db.set_source(PATH, text).expect(IN);
    black_box(db.check());
    t.elapsed()
}

/// What one edit of `runs` did, on average.
fn print_delta(after: &Stats, before: &Stats, runs: u32) {
    for (kind, s) in after.iter() {
        if kind == QueryKind::Source || kind == QueryKind::DefEntry {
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
    let defs = db.check();
    println!("{} lines, {} bytes, {defs} definitions", a.lines().count(), a.len());

    // What an edit runs, every run timed: the first alone, then the mean of many.
    db.set_sample_every(1);
    for (runs, what, from, to) in [(1u32, "the first edit", &a, &b), (200, "an edit, the mean of 200", &b, &a)] {
        let before = db.stats().clone();
        edits(&mut db, from, to, runs as usize);
        println!("{what}, every run timed (times include the queries a query calls):");
        print_delta(db.stats(), &before, runs);
        let ran = db.stats().get(QueryKind::DefParse).executed - before.get(QueryKind::DefParse).executed;
        assert_eq!(ran, u64::from(runs), "an edit parses one definition again");
    }

    for every in [DEFAULT_SAMPLE_EVERY, 0] {
        db.set_sample_every(every);
        edits(&mut db, &a, &b, 10);
        let (min, med) = median(edits(&mut db, &a, &b, RUNS));
        let timed = if every == 0 { "none timed:        ".to_string() } else { format!("one run in {every} timed:") };
        println!("edit and check, {timed}  min {min:>10.3?}  median {med:>10.3?}");
    }

    // Monitoring's cost on a cold build: runs alternate between the two settings.
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        cold(&a, 0);
    }
    for _ in 0..30 {
        on.push(cold(&a, DEFAULT_SAMPLE_EVERY));
        off.push(cold(&a, 0));
    }
    let ((on_min, on_med), (off_min, off_med)) = (median(on), median(off));
    println!("cold check, one run in {DEFAULT_SAMPLE_EVERY} timed:  min {on_min:>10.3?}  median {on_med:>10.3?}");
    println!("cold check, none timed:          min {off_min:>10.3?}  median {off_med:>10.3?}");
}
