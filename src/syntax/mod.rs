//! Lexer and parser for the milestone-1 subset: text to a lossless tree with spans and error recovery.
//! The grammar and the tree's design are in docs/syntax.md.

// Offsets and lengths come from the text: checked math only.
#![deny(clippy::arithmetic_side_effects)]

mod kind;
mod lexer;
mod parser;
mod pieces;
mod tree;

use std::fmt;

pub use kind::Kind;
pub use lexer::{Tokens, lex, trivia};
pub use pieces::parse_on;
pub use tree::{Event, NodeId, Tree};

/// A byte range in the text, `start..end`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// What was wrong, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub span: Span,
    pub message: &'static str,
}

/// The text is 4 GiB or more: offsets are `u32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge;

impl fmt::Display for TooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the text is too large to parse: 4 GiB or more")
    }
}

impl std::error::Error for TooLarge {}

/// Parses a whole file on this thread. Never fails on what the text says, only on its size: errors are
/// in [`Tree::diagnostics`], and the tree holds every byte whatever they are. [`parse_on`] gives the same
/// tree of a large file sooner, on several threads.
pub fn parse(text: &str) -> Result<Tree, TooLarge> {
    pieces::parse_whole(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(text: &str, start: u32, end: u32) -> Vec<(Kind, Span)> {
        trivia(text, Span { start, end }).collect()
    }

    /// #21: a piece never runs past the end of the span it was asked for.
    #[test]
    fn trivia_stops_at_the_end_of_its_span() {
        let text = "a  /* c */  b";
        // The whole gap: whitespace, the comment, whitespace.
        let whole: Vec<_> = pieces(text, 1, 12).iter().map(|(_, s)| (s.start, s.end)).collect();
        assert_eq!(whole, [(1, 3), (3, 10), (10, 12)]);
        // Ending inside the comment: the comment is cut there and keeps its kind.
        let cut = pieces(text, 1, 6);
        assert_eq!(cut.iter().map(|(_, s)| (s.start, s.end)).collect::<Vec<_>>(), [(1, 3), (3, 6)]);
        assert_eq!(cut[1].0, pieces(text, 1, 12)[1].0);
        // Ending inside the whitespace.
        assert_eq!(pieces(text, 1, 2).iter().map(|(_, s)| (s.start, s.end)).collect::<Vec<_>>(), [(1, 2)]);
        // Starting inside the gap: the first piece starts at the span's start.
        assert_eq!(pieces(text, 2, 12).first().map(|(_, s)| s.start), Some(2));
        assert_eq!(pieces(text, 11, 12).iter().map(|(_, s)| (s.start, s.end)).collect::<Vec<_>>(), [(11, 12)]);
        // Empty.
        assert_eq!(pieces(text, 5, 5), []);
    }

    fn tree(text: &str) -> Tree {
        let t = parse(text).unwrap();
        t.check().unwrap();
        assert_eq!(t.print(text), text);
        t
    }

    fn clean(text: &str) -> Tree {
        let t = tree(text);
        assert_eq!(t.diagnostics(), [], "{text}");
        t
    }

    fn dump(text: &str) -> String {
        clean(text).dump(text)
    }

    fn messages(text: &str) -> Vec<&'static str> {
        tree(text).diagnostics().iter().map(|d| d.message).collect()
    }

    #[test]
    fn binds_by_precedence() {
        let dump = dump("fn f() { a = b || c && d == e + f * -g[0]; }");
        let expected = "\
File
  Fn
    FnKw \"fn\"
    Ident \"f\"
    ParamList
      LParen \"(\"
      RParen \")\"
    Block
      LBrace \"{\"
      ExprStmt
        BinExpr
          NameExpr
            Ident \"a\"
          Eq \"=\"
          BinExpr
            NameExpr
              Ident \"b\"
            PipePipe \"||\"
            BinExpr
              NameExpr
                Ident \"c\"
              AmpAmp \"&&\"
              BinExpr
                NameExpr
                  Ident \"d\"
                EqEq \"==\"
                BinExpr
                  NameExpr
                    Ident \"e\"
                  Plus \"+\"
                  BinExpr
                    NameExpr
                      Ident \"f\"
                    Star \"*\"
                    PrefixExpr
                      Minus \"-\"
                      IndexExpr
                        NameExpr
                          Ident \"g\"
                        LBracket \"[\"
                        Literal
                          Int \"0\"
                        RBracket \"]\"
        Semi \";\"
      RBrace \"}\"
";
        assert_eq!(dump, expected);
    }

    #[test]
    fn subtraction_is_left_associative_and_assignment_right() {
        let t = tree("fn f() { a - b - c; x = y = z; }");
        let block = t.children(t.items()[0]).into_iter().find(|&n| t.kind(n) == Kind::Block).unwrap();
        let stmts = t.children(block);
        let sub = t.children(stmts[0])[0];
        assert_eq!(t.kind(t.children(sub)[0]), Kind::BinExpr, "(a - b) - c");
        let assign = t.children(stmts[1])[0];
        assert_eq!(t.kind(t.children(assign)[1]), Kind::BinExpr, "x = (y = z)");
    }

    #[test]
    fn a_condition_takes_no_struct_literal_but_a_parenthesis_does() {
        let dump = dump("fn f() { if x { S { a: 1 } } else { 0 } while (P { y }).y { } }");
        assert!(dump.contains("StructExpr"));
        assert_eq!(dump.matches("StructExpr").count(), 2);
        assert!(dump.contains("IfExpr\n          IfKw \"if\"\n          NameExpr"));
    }

    #[test]
    fn the_subset_parses_without_errors() {
        let text = "\
// The subset of docs/syntax.md, every construct once.
struct Point { x: i64, y: u64, }
struct Grid { cells: [bool; 64], ok: bool }

fn fib(n: i64) -> i64 {
    if n < 2 { return n; }
    fib(n - 1) + fib(n - 2)
}

/* A block comment /* nested */ here. */
fn sum(xs: &[i64], out: &mut i64, mut k: u64) {
    let mut i = 0;
    let p: Point = Point { x: 1, y: 2 };
    let a = [1, 2, 3];
    let z = [0; 8];
    while i < 3 { *out += xs[i] * a[i] + p.x; i += 1; }
    loop { if k == 0 { break; } else if k > 9 { k -= 2; continue; } else { k = k - 1 } }
    let v = loop { break 7 };
    print_i64(alloc_array(4)[0] + v + -z[1] + !true as_is);
    ;
}
";
        // `as_is` after `!true` is a missing `,`: everything else is clean.
        assert_eq!(messages(text), ["expected `,`"]);
        let fixed = text.replace(" as_is", "");
        clean(&fixed);
    }

    #[test]
    fn else_if_nests_each_if_in_the_one_before() {
        let dump = dump("fn f() -> i64 { if a { 1 } else if b { 2 } else { 3 } }");
        assert_eq!(dump.matches("IfExpr").count(), 2);
        assert!(dump.contains("ElseKw \"else\"\n        IfExpr"));
    }

    #[test]
    fn a_missing_semicolon_is_one_error_and_parsing_goes_on() {
        assert_eq!(messages("fn f() { let a = 1 let b = 2; g() h(); }"), ["expected `;`", "expected `;`"]);
    }

    #[test]
    fn garbage_between_items_is_one_error_node() {
        let t = tree("fn a() {} ) ] 5 + fn b() {}");
        assert_eq!(t.items().iter().map(|&n| t.kind(n)).collect::<Vec<_>>(), [Kind::Fn, Kind::Error, Kind::Fn]);
        assert_eq!(t.diagnostics().len(), 1);
    }

    #[test]
    fn an_unclosed_body_ends_at_the_next_item() {
        let t = tree("fn a() { let x = 1;\nfn b() {}");
        assert_eq!(t.items().iter().map(|&n| t.kind(n)).collect::<Vec<_>>(), [Kind::Fn, Kind::Fn]);
        assert_eq!(messages("fn a() { let x = 1;\nfn b() {}"), ["expected `}`"]);
    }

    #[test]
    fn spans_leave_trivia_to_the_parent() {
        let text = "  fn f() {}  // done\n";
        let t = tree(text);
        let f = t.items()[0];
        assert_eq!(t.span(f), Span { start: 2, end: 11 });
        assert_eq!(t.span(t.root()), Span { start: 0, end: u32::try_from(text.len()).unwrap() });
    }

    #[test]
    fn a_node_that_consumed_nothing_stays_inside_its_parent() {
        // `-> ` with no type: RetType holds only the arrow, and every node is inside the root.
        let t = tree("fn f() -> ");
        assert_eq!(t.diagnostics().len(), 2);
    }

    #[test]
    fn empty_and_trivia_only_texts() {
        for text in ["", " ", "// c", "/* open", "\n\n"] {
            let t = tree(text);
            assert_eq!(t.len(), 1, "{text:?}");
        }
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_stack_overflow() {
        let n = 100_000;
        let parens = format!("fn f() {{ {}x{} }}", "(".repeat(n), ")".repeat(n));
        assert!(messages(&parens).contains(&"nested too deeply"));
        let types = format!("fn f(a: {}i64) {{}}", "&".repeat(n));
        assert!(messages(&types).contains(&"nested too deeply"));
        let blocks = format!("fn f() {}{}", "{".repeat(n), "}".repeat(n));
        assert!(messages(&blocks).contains(&"nested too deeply"));
        let unary = format!("fn f() {{ {}x }}", "-".repeat(n));
        assert!(messages(&unary).contains(&"nested too deeply"));
    }

    #[test]
    fn long_chains_are_loops_not_recursion() {
        let n = 100_000;
        clean(&format!("fn f() {{ x{} }}", " + x".repeat(n)));
        clean(&format!("fn f() {{ x{} }}", "()".repeat(n)));
        clean(&format!("fn f() {{ if a {{}}{} }}", " else if a {}".repeat(n)));
    }
}

/// Property tests on a fixed-seed generator: printing gives back every byte, random input never panics
/// and keeps the tree's shape, and a generated program in the subset parses without an error.
#[cfg(test)]
mod props {
    use super::*;

    /// `SplitMix64`: enough randomness for test input, and no dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next().checked_rem(u64::try_from(n.max(1)).unwrap()).unwrap()).unwrap()
        }

        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[self.below(xs.len())]
        }

        fn chance(&mut self, percent: usize) -> bool {
            self.below(100) < percent
        }
    }

    const CASES: u64 = 1000;

    fn round_trip(text: &str) -> Tree {
        let t = parse(text).unwrap();
        if let Err(e) = t.check() {
            panic!("{e}\n{text:?}");
        }
        assert_eq!(t.print(text), text);
        gaps_are_trivia(text, t.tokens());
        t
    }

    /// Every gap between two tokens splits into whitespace and comments that cover it exactly.
    fn gaps_are_trivia(text: &str, tokens: &Tokens) {
        for i in 0..tokens.len() {
            let gap = tokens.trivia_before(i);
            let mut at = gap.start;
            for (kind, span) in trivia(text, gap) {
                assert!(kind.is_trivia() && span.start == at, "token {i}: {kind:?} at {span:?} in {gap:?}\n{text:?}");
                at = span.end;
            }
            assert_eq!(at, gap.end, "token {i}: gap {gap:?}\n{text:?}");
            // #21: the pieces of a part of the gap cover exactly that part, and nothing past it.
            let mid = gap.start.midpoint(gap.end);
            for part in [Span { start: gap.start, end: mid }, Span { start: mid, end: gap.end }, Span { start: mid, end: mid }] {
                let mut at = part.start;
                for (_, span) in trivia(text, part) {
                    assert!(span.start == at && span.end <= part.end, "token {i}: {span:?} in {part:?}\n{text:?}");
                    at = span.end;
                }
                assert_eq!(at, part.end, "token {i}: part {part:?} of {gap:?}\n{text:?}");
            }
        }
    }

    /// Programs in the subset, with trivia between every two tokens so that no two of them glue into
    /// another (`/ *` is not `/*`).
    struct Gen {
        rng: Rng,
        out: String,
    }

    impl Gen {
        fn tok(&mut self, s: &str) {
            self.out.push_str(s);
            let gap = self.rng.pick(&[" ", " ", " ", "\n", "  ", "\n    ", "\t", " /* c */ ", " // c\n", "\r\n"]);
            self.out.push_str(gap);
        }

        fn name(&mut self) {
            let n = self.rng.pick(&["a", "b", "x", "foo", "n_1", "_t", "fnord", "S", "letter", "i64"]);
            self.tok(n);
        }

        fn file(&mut self) {
            for _ in 0..self.rng.below(4) {
                if self.rng.chance(30) { self.struct_item() } else { self.fn_item() }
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
            self.block(3);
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
            self.tok("{");
            for _ in 0..self.rng.below(4) {
                self.stmt(depth);
            }
            if self.rng.chance(40) {
                self.value(depth);
            }
            self.tok("}");
        }

        /// An expression where a statement starts: one that begins with `if`, `while`, `loop` or `{`
        /// would end there, so it goes in parentheses.
        fn value(&mut self, depth: usize) {
            let at = self.out.len();
            self.expr(depth, true);
            if ["if", "while", "loop", "{"].iter().any(|k| self.out[at..].starts_with(k)) {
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
            match self.rng.below(4) {
                0 => {
                    self.tok("if");
                    self.expr(depth, false);
                    self.block(depth);
                    while self.rng.chance(30) {
                        self.tok("else");
                        self.tok("if");
                        self.expr(depth, false);
                        self.block(depth);
                    }
                    if self.rng.chance(50) {
                        self.tok("else");
                        self.block(depth);
                    }
                }
                1 => {
                    self.tok("while");
                    self.expr(depth, false);
                    self.block(depth);
                }
                2 => {
                    self.tok("loop");
                    self.block(depth);
                }
                _ => self.block(depth),
            }
        }

        /// An expression; `structs` false in a condition, where a struct literal needs parentheses.
        fn expr(&mut self, depth: usize, structs: bool) {
            let choice = if depth == 0 { self.rng.below(2) } else { self.rng.below(14) };
            let d = depth.saturating_sub(1);
            match choice {
                0 => {
                    let lit = self.rng.pick(&["0", "1_000", "0xff", "2.5", "true", "false", "7i64"]);
                    self.tok(lit);
                }
                2 | 3 => {
                    self.expr(d, structs);
                    let op = self.rng.pick(&[
                        "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "&", "|", "^", "<<", ">>", "=", "+=", "<<=",
                    ]);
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
                    self.tok("(");
                    self.commas(3, |g| g.expr(d, true));
                    self.tok(")");
                }
                6 => {
                    self.expr(d, structs);
                    self.tok("[");
                    self.expr(d, true);
                    self.tok("]");
                }
                7 => {
                    self.expr(d, structs);
                    self.tok(".");
                    self.name();
                }
                8 => {
                    self.tok("(");
                    self.expr(d, true);
                    self.tok(")");
                }
                9 => {
                    self.tok("[");
                    if self.rng.chance(30) {
                        self.expr(d, true);
                        self.tok(";");
                        self.expr(d, true);
                    } else {
                        self.commas(3, |g| g.expr(d, true));
                    }
                    self.tok("]");
                }
                10 if structs => {
                    self.name();
                    self.tok("{");
                    self.commas(3, |g| {
                        g.name();
                        if g.rng.chance(70) {
                            g.tok(":");
                            g.expr(d, true);
                        }
                    });
                    self.tok("}");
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

    fn program(seed: u64) -> String {
        let mut g = Gen { rng: Rng(seed), out: String::new() };
        g.file();
        g.out
    }

    #[test]
    fn a_generated_program_parses_clean_and_prints_back() {
        for seed in 0..CASES {
            let text = program(seed);
            let t = round_trip(&text);
            assert_eq!(t.diagnostics(), [], "seed {seed}:\n{text}");
        }
    }

    /// Bits of the language and of what isn't, glued with or without trivia.
    const PIECES: &[&str] = &[
        "fn", "struct", "let", "mut", "if", "else", "while", "loop", "break", "continue", "return", "true", "false", "x", "S", "0", "0x",
        "1.5", "1.", "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "->", "=", "==", "!", "<", ">", "<<=", "+", "-", "*", "/", "%", "&",
        "&&", "|", "||", "^", "/*", "*/", "//", "\n", " ", "\t", "\r", "é", "€", "😀", "\"", "'", "#", "@", "\\", "\0", "~", "?", "$", "`",
    ];

    #[test]
    fn random_pieces_print_back_and_keep_the_shape() {
        let mut rng = Rng(0x5EED);
        for _ in 0..CASES.saturating_mul(4) {
            let mut text = String::new();
            for _ in 0..rng.below(200) {
                text.push_str(rng.pick(PIECES));
                if rng.chance(30) {
                    text.push(' ');
                }
            }
            round_trip(&text);
        }
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut rng = Rng(0x000B_17E5);
        for _ in 0..CASES.saturating_mul(4) {
            let bytes: Vec<u8> = (0..rng.below(300)).map(|_| u8::try_from(rng.next() & 0xFF).unwrap()).collect();
            round_trip(&String::from_utf8_lossy(&bytes));
        }
    }

    #[test]
    fn a_damaged_program_prints_back_and_keeps_the_shape() {
        let mut rng = Rng(0x00DA_3A6E);
        for seed in 0..CASES {
            let mut text = program(seed);
            for _ in 0..=rng.below(4) {
                let at = rng.below(text.len().saturating_add(1));
                let at = (0..=at).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
                match rng.below(3) {
                    0 => text.insert_str(at, rng.pick(PIECES)),
                    1 => {
                        let end = (at..=text.len())
                            .find(|&i| i >= at.saturating_add(rng.below(8)) && text.is_char_boundary(i))
                            .unwrap_or(text.len());
                        text.replace_range(at..end, "");
                    }
                    _ => text.truncate(at),
                }
            }
            round_trip(&text);
        }
    }

    /// `lex` gives the tokens, spans and errors that `scan` gives byte by byte. Returns how many texts it
    /// checked.
    fn same_tokens(text: &str) -> usize {
        assert!(lexer::lex(text).unwrap() == lexer::reference(text), "differs from scan on {text:?}");
        1
    }

    /// Characters of one to four bytes, for text that is valid UTF-8 but not ASCII.
    const WIDE: &[&str] = &["é", "ß", "€", "中", "😀", "\u{FEFF}", "\u{2028}", "\u{0301}"];

    #[test]
    fn lexes_generated_programs_and_their_prefixes_as_scan_does() {
        let mut n = 0;
        for seed in 0..1000 {
            let text = program(seed);
            n += same_tokens(&text);
            // Cut at every length around the edges of 16, 32 and 64 bytes that the program reaches.
            for edge in (16..text.len().min(1024)).step_by(16) {
                for len in edge.saturating_sub(2)..=edge.saturating_add(2) {
                    if let Some(prefix) = text.get(..len) {
                        n += same_tokens(prefix);
                    }
                }
            }
        }
        assert!(n >= 30_000, "{n} texts");
    }

    #[test]
    fn lexes_random_pieces_and_bytes_as_scan_does() {
        let mut rng = Rng(0x00D1_FFE5);
        let mut n = 0;
        for _ in 0..30_000 {
            let mut text = String::new();
            for _ in 0..rng.below(60) {
                text.push_str(if rng.chance(10) { rng.pick(WIDE) } else { rng.pick(PIECES) });
                if rng.chance(20) {
                    text.push(' ');
                }
            }
            n += same_tokens(&text);
        }
        for _ in 0..20_000 {
            let bytes: Vec<u8> = (0..rng.below(200)).map(|_| u8::try_from(rng.next() & 0xFF).unwrap()).collect();
            n += same_tokens(&String::from_utf8_lossy(&bytes));
            let ascii: Vec<u8> = bytes.iter().map(|b| b & 0x7F).collect();
            n += same_tokens(std::str::from_utf8(&ascii).unwrap());
        }
        assert!(n >= 70_000, "{n} texts");
    }

    /// Each piece, and each pair of pieces, at every offset around the first edges of a block, after
    /// fillers that leave the bytes before it a word, whitespace, punctuation or a comment.
    #[test]
    fn lexes_pieces_at_every_block_edge_as_scan_does() {
        let mut n = 0;
        let fillers = ["a", " ", "(", "=", "é", "// c\n"];
        for filler in fillers {
            for at in 0..=136usize {
                let mut head = filler.repeat(at);
                while head.len() > at {
                    head.pop();
                }
                for piece in PIECES.iter().chain(WIDE) {
                    n += same_tokens(&format!("{head}{piece}"));
                    n += same_tokens(&format!("{head}{piece}x y"));
                }
            }
        }
        for first in PIECES {
            for second in PIECES.iter().chain(WIDE) {
                for at in 60usize..=66 {
                    let head = "a".repeat(at.saturating_sub(first.len()));
                    n += same_tokens(&format!("{head}{first}{second}"));
                }
            }
        }
        assert!(n >= 100_000, "{n} texts");
    }

    /// What makes cuts go wrong: comments and nesting left open, and items that start in them.
    fn trouble(rng: &mut Rng) -> String {
        match rng.below(10) {
            0 => "/*\n".into(),
            1 => "\n*/".into(),
            2 => "\n/* a\nfn b() {}\n*/\n".into(),
            3 => "//".into(),
            // Nested about as deep as the parser goes, then a keyword that it may take.
            4 => rng.pick(&["(", "{", "[", "-", "f(", "while ", "&"]).repeat(rng.below(8).saturating_add(250)) + "\nfn b() {}\n",
            5 => "\nfn\n".into(),
            6 => "\nstruct\n".into(),
            // Quotes, closed on their line or not: a string may hold a brace, a keyword or `/*`.
            7 => "\"fn f() { /* \"".into(),
            8 => "\"struct } */\nfn ".into(),
            _ => rng.pick(PIECES).into(),
        }
    }

    /// `text` with a line begun before most `fn`s and `struct`s, and up to two bits of trouble.
    fn with_cuts(rng: &mut Rng, text: &str) -> String {
        let mut out = String::new();
        for word in text.split_inclusive(' ') {
            if (word.starts_with("fn") || word.starts_with("struct")) && rng.chance(80) {
                out.push('\n');
            }
            out.push_str(word);
            if rng.chance(1) {
                out.push_str(&trouble(rng));
            }
        }
        out
    }

    /// The tree of a program, of a damaged one, of random pieces and of random bytes, cut into up to 1, 2,
    /// 3, 8 and 16 pieces, is the tree of one piece. Returns the number of cases, and in how many of them
    /// pieces were joined and were parsed again.
    fn cut_anywhere(seed: u64) -> [usize; 3] {
        let mut rng = Rng(seed);
        let mut text = String::new();
        for _ in 0..=rng.below(3) {
            text.push_str(&program(rng.next()));
        }
        let damaged = with_cuts(&mut rng, &text);
        let mut pieces = String::new();
        let mut bytes = Vec::new();
        for _ in 0..rng.below(100) {
            pieces.push_str(rng.pick(PIECES));
            pieces.push_str(rng.pick(&["", "", " ", "\nfn ", "\nstruct "]));
            bytes.extend((0..rng.below(8)).map(|_| u8::try_from(rng.next() & 0xFF).unwrap()));
            bytes.extend_from_slice(rng.pick(&["", "\nfn", "\nstruct", "/*", "*/"]).as_bytes());
        }
        let clean = text.replace("fn ", "\nfn ").replace("struct ", "\nstruct ");
        let mut count = [0usize; 3];
        for text in [clean, damaged, pieces, String::from_utf8_lossy(&bytes).into_owned()] {
            let one = round_trip(&text);
            let good: Vec<usize> = (0..text.len()).filter(|&at| pieces::item_keyword(text.as_bytes(), at).is_some()).collect();
            for threads in [1usize, 2, 3, 8, 16] {
                // Mostly where a cut can be, and anywhere else too.
                let mut cuts: Vec<usize> = (1..threads)
                    .map(|_| match good.get(rng.below(good.len())) {
                        Some(&at) if rng.chance(80) => at,
                        _ => rng.below(text.len().saturating_add(2)),
                    })
                    .collect();
                cuts.sort_unstable();
                let mut work = 0;
                let cut = pieces::parse_cut(&text, &cuts, &mut work).unwrap();
                assert!(cut == one, "seed {seed}, cut at {cuts:?}: {text:?}");
                assert!(threads > 1 || work == text.len());
                assert!(work <= text.len().saturating_mul(4), "seed {seed}, cut at {cuts:?}: {work} for {}", text.len());
                let joined = cuts.iter().any(|at| good.contains(at));
                for (n, yes) in count.iter_mut().zip([true, joined, work > text.len()]) {
                    *n = n.saturating_add(usize::from(yes));
                }
            }
            assert_eq!(one.print(&text), text);
        }
        count
    }

    fn cut_many(seeds: std::ops::Range<u64>) -> [usize; 3] {
        let mut sum = [0usize; 3];
        for seed in seeds {
            for (total, n) in sum.iter_mut().zip(cut_anywhere(seed)) {
                *total = total.saturating_add(n);
            }
        }
        sum
    }

    #[test]
    fn any_cuts_give_the_tree_of_one_thread() {
        let [cases, joined, again] = cut_many(0..500);
        assert_eq!(cases, 10_000);
        assert!(joined >= 5000 && again >= 500, "{joined} joined, {again} parsed again");
    }

    /// `cargo test --release a_million -- --ignored --nocapture`
    #[test]
    #[ignore = "a million cases: by hand, after a change to the parser or to how pieces are joined"]
    fn a_million_cuts_give_the_tree_of_one_thread() {
        let [cases, joined, again] = cut_many(1_000_000..1_060_000);
        println!("{cases} cases, {joined} with pieces to join, {again} with pieces parsed again");
        assert!(cases >= 1_000_000);
    }

    /// The same through `parse_on`, which chooses the cuts, on files large enough for 16 threads.
    #[test]
    fn any_number_of_threads_gives_the_same_tree() {
        let mut rng = Rng(0x7EAD);
        let mut clean = String::new();
        let mut seed = 0;
        while clean.len() < 600 * 1024 {
            clean.push('\n');
            clean.push_str(&program(seed));
            seed += 1;
        }
        let damaged = with_cuts(&mut rng, &clean);
        for text in [&clean, &damaged] {
            let one = round_trip(text);
            for threads in [1, 2, 3, 8, 16] {
                let cut = parse_on(text, std::num::NonZeroUsize::new(threads).unwrap()).unwrap();
                assert!(cut == one, "{threads} threads");
                assert_eq!(cut.print(text), **text);
            }
        }
    }
}
