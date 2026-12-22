use super::spacing::{PUNCTUATION, WORDS, flat_space, word};
use super::*;

/// Formats `input`, checks it gives `expected` and that formatting that again changes nothing.
fn check(input: &str, expected: &str) {
    let out = format(input).unwrap();
    assert_eq!(out, expected, "\n{out}");
    assert_eq!(format(&out).unwrap(), out, "not a fixed point");
}

#[test]
fn statements_go_one_per_line_and_blocks_open_on_their_line() {
    check(
        "fn fib(n:i64)->i64{if n<2{return n;}fib(n-1)+fib(n-2)}",
        "fn fib(n: i64) -> i64 {\n    if n < 2 {\n        return n;\n    }\n    fib(n - 1) + fib(n - 2)\n}\n",
    );
    check(
        "fn f() -> i64 { if a { 1 } else if b { 2 } else { 3 } }",
        "fn f() -> i64 {\n    if a {\n        1\n    } else if b {\n        2\n    } else {\n        3\n    }\n}\n",
    );
    check(
        "fn f(xs:&[i64],out:&mut i64){let mut i=0;while i<3{*out+=xs[i];i+=1;}loop{break;};let v=loop{break 7};}",
        "fn f(xs: &[i64], out: &mut i64) {\n    let mut i = 0;\n    while i < 3 {\n        *out += xs[i];\n        i += 1;\n    }\n    \
         loop {\n        break;\n    };\n    let v = loop {\n        break 7\n    };\n}\n",
    );
}

#[test]
fn items_are_one_blank_line_apart_and_fields_one_per_line() {
    check(
        "struct P{x:i64,y:[u64;4]}\n\n\n\nstruct E{}\nfn f(){}fn g(){let a=[0;8];let b=[];}",
        "struct P {\n    x: i64,\n    y: [u64; 4],\n}\n\nstruct E {}\n\nfn f() {}\n\nfn g() {\n    let a = [0; 8];\n    let b = [];\n}\n",
    );
}

#[test]
fn blank_lines_collapse_to_one_and_never_open_or_close_a_block() {
    check("fn f() {\n\n    let a = 1;\n\n\n    let b = 2;\n\n}", "fn f() {\n    let a = 1;\n\n    let b = 2;\n}\n");
}

#[test]
fn a_list_that_fits_is_one_line_without_a_trailing_comma() {
    check(
        "fn f() { g(1, 2,); let p = P{x:1,y:2,}; let a = [ 1,2 ]; let e = E{}; }",
        "fn f() {\n    g(1, 2);\n    let p = P { x: 1, y: 2 };\n    let a = [1, 2];\n    let e = E {};\n}\n",
    );
}

#[test]
fn a_list_past_the_width_is_one_element_a_line_with_a_trailing_comma() {
    let long = |c: char| c.to_string().repeat(24);
    let (a, b, c, d) = (long('a'), long('b'), long('c'), long('d'));
    // 4 + 5 + 4 * 24 + 3 * 2 + 2 = 113 columns flat.
    check(
        &format!("fn f() {{ call({a}, {b}, {c}, {d}); }}"),
        &format!("fn f() {{\n    call(\n        {a},\n        {b},\n        {c},\n        {d},\n    );\n}}\n"),
    );
    // The outer list breaks; the inner ones fit on their lines.
    check(
        &format!("fn f() {{ call(g({a}, {b}), h({c}, {d})); }}"),
        &format!("fn f() {{\n    call(\n        g({a}, {b}),\n        h({c}, {d}),\n    );\n}}\n"),
    );
    // Exactly the width fits.
    let name = "x".repeat(WIDTH - "    f();".len());
    check(&format!("fn f() {{ f({name}); }}"), &format!("fn f() {{\n    f({name});\n}}\n"));
    let name = "x".repeat(WIDTH + 1 - "    f();".len());
    check(&format!("fn f() {{ f({name}); }}"), &format!("fn f() {{\n    f(\n        {name},\n    );\n}}\n"));
    // A list with a block in it is broken: the block takes lines.
    check(
        "fn f() { g(if a { h(); 1 } else { 2 }); }",
        "fn f() {\n    g(\n        if a {\n            h();\n            1\n        } else {\n            2\n        },\n    );\n}\n",
    );
}

#[test]
fn an_expression_too_wide_breaks_before_its_operators() {
    let (a, b, c) = ("a".repeat(45), "b".repeat(45), "c".repeat(45));
    check(
        &format!("fn f() {{ let x = {a} + {b} * 2 - {c}; }}"),
        &format!("fn f() {{\n    let x = {a}\n        + {b} * 2\n        - {c};\n}}\n"),
    );
    // An inner operator breaks only if its own part doesn't fit, one level deeper.
    check(
        &format!("fn f() {{ let x = 1 + {a} * {b} * {c}; }}"),
        &format!("fn f() {{\n    let x = 1\n        + {a}\n            * {b}\n            * {c};\n}}\n"),
    );
    // The `{` after a condition of several lines is on its own.
    check(
        &format!("fn f() {{ while {a} && g({b}) && {c} {{ h(); }} }}"),
        &format!("fn f() {{\n    while {a}\n        && g({b})\n        && {c}\n    {{\n        h();\n    }}\n}}\n"),
    );
    // A value that fits on the next line goes there whole.
    check(&format!("fn f() {{ let {a} = {b} + 1; }}"), &format!("fn f() {{\n    let {a} =\n        {b} + 1;\n}}\n"));
    check(&format!("fn f() {{ {a} = g({b}, 1); }}"), &format!("fn f() {{\n    {a} =\n        g({b}, 1);\n}}\n"));
    // Exactly the width, with the `;`.
    let d = "d".repeat(WIDTH - 4 - 45 - " + ;".len());
    check(&format!("fn f() {{ {a}\n+ {d}; }}"), &format!("fn f() {{\n    {a} + {d};\n}}\n"));
    check(&format!("fn f() {{ {a} + {d}d; }}"), &format!("fn f() {{\n    {a}\n        + {d}d;\n}}\n"));
}

#[test]
fn a_method_chain_too_wide_breaks_before_its_dots() {
    let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
    check(
        &format!("fn f() {{ xy.zw.{a}(1).{b}().{c}; }}"),
        &format!("fn f() {{\n    xy.zw\n        .{a}(1)\n        .{b}()\n        .{c};\n}}\n"),
    );
    // With one `.`, the list breaks if it can.
    check(
        &format!("fn f() {{ x.g({a}, {b}, {c}); }}"),
        &format!("fn f() {{\n    x.g(\n        {a},\n        {b},\n        {c},\n    );\n}}\n"),
    );
    check(&format!("fn f() {{ {a}{b}.{c}(); }}"), &format!("fn f() {{\n    {a}{b}\n        .{c}();\n}}\n"));
}

#[test]
fn a_short_if_used_as_a_value_is_one_line() {
    check(
        "fn f() -> i64 { let x = if a { 1 } else { 2 }; g(x, if a {\n1\n} else {\n2\n}); if a { 1 } else { 2 } }",
        "fn f() -> i64 {\n    let x = if a { 1 } else { 2 };\n    g(x, if a { 1 } else { 2 });\n    if a {\n        1\n    } else {\n        \
         2\n    }\n}\n",
    );
    // Not with a statement, an `else if` or an `if` inside.
    check(
        "fn f() { let x = if a { 1 } else if b { 2 } else { 3 }; }",
        "fn f() {\n    let x = if a {\n        1\n    } else if b {\n        2\n    } else {\n        3\n    };\n}\n",
    );
    let (a, b) = ("a".repeat(50), "b".repeat(50));
    check(
        &format!("fn f() {{ let x = if c {{ {a} }} else {{ {b} }}; }}"),
        &format!("fn f() {{\n    let x = if c {{\n        {a}\n    }} else {{\n        {b}\n    }};\n}}\n"),
    );
}

#[test]
fn a_list_of_short_values_fills_its_lines_and_a_matrix_keeps_its_rows() {
    let row = |n: usize| vec!["1000"; n].join(", ");
    // 8 columns of indentation and 6 for each number: 15 on a line, and the last without a space.
    check(
        &format!("fn f() {{ let t = [{}]; }}", row(40)),
        &format!("fn f() {{\n    let t = [\n        {},\n        {},\n        {},\n    ];\n}}\n", row(15), row(15), row(10)),
    );
    check(
        &format!("fn f() {{ let m = [[{}], [{}], [1]]; }}", row(9), row(9)),
        &format!("fn f() {{\n    let m = [\n        [{}],\n        [{}],\n        [1],\n    ];\n}}\n", row(9), row(9)),
    );
    // A longer element, and it is one a line: past 26 columns for a literal, 10 for a name.
    for (short, long) in [
        ("-9_223_372_036_854_775_808", "123456789012345678901234567"),
        ("0xff_ff_ff_ff_ff_ff_ff_ff", "0xff_ff_ff_ff_ff_ff_ff_ffu64"),
        ("ten_column", "eleven_cols"),
    ] {
        let list = |last: &str| format(&format!("fn f() {{ let t = [{}, {last}]; }}", row(20))).unwrap();
        assert_eq!(list(short).lines().count(), 6, "{}", list(short));
        assert_eq!(list(long).lines().count(), 25, "{}", list(long));
    }
}

#[test]
fn a_comment_splits_a_filled_list_into_runs() {
    let row = |n: usize| vec!["1000"; n].join(", ");
    // The rows of a table stay, however long the lines in them were.
    check(
        "fn f() { let m = [1,\n2, 3, // first\n4, 5,\n6 // second\n]; }",
        "fn f() {\n    let m = [\n        1, 2, 3, // first\n        4, 5, 6, // second\n    ];\n}\n",
    );
    check(
        &format!("fn f() {{ let m = [// head\n{}, // one\n// two\n\n// three\n1, 2 /* a */, 3, /* end */\n4]; }}", row(16)),
        &format!(
            "fn f() {{\n    let m = [ // head\n        {},\n        1000, // one\n        // two\n\n        // three\n        \
             1, 2 /* a */, 3, /* end */\n        4,\n    ];\n}}\n",
            row(15)
        ),
    );
    // An element with a label starts a line.
    check(
        &format!("fn f() {{ let m = [/* 0 */ {}, /* 1 */ 2, 3]; }}", row(16)),
        &format!("fn f() {{\n    let m = [\n        /* 0 */ {},\n        1000, 1000,\n        /* 1 */ 2, 3,\n    ];\n}}\n", row(14)),
    );
    // A comment before the comma counts toward the line.
    check(
        &format!("fn f() {{ let m = [{}, 1 /* {} */, 2]; }}", row(14), "c".repeat(20)),
        &format!("fn f() {{\n    let m = [\n        {},\n        1 /* {} */, 2,\n    ];\n}}\n", row(14), "c".repeat(20)),
    );
}

#[test]
fn a_label_goes_with_its_element() {
    // On one line, wherever the breaks were.
    for gap in [" ", "\n", "\n\n    "] {
        check(
            &format!("fn f() {{ g({gap}/* title */ a,{gap}/* bold */ true); }}"),
            "fn f() {\n    g(/* title */ a, /* bold */ true);\n}\n",
        );
    }
    let (a, b) = ("a".repeat(45), "b".repeat(45));
    for gap in [" ", "\n", "\n\n    "] {
        let blank = if gap.len() > 2 { "\n" } else { "" };
        check(
            &format!("fn f() {{ g( /* title */ {a},{gap}/* bold */ /* x */ true, {b} /* last */); }}"),
            &format!(
                "fn f() {{\n    g(\n        /* title */ {a},\n{blank}        /* bold */ /* x */ true,\n        {b} /* last */,\n    );\n}}\n"
            ),
        );
    }
    // With nothing after it on its line, it stays with what comes before, and the list is broken.
    check(
        "fn f() { g( /* open */\na, /* a */\nb /* b */\n); }",
        "fn f() {\n    g(/* open */\n        a, /* a */\n        b /* b */,\n    );\n}\n",
    );
    // One of several lines goes above the element, and what is before it stays.
    check(
        "fn f() { g(a, /* a */ /* x\ny */ /* b */ b); }",
        "fn f() {\n    g(\n        a, /* a */\n        /* x\ny */\n        /* b */ b,\n    );\n}\n",
    );
    // Statements, fields and items too.
    check(
        "/* f */ fn f() { /* why */ let x = 1; /* y */ let y = 2; /* end */ }",
        "/* f */ fn f() {\n    /* why */ let x = 1;\n    /* y */ let y = 2; /* end */\n}\n",
    );
    check("struct P { /* x */ x: i64, /* y */\ny: i64 }", "struct P {\n    /* x */ x: i64, /* y */\n    y: i64,\n}\n");
    check("fn f() {}\n\n\n/* a\nb */ fn g() {}", "fn f() {}\n\n/* a\nb */\nfn g() {}\n");
}

#[test]
fn a_label_that_starts_a_line_in_an_expression_keeps_its_code() {
    for (code, broken) in [
        ("(\n/* c */ a)", "(\n        /* c */ a)"),
        ("a[\n/* c */ 1]", "a[\n        /* c */ 1]"),
        ("[a;\n/* c */ 4]", "[a;\n        /* c */ 4]"),
        ("a\n/* c */ + b", "a\n        /* c */ + b"),
        ("a\n\n/* c */ /* d */ + b\n/* e */ - c", "a\n\n        /* c */ /* d */ + b\n        /* e */ - c"),
        ("a\n/* c */ .b", "a\n        /* c */ .b"),
        ("\n/* c */ a", "\n        /* c */ a"),
        ("-\n/* c */ a", "-\n        /* c */ a"),
        // One of several lines, and one with nothing after it on its line, stay above it.
        ("a\n/* c\nd */ /* e */ + b", "a\n        /* c\nd */\n        /* e */ + b"),
        ("a\n/* c */\n+ b", "a\n        /* c */\n        + b"),
    ] {
        let space = if broken.starts_with('\n') { "" } else { " " };
        check(&format!("fn f() {{ let x ={space}{code}; }}"), &format!("fn f() {{\n    let x ={space}{broken};\n}}\n"));
    }
    // What was after code on its line stays there.
    check("fn f() { let x = a /* c */ + b; }", "fn f() {\n    let x = a /* c */ + b;\n}\n");
    check(
        "fn f() { if a\n/* c */ { b; }\n/* d */ else { c; } }",
        "fn f() {\n    if a\n    /* c */ {\n        b;\n    }\n    /* d */ else {\n        c;\n    }\n}\n",
    );
    // The value is a level deeper than its `let`, and so is what it is broken into.
    let (a, b) = ("a".repeat(45), "b".repeat(45));
    check(
        &format!("fn f() {{ let x =\n/* c */ {a} + {b}; }}"),
        &format!("fn f() {{\n    let x =\n        /* c */ {a}\n            + {b};\n}}\n"),
    );
}

#[test]
fn the_line_after_a_comment_in_an_expression_is_one_level_deeper() {
    check("fn f() { let x = a // one\n + b; }", "fn f() {\n    let x = a // one\n        + b;\n}\n");
    check("fn f() { let x = // one\n a; }", "fn f() {\n    let x = // one\n        a;\n}\n");
    check("fn f() { return // one\n a; }", "fn f() {\n    return // one\n        a;\n}\n");
    check("fn f() { if a // one\n { b; } }", "fn f() {\n    if a // one\n    {\n        b;\n    }\n}\n");
}

#[test]
fn comments_keep_their_bytes() {
    check("fn f() {} // nb\u{a0}\u{3000} \t\r\n", "fn f() {} // nb\u{a0}\u{3000}\n");
    check("/* x  \r\n\t y\u{a0}\n \r */", "/* x  \n\t y\u{a0}\n \r */\n");
}

#[test]
fn a_comment_before_a_close_takes_a_column_less() {
    let name = "x".repeat(WIDTH - "    g( /* c */);".len());
    check(&format!("fn f() {{ g({name} /* c */); }}"), &format!("fn f() {{\n    g({name} /* c */);\n}}\n"));
    check(&format!("fn f() {{ g({name}x /* c */); }}"), &format!("fn f() {{\n    g(\n        {name}x /* c */,\n    );\n}}\n"));
}

/// Found by the property tests: past a list's close, the comma of the broken list around it is
/// printed, whether the text had it or not.
#[test]
fn the_comma_after_a_list_counts_toward_its_line() {
    let name = "x".repeat(WIDTH - "        []".len());
    let broken = format!("fn f() {{\n    g( // c\n        [\n            {name},\n        ],\n    );\n}}\n");
    check(&format!("fn f() {{ g( // c\n [{name}],); }}"), &broken);
    check(&format!("fn f() {{ g( // c\n [{name}]); }}"), &broken);
}

#[test]
fn comments_keep_their_place() {
    check(
        "// lead\nfn f() { // after the brace\n    let a = 1; /* inline */ let b = 2;\n        // own line\n\n\n    // after a blank\n    g(a, /* c */ b);\n} // end\n// tail\n",
        "// lead\nfn f() { // after the brace\n    let a = 1;\n    /* inline */ let b = 2;\n    // own line\n\n    // after a blank\n    g(a, /* c */ b);\n} // end\n// tail\n",
    );
    // Before a comma or a semicolon a block comment stays; a line comment goes after it and breaks its list.
    check("fn f() { g(a /* c */, b) /* d */; }", "fn f() {\n    g(a /* c */, b) /* d */;\n}\n");
    check("fn f() { g(a, // c\n b); }", "fn f() {\n    g(\n        a, // c\n        b,\n    );\n}\n");
    check("fn f() { g(a // c\n); }", "fn f() {\n    g(\n        a, // c\n    );\n}\n");
    // In an empty block, and at the end of a line, trailing spaces of a line comment go.
    check("fn f() {\n// inside\n}", "fn f() {\n    // inside\n}\n");
    check("fn f() { /* c */ }", "fn f() { /* c */ }\n");
    check("fn f() {} // c   \r\n", "fn f() {} // c\n");
    check("fn f() { g(a, /* é */ b); } // ü", "fn f() {\n    g(a, /* é */ b);\n} // ü\n");
    // Before an item: one blank line before the comment, the blank after it kept.
    check("fn f() {}\n// g\nfn g() {}\n/* h */\n\nfn h() {}", "fn f() {}\n\n// g\nfn g() {}\n\n/* h */\n\nfn h() {}\n");
}

#[test]
fn tokens_never_glue() {
    check(
        "fn f() { let a = & &x; let b = t.0 .1; let c = - -x; let d = &&x; }",
        "fn f() {\n    let a = & &x;\n    let b = t.0 .1;\n    let c = - -x;\n    let d = &&x;\n}\n",
    );
    // On a line that is otherwise right, and would be copied.
    check("fn f() {\n    let b = t.0  .1;\n}\n", "fn f() {\n    let b = t.0 .1;\n}\n");
}

#[test]
fn spaces_after_a_comment_go_where_all_else_is_right() {
    for end in ["  ", "\t", "\r"] {
        check(&format!("fn f() {{\n    // c{end}\n    a;\n}}\n"), "fn f() {\n    // c\n    a;\n}\n");
        check(&format!("fn f() {{}}\n\n// c{end}\nfn g() {{}}\n"), "fn f() {}\n\n// c\nfn g() {}\n");
    }
}

#[test]
fn a_byte_order_mark_at_the_start_is_removed() {
    check("\u{FEFF}", "");
    check("\u{FEFF}fn f() {}\n", "fn f() {}\n");
    check("\u{FEFF}\n// c\nfn f(){}", "// c\nfn f() {}\n");
    check("\u{FEFF}/* c */ fn f() {}\n", "/* c */ fn f() {}\n");
    // A text long enough to be cut for several threads.
    let long = "fn f() {}\n\n".repeat(MIN_PIECE) + "fn g() {}\n";
    for threads in [1, 2, 8] {
        let out = format_on(&format!("\u{FEFF}{long}"), NonZeroUsize::new(threads).unwrap()).unwrap();
        assert!(out == long, "on {threads} threads");
    }
    // Anywhere else it is an error.
    assert!(format("\u{FEFF}\u{FEFF}fn f() {}").is_err());
    assert!(format("fn f() {}\u{FEFF}").is_err());
}

#[test]
fn empty_and_comment_only_files() {
    check("", "");
    check(" \n\n\t", "");
    check("// c", "// c\n");
    check("\n\n/* a */\n\n\n// b\n\n", "/* a */\n\n// b\n");
    check("fn f() {\r\n}\r\n", "fn f() {}\n");
}

#[test]
fn a_file_with_syntax_errors_is_not_formatted() {
    for text in ["fn f( {", "fn f() { let = 1; }", "struct", "fn f() { /* open", "fn f() { é }"] {
        assert!(matches!(format(text), Err(Error::Syntax { errors, omitted: 0 }) if !errors.is_empty()), "{text:?}");
    }
}

#[test]
fn the_examples_in_the_document_are_formatted() {
    let doc = include_str!("../../docs/fmt.md");
    let mut examples = 0;
    for block in doc.split("```rok\n").skip(1) {
        let code = block.split("```").next().unwrap().trim_end_matches(' ');
        // In a list item the block is indented by two.
        let margin = code.len() - code.trim_start().len();
        let code = code.lines().map(|l| l.get(margin..).unwrap_or_default()).collect::<Vec<_>>().join("\n") + "\n";
        assert_eq!(format(&code).unwrap(), code);
        examples += 1;
    }
    assert_eq!(examples, 6);
}

#[test]
fn the_fixture_is_formatted() {
    for text in [include_str!("../../tests/fixtures/subset.rok"), include_str!("../../tests/fixtures/hello.rok")] {
        assert_eq!(format(text).unwrap(), text);
    }
}

/// A new kind of token needs a place in `PUNCTUATION` or `WORDS` (and there in `word`).
#[test]
fn every_kind_of_token_is_in_the_spacing_table() {
    let tokens = syntax::lex(&format!("{PUNCTUATION} {WORDS}")).unwrap();
    let kinds: Vec<Kind> = (0..tokens.len()).map(|t| tokens.kind(t)).collect();
    // Tokens are the kinds from `Ident` to `Eof`. One has no name here if it is missing, so name the
    // one declared before it.
    let mut before = Kind::BlockComment;
    for n in Kind::Ident as u8..=Kind::Eof as u8 {
        if n == Kind::ErrorToken as u8 {
            continue;
        }
        let found = kinds.iter().find(|&&k| k as u8 == n);
        before = *found.unwrap_or_else(|| panic!("the token kind declared after {before:?} is not in the table"));
    }
    for (words, text) in [(true, WORDS), (false, PUNCTUATION)] {
        let tokens = syntax::lex(text).unwrap();
        for t in 0..tokens.len().saturating_sub(1) {
            assert_eq!(word(tokens.kind(t)), words, "{:?}", tokens.kind(t));
        }
    }
    assert!((Kind::Eof as u8) < 128, "`slot` has seven bits for a kind");
}

/// So a file with forms that the parser doesn't read yet can't lose a token here once it does.
#[test]
fn no_two_tokens_become_others() {
    let text = format!("{PUNCTUATION} {WORDS}");
    let tokens = syntax::lex(&text).unwrap();
    let all: Vec<(Kind, &str)> =
        (0..tokens.len() - 1).map(|t| (tokens.kind(t), &text[tokens.span(t).start as usize..tokens.span(t).end as usize])).collect();
    let part = |k: Kind| matches!(k, Kind::FStrStart | Kind::FStrMid | Kind::FStrEnd);
    for &(p, pt) in all.iter().filter(|(p, _)| !part(*p)) {
        for &(k, kt) in &all {
            let space = if flat_space(p, pt, k, kt, false) { " " } else { "" };
            if part(k) && matches!(p, Kind::LBrace | Kind::RBrace) {
                continue;
            }
            // The end of a string is one after a value only.
            let line = if part(k) { format!("f\"{{x {pt}{space}}}\"") } else { format!("{pt}{space}{kt}") };
            let read = syntax::lex(&line).unwrap();
            let first = if part(k) { 2 } else { 0 };
            assert_eq!((read.kind(first), read.kind(first + 1)), (p, if part(k) { Kind::FStrEnd } else { k }), "{line}");
        }
    }
    for &(k, kt) in all.iter().filter(|(k, _)| !part(*k) && *k != Kind::RBrace) {
        let space = if flat_space(Kind::FStrStart, "f\"{", k, kt, false) { " " } else { "" };
        let read = syntax::lex(&format!("f\"{{{space}{kt}")).unwrap();
        assert_eq!((read.kind(0), read.kind(1)), (Kind::FStrStart, k), "{kt}");
    }
}

#[test]
fn strings_are_spaced_as_words_and_keep_their_text() {
    check(
        "fn main(){print( \"Hello, world!\" );let s=\"a  // b   /* c \\\" \"  ;g(\"//\",\"{ fn\" , [ \"é\" ]);if s==\"a\"{return\"b\"}}",
        "fn main() {\n    print(\"Hello, world!\");\n    let s = \"a  // b   /* c \\\" \";\n    g(\"//\", \"{ fn\", [\"é\"]);\n    \
         if s == \"a\" {\n        return \"b\"\n    }\n}\n",
    );
}

#[test]
fn a_string_is_as_wide_as_its_characters() {
    // `    g("…", b);` is 100 columns with 87 characters in the string, whatever their bytes.
    for c in ["a", "é", "😀"] {
        let (fits, wide) = (c.repeat(87), c.repeat(88));
        check(&format!("fn f() {{ g(\"{fits}\", b); }}"), &format!("fn f() {{\n    g(\"{fits}\", b);\n}}\n"));
        check(
            &format!("fn f() {{\n    g(\"{wide}\", b);\n}}\n"),
            &format!("fn f() {{\n    g(\n        \"{wide}\",\n        b,\n    );\n}}\n"),
        );
    }
}

#[test]
fn slashes_in_a_string_are_no_comment() {
    // A list of short strings is filled, whether or not they look like comments.
    let list = |s: &str| format(&format!("fn f() {{ let a = [{}]; }}", vec![s; 40].join(", "))).unwrap();
    assert_eq!(list("\"//\""), list("\"ab\"").replace("ab", "//"));
    assert_eq!(list("\"/*\"").lines().count(), 7);
    // A comment after one is still found, and a quote in a comment starts no string.
    check("fn f() { g(\"//\" /* \" */, \"/*\"); // \"\n }", "fn f() {\n    g(\"//\" /* \" */, \"/*\"); // \"\n}\n");
    // What follows the string has no space before it: exactly 100 columns.
    let name = "a".repeat(87);
    check(&format!("fn f() {{ g(\"//\").{name}; }}"), &format!("fn f() {{\n    g(\"//\").{name};\n}}\n"));
}

#[test]
fn an_enum_has_a_case_a_line() {
    check(
        "enum  E{A,B( x:i64,y : &[u64],),C()}enum F{}enum G { // c\nA // d\n}",
        "enum E {\n    A,\n    B(x: i64, y: &[u64]),\n    C(),\n}\n\nenum F {}\n\nenum G { // c\n    A, // d\n}\n",
    );
    let long = |c: char| c.to_string().repeat(40);
    let (a, b) = (long('a'), long('b'));
    check(
        &format!("enum E {{ Case({a}: i64, {b}: i64) }}"),
        &format!("enum E {{\n    Case(\n        {a}: i64,\n        {b}: i64,\n    ),\n}}\n"),
    );
}

#[test]
fn a_when_has_an_arm_a_line() {
    check(
        "fn f(){let a=when p{Card( n,_ )if n==( - 1 )->0\n\n\n// c\n( - 1 )|none->{g()} // d\nx . Cash->b else->2};when{a->b\n(c)->d}}",
        "fn f() {\n    let a = when p {\n        Card(n, _) if n == (-1) -> 0\n\n        // c\n        (-1) | none -> {\n            g()\n        } // d\n        \
         x.Cash -> b\n        else -> 2\n    };\n    when {\n        a -> b\n        (c) -> d\n    }\n}\n",
    );
    check("fn f() { when x {} }", "fn f() {\n    when x {}\n}\n");
    check("fn f() { if let mut a=&mut b.c{a} }", "fn f() {\n    if let mut a = &mut b.c {\n        a\n    }\n}\n");
}

/// What may be on the next line in an arm is, and what would end the arm there isn't.
#[test]
fn a_long_arm_breaks_where_it_goes_on() {
    let long = |c: char| c.to_string().repeat(40);
    let (a, b, c) = (long('a'), long('b'), long('c'));
    let arm = |input: &str, expected: &str| {
        check(&format!("fn f() {{ when x {{ {input} }} }}"), &format!("fn f() {{\n    when x {{\n        {expected}\n    }}\n}}\n"));
    };
    arm(&format!("A({a}) | B({b}) | C -> 1"), &format!("A({a}) | B({b})\n            | C -> 1"));
    arm(&format!("A({a}) if {b} && y -> 1"), &format!("A({a})\n            if {b} && y -> 1"));
    arm(&format!("A({a}) -> g({b}, y)"), &format!("A({a}) ->\n            g({b}, y)"));
    arm(&format!("A({a}) if {b} && y -> {{ 1 }}"), &format!("A({a})\n            if {b} && y ->\n        {{\n            1\n        }}"));
    // Behind a `return` its `{` can't stand apart.
    arm(
        &format!("A({a}) if {b} && y -> return {{ {c} }}"),
        &format!("A({a})\n            if {b} && y -> return {{\n            {c}\n        }}"),
    );
}
