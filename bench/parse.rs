//! Parse and format time for a generated 100k-line program: `cargo bench --bench parse`. See
//! bench/README.md.
//!
//! The program is many small functions and some structs in the milestone-1 subset, and parses
//! without an error (checked before timing). Prints the minimum and median of each phase.

use std::hint::black_box;
use std::num::NonZeroUsize;
use std::thread::available_parallelism;
use std::time::{Duration, Instant};

mod program;

use program::program;
use rok::fmt::{format, format_on, format_tree, format_tree_on};
use rok::syntax::{Tree, lex, parse, parse_on};

const RUNS: usize = 200;

fn time(runs: usize, mut f: impl FnMut()) -> (Duration, Duration) {
    for _ in 0..10 {
        f();
    }
    let mut samples: Vec<Duration> = (0..runs)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    samples.sort();
    (samples[0], samples[runs / 2])
}

fn main() {
    let text = program();
    let tree = parse(&text).expect("parse");
    assert!(tree.diagnostics().is_empty(), "the generated program has errors: {:?}", &tree.diagnostics()[..1]);
    assert_eq!(tree.print(&text), text);
    let lines = text.lines().count();
    let tokens = tree.tokens().len();
    let nodes = tree.len();
    println!("{lines} lines, {} bytes, {tokens} tokens, {nodes} nodes", text.len());

    let (lex_min, lex_med) = time(RUNS, || {
        black_box(lex(black_box(&text)).expect("lex"));
    });
    let (parse_min, parse_med) = time(RUNS, || {
        black_box(parse(black_box(&text)).expect("parse"));
    });
    let mb = f64::from(u32::try_from(text.len()).expect("under 4 GiB")) / 1e6;
    println!("lex:            min {lex_min:>10.3?}  median {lex_med:>10.3?}  ({:.0} MB/s at the median)", mb / lex_med.as_secs_f64());
    println!("lex and parse:  min {parse_min:>10.3?}  median {parse_med:>10.3?}  ({:.0} MB/s at the median)", mb / parse_med.as_secs_f64());
    let all = available_parallelism().unwrap_or(NonZeroUsize::MIN);
    let mut counts = vec![1, 2, 3, 4, 6, 8, 12, all.get()];
    counts.retain(|&n| n <= all.get());
    counts.dedup();
    let counts: Vec<NonZeroUsize> = counts.into_iter().filter_map(NonZeroUsize::new).collect();
    for &threads in &counts {
        assert_eq!(parse_on(&text, threads).expect("parse"), tree);
        let (min, med) = time(RUNS, || {
            black_box(parse_on(black_box(&text), threads).expect("parse"));
        });
        println!("{threads:>2} threads:     min {min:>10.3?}  median {med:>10.3?}");
    }

    // The tree after an edit, from the tree before it: there and back, so each run is one of the two.
    for (place, i) in [("start", 1), ("middle", 5000), ("end", 10_000)] {
        let line = format!("let mut x = a * 3 + {i};");
        assert!(text.contains(&line), "f{i} is in the program");
        for (what, new) in [
            ("a digit for another", line.replace("* 3", "* 4")),
            ("a digit more", line.replace("* 3", "* 33")),
            ("two tokens more", line.replace("* 3", "* 3 + a")),
        ] {
            let edited = text.replacen(&line, &new, 1);
            let after = parse(&edited).expect("parse");
            let (mut now, mut forth) = (tree.clone(), false);
            let (min, med) = time(RUNS, || {
                forth = !forth;
                let (old, new) = if forth { (&text, &edited) } else { (&edited, &text) };
                now.update(black_box(old), black_box(new)).expect("update");
            });
            assert!(now == if forth { after } else { tree.clone() }, "an update gives the tree of a parse");
            println!("edit at the {place:<6} {what:<20} min {min:>10.3?}  median {med:>10.3?}");
        }
    }

    // Smaller files, around the size from which `parse_on` starts a second thread.
    for kib in [1, 16, 32, 48, 64, 96, 128, 256, 512] {
        let end = text[..kib * 1024].rfind("\n\n").expect("an item ends") + 2;
        let small = &text[..end];
        let (_, one) = time(RUNS, || {
            black_box(parse(black_box(small)).expect("parse"));
        });
        let (_, two) = time(RUNS, || {
            black_box(parse_on(black_box(small), NonZeroUsize::new(2).expect("two")).expect("parse"));
        });
        let (_, many) = time(RUNS, || {
            black_box(parse_on(black_box(small), all).expect("parse"));
        });
        println!("{kib:>4} KiB: median on one thread {one:>10.3?}, up to 2 {two:>10.3?}, up to {all} {many:>10.3?}");
    }
    formatting(&text, &tree, parse_med, &counts);
}

/// Times `rok fmt` on the program, on one thread and on each of `counts`. `parse_med` is what a parse takes on one.
fn formatting(text: &str, tree: &Tree, parse_med: Duration, counts: &[NonZeroUsize]) {
    let formatted = format_tree(tree, text).expect("format");
    assert_eq!(format(&formatted).expect("format"), formatted, "formatting is not a fixed point");
    println!("formatted: {} lines, {} bytes", formatted.lines().count(), formatted.len());
    let (fmt_min, fmt_med) = time(RUNS, || {
        black_box(format_tree(black_box(tree), black_box(text)).expect("format"));
    });
    // What `rok fmt --check` does in CI: format a file that is formatted already.
    let done = parse(&formatted).expect("parse");
    let (done_min, done_med) = time(RUNS, || {
        black_box(format_tree(black_box(&done), black_box(&formatted)).expect("format"));
    });
    let (done_parse_min, done_parse_med) = time(RUNS, || {
        black_box(parse(black_box(&formatted)).expect("parse"));
    });
    let (all_min, all_med) = time(RUNS, || {
        black_box(format(black_box(text)).expect("format"));
    });
    // One character that isn't ASCII, anywhere in the file, must not cost the rest of it anything.
    let accented = format!("// é\n{text}");
    let accented_tree = parse(&accented).expect("parse");
    let (accented_min, accented_med) = time(RUNS, || {
        black_box(format_tree(black_box(&accented_tree), black_box(&accented)).expect("format"));
    });
    println!(
        "format the tree: min {fmt_min:>10.3?}  median {fmt_med:>10.3?}  ({:.2} times lex and parse)",
        fmt_med.as_secs_f64() / parse_med.as_secs_f64()
    );
    println!(
        "format the tree, with one non-ASCII character: min {accented_min:>10.3?}  median {accented_med:>10.3?}  ({:.2} times without)",
        accented_med.as_secs_f64() / fmt_med.as_secs_f64()
    );
    println!(
        "formatted text: lex and parse min {done_parse_min:>10.3?}  median {done_parse_med:>10.3?}; format the tree min {done_min:>10.3?}  median {done_med:>10.3?}  ({:.2} times)",
        done_med.as_secs_f64() / done_parse_med.as_secs_f64()
    );
    println!(
        "lex, parse and format: min {all_min:>10.3?}  median {all_med:>10.3?}  ({:.2} times lex and parse)",
        all_med.as_secs_f64() / parse_med.as_secs_f64()
    );
    for &threads in counts {
        assert_eq!(format_on(text, threads).expect("format"), formatted);
        let (_, parse_here) = time(RUNS, || {
            black_box(parse_on(black_box(text), threads).expect("parse"));
        });
        let (_, tree_med) = time(RUNS, || {
            black_box(format_tree_on(black_box(tree), black_box(text), threads).expect("format"));
        });
        let (min, med) = time(RUNS, || {
            black_box(format_on(black_box(text), threads).expect("format"));
        });
        println!(
            "{threads:>2} threads: format the tree median {tree_med:>10.3?}; lex, parse and format min {min:>10.3?}  median {med:>10.3?}  \
             ({:.2} times lex and parse on as many, {:.2} times on one)",
            med.as_secs_f64() / parse_here.as_secs_f64(),
            med.as_secs_f64() / parse_med.as_secs_f64()
        );
    }
}
