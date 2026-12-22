//! What monitoring costs (#15): `cargo bench --bench monitor`. See bench/README.md.
//!
//! A cold check of the generated 100k-line program, on one thread, with monitoring and without, in turn; the same
//! for a program of one function; and what publishing costs by itself. It prints the spread, and the difference
//! between runs that are the same, which is how small a difference the machine can show.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod program;

use program::program;
use rok::monitor::{BuildRecord, Phase, Process, Publisher, Recorder, Row, Snapshot, Unit, list};
use rok::query::{DEFAULT_SAMPLE_EVERY, Db, Stats};

const PATH: &str = "src/main.rok";
const IN: &str = "the path is in the workspace";

/// How much of the monitoring is on. Each has what the one before it has. The queries' counters can't be switched off.
#[derive(Clone, Copy)]
enum On {
    Nothing,
    /// One query run in 64 is timed.
    Sampling,
    Record,
    /// All of it, as `rok build` will have.
    Live,
}

/// `times` checks from nothing, in one build.
fn cold(text: &str, times: usize, on: On, folder: &Path) -> (Duration, Option<BuildRecord>) {
    let texts = vec![text.to_string(); times];
    let t = Instant::now();
    let mut recorder = match on {
        On::Nothing | On::Sampling => None,
        On::Record => Some(Recorder::start()),
        On::Live => Some(Recorder::start_live(folder.to_path_buf())),
    };
    for text in texts {
        let mut db = Db::new();
        db.set_threads(1);
        db.set_sample_every(if matches!(on, On::Nothing) { 0 } else { DEFAULT_SAMPLE_EVERY });
        let Some(r) = &mut recorder else {
            db.set_source(PATH, text).expect(IN);
            black_box(db.sync().check());
            continue;
        };
        r.phase(Phase::Read, || db.set_source(PATH, text).expect(IN));
        let view = r.phase(Phase::Parse, || db.sync());
        let n = r.phase(Phase::Check, || black_box(view.check()));
        r.count("definitions", n as u64);
        r.queries(&Stats::default(), &view.stats());
    }
    let record = recorder.map(|r| black_box(r.finish()));
    (t.elapsed(), record)
}

/// The value a fraction `at` of the way through the sorted samples.
fn at(sorted: &[f64], at: f64) -> f64 {
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss, reason = "an index")]
    let i = ((sorted.len() - 1) as f64 * at).round() as usize;
    sorted[i]
}

fn sorted(samples: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = samples.collect();
    v.sort_by(f64::total_cmp);
    v
}

/// The middle and the spread of `b - a`, pair by pair, in µs and as a share of the median `a`. The interval for the
/// median is by rank: 95% of the time the true one lies between these two pairs.
fn compare(what: &str, pairs: &[(Duration, Duration)]) {
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let a = at(&sorted(pairs.iter().map(|p| us(p.0))), 0.5);
    let b = at(&sorted(pairs.iter().map(|p| us(p.1))), 0.5);
    let d = sorted(pairs.iter().map(|p| us(p.1) - us(p.0)));
    #[expect(clippy::cast_precision_loss, reason = "a few hundred")]
    let half = 0.98 / (d.len() as f64).sqrt();
    let (low, mid, high) = (at(&d, 0.5 - half), at(&d, 0.5), at(&d, 0.5 + half));
    println!("{what}, {} pairs: medians {a:.1} and {b:.1} µs", pairs.len());
    println!(
        "  difference in a pair: median {mid:+.1} µs ({low:+.1} to {high:+.1}), {:+.2}% ({:+.2}% to {:+.2}%); quarters {:+.1} and {:+.1} µs",
        100.0 * mid / a,
        100.0 * low / a,
        100.0 * high / a,
        at(&d, 0.25),
        at(&d, 0.75)
    );
}

/// Compares a build without monitoring with itself and with each part of it, over `n` rounds of all of them, so that
/// every comparison sees the same machine.
fn rounds(what: &str, n: usize, text: &str, times: usize, folder: &Path) {
    let ways = [
        ("nothing", On::Nothing),
        ("nothing again", On::Nothing),
        ("sampling", On::Sampling),
        ("sampling and the record", On::Record),
        ("all, with the live view", On::Live),
    ];
    let round = |i: usize| {
        let mut took = [Duration::ZERO; 5];
        // Five is prime, so with steps of 1 to 4 each comes as often after every other: a build with a thread
        // leaves the machine otherwise than one without.
        let step = 1 + i / ways.len() % (ways.len() - 1);
        for k in (0..ways.len()).map(|k| (i + k * step) % ways.len()) {
            let (time, record) = cold(text, times, ways[k].1, folder);
            assert_eq!(record.and_then(|r| r.not_published), None, "the folder is ours");
            took[k] = time;
        }
        took
    };
    (0..5).for_each(|i| _ = round(i));
    let all: Vec<_> = (0..n).map(round).collect();
    for (k, (name, _)) in ways.iter().enumerate().skip(1) {
        compare(&format!("{what}, nothing and {name}"), &all.iter().map(|t| (t[0], t[k])).collect::<Vec<_>>());
    }
}

fn each(what: &str, n: usize, mut f: impl FnMut()) {
    let s = sorted((0..n).map(|_| {
        let t = Instant::now();
        f();
        t.elapsed().as_secs_f64() * 1e6
    }));
    println!("  {what:<44} median {:>7.1} µs, 95% under {:>7.1} µs", at(&s, 0.5), at(&s, 0.95));
}

fn main() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-monitor");
    let _ = fs::remove_dir_all(&folder);
    let large = program();
    let small = "fn main() {}\n";

    println!("{}", cold(&large, 1, On::Live, &folder).1.map_or_default(|r| r.text()));
    rounds("100,000 lines", 600, &large, 1, &folder);
    // Long enough to publish: at 50 ms, and then ten times a second.
    rounds("100,000 lines ten times", 100, &large, 10, &folder);
    rounds("one function", 2000, small, 1, &folder);

    println!("publishing, which a build under 50 ms never does:");
    let row = |i| Row { name: format!("query.type_check.{i}"), unit: Unit::Count, value: i };
    let snapshot = Snapshot {
        pid: 0,
        process: Process::Compiler,
        phase: "check".into(),
        started: 0,
        taken: 0,
        elapsed: Duration::ZERO,
        in_phase: Duration::ZERO,
        rows: (0..40).map(row).collect(),
        left_out: 0,
    };
    each("open, publish once and remove", 1000, || {
        let mut p = Publisher::open(&folder).expect("the folder is ours");
        p.publish(&snapshot).expect("the disk has room");
    });
    let mut p = Publisher::open(&folder).expect("the folder is ours");
    each("publish 40 counters", 10_000, || p.publish(&snapshot).expect("the disk has room"));
    each("list one process", 10_000, || assert_eq!(list(&folder).expect("the folder is ours").running.len(), 1));
}
