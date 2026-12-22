//! Property tests over the generated programs of `testgen`: formatting is a fixed point, keeps every
//! token but a list's trailing comma and every comment, and leaves a file with errors alone.
#![expect(clippy::arithmetic_side_effects, reason = "test code on small numbers")]

use std::collections::HashSet;

use super::exprs::level;
use super::print::INDENT;
use super::*;
use crate::query::{ContentHash, Db, FileId, QueryKind};
use crate::testgen::{Gap, PIECES, Rng, cases as with_cases, damaged, damaged_cases, gaps, program};

/// 1,000 cases a test, or `ROK_FMT_CASES`: a long run by hand.
fn cases() -> u64 {
    std::env::var("ROK_FMT_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(1000)
}

/// The tokens but `Eof` and a list's trailing comma, which the formatter may add or drop.
fn tokens(text: &str) -> Vec<(Kind, &str)> {
    let tree = syntax::parse(text).unwrap();
    let ts = tree.tokens();
    (0..ts.len())
        .filter(|&t| {
            let next = ts.kind(t.saturating_add(1));
            ts.kind(t) != Kind::Eof && !(ts.kind(t) == Kind::Comma && matches!(next, Kind::RParen | Kind::RBracket | Kind::RBrace))
        })
        .map(|t| (ts.kind(t), tree.token_text(text, t)))
        .collect()
}

/// Every comment, byte for byte but for what docs/fmt.md says changes: spaces, tabs and carriage
/// returns at the end of a line comment, and carriage returns before a line break in a block comment.
fn comments(text: &str) -> Vec<String> {
    let tree = syntax::parse(text).unwrap();
    let ts = tree.tokens();
    let mut out = Vec::new();
    for t in 0..ts.len() {
        for (kind, span) in syntax::trivia(text, ts.trivia_before(t)) {
            let mut piece = text.get(span.start as usize..span.end as usize).unwrap().to_owned();
            match kind {
                Kind::LineComment => {
                    while piece.ends_with(' ') || piece.ends_with('\t') || piece.ends_with('\r') {
                        piece.pop();
                    }
                    out.push(piece);
                }
                Kind::BlockComment => {
                    while piece.contains("\r\n") {
                        piece = piece.replace("\r\n", "\n");
                    }
                    out.push(piece);
                }
                _ => {}
            }
        }
    }
    out
}

/// Whether a line may break before token `t`, from docs/fmt.md and the tokens around it alone.
/// `names` are the tokens of the names of cases in patterns, whose `.` stay on the line.
fn may_break(tree: &Tree, starts: &[usize], names: &HashSet<usize>, t: usize) -> bool {
    let ts = tree.tokens();
    let (p, k) = (ts.kind(t - 1), ts.kind(t));
    let operand = matches!(
        p,
        Kind::Ident
            | Kind::Int
            | Kind::Float
            | Kind::Str
            | Kind::TrueKw
            | Kind::FalseKw
            | Kind::NoneKw
            | Kind::RParen
            | Kind::RBracket
            | Kind::RBrace
    ) || matches!(p, Kind::BreakKw | Kind::ContinueKw | Kind::ReturnKw)
        && !matches!(k, Kind::Minus | Kind::Star | Kind::Amp | Kind::AmpAmp);
    let assigns = level(p) == 0
        && matches!(
            p,
            Kind::Eq
                | Kind::PlusEq
                | Kind::MinusEq
                | Kind::StarEq
                | Kind::SlashEq
                | Kind::PercentEq
                | Kind::AmpEq
                | Kind::PipeEq
                | Kind::CaretEq
                | Kind::ShlEq
                | Kind::ShrEq
        );
    (operand && level(k) > 0)
        || (k == Kind::Dot && !names.contains(&t))
        || assigns
        || matches!(p, Kind::Comma | Kind::Semi)
        || starts.contains(&t)
}

/// No line that could be broken is over the width, but for a comment at its end. A break before an
/// element is before its labels.
fn check_width(out: &str) {
    if out.lines().all(|l| l.chars().count() <= WIDTH) {
        return;
    }
    let tree = syntax::parse(out).unwrap();
    let ts = tree.tokens();
    // The first elements of lists, and what is in blocks.
    let mut starts = Vec::new();
    let mut names = HashSet::new();
    for id in (0..u32::try_from(tree.len()).unwrap()).map(NodeId) {
        let kids = || tree.children_rev(id).map(|c| tree.token_range(c).0);
        match tree.kind(id) {
            Kind::ArgList | Kind::ParamList | Kind::ArrayExpr | Kind::StructExpr | Kind::Block | Kind::PartList | Kind::PatList => {
                starts.extend(kids());
            }
            // Its value, unless that is a block, and its condition.
            Kind::Arm => starts.extend(
                kids().take(2).filter(|&t| ts.kind(t) == Kind::IfKw || ts.kind(t - 1) == Kind::Arrow && ts.kind(t) != Kind::LBrace),
            ),
            Kind::CasePat => {
                let (from, to) = tree.token_range(id);
                names.extend(from..kids().next().unwrap_or(to));
            }
            _ => {}
        }
    }
    let mut at = 0usize;
    let mut token = 0usize;
    for line in out.split_inclusive('\n') {
        let end = at + line.len();
        let first = token;
        while token < ts.len() && (ts.span(token).start as usize) < end {
            token += 1;
        }
        if token > first {
            let col = |b: u32| out.get(at..b as usize).unwrap().chars().count();
            // A label may start the line.
            let indent = if line.trim_start().starts_with("/*") { line.len() - line.trim_start().len() } else { col(ts.span(first).start) };
            if col(ts.span(token - 1).end) > WIDTH {
                for t in first + 1..token {
                    let element = ts.kind(t - 1) == Kind::Comma || starts.contains(&t);
                    let label = syntax::trivia(out, ts.trivia_before(t)).find(|&(kind, _)| element && kind == Kind::BlockComment);
                    let gains = col(label.map_or(ts.span(t), |l| l.1).start) > indent + INDENT.len();
                    assert!(
                        !(gains && may_break(&tree, &starts, &names, t)),
                        "over the width, and token {t} could start a line:\n{line}\nin:\n{out}"
                    );
                }
            }
        }
        at = end;
    }
}

/// The same tokens and no comments, with other spaces and line breaks between them, and without the trailing commas of
/// lists. A line break stays where it begins an arm, and there is none where it would end one.
fn respaced(text: &str, rng: &mut Rng) -> String {
    let tree = syntax::parse(text).unwrap();
    let mut out = String::new();
    for (t, gap) in gaps(text, &tree).into_iter().enumerate() {
        let ts = tree.tokens();
        if ts.kind(t) == Kind::Comma && matches!(ts.kind(t + 1), Kind::RParen | Kind::RBracket | Kind::RBrace) {
            continue;
        }
        out.push_str(match gap {
            Gap::Any => rng.pick(&[" ", " ", "\n", "\r\n    ", "\t", "  "]),
            Gap::Line => rng.pick(&["\n", "\r\n    "]),
            Gap::NoLine => rng.pick(&[" ", "\t", "  "]),
        });
        out.push_str(tree.token_text(text, t));
    }
    out
}

/// Formats `text` and checks every property; false if it has errors and was refused.
fn holds(text: &str) -> bool {
    let out = match format(text) {
        Ok(out) => out,
        Err(Error::Syntax { errors: d, .. }) => {
            assert_ne!(d.len(), 0);
            return false;
        }
        Err(e) => panic!("{e}"),
    };
    let tree = syntax::parse(&out).unwrap();
    assert_eq!(tree.diagnostics(), [], "the formatted text has errors:\n{out}\nfrom:\n{text}");
    assert_eq!(tokens(&out), tokens(text), "tokens changed:\n{out}\nfrom:\n{text}");
    assert_eq!(comments(&out), comments(text), "comments changed:\n{out}\nfrom:\n{text}");
    assert_eq!(format(&out).unwrap(), out, "not a fixed point, from:\n{text}");
    assert!(out.is_empty() || out.ends_with('\n') && !out.ends_with("\n\n"), "{out:?}");
    // No line ends in a space, but inside a block comment.
    let ts = tree.tokens();
    for t in 0..ts.len() {
        for (kind, span) in syntax::trivia(&out, ts.trivia_before(t)) {
            let piece = out.get(span.start as usize..span.end as usize).unwrap();
            let before_break = out.get(..span.end as usize).unwrap().ends_with([' ', '\t', '\r'])
                && out.get(span.end as usize..).unwrap().starts_with('\n');
            assert!(kind == Kind::BlockComment || !before_break, "a trailing space in:\n{out}");
            assert!(
                kind != Kind::Whitespace || !(piece.contains(" \n") || piece.contains(['\t', '\r'])),
                "whitespace {piece:?} in:\n{out}"
            );
        }
    }
    check_width(&out);
    true
}

/// `holds`, and without its comments the text formats to the same whatever its line breaks. False if
/// it has errors: a few in ten thousand generated programs do.
fn holds_however_spaced(text: &str, rng: &mut Rng) -> bool {
    if !holds(text) {
        return false;
    }
    let (a, b) = (respaced(text, rng), respaced(text, rng));
    assert!(holds(&a), "{a}");
    assert_eq!(format(&a).unwrap(), format(&b).unwrap(), "line breaks matter, in:\n{a}\nand:\n{b}");
    true
}

#[test]
fn a_generated_program_formats_to_a_fixed_point_and_keeps_its_tokens() {
    let mut rng = Rng(0xF0);
    let refused = (0..cases()).filter(|&seed| !holds_however_spaced(&program(seed, false), &mut rng)).count();
    assert!(refused as u64 * 500 <= cases(), "{refused} programs have errors");
}

#[test]
fn a_program_with_cases_formats_to_a_fixed_point_and_keeps_its_arms() {
    let mut rng = Rng(0xF2);
    // Patterns on a second line, conditions on one of their own and values below their `->`.
    let mut seen = [0usize; 3];
    let mut refused = 0u64;
    for seed in 0..cases() {
        let text = with_cases(seed, seed % 2 == 0);
        if !holds_however_spaced(&text, &mut rng) {
            refused += 1;
            continue;
        }
        let out = format(&text).unwrap();
        // The tokens are the same: so are the arms, and all else in the tree.
        let kinds = |text: &str| {
            let tree = syntax::parse(text).unwrap();
            (0..tree.root().0).map(|n| tree.kind(NodeId(n))).collect::<Vec<_>>()
        };
        assert_eq!(kinds(&out), kinds(&text), "{out}\nfrom:\n{text}");
        let line = |f: fn(&str) -> bool| out.lines().any(|l| f(l.trim_start()));
        let found = [line(|l| l.starts_with("| ")), line(|l| l.starts_with("if ") && l.contains(" ->")), line(|l| l.ends_with(" ->"))];
        for (n, f) in seen.iter_mut().zip(found) {
            *n += usize::from(f);
        }
    }
    assert!(refused * 500 <= cases(), "{refused} programs have errors");
    assert!(seen.iter().all(|&n| n > 10), "of each kind of break: {seen:?}");
}

#[test]
fn a_program_with_long_names_breaks_its_lines_and_still_holds() {
    let mut rng = Rng(0xF1);
    // Lists, operators, chains, values after `=` and `if`s on one line.
    let mut seen = [0usize; 5];
    let mut refused = 0u64;
    for seed in 0..cases() {
        let text = program(seed, true);
        if !holds_however_spaced(&text, &mut rng) {
            refused += 1;
            continue;
        }
        let out = format(&respaced(&text, &mut rng)).unwrap();
        let line = |f: fn(&str) -> bool| out.lines().any(|l| f(l.trim_start()));
        let found = [
            out.contains("(\n"),
            line(|l| l.starts_with("+ ") || l.starts_with("|| ")),
            line(|l| l.starts_with('.')),
            line(|l| l.ends_with(" =")),
            line(|l| l.contains("if ") && l.contains("} else {") && !l.starts_with('}') && !l.ends_with('{')),
        ];
        for (n, f) in seen.iter_mut().zip(found) {
            *n += usize::from(f);
        }
    }
    assert!(refused * 500 <= cases(), "{refused} programs have errors");
    assert!(seen.iter().all(|&n| n > 10), "of each kind of break: {seen:?}");
}

/// The hash of each definition of the one file, by its key. Every one of `STAGES` has run for it.
fn hashes(db: &mut Db, text: &str) -> Vec<(String, ContentHash)> {
    db.set_source("a.rok", text.to_owned()).unwrap();
    let view = db.sync();
    view.check();
    let defs = &view.items(FileId(0)).defs;
    defs.iter()
        .map(|&d| {
            let _ = (view.borrow_check(d), view.mir(d), view.codegen(d));
            (format!("{:?}", view.def_key(d)), view.said(QueryKind::DefForm, d))
        })
        .collect()
}

/// What must not run again.
const STAGES: [QueryKind; 5] = [QueryKind::Resolve, QueryKind::TypeCheck, QueryKind::BorrowCheck, QueryKind::Mir, QueryKind::Codegen];

/// Formatting changes no definition's hash, and after it no definition's names, types, borrows, MIR or code
/// are worked out again. The definitions whose text changed are parsed, which is how that is found out.
#[test]
fn formatting_changes_no_definitions_hash_and_nothing_is_checked_again() {
    let (mut definitions, mut parsed) = (0u64, 0u64);
    for seed in 0..cases() {
        for (wide, with) in [(false, program as fn(u64, bool) -> String), (true, program), (seed % 2 == 0, with_cases)] {
            let text = with(seed, wide);
            let Ok(out) = format(&text) else { continue };
            let mut db = Db::new();
            db.set_threads(1);
            let before = hashes(&mut db, &text);
            let ran = db.stats();
            assert_eq!(hashes(&mut db, &out), before, "a hash changed, from:\n{text}\nto:\n{out}");
            let executed = |kind| (db.stats().get(kind) - ran.get(kind)).executed;
            for kind in STAGES {
                assert_eq!(ran.get(kind).executed, before.len() as u64);
                assert_eq!(executed(kind), 0, "{} ran again, from:\n{text}\nto:\n{out}", kind.name());
            }
            definitions += before.len() as u64;
            parsed += executed(QueryKind::DefForm);
            // The count sees a change: another name for the first definition.
            // At the start of a line: a string may hold `fn ` too.
            let first = if out.starts_with("fn ") { Some(0) } else { out.find("\nfn ").map(|at| at + 1) };
            if let Some(at) = first.filter(|_| seed % 50 == 0) {
                let ran = db.stats();
                let mut changed = out.clone();
                changed.insert_str(at + "fn ".len(), "other_");
                if format(&changed).is_ok() {
                    assert_ne!(hashes(&mut db, &changed), before);
                    assert_ne!((db.stats().get(QueryKind::TypeCheck) - ran.get(QueryKind::TypeCheck)).executed, 0);
                }
            }
        }
    }
    assert!(definitions > cases() && parsed * 2 > definitions, "{parsed} of {definitions} definitions were formatted");
}

#[test]
fn any_number_of_threads_gives_the_same_text() {
    let mut rng = Rng(0x7423);
    let mut cut = 0usize;
    for case in 0..cases() / 4 {
        // Items with every kind of comment before, between and after them, and with none.
        let mut text = String::new();
        for i in 0..8 {
            let make = if rng.chance(30) { with_cases } else { program };
            let next = make(case * 8 + i, rng.chance(50));
            if format(&next).is_ok() {
                text.push_str(&next);
                text.push_str(rng.pick(&["", "/* label */ ", "// é\n", "\n\n\n", "/* a\nb */", "\n// own\n\n"]));
            }
        }
        for text in [&text, &format(&text).unwrap()] {
            let tree = syntax::parse(text).unwrap();
            let one = format_pieces(&tree, text, 1).unwrap();
            for pieces in [2, 3, 5, 16, 1000] {
                assert_eq!(format_pieces(&tree, text, pieces).unwrap(), one, "in {pieces} pieces:\n{text}");
            }
            cut += usize::from(tree.items().len() > 3);
        }
    }
    assert!(cut > 100, "{cut} programs of several items");
    // A text long enough to be cut in earnest.
    let long: String = (0..2000).map(|seed| program(seed, false)).filter(|p| format(p).is_ok()).map(|p| p + "\n").collect();
    assert!(long.len() > 4 * MIN_PIECE, "{} bytes", long.len());
    let one = format(&long).unwrap();
    for threads in [2, 3, 8, 64] {
        assert_eq!(format_on(&long, NonZeroUsize::new(threads).unwrap()).unwrap(), one, "on {threads} threads");
    }
    let broken = long + "fn (";
    assert_eq!(format_on(&broken, NonZeroUsize::new(8).unwrap()), format(&broken));
    assert!(format(&broken).is_err());
}

/// A block comment with code after it on its line is on the line of that code in the result too, wherever
/// in a program it is.
#[test]
fn a_label_on_a_line_of_its_own_keeps_its_code_anywhere() {
    let mut rng = Rng(0x1ABE2);
    for seed in 0..cases() {
        let text = program(seed, seed % 2 == 0);
        let tokens = tokens(&text);
        let mut marked = String::new();
        let mut together = Vec::new();
        for (i, (kind, t)) in tokens.iter().enumerate() {
            let closes = matches!(kind, Kind::Comma | Kind::Semi | Kind::RParen | Kind::RBracket | Kind::RBrace);
            if !closes && rng.chance(10) {
                marked.push_str(&format!("\n/* l{i} */ "));
                together.push(format!("/* l{i} */ {t}"));
            }
            marked.push_str(t);
            marked.push(' ');
        }
        if !holds(&marked) {
            continue;
        }
        let out = format(&marked).unwrap();
        for t in &together {
            assert!(out.contains(t.as_str()), "{t:?} is not on one line in:\n{out}\nfrom:\n{marked}");
        }
    }
}

#[test]
fn a_damaged_program_is_formatted_or_left_alone() {
    let mut rng = Rng(0x00DA_3A6E);
    let (mut formatted, mut refused) = (0usize, 0usize);
    for seed in 0..cases() {
        let text = if seed % 2 == 0 { damaged(seed, &mut rng) } else { damaged_cases(seed, &mut rng) };
        if holds(&text) {
            formatted = formatted.saturating_add(1);
        } else {
            refused = refused.saturating_add(1);
        }
    }
    assert!(formatted > 50 && refused > 50, "formatted {formatted}, refused {refused}");
}

#[test]
fn random_pieces_never_panic() {
    let mut rng = Rng(0x5EED);
    for _ in 0..cases().saturating_mul(4) {
        let mut text = String::new();
        for _ in 0..rng.below(200) {
            text.push_str(rng.pick(PIECES));
            if rng.chance(30) {
                text.push(' ');
            }
        }
        holds(&text);
    }
}

/// Values short enough to fill a line with.
const SHORT: &[&str] = &[
    "0",
    "-1",
    "x",
    "true",
    "1.25",
    "0xffff_ffff",
    "0xffff_fff",
    "100_000_000",
    "0xffffffffffffffff",
    "-9223372036854775808",
    "&mut abc",
    "!a",
    "name",
    "ten_column",
    "\"//\"",
    "\"é€😀\"",
    "\"/* 18 columns */\"",
];

/// Every line of elements but the last before a comment on a line of its own, a label or the end of
/// its list has no room for the first element of the next.
fn check_filled(out: &str) {
    let len = |s: &str| s.chars().count();
    // The elements on a line and whether a comment ends it; none if it isn't a line of elements.
    let elements = |l: &str| -> Option<(usize, bool)> {
        let code = l.find(" // c").map_or(l, |i| &l[..i]);
        (l.starts_with("        ") && code.ends_with(',')).then_some((len(code), len(code) < len(l)))
    };
    for (a, b) in out.lines().zip(out.lines().skip(1)) {
        let (Some((wide, commented)), Some(_)) = (elements(a), elements(b)) else { continue };
        assert!(wide <= WIDTH, "{a}");
        if commented || b.trim_start().starts_with("/* l") {
            continue;
        }
        // With the comment before its comma.
        let next = b.trim_start().split(',').next().unwrap();
        assert!(wide + 1 + len(next) + 1 > WIDTH, "room for {next:?}:\n{a}\n{b}");
    }
}

#[test]
fn a_list_of_short_elements_is_filled_however_spaced() {
    let mut rng = Rng(0xF111);
    for case in 0..cases() {
        let n = usize::try_from(case % 300).unwrap() + 1;
        let mut row = || (0..n).map(|_| rng.pick(SHORT)).collect::<Vec<_>>().join(",");
        let nested = case % 7 == 0;
        let text = if nested {
            format!("fn f() {{ let m = [[{}],[{}]]; }}", row(), row())
        } else {
            format!("fn f() {{ let t = [{}]; g({}); }}", row(), row())
        };
        assert!(holds_however_spaced(&text, &mut rng), "{text}");
        if !nested {
            check_filled(&format(&text).unwrap());
        }
    }
}

#[test]
fn a_table_with_comments_is_filled_between_them() {
    // Adds `s` to both, with other space after it.
    let add = |to: [&mut String; 2], rng: &mut Rng, s: &str| {
        for out in to {
            out.push_str(s);
            out.push_str(rng.pick(&["", " ", "\n", "  \n    "]));
        }
    };
    let mut rng = Rng(0x7AB1E);
    for case in 0..cases() {
        let n = usize::try_from(case % 300).unwrap() + 1;
        // From a comment every other element to a few in a table.
        let often = *[50, 10, 2].get(rng.below(3)).unwrap();
        // The same table twice, with other line breaks: only a comment that ends a line keeps its own.
        let (mut one, mut two) = (String::from("fn f() { let t = ["), String::from("fn f() { let t = ["));
        let mut lines = 0usize;
        for i in 0..n {
            if rng.chance(often) {
                // A label: its element is on the same line.
                for out in [&mut one, &mut two] {
                    out.push_str(rng.pick(&["/* l */", "/* l */ ", "/* l */\t"]));
                }
            }
            let value = rng.pick(SHORT);
            add([&mut one, &mut two], &mut rng, value);
            if i + 1 < n || rng.chance(50) {
                // With no comma after it, one on a line of its own would stay there.
                if rng.chance(often) {
                    add([&mut one, &mut two], &mut rng, "/* before */");
                }
                add([&mut one, &mut two], &mut rng, ",");
            }
            if rng.chance(often) {
                let comment = rng.pick(&[" // c\n", "\n// c own line\n", " // c\n// c\n"]);
                for out in [&mut one, &mut two] {
                    // On the line of what is before it, or not.
                    out.truncate(out.trim_end().len());
                    out.push_str(comment);
                }
                lines += 1;
            }
        }
        for out in [&mut one, &mut two] {
            out.push_str("]; }");
        }
        assert!(holds(&one) && holds(&two), "{one}");
        let out = format(&one).unwrap();
        // Blank lines are kept before a comment on its own line and a label, and nowhere else.
        let squeezed = |s: &str| s.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
        assert_eq!(squeezed(&out), squeezed(&format(&two).unwrap()), "line breaks matter, in:\n{one}\nand:\n{two}");
        check_filled(&out);
        assert!(lines == 0 || out.contains("[\n"), "a comment that ends a line breaks its list:\n{out}");
    }
}

#[test]
fn a_label_stays_on_the_line_of_its_argument() {
    let mut rng = Rng(0x1ABE1);
    let mut broken = 0u64;
    for case in 0..cases() {
        let n = usize::try_from(case % 300).unwrap() + 1;
        let open = rng.pick(&["g(", "[", "S { "]);
        let mut text = format!("fn f() {{ {open}");
        // What must be on one line of the result.
        let mut together = Vec::new();
        for i in 0..n {
            let long = rng.pick(&["", "_long_enough_for_a_line", "()"]);
            let arg = if open == "S { " { format!("f{i}: 1") } else { format!("a{i}{long}") };
            if rng.chance(50) {
                // Labels may have been on a line of their own, with the argument.
                text.push_str(rng.pick(&["", " ", "\n", "\n\n  "]));
                let label = rng.pick(&["/**/", "/* é */", "/* a */ /* b */"]);
                text.push_str(&format!("{label}{}{arg}", rng.pick(&["", " ", "\t"])));
                together.push(format!("{label} {arg}"));
            } else {
                text.push_str(&arg);
            }
            match rng.below(4) {
                0 => {
                    text.push_str(&format!(" /* t{i} */,"));
                    together.push(format!("{arg} /* t{i} */"));
                }
                1 => {
                    // Nothing after it on its line: about the argument before it.
                    text.push_str(&format!(", /* t{i} */\n"));
                    let comma = if i + 1 < n { "," } else { "" };
                    together.push(format!("{arg}{comma} /* t{i} */"));
                }
                _ => text.push(','),
            }
        }
        text.push_str(if open == "[" {
            "]; }"
        } else if open == "g(" {
            "); }"
        } else {
            "}; }"
        });
        assert!(holds(&text), "{text}");
        let out = format(&text).unwrap();
        broken += u64::from(out.lines().count() > 3);
        for t in &together {
            // The last argument's comma is there only in a broken list.
            let found = out.contains(t.as_str()) || out.contains(&t.replacen(" /* t", ", /* t", 1));
            assert!(found, "{t:?} is not on one line in:\n{out}\nfrom:\n{text}");
        }
        for l in out.lines() {
            // A label is never at the end of a line: only `t` comments are.
            assert!(!l.ends_with("*/") || l.rfind("/* t") == l.rfind("/*"), "{l:?} in:\n{out}\nfrom:\n{text}");
        }
    }
    assert!(broken > cases() / 2 && broken < cases(), "{broken} broken lists");
}
