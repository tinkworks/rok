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
    let mut p = parser::Parser::new(&tokens, text);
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
            assert_eq!(messages(&text), ["unterminated string"]);
            assert_eq!(t.dump(&text).matches("LetStmt").count(), 2);
        }
    }

    #[test]
    fn a_missing_quote_is_one_error() {
        // In each, the string swallows the rest of its line.
        for line in
            ["print(\"abc);", "print(a, g(\"abc));", "let s = \"abc;", "let s = [a, \"abc];", "x = S { a: \"abc };", "return (\"abc);"]
        {
            for next in ["let y = 1;", "g(y);", "return;", "(y);", "*y = 1;"] {
                // `(` and `*` go on with the call the string is in: in a list, that is one more error.
                if next.starts_with(['(', '*']) && line.contains("g(") {
                    continue;
                }
                let text = format!("fn f() {{\n    {line}\n    {next}\n}}\n");
                assert_eq!(messages(&text), ["unterminated string"], "{text}");
                // The next line is a statement of its own, unless it could go on with a call or a list before it.
                if !next.starts_with(['(', '*']) {
                    let t = tree(&text);
                    let block = t.children(t.items()[0]).into_iter().find(|&n| t.kind(n) == Kind::Block).unwrap();
                    assert_eq!(t.children(block).len(), 2, "{text}");
                }
            }
        }
        // A list that goes on after the line keeps its elements.
        assert_eq!(messages("fn f() { g(\"a,\n  b,\n  c); }"), ["unterminated string"]);
    }

    #[test]
    fn a_missing_quote_hides_no_error_of_another_line() {
        let first = "unterminated string";
        for (rest, others) in [
            ("] g(); }", vec!["expected a statement"]),
            ("let = 1; }", vec!["expected a name"]),
            ("g(1 2); }", vec!["expected `,`"]),
            ("g() h(); }", vec!["expected `;`"]),
            ("", vec!["expected `}`"]),
            ("fn g() {}", vec!["expected `}`"]),
            ("let t = \"x; }", vec![first, "expected `}`"]),
        ] {
            let mut expected = vec![first];
            expected.extend(others);
            assert_eq!(messages(&format!("fn f() {{\n    print(\"abc);\n{rest}")), expected, "{rest}");
        }
        // Without a missing quote nothing is dropped.
        assert_eq!(messages("fn f() { print(\"abc\"\n let y = \"a\"\n g(); }").len(), 4);
    }

    #[test]
    fn a_reserved_prefix_is_one_error_and_the_rest_parses() {
        let reserved = ["reserved string prefix"];
        for s in
            ["let s = f\"a {b}\";", "print(f\"a\", r\"\\d\", 1);", "if foo\"a\" == x { }", "let a = [b\"a\", c];", "x.f\"a\";", "f\"a\";"]
        {
            let n = s.matches('"').count() / 2;
            assert_eq!(messages(&format!("fn f() {{ {s} g(); }}\nfn h() {{}}")), reserved.repeat(n), "{s}");
        }
        assert_eq!(messages("fn f\"a\"() {}\nfn g() {}"), reserved);
        assert_eq!(messages("fn f() { let f\"a\" = 1; }"), reserved);
        let text = "fn f() { print(f\"a\", 1); }";
        let t = tree(text);
        assert_eq!(t.diagnostics(), [Diagnostic { span: Span { start: 15, end: 16 }, message: reserved[0] }]);
        assert!(t.dump(text).contains("Str \"f\\\"a\\\"\"\n"), "{}", t.dump(text));
        // With a space it is what it was: a name, then a string.
        assert_eq!(messages("fn f() { print(f \"a\"); }"), ["expected `,`"]);
        // A keyword is no prefix.
        clean("fn f() { return\"a\"; }");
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
    use crate::testgen::{PIECES, Rng, damaged, program_and_strings};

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

    #[test]
    fn a_generated_program_parses_clean_and_prints_back() {
        let mut strings = 0usize;
        for seed in 0..CASES {
            let (text, written) = program_and_strings(seed, false);
            let t = round_trip(&text);
            assert_eq!(t.diagnostics(), [], "seed {seed}:\n{text}");
            let read: Vec<&str> =
                (0..t.tokens().len()).filter(|&i| t.tokens().kind(i) == Kind::Str).map(|i| t.token_text(&text, i)).collect();
            assert_eq!(read, written, "seed {seed}:\n{text}");
            strings = strings.saturating_add(read.len());
        }
        assert!(strings > 1000, "only {strings} strings generated");
    }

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
        let (mut prefixes, mut turns) = (0usize, 0usize);
        for seed in 0..CASES.saturating_mul(4) {
            let text = damaged(seed, &mut rng);
            let t = round_trip(&text);
            // Every string with a prefix has its error, over the prefix, and nothing else has one.
            let mut reserved = t.diagnostics().iter().filter(|d| d.message == "reserved string prefix").map(|d| d.span);
            for i in 0..t.tokens().len() {
                let s = t.token_text(&text, i);
                if t.tokens().kind(i) == Kind::Str && !s.starts_with('"') {
                    let start = t.tokens().span(i).start;
                    let end = start.saturating_add(u32::try_from(s.find('"').unwrap()).unwrap());
                    assert_eq!(reserved.next(), Some(Span { start, end }), "{text:?}");
                    prefixes = prefixes.saturating_add(1);
                }
            }
            assert_eq!(reserved.next(), None, "{text:?}");
            // Every text-direction character has an error of its own, wherever it is.
            for (at, _) in text.match_indices(['\u{202E}', '\u{2066}']) {
                let start = u32::try_from(at).unwrap();
                let span = Span { start, end: start.saturating_add(3) };
                assert!(t.diagnostics().iter().any(|d| d.span == span), "{at} in {text:?}");
                turns = turns.saturating_add(1);
            }
        }
        assert!(prefixes > 50 && turns > 50, "only {prefixes} prefixes and {turns} text-direction characters generated");
    }
}
