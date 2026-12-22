//! The programs that are timed, each in Rust and in rok, with the output both must print.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One text of a program in both languages, and what it prints.
pub(crate) struct Version {
    pub(crate) rust: String,
    pub(crate) rok: String,
    pub(crate) output: String,
}

pub(crate) struct Program {
    pub(crate) name: String,
    pub(crate) base: Version,
    /// The program after the edit of one function's body; another text and another output for each number.
    pub(crate) edit: Option<Box<dyn Fn(usize) -> Version>>,
}

/// Every program, in the order of the tables.
pub(crate) fn all() -> Vec<Program> {
    let fixed = |name: &str, rust: &str, rok: &str, output: &str| Program {
        name: name.to_owned(),
        base: Version { rust: rust.to_owned(), rok: rok.to_owned(), output: output.to_owned() },
        edit: None,
    };
    vec![
        fixed("hello", include_str!("programs/hello.rs"), include_str!("programs/hello.rok"), "Hello, world!\n"),
        fixed("fib", include_str!("../fib.rs"), include_str!("programs/fib.rok"), "9227465\n"),
        fixed("sieve", include_str!("programs/sieve.rs"), include_str!("programs/sieve.rok"), "3001134\n"),
        fixed("structs", include_str!("programs/structs.rs"), include_str!("programs/structs.rok"), "606417\n"),
        generated("1k lines", 1_000),
        generated("10k lines", 10_000),
        generated("100k lines", 100_000),
    ]
}

/// A program that a checker must refuse: a function returns what isn't its type. The same text in both languages.
pub(crate) fn with_a_type_error() -> Version {
    let text = "fn wrong() -> i64 {\n    true\n}\n\nfn main() {}\n".to_owned();
    Version { rust: text.clone(), rok: text, output: String::new() }
}

/// Writes each program to `dir`, which must exist, in both languages and with what it prints: `<name>.rs`, `<name>.rok`
/// and `<name>.out`, with `-` for a space in the name. Gives the paths written.
pub(crate) fn write(programs: &[Program], dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    for program in programs {
        let Version { rust, rok, output } = &program.base;
        for (extension, text) in [("rs", rust), ("rok", rok), ("out", output)] {
            let path = dir.join(format!("{}.{extension}", program.name.replace(' ', "-")));
            fs::write(&path, text)?;
            written.push(path);
        }
    }
    Ok(written)
}

/// A program of many small functions with exactly `lines` lines of rok, the same for the same `lines`.
pub(crate) fn generated(name: &str, lines: usize) -> Program {
    let functions = functions(lines);
    let base = render(&functions, lines);
    let edit = move |n: usize| {
        let mut edited = functions.clone();
        let middle = edited.len() / 2;
        // Every function adds `k` last, modulo `M`, so another `k` always gives another output.
        edited[middle].k = (edited[middle].k + 1 + i64::try_from(n).expect("a small number")) % M;
        render(&edited, lines)
    };
    Program { name: name.to_owned(), base, edit: Some(Box::new(edit)) }
}

/// Every value is kept below this prime, so nothing overflows, with overflow checks or without.
const M: i64 = 1_000_003;
/// Functions that call each other in a row, from the last to the first; a module in Rust.
const CHAIN: usize = 50;

#[derive(Clone, Copy)]
enum Shape {
    Loop,
    Branch,
    Struct,
    Array,
}

#[derive(Clone)]
struct Function {
    shape: Shape,
    a: i64,
    b: i64,
    k: i64,
}

/// `SplitMix64` from a fixed seed: the same program on every machine.
struct Random(u64);

impl Random {
    fn below(&mut self, n: i64) -> i64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        i64::try_from((z ^ (z >> 31)) >> 2).expect("62 bits") % n
    }
}

/// As many whole chains as fit in `lines` lines, `main` included.
fn functions(lines: usize) -> Vec<Function> {
    let mut random = Random(8);
    let mut out = Vec::new();
    let mut used = MAIN_LINES;
    loop {
        let chain: Vec<Function> = (0..CHAIN)
            .map(|_| Function {
                shape: match random.below(4) {
                    0 => Shape::Loop,
                    1 => Shape::Branch,
                    2 => Shape::Struct,
                    _ => Shape::Array,
                },
                a: 3 + random.below(90),
                b: 1 + random.below(900),
                k: random.below(M),
            })
            .collect();
        // Its functions, and its line in `main`.
        used += 1 + chain.iter().enumerate().map(|(i, f)| f.text(i, "").lines().count()).sum::<usize>();
        if used > lines {
            assert!(!out.is_empty(), "{lines} lines are too few for one chain of functions");
            return out;
        }
        out.extend(chain);
    }
}

impl Function {
    /// The same text in both languages, but for `public`, which Rust's modules need.
    fn text(&self, i: usize, public: &str) -> String {
        let Self { shape, a, b, k } = self;
        // The first of a chain calls nothing.
        let last = if i.is_multiple_of(CHAIN) { format!("(x + {k}) % {M}") } else { format!("(f{}(x) + {k}) % {M}", i - 1) };
        match shape {
            Shape::Loop => format!(
                "{public}fn f{i}(n: i64) -> i64 {{
    let mut x = n;
    let mut i = 0;
    while i < 3 {{
        x = (x * {a} + i) % {M};
        i += 1;
    }}
    {last}
}}

"
            ),
            Shape::Branch => format!(
                "{public}fn f{i}(n: i64) -> i64 {{
    let mut x = n * {a} % {M};
    if x > {b} {{
        x -= {b};
    }} else {{
        x += {a};
    }}
    {last}
}}

"
            ),
            Shape::Struct => format!(
                "struct P{i} {{
    x: i64,
    y: i64,
}}

fn g{i}(p: P{i}) -> i64 {{
    (p.x * {a} + p.y) % {M}
}}

{public}fn f{i}(n: i64) -> i64 {{
    let x = g{i}(P{i} {{ x: n, y: {b} }});
    {last}
}}

"
            ),
            Shape::Array => format!(
                "{public}fn f{i}(n: i64) -> i64 {{
    let t = [{a}, n, {b}, {k}];
    let mut x = 0;
    let mut i = 0;
    while i < 4 {{
        x = (x * {a} + t[i]) % {M};
        i += 1;
    }}
    {last}
}}

"
            ),
        }
    }

    /// What the function gives for `n`, before its last line. Worked out here, so no compiler is trusted.
    fn value(&self, n: i64) -> i64 {
        let Self { shape, a, b, k } = *self;
        match shape {
            Shape::Loop => (0..3).fold(n, |x, i| (x * a + i) % M),
            Shape::Branch => {
                let x = n * a % M;
                if x > b { x - b } else { x + a }
            }
            Shape::Struct => (n * a + b) % M,
            Shape::Array => [a, n, b, k].iter().fold(0, |x, t| (x * a + t) % M),
        }
    }
}

/// The lines of `main` but for its calls, as `render` writes them.
const MAIN_LINES: usize = 4;

fn render(functions: &[Function], lines: usize) -> Version {
    let (mut rust, mut rok) = (String::new(), String::new());
    let (mut rust_main, mut rok_main) = (String::new(), String::new());
    let mut total = 0;
    for (c, chain) in functions.chunks(CHAIN).enumerate() {
        // rok's first subset has no modules, and Rust compiles a crate in units that follow its modules:
        // without them, an edit would make rustc generate every function again.
        writeln!(rust, "mod m{c} {{").expect("a String");
        for (j, f) in chain.iter().enumerate() {
            let i = c * CHAIN + j;
            rok.push_str(&f.text(i, ""));
            rust.push_str(&f.text(i, if j + 1 == chain.len() { "pub " } else { "" }));
        }
        rust.push_str("}\n");
        let last = c * CHAIN + chain.len() - 1;
        writeln!(rust_main, "    sum = (sum + m{c}::f{last}(sum)) % {M};").expect("a String");
        writeln!(rok_main, "    sum = (sum + f{last}(sum)) % {M};").expect("a String");
        let down = chain.iter().rev().fold(total, |n, f| f.value(n));
        let up = chain.iter().fold(down, |x, f| (x + f.k) % M);
        total = (total + up) % M;
    }
    write!(rust, "fn main() {{\n    let mut sum = 0;\n{rust_main}    println!(\"{{sum}}\");\n}}\n").expect("a String");
    write!(rok, "fn main() {{\n    let mut sum = 0;\n{rok_main}    print_i64(sum);\n}}\n").expect("a String");
    let filler = "// end\n".repeat(lines - rok.lines().count());
    rust.push_str(&filler);
    rok.push_str(&filler);
    Version { rust, rok, output: format!("{total}\n") }
}
