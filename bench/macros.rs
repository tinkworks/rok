//! Time to expand 10,000 macro calls, with and without a cache of what each call became:
//! `cargo bench --bench macros`. See bench/README.md.
//!
//! The program is functions of four calls each, expanded one function at a time, as the compiler would. Its
//! macros are the engine's own form (`src/macros/`), until the language has one. Prints the minimum and median.

use std::hint::black_box;
use std::time::{Duration, Instant};

use rok::macros::{Cache, EACH, Hole, HoleKind, Macro, Macros, Makes, RuleText};
use rok::syntax::parse;

const RUNS: usize = 100;
const CALLS: usize = 10_000;

fn time(mut f: impl FnMut()) -> (Duration, Duration) {
    for _ in 0..5 {
        f();
    }
    let mut samples: Vec<Duration> = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    samples.sort();
    (samples[0], samples[RUNS / 2])
}

fn macros() -> Macros {
    let hole = |name, kind| Hole { name, kind };
    let (cond, code) = (hole("cond", HoleKind::Expr), hole("code", HoleKind::Expr));
    let (a, b, s) = (hole("left", HoleKind::Expr), hole("right", HoleKind::Expr), hole("body", HoleKind::Stmt));
    let list: [(&str, Makes, &[RuleText]); 4] = [
        (
            "assert",
            Makes::Stmts,
            &[
                RuleText { holes: &[cond], pattern: "assert(cond)", template: "if !cond { fail(1); }" },
                RuleText { holes: &[cond, code], pattern: "assert(cond, code)", template: "if !cond { fail(code); }" },
            ],
        ),
        (
            "swap",
            Makes::Stmts,
            &[RuleText { holes: &[a, b], pattern: "swap(left, right)", template: "let tmp = left; left = right; right = tmp;" }],
        ),
        (
            "max",
            Makes::Expr,
            &[RuleText { holes: &[a, b], pattern: "max(left, right)", template: "if left > right { left } else { right }" }],
        ),
        (
            "times",
            Makes::Stmts,
            &[RuleText {
                holes: &[a, s],
                pattern: &format!("times(left, {{ {EACH} body; }})"),
                template: &format!("let mut i = 0; while i < left {{ {EACH} body; i += 1; }}"),
            }],
        ),
    ];
    let mut all = Macros::default();
    for (name, makes, rules) in list {
        all.add(Macro::new(name, makes, rules).expect("the macro is right")).expect("the name is new");
    }
    all
}

/// Every call has a number in it that no other has, so that a cache starts with nothing.
fn program() -> String {
    let mut out = String::new();
    for i in (0..CALLS).step_by(4) {
        out.push_str(&format!(
            "fn f{i}(mut a: i64, mut b: i64) -> i64 {{\n    assert(a + {i} > b, {i});\n    swap(a, xs[{i}]);\n    \
             let i = max(a * {i}, b - 1);\n    times(i + {i}, {{ a += i; b = g(a, b); }});\n    a + b\n}}\n\n"
        ));
    }
    out
}

/// Calls inside calls, each of which doubles what is in it: 14 deep, one call becomes 16,384 of `g`. So the result is
/// far larger than the source, and the time has to follow the result. `per` calls go into a function: with 10, it
/// goes over its limit and the rest of its calls stay.
fn doubling() {
    let hole = Hole { name: "e", kind: HoleKind::Expr };
    let rule = RuleText { holes: &[hole], pattern: "twice(e)", template: "g(e, e)" };
    let mut all = Macros::default();
    all.add(Macro::new("twice", Makes::Expr, &[rule]).expect("the macro is right")).expect("the name is new");
    let call = format!("{}0{};", "twice(".repeat(14), ")".repeat(14));
    println!("`twice(e)` => `g(e, e)`, 14 deep, on 0:");
    for (functions, per) in [(1, 1), (10, 1), (60, 1), (1, 10), (1, 60)] {
        let text = format!("fn f() {{ {} }}\n", call.repeat(per)).repeat(functions);
        let tree = parse(&text).expect("parse");
        let (mut tokens, mut errors) = (0, 0);
        let mut samples: Vec<Duration> = (0..5)
            .map(|_| {
                let t = Instant::now();
                (tokens, errors) = tree.items().iter().fold((0, 0), |(tokens, errors), &item| {
                    let e = all.expand(&tree, &text, &[item], None).expect("expands").expect("has calls");
                    (tokens + e.tree.tokens().len(), errors + e.errors.len())
                });
                t.elapsed()
            })
            .collect();
        samples.sort();
        let each = samples[2].as_nanos() / tokens as u128;
        println!(
            "{functions:>3} functions of {per:>2}: {:>5} bytes in, {tokens:>7} tokens out, {errors} errors, median {:>9.2?}, {each} ns a token",
            text.len(),
            samples[2]
        );
    }
}

fn main() {
    doubling();
    let all = macros();
    let text = program();
    let tree = parse(&text).expect("parse");
    assert_eq!(tree.diagnostics(), []);
    let items = tree.items();
    println!("{CALLS} calls in {} functions, {} bytes, {} tokens", items.len(), text.len(), tree.tokens().len());

    let expand = |cache: &mut Option<Cache>| -> (usize, usize) {
        items.iter().fold((0, 0), |(tokens, bytes), &item| {
            let e = all.expand(&tree, &text, &[item], cache.as_mut()).expect("expands").expect("has calls");
            assert_eq!(e.errors, []);
            (tokens + e.tree.tokens().len(), bytes + e.text.len())
        })
    };
    let replace = |cache: &mut Option<Cache>| {
        items.iter().map(|&item| all.replace(&tree, &text, &[item], cache.as_mut()).expect("expands")).sum::<usize>()
    };
    let (tokens, bytes) = expand(&mut None);
    println!("expanded: {bytes} bytes, {tokens} tokens");
    let texts: Vec<String> =
        items.iter().map(|&item| all.expand(&tree, &text, &[item], None).expect("expands").expect("has calls").text).collect();
    let mut warm = Some(Cache::default());
    expand(&mut warm);
    let counts = warm.as_ref().map(|c| (c.hits, c.misses));
    assert_eq!(counts, Some((0, CALLS)), "every call differs");

    let report = |name: &str, (min, median): (Duration, Duration)| {
        let each = median.as_nanos() / CALLS as u128;
        println!("{name:<44} min {min:>9.2?}  median {median:>9.2?}  {each:>5} ns a call");
    };
    report(
        "parse the program",
        time(|| {
            black_box(parse(black_box(&text)).expect("parse"));
        }),
    );
    report(
        "parse the expanded functions, one at a time",
        time(|| {
            for text in &texts {
                black_box(parse(black_box(text)).expect("parse"));
            }
        }),
    );
    report(
        "replace the calls, no cache",
        time(|| {
            black_box(replace(&mut None));
        }),
    );
    report(
        "replace the calls, empty cache",
        time(|| {
            black_box(replace(&mut Some(Cache::default())));
        }),
    );
    report(
        "replace the calls, every one in the cache",
        time(|| {
            black_box(replace(&mut warm));
        }),
    );
    report(
        "the whole expansion, no cache",
        time(|| {
            black_box(expand(&mut None));
        }),
    );
    report(
        "the whole expansion, every one in the cache",
        time(|| {
            black_box(expand(&mut warm));
        }),
    );
}
