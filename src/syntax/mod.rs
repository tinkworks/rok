//! Lexer and parser for the milestone-1 subset: text to a lossless tree with spans and error recovery.
//! The grammar and the tree's design are in docs/syntax.md.

// Offsets and lengths come from the text: checked math only.
#![deny(clippy::arithmetic_side_effects)]

mod kind;
mod lexer;
mod parser;
mod pieces;
mod string;
mod tree;

use std::fmt;

pub use kind::Kind;
pub use lexer::{Tokens, lex, trivia};
pub use pieces::parse_on;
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
    fn a_missing_closing_quote_is_usually_one_error() {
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
        // As the last statement of its block too: the string's statement takes no bracket of another line.
        for line in ["print(\"abc);", "let s = [a, \"abc];", "x = S { a: \"abc };", "g([S { a: (\"abc) }]);", "x[\"abc];"] {
            assert_eq!(messages(&format!("fn f() {{\n    {line}\n}}\nfn g() {{}}")), ["unterminated string"], "{line}");
        }
        // Without the opening quote, the name before the closing one is no prefix.
        assert_eq!(messages("fn f() {\n    print(abc\");\n}").first(), Some(&"unterminated string"));
        // A list that goes on after the line keeps its elements.
        assert_eq!(messages("fn f() { g(\"a,\n  b,\n  c); }"), ["unterminated string"]);
    }

    #[test]
    fn a_missing_quote_hides_no_error_of_another_line() {
        let first = "unterminated string";
        for (rest, others) in [
            ("] g(); }", vec!["expected a statement"]),
            (");\n g(); }", vec!["expected a statement"]),
            (", 1; }", vec!["expected a statement"]),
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
        assert_eq!(messages("fn f() {\n    let a = [\"abc];\n];\n}"), [first, "expected a statement"]);
        // Without a missing quote nothing is dropped.
        assert_eq!(messages("fn f() { print(\"abc\"\n let y = \"a\"\n g(); }").len(), 4);
    }

    #[test]
    fn a_reserved_prefix_is_one_error_and_the_rest_parses() {
        let reserved = ["reserved string prefix"];
        for s in [
            "let s = f\"a {b}\";",
            "print(f\"a\", r\"\\d\", 1);",
            "if foo\"a\" == x { }",
            "let a = [b\"a\", c];",
            "x.f\"a\";",
            "f\"a\";",
            "g(r#\"a\"#, 1);",
        ] {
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

/// The syntax of `requires` and `ensures`: docs/contracts.md.
#[cfg(test)]
mod contracts {
    use super::*;

    /// The messages of the errors and the kinds of the first item's children.
    fn parsed(text: &str) -> (Vec<&'static str>, Vec<Kind>) {
        let t = parse(text).unwrap();
        t.check().unwrap();
        assert_eq!(t.print(text), text);
        let kinds = t.children(t.items()[0]).into_iter().map(|n| t.kind(n)).collect();
        (t.diagnostics().iter().map(|d| d.message).collect(), kinds)
    }

    #[test]
    fn a_clause_is_a_node_between_the_signature_and_the_body() {
        let text = "fn f(a: i64) -> i64 requires a > 0 ensures result { a }";
        let t = parse(text).unwrap();
        assert_eq!(t.diagnostics(), []);
        let expected = "    Requires
      Ident \"requires\"
      BinExpr
        NameExpr
          Ident \"a\"
        Gt \">\"
        Literal
          Int \"0\"
    Ensures
      Ident \"ensures\"
      NameExpr
        Ident \"result\"
    Block
";
        assert!(t.dump(text).contains(expected), "{}", t.dump(text));
    }

    #[test]
    fn the_words_are_names_wherever_no_clause_can_start() {
        use Kind::{Block, Ensures, ParamList, Requires, RetType};
        let text = "fn requires(requires: requires, ensures: i64) -> requires requires requires requires requires ensures ensures ensures ensures {
            let requires = ensures(requires); ensures = 1; requires.ensures; requires
        }
        struct ensures { requires: ensures }";
        assert_eq!(parsed(text), (vec![], vec![ParamList, RetType, Requires, Requires, Ensures, Ensures, Block]));
    }

    #[test]
    fn a_brace_opens_the_body_and_parentheses_hold_a_struct_literal() {
        use Kind::{Block, Ensures, ParamList, Requires};
        for cond in ["a == b", "(a == P { x: 1 })", "({ a })", "g(P { x: 1 })", "-old(*a)", "[a][0]", "if a { b } else { c }"] {
            let text = format!("fn f() requires {cond} ensures {cond} {{ x }}");
            assert_eq!(parsed(&text), (vec![], vec![ParamList, Requires, Ensures, Block]), "{text}");
        }
        assert_eq!(parsed("fn f() requires { x }"), (vec!["expected a condition"], vec![ParamList, Requires, Block]));
    }

    #[test]
    fn a_mistake_in_a_contract_is_one_error() {
        let order = "`requires` goes before `ensures`";
        let own = "each condition needs its own `requires` or `ensures`";
        let arrow = "the return type goes before `requires` and `ensures`";
        let other = "expected `requires`, `ensures` or the function's body";
        for (contract, message) in [
            ("ensures a requires b", order),
            ("requires a, b", own),
            ("requires a, ensures b,", own),
            ("requires a -> i64", arrow),
            ("requires a -> i64 ensures b", arrow),
            ("requires a; ensures b;", other),
            ("requires a b", other),
            ("requires", "expected a condition"),
            ("requires ) a", "expected a condition"),
            ("requires a == S { x: 1, y } ensures b", "a struct literal in a condition needs parentheses"),
            ("-> requires a > 0", "expected a type between `->` and the contract"),
            ("-> ensures (a) ensures b", "expected a type between `->` and the contract"),
        ] {
            let text = format!("fn f() {contract} {{ x }}\nfn g() {{}}");
            let (messages, kinds) = parsed(&text);
            assert_eq!(messages, [message], "{text}");
            assert_eq!(kinds.last(), Some(&Kind::Block), "{text}");
            assert_eq!(parse(&text).unwrap().items().len(), 2, "{text}");
        }
        for end in ["", "\nfn g() {}", "\nstruct S {}"] {
            assert_eq!(parsed(&format!("fn f() requires a{end}")).0, ["expected a function body"], "{end}");
            assert_eq!(parsed(&format!("fn f() requires a,{end}")).0, [own, "expected a function body"], "{end}");
        }
    }

    #[test]
    fn a_clause_in_the_wrong_place_is_one_error_that_says_where_it_goes() {
        let message = "`requires` and `ensures` go between a function's signature and its body";
        for text in [
            "fn f() { requires a > 0; b }",
            "fn f() { g(); ensures a }",
            "fn f() {} requires a > 0\nfn g() {}",
            "struct S { a: i64 } ensures a > 0",
        ] {
            assert_eq!(parsed(text).0, [message], "{text}");
        }
        // Without a clause's word it is what it was.
        assert_eq!(parsed("fn f() { require a > 0; }").0, ["expected `;`"]);
        assert_eq!(parsed("fn f() { a + requires b; }").0, ["expected `;`"]);
        assert_eq!(parsed("fn f() { requires\n g(); }").0, ["expected `;`"]);
    }

    #[test]
    fn a_missing_quote_in_a_contract_adds_no_error_about_the_contract() {
        assert_eq!(parsed("fn f() requires a == \"b\n{ x }").0, ["unterminated string"]);
        assert_eq!(parsed("fn f() requires a == \"b {\nfn g() {}").0, ["unterminated string"]);
    }

    fn cuts_change_nothing(text: &str) {
        let one = parse(text).unwrap();
        for (cut, _) in text.match_indices('\n') {
            assert!(pieces::parse_cut(text, &[cut.saturating_add(1)], &mut 0).unwrap() == one, "{text}");
        }
    }

    /// The deepest condition takes the next item's keyword as an error, and long ones are loops.
    #[test]
    fn conditions_cut_and_nest_as_other_expressions_do() {
        for depth in 250..260 {
            let text = format!("fn a() requires {}\nfn b() ensures x {{}}\nstruct S {{}}", "(".repeat(depth));
            cuts_change_nothing(&text);
        }
        for end in [
            "requires a == S {",
            "requires a == S { x",
            "requires a == S { x:",
            "requires a == S { x: 1",
            "-> requires",
            "-> requires a",
            "-> requires {",
        ] {
            cuts_change_nothing(&format!("fn a() {end}\nfn b() {end}\nstruct S {{}}"));
        }
        let long = format!("fn f() {}{{}}", "requires a ".repeat(100_000));
        assert_eq!(parse(&long).unwrap().diagnostics(), []);
    }

    /// So the properties of `props`, cuts anywhere included, are about contracts too.
    #[test]
    fn generated_programs_have_contracts() {
        let mut found = [0usize; 2];
        for seed in 0..1000 {
            let t = parse(&crate::testgen::program(seed, false)).unwrap();
            for item in t.items() {
                for (n, kind) in found.iter_mut().zip([Kind::Requires, Kind::Ensures]) {
                    *n = n.saturating_add(t.children_rev(item).filter(|&c| t.kind(c) == kind).count());
                }
            }
        }
        assert!(found.iter().all(|&n| n > 200), "{found:?}");
    }

    #[test]
    fn the_examples_in_the_document_parse() {
        let doc = include_str!("../../docs/contracts.md");
        let examples: Vec<&str> = doc.split("```rok\n").skip(1).filter_map(|rest| rest.split("```").next()).collect();
        assert_eq!(examples.len(), 2);
        for text in examples {
            assert_eq!(parse(text).unwrap().diagnostics(), [], "{text}");
        }
    }
}

/// Property tests on a fixed-seed generator: printing gives back every byte, random input never panics
/// and keeps the tree's shape, and a generated program in the subset parses without an error.
#[cfg(test)]
mod props {
    use super::*;
    use crate::testgen::{PIECES, Rng, damaged, program, program_and_strings};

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
            // Every string with a prefix has its error, over the prefix, unless it is unfinished with no `#`, and
            // nothing else has one.
            let mut reserved = t.diagnostics().iter().filter(|d| d.message == "reserved string prefix").map(|d| d.span);
            for i in 0..t.tokens().len() {
                let s = t.token_text(&text, i);
                if t.tokens().kind(i) == Kind::Str && !s.starts_with('"') {
                    let start = t.tokens().span(i).start;
                    let quote = s.find(['"', '#']).unwrap();
                    let end = start.saturating_add(u32::try_from(quote).unwrap());
                    let rest = Span { start: end, end: t.tokens().span(i).end };
                    if s[quote..].starts_with('"') && t.diagnostics().contains(&Diagnostic { span: rest, message: "unterminated string" }) {
                        continue;
                    }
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
            let text = program(seed, false);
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
        let mut errors: Vec<&str> = Vec::new();
        for _ in 0..30_000 {
            let mut text = String::new();
            for _ in 0..rng.below(60) {
                text.push_str(if rng.chance(10) { rng.pick(WIDE) } else { rng.pick(PIECES) });
                if rng.chance(20) {
                    text.push(' ');
                }
            }
            n += same_tokens(&text);
            errors.extend(lex(&text).unwrap().errors.iter().map(|d| d.message));
        }
        let seen = |message: &str| errors.iter().filter(|m| **m == message).count();
        for message in ["reserved string prefix", "unterminated string", "unterminated block comment"] {
            assert!(seen(message) >= 1000, "{message}: {}", seen(message));
        }
        assert!(seen("invisible text-direction character") >= 300, "{}", seen("invisible text-direction character"));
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
        match rng.below(14) {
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
            // A cut just after an unfinished string, in a call or not, and one with a prefix.
            9 => rng.pick(&["g(", "g(1, ", "[", "S { a: ", "let s = ", "f"]).repeat(rng.below(4)) + "\"abc);\nfn b() {}\n",
            10 => "g(g(\"abc\nstruct S { a: b }\n".into(),
            11 => " f\"a \\q\u{202E}\nfn ".into(),
            12 => "/* \u{2066}\n".into(),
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
            text.push_str(&program(rng.next(), false));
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
            clean.push_str(&program(seed, false));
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
