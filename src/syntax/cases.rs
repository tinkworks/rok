//! Tests of enums, `when` and `if let`: their trees, where an arm ends, and what is said of those written by habit.

use super::*;
use crate::testgen::{Gap, Rng, cases, damaged_cases, gaps};

/// The tree, whole and however it is cut, and what a reader is told.
fn errors(text: &str) -> Vec<(Code, &str, &'static str)> {
    let t = parse(text).unwrap();
    t.check().unwrap();
    assert_eq!(t.print(text), text);
    let all: Vec<usize> = text.match_indices('\n').map(|(i, _)| i.saturating_add(1)).collect();
    assert!(pieces::parse_cut(text, &all, &mut 0).unwrap() == t, "{text}");
    t.errors().iter().map(|d| (d.code, &text[d.span.start as usize..d.span.end as usize], d.message)).collect()
}

fn codes(text: &str) -> Vec<Code> {
    errors(text).iter().map(|e| e.0).collect()
}

/// The nodes of what `f`'s body holds, as `Kind(…)`, with the text of those that hold none.
fn shape(body: &str) -> String {
    fn node(t: &Tree, text: &str, n: NodeId, out: &mut String) {
        out.push_str(&format!("{:?}", t.kind(n)));
        let kids = t.children(n);
        if kids.is_empty() {
            let s = t.span(n);
            out.push_str(&format!("`{}`", &text[s.start as usize..s.end as usize]));
            return;
        }
        out.push('(');
        for (i, &k) in kids.iter().enumerate() {
            out.push_str(if i > 0 { " " } else { "" });
            node(t, text, k, out);
        }
        out.push(')');
    }
    let text = format!("fn f() {{ {body} }}");
    let t = parse(&text).unwrap();
    assert_eq!(t.diagnostics(), [], "{text}");
    let block = t.children(t.items()[0])[1];
    let mut out = String::new();
    t.children(block).iter().for_each(|&n| node(&t, &text, n, &mut out));
    out
}

#[test]
fn an_enum_is_a_list_of_cases_with_named_parts() {
    let text = "enum Payment { Card(number: i64, bank: &Bank,), Cash }";
    let t = parse(text).unwrap();
    assert_eq!(t.diagnostics(), []);
    let expected = "\
File
  Enum
    EnumKw \"enum\"
    Ident \"Payment\"
    CaseList
      LBrace \"{\"
      CaseDef
        Ident \"Card\"
        PartList
          LParen \"(\"
          FieldDef
            Ident \"number\"
            Colon \":\"
            NameType
              Ident \"i64\"
          Comma \",\"
          FieldDef
            Ident \"bank\"
            Colon \":\"
            RefType
              Amp \"&\"
              NameType
                Ident \"Bank\"
          Comma \",\"
          RParen \")\"
      Comma \",\"
      CaseDef
        Ident \"Cash\"
      RBrace \"}\"
";
    assert_eq!(t.dump(text), expected);
    for text in ["enum E {}", "enum E { A }", "enum E { A, }", "enum E { A() }"] {
        assert_eq!(parse(text).unwrap().diagnostics(), [], "{text}");
    }
}

#[test]
fn patterns_have_a_tree_of_their_own() {
    for (pattern, tree) in [
        ("Cash", "CasePat`Cash`"),
        ("Payment.Cash", "CasePat`Payment.Cash`"),
        ("pay.LoadError.NotFound", "CasePat`pay.LoadError.NotFound`"),
        ("Card(a, _)", "CasePat(PatList(NamePat`a` AnyPat`_`))"),
        ("Card(_, Gold(level),)", "CasePat(PatList(AnyPat`_` CasePat(PatList(NamePat`level`))))"),
        ("ok(none)", "CasePat(PatList(LiteralPat`none`))"),
        ("LoadError(e)", "CasePat(PatList(NamePat`e`))"),
        ("7", "LiteralPat`7`"),
        ("(-1)", "ParenPat(LiteralPat`-1`)"),
        ("true | false", "OrPat(LiteralPat`true` LiteralPat`false`)"),
        ("Cash | Voucher(_) | C", "OrPat(CasePat`Cash` CasePat(PatList(AnyPat`_`)) CasePat`C`)"),
        ("Paid(Cash | Voucher)", "CasePat(PatList(OrPat(CasePat`Cash` CasePat`Voucher`)))"),
        ("(A | B)", "ParenPat(OrPat(CasePat`A` CasePat`B`))"),
        // For the checker to refuse: at the top of an arm a variable takes everything.
        ("cash", "NamePat`cash`"),
    ] {
        assert_eq!(shape(&format!("when x {{ {pattern} -> 1 }}")), format!("WhenExpr(NameExpr`x` ArmList(Arm({tree} Literal`1`)))"));
    }
}

/// `|` separates patterns up to the `if` or the `->`, and is the operator on bits after it and without a value.
#[test]
fn a_bar_is_a_pattern_or_an_operator_by_its_place() {
    let or = "BinExpr(NameExpr`a` NameExpr`b`)";
    assert_eq!(
        shape("when x { A | B if a | b -> a | b }"),
        format!("WhenExpr(NameExpr`x` ArmList(Arm(OrPat(CasePat`A` CasePat`B`) Guard({or}) {or})))")
    );
    assert_eq!(shape("when { a | b -> 1\n else -> a | b }"), format!("WhenExpr(ArmList(Arm({or} Literal`1`) Arm({or})))"));
}

#[test]
fn an_arm_ends_at_a_line_break_that_does_not_go_on() {
    let arms = |arms: &str| shape(&format!("when x {{ {arms} }}"));
    let one = |value: &str| format!("WhenExpr(NameExpr`x` ArmList(Arm(CasePat`A` {value})))");
    let two = |first: &str, second: &str| format!("WhenExpr(NameExpr`x` ArmList(Arm(CasePat`A` {first}) Arm({second})))");
    // What can't begin an arm goes on with the one above.
    assert_eq!(arms("A -> f\n - 1"), one("BinExpr(NameExpr`f` Literal`1`)"));
    assert_eq!(arms("A -> f\n .y"), one("FieldExpr(NameExpr`f`)"));
    assert_eq!(arms("A -> f\n .y(\n 1)\n | b"), one("BinExpr(CallExpr(FieldExpr(NameExpr`f`) ArgList(Literal`1`)) NameExpr`b`)"));
    // What can begins one.
    let paren = "ParenPat(NamePat`b`) Literal`1`";
    assert_eq!(arms("A -> f\n (b) -> 1"), two("NameExpr`f`", paren));
    assert_eq!(arms("A -> f // c\n (b) -> 1"), two("NameExpr`f`", paren));
    assert_eq!(arms("A -> f /* \n */ (b) -> 1"), two("NameExpr`f`", paren));
    assert_eq!(arms("A -> return\n B -> 1"), two("ReturnExpr`return`", "CasePat`B` Literal`1`"));
    assert_eq!(arms("A -> { f }\n (b) -> 1"), two("Block(NameExpr`f`)", paren));
    assert_eq!(arms("A -> return\n - 1\n B -> 1"), two("ReturnExpr(PrefixExpr(Literal`1`))", "CasePat`B` Literal`1`"));
    // On one line it is a call.
    assert_eq!(arms("A -> f(b)"), one("CallExpr(NameExpr`f` ArgList(NameExpr`b`))"));
    // In brackets a line break means nothing, and behind them it does again.
    assert_eq!(arms("A -> (f\n (b))"), one("ParenExpr(CallExpr(NameExpr`f` ArgList(NameExpr`b`)))"));
    assert_eq!(arms("A -> [f\n [1]]"), one("ArrayExpr(IndexExpr(NameExpr`f` Literal`1`))"));
    assert_eq!(arms("A -> g[f\n (1)]\n (b) -> 1"), two("IndexExpr(NameExpr`g` CallExpr(NameExpr`f` ArgList(Literal`1`)))", paren));
    assert_eq!(arms("A -> { f\n (1) }"), one("Block(CallExpr(NameExpr`f` ArgList(Literal`1`)))"));
    // Before the `->`, and after it.
    assert_eq!(arms("A\n ->\n f"), one("NameExpr`f`"));
    // Without a value a `{` can begin a condition.
    assert_eq!(
        shape("when { a -> f\n { b } -> 1\n else -> 2 }"),
        "WhenExpr(ArmList(Arm(NameExpr`a` NameExpr`f`) Arm(Block(NameExpr`b`) Literal`1`) Arm(Literal`2`)))"
    );
    // `else` with a `->` is the last arm's, and not that of an `if`, on whatever line it is.
    for gap in [" ", "\n"] {
        assert_eq!(arms(&format!("A -> if a {{ b }}{gap}else -> 1")), two("IfExpr(NameExpr`a` Block(NameExpr`b`))", "Literal`1`"));
        assert_eq!(arms(&format!("A -> if a {{ b }}{gap}else {{ c }}")), one("IfExpr(NameExpr`a` Block(NameExpr`b`) Block(NameExpr`c`))"));
    }
}

#[test]
fn a_condition_with_let_names_a_value() {
    let block = "Block(NameExpr`u`)";
    assert_eq!(shape("if let u = x { u } else { u }"), format!("IfExpr(LetCond(NameExpr`x`) {block} {block})"));
    assert_eq!(shape("while let mut u = &mut x { u }"), format!("WhileExpr(LetCond(RefExpr(NameExpr`x`)) {block})"));
    assert_eq!(
        shape("if a { u } else if let u = x == y { u }"),
        format!("IfExpr(NameExpr`a` {block} IfExpr(LetCond(BinExpr(NameExpr`x` NameExpr`y`)) {block}))")
    );
}

/// What people write by habit is one error, at the right place, and never `R0060` too.
#[test]
fn a_form_written_as_in_another_language_is_one_error_that_says_so() {
    let when = |arms: &str| format!("fn f() {{ let a = when x {{\n{arms}\n}}; }}\nfn g() {{}}");
    let conditions = |arms: &str| format!("fn f() {{ let a = when {{\n{arms}\n}}; }}\nfn g() {{}}");
    let body = |body: &str| format!("fn f() {{ {body} }}\nfn g() {{}}");
    for (text, at, message) in [
        (when("A => 1\nB -> 2"), "=", "an arm has `->` before its value, not `=>`"),
        (when("A if c => 1"), "=", "an arm has `->`"),
        (conditions("a < 1 => 1\nelse -> 2"), "=", "an arm has `->`"),
        (when("A -> 1\nelse => 2"), "=", "an arm has `->`"),
        (when("A -> 1,\nB -> 2"), ",", "an arm ends with its line"),
        (when("A -> 1;\nB -> 2"), ";", "an arm ends with its line"),
        (when("A -> 1, B -> 2, C -> f(1, 2)"), ",", "an arm ends with its line"),
        (when("A -> 1 B -> 2"), "B", "an arm ends with its line"),
        (when("A -> { 1 },\nB -> 2"), ",", "an arm ends with its line"),
        (when("| A -> 1\nB -> 2"), "|", "no `|` before the first pattern"),
        (when("A -> 1\n| B -> 2\nC -> 3"), "->", "a second `->` in one arm"),
        (when("A -> 1\n-1 -> 2"), "->", "a second `->` in one arm"),
        (when("-1 -> 2"), "-", "an arm can't begin with an operator"),
        (conditions("*a > 1 -> 2\nelse -> 1"), "*", "an arm can't begin with an operator"),
        (when("_ -> 1"), "_", "`else` takes what is left, not `_`"),
        (when("A -> 1\n_ -> 1"), "_", "`else` takes what is left"),
        (conditions("a -> 1\n_ -> 1"), "_", "`else` takes what is left"),
        (when("else -> 1\nA -> 1"), "A", "nothing comes after the `else`"),
        (conditions("a -> 1"), "}", "a `when` without a value needs an `else`"),
        (conditions(""), "}", "a `when` without a value needs an `else`"),
        (body("g(when { a -> 1 });"), "}", "a `when` without a value needs an `else`"),
        (when("A 1\nB -> 2"), "1", "expected `->`"),
        (when("B -> 2\nA: 1"), ":", "expected `->`"),
        (when("Payment::Cash -> 1\nB -> 2"), ":", "expected `->`"),
        (when("A\nB -> 2"), "B", "expected `->`"),
        (when("1..5 -> 1\nB -> 2"), "..", "expected `->`"),
        (when("A || B -> 1"), "||", "expected `->`"),
        (when("Card { number } -> 1\nB -> 2"), "{", "expected `->`"),
        (conditions("a if b -> 1\nelse -> 2"), "if", "expected `->`"),
        (when("-> 1\nB -> 2"), "->", "expected a pattern"),
        (when("\"a\" -> 1\nB -> 2"), "\"a\"", "expected a pattern"),
        (when("1.5 -> 1\nB -> 2"), "1.5", "expected a pattern"),
        (when("[a, b] -> 1\nB -> 2"), "[", "expected a pattern"),
        (when("&A -> 1\nB -> 2"), "&", "an arm can't begin with an operator"),
        (when("Card(number: n) -> 1"), ":", "expected a pattern"),
        (when("Card(1..5, a) -> 1"), "..", "expected a pattern"),
        (when("Card(\"a\", b) -> 1"), "\"a\"", "expected a pattern"),
        (when("Card(a b) -> 1"), "b", "expected `,`"),
        (when(") -> 1\nB -> 2"), ")", "expected a pattern"),
        (conditions("-> 1\nelse -> 2"), "->", "expected a condition"),
        (body("let a = match x { A => 1, B => { 2 } }; h();"), "match", "rok has no `match`"),
        (body("match x { A => 1, _ => fail() } h();"), "match", "rok has no `match`"),
        (body("match x.y(1) { A => 1 }"), "match", "rok has no `match`"),
        (body("match (x) { A => 1 }"), "match", "rok has no `match`"),
        (body("match &x { A => 1 }"), "match", "rok has no `match`"),
        (body("match *x { A => 1 } h();"), "match", "rok has no `match`"),
        (when("A -> match y { B => 1 }\nB -> 1"), "match", "rok has no `match`"),
        (body("if let Some(u) = x { u }"), "(", "after `if let` comes a name"),
        (body("if let (a, b) = x { u }"), "(", "after `if let` comes a name"),
        (body("if let u { u }"), "{", "after `if let` comes a name"),
        (body("while let Some(u) = x { u }"), "(", "after `if let` comes a name"),
        (body("if let u = x && u > 1 { u }"), "&&", "`if let` can't be joined"),
        (body("if a && let u = x { u }"), "let", "`if let` can't be joined"),
        (body("if let u = x || let v = y { u }"), "||", "`if let` can't be joined"),
        (body("when let u = x { A -> 1 }"), "let", "expected an expression"),
        ("enum E { A(i64) }".into(), "i64", "each part of a case has a name"),
        ("enum E { A(&[i64]), B }".into(), "&", "each part of a case has a name"),
        ("enum E { A { a: i64 }, B }".into(), "{", "expected `(`"),
        ("enum E { A; B }".into(), ";", "expected `}`"),
        ("enum E { A\n B }".into(), "B", "expected `,`"),
        ("enum { A }".into(), "{", "expected an enum name"),
        ("enum E".into(), "", "expected `{`"),
        ("enum E { A(throws), B }".into(), "throws", "each part of a case has a name"),
        ("enum E { when, B }".into(), "when", "this word is reserved"),
    ] {
        let found = errors(&text);
        // The list of an `enum` ends at the `;`, and what is behind it is no item.
        let found = if text.contains("A; B") { &found[..1] } else { &found[..] };
        assert!(matches!(found, [(_, t, m)] if *t == at && m.starts_with(message)), "{at:?}, {message:?}, but {found:?} in:\n{text}");
    }
    // Whether these give nothing is for the checker to say.
    for text in ["when { a -> g() }", "when { a -> g() } h();", "h(); when { a -> g() }", "let b = when x { A -> when { a -> g() } };"] {
        assert_eq!(codes(&body(text)), [Code::NotBuilt], "{text}");
    }
    // A name that is `match`, which is no reserved word.
    for text in ["let match = 1; g(match);", "match(x);", "match.a = match;", "let a = match\n - 1;", "let a = match - S { a: 1 }.a;"] {
        assert_eq!(codes(&body(text)), [], "{text}");
    }
    // An arm of this form may have a condition, which `else` can't.
    assert_eq!(codes(&when("_ if c -> 1\nelse -> 2")), [Code::NotBuilt]);
}

/// A form is `R0060` until it is checked, once for the outermost one, and not beside a mistake in it.
#[test]
fn a_form_that_is_only_read_is_one_error_and_can_be_formatted() {
    let one = [(Code::NotBuilt, "when")];
    let found = |body: &str| {
        let text = format!("fn f() {{ {body} }}");
        let t = parse(&text).unwrap();
        assert!(t.has_unbuilt(), "{body}");
        (t.diagnostics().is_empty(), errors(&text).iter().map(|&(c, t, _)| (c, t.to_string())).collect::<Vec<_>>())
    };
    let is = |body: &str, clean: bool, expected: &[(Code, &str)]| {
        let expected: Vec<_> = expected.iter().map(|&(c, t)| (c, t.to_string())).collect();
        assert_eq!(found(body), (clean, expected), "{body}");
    };
    is("when x { A -> 1 }", true, &one);
    is("when x { A -> when y { B -> if let a = b { a } } }", true, &one);
    is("if let a = b { when a { B -> 1 } }", true, &[(Code::NotBuilt, "let"), (Code::NotBuilt, "when")]);
    is("when x { A -> 1 } when y { A -> 1 }", true, &[one[0], one[0]]);
    // What isn't read yet in it is the same error, but can't be formatted.
    is("when x { A -> y? }", false, &one);
    is("when f\"{x}\" { A -> a..b\n B -> |c| c }", false, &one);
    is("(when x { A -> 1 })?", false, &[(Code::NotBuilt, "?")]);
    is("g(|a| when x { A -> 1 });", false, &[(Code::NotBuilt, "|")]);
    // A mistake comes first, also what is missing right behind it, and one elsewhere hides nothing.
    is("when x { A -> 1 +\n}", false, &[(Code::ExpectedExpression, "}")]);
    is("when x { A -> y?\n B -> let }", false, &[(Code::ExpectedExpression, "let")]);
    is("when x { A -> 1", false, &[(Code::MissingClose, "")]);
    is("let = 1; when x { A -> 1 }", false, &[(Code::ExpectedName, "="), one[0]]);
    // One in a comment is about no code.
    is("when x { A -> 1 /* \u{2066} */ }", false, &[one[0], (Code::TextDirection, "\u{2066}")]);
    let item = "enum E { A }";
    assert_eq!(errors(item).iter().map(|e| (e.0, e.1)).collect::<Vec<_>>(), [(Code::NotBuilt, "enum")]);
    // Without one there is nothing to add.
    let t = parse("struct S { a: i64 }").unwrap();
    assert!(!t.has_unbuilt() && t.errors().is_empty());
}

/// `enum` ends whatever is open before it and starts a piece of a file, as `fn` and `struct` do.
#[test]
fn an_enum_starts_an_item_wherever_it_stands() {
    let kinds = |text: &str| {
        let t = parse(text).unwrap();
        t.items().iter().map(|&n| t.kind(n)).collect::<Vec<_>>()
    };
    for open in [
        "fn f() {",
        "fn f() { g(",
        "fn f() { when x {",
        "fn f() { when x { A ->",
        "fn f() { let",
        "struct S {",
        "enum F {",
        "enum F { A(",
        "x",
    ] {
        let text = format!("{open}\nenum E {{ A }}\nfn g() {{}}");
        let found = kinds(&text);
        assert_eq!(found[1..], [Kind::Enum, Kind::Fn], "{text}");
        assert_eq!(codes(&text).last(), Some(&Code::NotBuilt), "{text}");
    }
    for word in ["pub", "view", "pub view"] {
        assert_eq!(kinds(&format!("{word}\nenum E {{ A }}\nfn g() {{}}")), [Kind::Error, Kind::Fn]);
        codes(&format!("fn f() {{}}\n{word}\nenum E {{ A }}\nfn g() {{}}"));
    }
}

/// An `fn` in an arm, and an arm that comes to begin a line or no longer does, by an edit.
#[test]
fn an_edit_around_an_arm_gives_the_tree_of_a_full_parse() {
    let same = |old: &str, new: &str| {
        let mut t = parse(old).unwrap();
        t.update(old, new).unwrap();
        assert!(t == parse(new).unwrap(), "from {old:?}\nto {new:?}");
    };
    let text = "enum E { A(a: i64), B }\nfn f() {\n    when x {\n        A(a) if a -> fn (b)\n        B -> match y { fn (c) => 1 }\n\
                enum\n        (c) -> { 1 },\n        | fn(d) => 2\n    }\n}\nenum F { fn(a), A }\nstruct S { a: b }\n";
    for at in 0..=text.len() {
        let (before, after) = text.split_at(at);
        for new in ["fn", "\nfn (", "\nenum ", "\n", "->", "{", "}", "|", "when {", "/*", "\"", ",", "(", "else ->"] {
            let new = format!("{before}{new}{after}");
            same(text, &new);
            same(&new, text);
        }
        for n in 1..=6.min(after.len()) {
            same(text, &format!("{before}{}", &after[n..]));
        }
        same(text, before);
        same(before, text);
        errors(before);
        errors(after);
    }
}

#[test]
fn nesting_and_length_are_bounded() {
    for (open, close) in [("when x { A -> ", "}"), ("when { a -> 1\n else -> ", "}"), ("when (", ") { }")] {
        let text = format!("fn f() {{ {}1{} }}", open.repeat(5000), close.repeat(5000));
        let t = parse(&text).unwrap();
        t.check().unwrap();
        assert!(t.diagnostics().iter().any(|d| d.code == Code::TooDeep), "{open}");
    }
    let deep = |n: usize| format!("fn f() {{ when x {{ {}A{} -> 1 }} }}", "(".repeat(n), ")".repeat(n));
    assert_eq!(parse(&deep(200)).unwrap().diagnostics(), []);
    assert_ne!(parse(&deep(300)).unwrap().diagnostics(), []);
    // As many as one likes side by side.
    let arms = "A | B(_) -> 1\n".repeat(50_000);
    assert_eq!(parse(&format!("fn f() {{ when x {{ {arms} }} }}")).unwrap().diagnostics(), []);
    let many = format!("fn f() {{ when x {{ {}A -> 1 }} }}", "A | ".repeat(100_000));
    assert_eq!(parse(&many).unwrap().diagnostics(), []);
}

#[test]
fn a_generated_program_with_cases_parses_clean_and_prints_back() {
    let mut seen = [0usize; 6];
    for seed in 0..2000 {
        let text = cases(seed, seed % 2 == 0);
        let t = parse(&text).unwrap();
        t.check().unwrap();
        assert_eq!(t.diagnostics(), [], "seed {seed}:\n{text}");
        assert_eq!(t.print(&text), text);
        let kinds = [Kind::Enum, Kind::WhenExpr, Kind::Guard, Kind::OrPat, Kind::LetCond, Kind::PatList];
        for (n, k) in seen.iter_mut().zip(kinds) {
            *n = n.saturating_add(t.nodes.iter().filter(|n| n.kind == k).count());
        }
    }
    assert!(seen.iter().all(|&n| n > 100), "{seen:?}");
}

/// A mistake never goes without an error, and what is read of a form doesn't depend on the space between the tokens but
/// for the line that an arm begins.
#[test]
fn only_the_lines_that_arms_begin_matter() {
    let mut rng = Rng(0x0A12);
    let mut arms = 0usize;
    for seed in 0..2000 {
        let text = cases(seed, false);
        let t = parse(&text).unwrap();
        let gaps = gaps(&text, &t);
        let mut other = String::new();
        for (i, gap) in gaps.iter().enumerate() {
            other.push_str(match gap {
                Gap::Any => rng.pick(&[" ", "\n", "  ", " /* c */ ", " // c\n"]),
                Gap::Line => rng.pick(&["\n", " // c\n", "\r\n\n"]),
                Gap::NoLine => rng.pick(&[" ", " /* c */ "]),
            });
            other.push_str(t.token_text(&text, i));
            arms = arms.saturating_add(usize::from(*gap == Gap::Line));
        }
        let o = parse(&other).unwrap();
        assert_eq!(o.diagnostics(), [], "from:\n{text}\nto:\n{other}");
        assert!(o.nodes == t.nodes, "from:\n{text}\nto:\n{other}");
    }
    assert!(arms > 500, "{arms}");
}

#[test]
fn a_damaged_program_with_cases_keeps_its_shape_and_has_an_error_for_each_mistake() {
    let mut rng = Rng(0x00DA_3A6F);
    for seed in 0..8000 {
        let text = damaged_cases(seed, &mut rng);
        let t = parse(&text).unwrap();
        t.check().unwrap();
        assert_eq!(t.print(&text), text);
        assert!(!t.nodes.iter().any(|n| n.kind == Kind::Error) || !t.diagnostics().is_empty(), "{text:?}");
        assert_eq!(t.has_unbuilt(), t.errors().iter().any(|d| d.code == Code::NotBuilt) || t.nodes.iter().any(|n| n.kind.is_unchecked()));
        assert!(!t.has_unbuilt() || !t.errors().is_empty(), "a form without an error: {text:?}");
        assert!(t.errors().is_sorted_by_key(|d| d.span.start), "{text:?}");
    }
}
