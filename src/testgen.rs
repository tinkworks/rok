//! Test input shared by the syntax tests and the formatter's: a fixed-seed generator of programs in the
//! milestone-1 subset, and damaged programs.

mod cases;
mod typed;
mod unread;

pub(crate) use cases::{Gap, cases, damaged_cases, gaps};
pub(crate) use typed::{Mistake, mixed, typed};
pub(crate) use unread::unread;

/// `SplitMix64`: enough randomness for test input, and no dependency.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next().checked_rem(u64::try_from(n.max(1)).unwrap()).unwrap()).unwrap()
    }

    pub(crate) fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len())]
    }

    pub(crate) fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Comments in every place and with every kind of space in them.
const COMMENTS: &[&str] = &[
    " /* c */ ",
    " // c\n",
    "\n// own line\n",
    "\n\n/* own line */\n",
    " /* a */ /* b */ // c\n/* d */ ",
    " // no-break\u{a0}\n",
    " // \u{3000} \t \r\n",
    " // c\r\r\n",
    " /* two  \r\n\t lines\u{a0} \n */ ",
    " /*\r\r\n \r */ ",
    "\t/**/",
    "\r\n\r\n",
];

/// What a string literal is made of: text that would be code or a comment outside one, and escapes.
const STRING_PIECES: &[&str] = &[
    "Hello, world!",
    "fn",
    " fn f() { ",
    "struct S {",
    "{",
    "}",
    ")",
    ";",
    ",",
    "//",
    "/*",
    "*/",
    "  ",
    "\t",
    "'",
    "é€😀",
    "1.5",
    r"\n",
    r"\r",
    r"\t",
    r"\0",
    r"\\",
    r#"\""#,
    r"\x7F",
    r"\u{1F600}",
];

/// Programs in the subset, with trivia between every two tokens so that no two of them glue into
/// another (`/ *` is not `/*`).
struct Gen {
    rng: Rng,
    out: String,
    /// The string literals in `out`, in order.
    strings: Vec<String>,
    wide: bool,
    /// With enums, `when` and `if let`.
    cases: bool,
    /// In an arm of a `when` and in no bracket: no line break but where the arm goes on.
    by_line: bool,
}

impl Gen {
    fn tok(&mut self, s: &str) {
        self.out.push_str(s);
        let gap = if self.by_line {
            self.rng.pick(&[" ", " ", " ", "  ", "\t", " /* c */ "])
        } else if self.wide && self.rng.chance(95) {
            " "
        } else if self.wide {
            self.rng.pick(COMMENTS)
        } else {
            self.rng.pick(&[" ", " ", " ", "\n", "  ", "\n    ", "\t", " /* c */ ", " // c\n", "\r\n"])
        };
        self.out.push_str(gap);
    }

    /// A string literal, of pieces that would be other tokens, or trivia, outside one.
    fn string(&mut self) {
        let mut s = String::from("\"");
        for _ in 0..self.rng.below(5) {
            s.push_str(self.rng.pick(STRING_PIECES));
        }
        s.push('"');
        self.tok(&s);
        self.strings.push(s);
    }

    fn name(&mut self) {
        let n = self.rng.pick(&[
            "a", "b", "x", "foo", "n_1", "_t", "fnord", "S", "letter", "i64", "requires", "ensures", "needs", "view", "kernel", "secret",
            "model", "as", "ok", "result", "old",
        ]);
        if self.wide {
            let long = self.rng.pick(&["_with_a_name_long_enough", "_and_longer_still_for_the_width_of_a_line", ""]);
            self.out.push_str(n);
            self.tok(long);
        } else {
            self.tok(n);
        }
    }

    fn file(&mut self) {
        for _ in 0..self.rng.below(4) {
            if self.cases && self.rng.chance(30) {
                self.enum_item();
            } else if self.rng.chance(30) {
                self.struct_item();
            } else {
                self.fn_item();
            }
        }
    }

    fn struct_item(&mut self) {
        self.tok("struct");
        self.name();
        self.tok("{");
        self.commas(3, |g| {
            g.name();
            g.tok(":");
            g.ty(2);
        });
        self.tok("}");
    }

    fn fn_item(&mut self) {
        self.tok("fn");
        self.name();
        self.tok("(");
        self.commas(3, |g| {
            if g.rng.chance(20) {
                g.tok("mut");
            }
            g.name();
            g.tok(":");
            g.ty(2);
        });
        self.tok(")");
        if self.rng.chance(50) {
            self.tok("->");
            self.ty(2);
        }
        if self.rng.chance(30) {
            for word in ["requires", "ensures"] {
                for _ in 0..self.rng.below(3) {
                    self.tok(word);
                    self.condition();
                }
            }
        }
        self.block(3);
    }

    /// The condition of a clause. A `{` would open the body and a `break` or `return` take the next clause's
    /// word as its value, so what may start or end with one goes in parentheses. So does a prefix operator: the
    /// formatter's test of line widths would take the clause's word for an operand before it.
    fn condition(&mut self) {
        let (at, strings) = (self.out.len(), self.strings.len());
        self.expr(2, false);
        if self.wide && self.out[at..].contains('{') {
            // The formatter doesn't lay clauses out yet (docs/contracts.md): it keeps a block in one, but in a
            // line that can be too long.
            self.out.truncate(at);
            self.strings.truncate(strings);
            self.name();
        }
        let text = &self.out[at..];
        if text.starts_with(['{', '-', '*', '&']) || text.contains("break") || text.contains("return") {
            self.out.insert_str(at, "( ");
            self.tok(")");
        }
    }

    /// Up to `max` elements, comma-separated, with an optional trailing comma.
    fn commas(&mut self, max: usize, mut elem: impl FnMut(&mut Self)) {
        let n = self.rng.below(max.saturating_add(1));
        for i in 0..n {
            elem(self);
            if i.saturating_add(1) < n || self.rng.chance(30) {
                self.tok(",");
            }
        }
    }

    fn ty(&mut self, depth: usize) {
        match if depth == 0 { 0 } else { self.rng.below(4) } {
            0 => self.name(),
            1 => {
                self.tok("[");
                self.ty(depth.saturating_sub(1));
                self.tok(";");
                self.expr(0, false);
                self.tok("]");
            }
            2 => {
                self.tok("[");
                self.ty(depth.saturating_sub(1));
                self.tok("]");
            }
            _ => {
                self.tok("&");
                if self.rng.chance(50) {
                    self.tok("mut");
                }
                self.ty(depth.saturating_sub(1));
            }
        }
    }

    fn block(&mut self, depth: usize) {
        self.within("{", "}", |g| {
            for _ in 0..g.rng.below(4) {
                g.stmt(depth);
            }
            if g.rng.chance(40) {
                g.value(depth);
            }
        });
    }

    /// An expression where a statement starts: one that begins with `if`, `while`, `loop` or `{`
    /// would end there, so it goes in parentheses.
    fn value(&mut self, depth: usize) {
        let at = self.out.len();
        self.expr(depth, true);
        if ["if", "while", "loop", "when", "{"].iter().any(|k| self.out[at..].starts_with(k)) {
            self.out.insert_str(at, "( ");
            self.tok(")");
        }
    }

    fn stmt(&mut self, depth: usize) {
        match self.rng.below(5) {
            0 => {
                self.tok("let");
                if self.rng.chance(50) {
                    self.tok("mut");
                }
                self.name();
                if self.rng.chance(40) {
                    self.tok(":");
                    self.ty(2);
                }
                if self.rng.chance(80) {
                    self.tok("=");
                    self.expr(depth, true);
                }
                self.tok(";");
            }
            1 => self.tok(";"),
            2 if depth > 0 => {
                // A block-like statement needs no `;`.
                self.block_like(depth.saturating_sub(1));
                if self.rng.chance(30) {
                    self.tok(";");
                }
            }
            _ => {
                self.value(depth);
                if self.rng.chance(50) {
                    self.tok("=");
                    self.expr(depth, true);
                }
                self.tok(";");
            }
        }
    }

    fn block_like(&mut self, depth: usize) {
        if self.cases && self.rng.chance(40) {
            return self.when(depth);
        }
        match self.rng.below(4) {
            0 => {
                self.tok("if");
                self.if_condition(depth);
                self.block(depth);
                while self.rng.chance(30) {
                    self.tok("else");
                    self.tok("if");
                    self.if_condition(depth);
                    self.block(depth);
                }
                if self.rng.chance(50) {
                    self.tok("else");
                    self.block(depth);
                }
            }
            1 => {
                self.tok("while");
                self.if_condition(depth);
                self.block(depth);
            }
            2 => {
                self.tok("loop");
                self.block(depth);
            }
            _ => self.block(depth),
        }
    }

    fn if_condition(&mut self, depth: usize) {
        if self.cases && self.rng.chance(30) {
            self.tok("let");
            if self.rng.chance(30) {
                self.tok("mut");
            }
            self.name();
            self.tok("=");
            // What is joined with `&&` or assigned needs parentheses.
            self.within("(", ")", |g| g.expr(depth, true));
        } else {
            self.expr(depth, false);
        }
    }

    /// An expression; `structs` false in a condition, where a struct literal needs parentheses.
    fn expr(&mut self, depth: usize, structs: bool) {
        let choice = if depth == 0 { self.rng.below(2) } else { self.rng.below(14) };
        let d = depth.saturating_sub(1);
        match choice {
            0 => {
                if self.rng.chance(30) {
                    return self.string();
                }
                let lit = self.rng.pick(&["0", "1_000", "0xff", "2.5", "true", "false", "7i64"]);
                self.tok(lit);
            }
            2 | 3 => {
                let at = self.out.len();
                self.expr(d, structs);
                let mut op = self.rng.pick(&[
                    "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "&", "|", "^", "<<", ">>", "=", "+=", "<<=",
                ]);
                // `return | x` is `return` with a closure.
                if op.starts_with('|') && (self.out[at..].contains("break") || self.out[at..].contains("return")) {
                    op = "+";
                }
                self.may_break();
                self.tok(op);
                self.expr(d, structs);
            }
            4 => {
                let op = self.rng.pick(&["-", "!", "*", "&", "&mut"]);
                self.tok(op);
                self.expr(d, structs);
            }
            5 => {
                // `break (a, b)` would be `break` with a value, not a call.
                let at = self.out.len();
                self.expr(d, structs);
                if self.out[at..].contains("break") || self.out[at..].contains("return") {
                    self.out.insert_str(at, "( ");
                    self.tok(")");
                }
                self.within("(", ")", |g| g.commas(3, |g| g.expr(d, true)));
            }
            6 => {
                self.expr(d, structs);
                self.within("[", "]", |g| g.expr(d, true));
            }
            7 => {
                self.expr(d, structs);
                self.may_break();
                self.tok(".");
                self.name();
            }
            8 => {
                self.within("(", ")", |g| g.expr(d, true));
            }
            9 => {
                self.within("[", "]", |g| {
                    if g.rng.chance(30) {
                        g.expr(d, true);
                        g.tok(";");
                        g.expr(d, true);
                    } else {
                        g.commas(3, |g| g.expr(d, true));
                    }
                });
            }
            10 if structs => {
                self.name();
                self.within("{", "}", |g| {
                    g.commas(3, |g| {
                        g.name();
                        if g.rng.chance(70) {
                            g.tok(":");
                            g.expr(d, true);
                        }
                    });
                });
            }
            11 if self.wide && self.rng.chance(50) => {
                self.tok("if");
                self.expr(0, false);
                self.within("{", "}", |g| g.value(d));
                self.tok("else");
                self.within("{", "}", |g| g.value(0));
            }
            11 => self.block_like(d),
            12 => {
                let kw = self.rng.pick(&["break", "return", "continue"]);
                self.tok(kw);
                if kw != "continue" && self.rng.chance(50) {
                    self.expr(d, structs);
                }
            }
            _ => self.name(),
        }
    }
}

/// A program in the subset; with `wide`, its names are long enough that lists pass the line width.
pub(crate) fn program(seed: u64, wide: bool) -> String {
    program_and_strings(seed, wide).0
}

/// The same program, and the string literals in it, in order.
pub(crate) fn program_and_strings(seed: u64, wide: bool) -> (String, Vec<String>) {
    let mut g = Gen { rng: Rng(seed), out: String::new(), strings: Vec::new(), wide, cases: false, by_line: false };
    g.file();
    (g.out, g.strings)
}

/// A program with up to four pieces inserted, ranges deleted or the rest cut off: it may or may not
/// still parse.
pub(crate) fn damaged(seed: u64, rng: &mut Rng) -> String {
    damage(program(seed, false), rng)
}

fn damage(mut text: String, rng: &mut Rng) -> String {
    for _ in 0..=rng.below(4) {
        let at = rng.below(text.len().saturating_add(1));
        let at = (0..=at).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        match rng.below(3) {
            0 => text.insert_str(at, rng.pick(PIECES)),
            1 => {
                let end =
                    (at..=text.len()).find(|&i| i >= at.saturating_add(rng.below(8)) && text.is_char_boundary(i)).unwrap_or(text.len());
                text.replace_range(at..end, "");
            }
            _ => text.truncate(at),
        }
    }
    text
}

/// Bits of the language and of what isn't, glued with or without trivia.
pub(crate) const PIECES: &[&str] = &[
    "fn",
    "struct",
    "let",
    "mut",
    "if",
    "else",
    "while",
    "loop",
    "break",
    "continue",
    "return",
    "true",
    "false",
    "x",
    "S",
    "0",
    "0x",
    "1.5",
    "1.",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    ",",
    ";",
    ":",
    ".",
    "->",
    "=",
    "==",
    "!",
    "<",
    ">",
    "<<=",
    "+",
    "-",
    "*",
    "/",
    "%",
    "&",
    "&&",
    "|",
    "||",
    "^",
    "/*",
    "*/",
    "//",
    "\n",
    " ",
    "\t",
    "\r",
    "é",
    "€",
    "😀",
    "\"",
    "'",
    "#",
    "@",
    "\\",
    "\0",
    "~",
    "?",
    "$",
    "`",
    "\"a\"",
    "\\\"",
    "\\n",
    "\\x",
    "\\u{",
    "\\u{41}",
    "f\"",
    "r\"a\"",
    "r#\"a\"#",
    "if\"a\"",
    "\u{202E}",
    "\u{2066}",
    "requires",
    "ensures",
    "..",
    "'a'",
    "'\\n'",
    "''",
    "'ab'",
    "f\"\"",
    "f\"a{",
    "}b{",
    "}c\"",
    "f\"{x}\"",
    "f\"{",
    "}}",
    "{{",
    "const",
    "dyn",
    "enum",
    "extern",
    "for",
    "impl",
    "in",
    "move",
    "none",
    "pub",
    "self",
    "Self",
    "throw",
    "throws",
    "trait",
    "type",
    "use",
    "when",
    "where",
    "with",
    "needs",
    "view",
    "kernel",
    "macro",
    "model",
    "property",
    "secret",
    "as",
    "match",
    "_",
    "=>",
    "A(x)",
    "\nA -> ",
    "\nelse -> ",
    "when x {\n",
    "when {\n",
    "if let ",
    "\npub\n",
    "\nview\n",
    "\nkernel\n",
    "\nimpl A {\n",
    "\nenum E {\n",
];
