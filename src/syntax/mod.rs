//! Lexer and parser for the milestone-1 subset: text to a lossless tree with spans and error recovery.
//! The grammar and the tree's design are in docs/syntax.md.

// Offsets and lengths come from the text: checked math only.
#![deny(clippy::arithmetic_side_effects)]

mod kind;
mod lexer;
mod parser;
mod string;
mod tree;

use std::fmt;

pub use kind::Kind;
pub use lexer::{Tokens, lex, trivia};
pub use string::unescape;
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

/// Parses a whole file. Never fails on what the text says, only on its size: errors are in
/// [`Tree::diagnostics`], and the tree holds every byte whatever they are.
pub fn parse(text: &str) -> Result<Tree, TooLarge> {
    let mut tokens = lex(text)?;
    let mut p = parser::Parser::new(&tokens);
    p.file();
    if p.overflow() {
        return Err(TooLarge);
    }
    let nodes = std::mem::take(&mut p.nodes);
    let parsed = std::mem::take(&mut p.diagnostics);
    let mut diagnostics = std::mem::take(&mut tokens.errors);
    diagnostics.extend(parsed);
    diagnostics.sort_by_key(|d| d.span.start);
    Ok(Tree { tokens, nodes, diagnostics })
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
    fn hello_world_parses_clean() {
        let text = include_str!("../../tests/fixtures/hello.rok");
        let dump = dump(text);
        let expected = "ArgList
            LParen \"(\"
            Literal
              Str \"\\\"Hello, world!\\\"\"
            RParen \")\"
";
        assert!(dump.contains(expected), "{dump}");
    }

    #[test]
    fn a_string_is_a_literal_wherever_an_expression_is() {
        let dump = dump(r#"fn f() { let a = "x"; "y"; if a == "{" { return "}"; } g("a", ["b"], S { c: "c" }); "z" }"#);
        assert_eq!(dump.matches("Literal\n").count(), 8, "{dump}");
    }

    #[test]
    fn an_unfinished_string_leaves_the_next_line_and_item_alone() {
        for end in ["\n", "\r\n"] {
            let text = format!("fn a() {{{end}    let s = \"x;{end}    let t = 1;{end}}}{end}fn b() {{}}{end}");
            let t = tree(&text);
            assert_eq!(t.items().iter().map(|&n| t.kind(n)).collect::<Vec<_>>(), [Kind::Fn, Kind::Fn]);
            let at = u32::try_from(text.find('"').unwrap()).unwrap();
            let first = Diagnostic { span: Span { start: at, end: at.saturating_add(3) }, message: "unterminated string" };
            assert_eq!(t.diagnostics().first(), Some(&first));
            assert_eq!(messages(&text), ["unterminated string", "expected `;`"]);
            assert_eq!(t.dump(&text).matches("LetStmt").count(), 2);
        }
    }

    #[test]
    fn a_bad_escape_is_the_only_error() {
        assert_eq!(messages(r#"fn f() { print("a\qb"); g(); }"#), ["unknown escape"]);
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
        /// The string literals in `out`, in order.
        strings: Vec<String>,
    }

    impl Gen {
        fn tok(&mut self, s: &str) {
            self.out.push_str(s);
            let gap = self.rng.pick(&[" ", " ", " ", "\n", "  ", "\n    ", "\t", " /* c */ ", " // c\n", "\r\n"]);
            self.out.push_str(gap);
        }

        /// A string literal, of pieces that would be other tokens, or trivia, outside one.
        fn string(&mut self) {
            let mut s = String::from("\"");
            for _ in 0..self.rng.below(5) {
                s.push_str(self.rng.pick(&[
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
                ]));
            }
            s.push('"');
            self.tok(&s);
            self.strings.push(s);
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
                    if self.rng.chance(30) {
                        return self.string();
                    }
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

    fn generate(seed: u64) -> Gen {
        let mut g = Gen { rng: Rng(seed), out: String::new(), strings: Vec::new() };
        g.file();
        g
    }

    fn program(seed: u64) -> String {
        generate(seed).out
    }

    #[test]
    fn a_generated_program_parses_clean_and_prints_back() {
        let mut strings = 0usize;
        for seed in 0..CASES {
            let Gen { out: text, strings: written, .. } = generate(seed);
            let t = round_trip(&text);
            assert_eq!(t.diagnostics(), [], "seed {seed}:\n{text}");
            let read: Vec<&str> =
                (0..t.tokens().len()).filter(|&i| t.tokens().kind(i) == Kind::Str).map(|i| t.token_text(&text, i)).collect();
            assert_eq!(read, written, "seed {seed}:\n{text}");
            strings = strings.saturating_add(read.len());
        }
        assert!(strings > 1000, "only {strings} strings generated");
    }

    /// Bits of the language and of what isn't, glued with or without trivia.
    const PIECES: &[&str] = &[
        "fn", "struct", "let", "mut", "if", "else", "while", "loop", "break", "continue", "return", "true", "false", "x", "S", "0", "0x",
        "1.5", "1.", "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "->", "=", "==", "!", "<", ">", "<<=", "+", "-", "*", "/", "%", "&",
        "&&", "|", "||", "^", "/*", "*/", "//", "\n", " ", "\t", "\r", "é", "€", "😀", "\"", "'", "#", "@", "\\", "\0", "~", "?", "$", "`",
        "\"a\"", "\\\"", "\\n", "\\x", "\\u{", "\\u{41}",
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
}
