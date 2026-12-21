//! Parse and format time for a generated 100k-line program: `cargo bench --bench parse`. See
//! bench/README.md.
//!
//! The program is many small functions and some structs in the milestone-1 subset, and parses
//! without an error (checked before timing). Prints the minimum and median of each phase.

use std::hint::black_box;
use std::time::{Duration, Instant};

use rok::fmt::{format, format_tree};
use rok::syntax::{lex, parse};

const LINES: usize = 100_000;
const RUNS: usize = 200;

/// A function of about ten lines that calls the one before it; every eighth item is a struct.
fn program() -> String {
    let mut out = String::new();
    let mut lines = 0;
    let mut i = 0usize;
    while lines < LINES {
        let item = if i % 8 == 7 {
            format!("struct P{i} {{\n    x: i64,\n    y: [u64; 4],\n    ok: bool,\n}}\n\n")
        } else {
            let prev = i.saturating_sub(1);
            format!(
                "// f{i} folds b into a.
fn f{i}(a: i64, b: &mut [i64]) -> i64 {{
    let mut x = a * 3 + {i};
    while x > 0 {{
        b[x % 4] = b[x % 4] + x;
        x = x - f{prev}(x / 2, b);
    }}
    if x == 0 {{ return 1; }} else {{ x }}
}}

"
            )
        };
        let n = item.lines().count();
        if lines + n > LINES {
            break;
        }
        lines += n;
        out.push_str(&item);
        i += 1;
    }
    // Exactly LINES lines.
    for _ in lines..LINES {
        out.push_str("// end\n");
    }
    out
}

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
    let formatted = format_tree(&tree, &text).expect("format");
    assert_eq!(format(&formatted).expect("format"), formatted, "formatting is not a fixed point");
    println!("formatted: {} lines, {} bytes", formatted.lines().count(), formatted.len());
    let (fmt_min, fmt_med) = time(RUNS, || {
        black_box(format_tree(black_box(&tree), black_box(&text)).expect("format"));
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
        black_box(format(black_box(&text)).expect("format"));
    });
    let mb = f64::from(u32::try_from(text.len()).expect("under 4 GiB")) / 1e6;
    println!("lex:            min {lex_min:>10.3?}  median {lex_med:>10.3?}  ({:.0} MB/s at the median)", mb / lex_med.as_secs_f64());
    println!("lex and parse:  min {parse_min:>10.3?}  median {parse_med:>10.3?}  ({:.0} MB/s at the median)", mb / parse_med.as_secs_f64());
    println!(
        "format the tree: min {fmt_min:>10.3?}  median {fmt_med:>10.3?}  ({:.2} times lex and parse)",
        fmt_med.as_secs_f64() / parse_med.as_secs_f64()
    );
    println!(
        "formatted text: lex and parse min {done_parse_min:>10.3?}  median {done_parse_med:>10.3?}; format the tree min {done_min:>10.3?}  median {done_med:>10.3?}  ({:.2} times)",
        done_med.as_secs_f64() / done_parse_med.as_secs_f64()
    );
    println!(
        "lex, parse and format: min {all_min:>10.3?}  median {all_med:>10.3?}  ({:.2} times lex and parse)",
        all_med.as_secs_f64() / parse_med.as_secs_f64()
    );
}
