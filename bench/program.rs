//! The generated 100k-line program that `parse.rs` and `query.rs` time. See bench/README.md.

/// Lines in the program.
const LINES: usize = 100_000;

/// A function of about ten lines that calls the one before it; every eighth item is a struct. It has no error.
pub(crate) fn program() -> String {
    let mut out = String::new();
    let mut lines = 0;
    let mut i = 0usize;
    while lines < LINES {
        let item = if i % 8 == 7 {
            format!("struct P{i} {{\n    x: i64,\n    y: [u64; 4],\n    ok: bool,\n}}\n\n")
        } else {
            let prev = i.saturating_sub(if i.is_multiple_of(8) { 2 } else { 1 });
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
