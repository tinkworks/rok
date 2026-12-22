#![expect(clippy::arithmetic_side_effects, reason = "small numbers, and a panic fails the test")]

use super::*;
use crate::syntax::{Kind, Tree, parse, trivia};
use crate::testgen::{PIECES, Rng, damaged, program};

fn edit(start: usize, end: usize, replacement: &str) -> Edit {
    let [start, end] = [start, end].map(|i| u32::try_from(i).unwrap());
    Edit { span: Span { start, end }, replacement: replacement.into() }
}

fn safe(edits: Vec<Edit>) -> Fix {
    Fix { code: None, message: String::new(), safe: true, edits }
}

/// A fix that writes `new` for the first `old`.
fn swap(text: &str, old: &str, new: &str) -> Fix {
    let at = text.find(old).unwrap();
    safe(vec![edit(at, at + old.len(), new)])
}

/// Applies fixes that are suggested once, for the text as it is at first.
fn once(text: &str, fixes: Vec<Fix>, options: Options) -> Fixed {
    let mut fixes = Some(fixes);
    fix(text, options, |_| fixes.take().unwrap_or_default()).unwrap()
}

fn whys(fixed: &Fixed) -> Vec<Why> {
    fixed.left.iter().map(|l| l.why).collect()
}

const ALL: Options = Options { also_unsafe: true };
const SAFE: Options = Options { also_unsafe: false };

#[test]
fn edits_are_made_and_everything_else_stays() {
    let text = "fn f(n: u64) {\n    let i = 0; // é\n    while i < n {}\n}\n";
    let literal = swap(text, "0;", "0u64;");
    let name = swap(text, "f(", "count(");
    let fixed = once(text, vec![literal.clone(), name.clone()], SAFE);
    assert_eq!(fixed.text, "fn count(n: u64) {\n    let i = 0u64; // é\n    while i < n {}\n}\n");
    assert_eq!((fixed.applied, fixed.left, fixed.rounds), (vec![name, literal], vec![], 1));
}

#[test]
fn an_insertion_may_change_the_token_it_meets() {
    let text = "fn f(x: &i64) { let y = 0; g(x); }";
    let zero = text.find('0').unwrap() + 1;
    let arg = text.find("x)").unwrap();
    let fixed = once(text, vec![safe(vec![edit(zero, zero, "u64"), edit(arg, arg, "*")])], SAFE);
    assert_eq!(fixed.text, "fn f(x: &i64) { let y = 0u64; g(*x); }");
}

#[test]
fn no_fix_is_no_round() {
    let fixed = once("fn f() {}", vec![], SAFE);
    assert_eq!(fixed, Fixed { text: "fn f() {}".into(), applied: vec![], at: vec![], left: vec![], rounds: 0 });
}

#[test]
fn of_two_fixes_that_touch_the_first_wins_and_the_other_gets_a_new_look() {
    let text = "fn f() { a + b; }";
    // Both want the `+`; the second is still right after the first.
    let fixed = fix(text, SAFE, |now| {
        let mut out = Vec::new();
        if now.contains("a +") {
            out.push(swap(now, "a +", "c -"));
        }
        if now.contains(" b") {
            let at = now.find(" b").unwrap();
            out.push(safe(vec![edit(at - 1, at + 2, "* d")]));
        }
        out
    });
    let fixed = fixed.unwrap();
    assert_eq!((fixed.text.as_str(), fixed.rounds, fixed.left), ("fn f() { c * d; }", 2, vec![]));
}

#[test]
fn a_fix_with_one_edit_in_the_way_waits_whole() {
    let text = "fn f() { a; b; c; }";
    let first = swap(text, "b", "x");
    let both = Fix { edits: vec![edit(9, 10, "y"), edit(12, 13, "y")], ..first.clone() };
    let fixed = once(text, vec![first, both], SAFE);
    assert_eq!(fixed.text, "fn f() { a; x; c; }");
}

#[test]
fn a_fix_that_another_makes_possible_is_applied_in_a_later_round() {
    let steps = [("one", "two"), ("two", "three"), ("three", "four")];
    let suggest = |now: &str| steps.iter().filter(|(old, _)| now.contains(old)).map(|(old, new)| swap(now, old, new)).collect();
    let fixed = fix("fn f() { one; }", SAFE, suggest).unwrap();
    assert_eq!((fixed.text.as_str(), fixed.rounds, fixed.applied.len()), ("fn f() { four; }", 3, 3));
}

#[test]
fn fixes_that_never_end_are_stopped() {
    let grow = |now: &str| vec![swap(now, "x", "xy")];
    let fixed = fix("fn f() { x; }", SAFE, grow).unwrap();
    assert_eq!(fixed.text, format!("fn f() {{ x{}; }}", "y".repeat(ROUNDS)));
    assert_eq!((fixed.rounds, whys(&fixed)), (ROUNDS, vec![Why::GaveUp]));
}

#[test]
fn fixes_that_undo_each_other_come_to_nothing() {
    let turn = |now: &str| {
        let (old, new) = [("one", "two"), ("two", "three"), ("three", "two")].into_iter().find(|(old, _)| now.contains(old)).unwrap();
        vec![swap(now, old, new)]
    };
    let fixed = fix("fn f() { one; }", SAFE, turn).unwrap();
    assert_eq!((fixed.text.as_str(), fixed.applied.len(), fixed.rounds), ("fn f() { two; }", 1, 1));
    assert_eq!(whys(&fixed), [Why::Circular, Why::Circular]);
}

#[test]
fn an_unsafe_fix_waits_to_be_asked_for() {
    let text = "fn f() { a; }";
    let risky = Fix { safe: false, ..swap(text, "a", "b") };
    let kept = once(text, vec![risky.clone()], SAFE);
    assert_eq!((kept.text.as_str(), whys(&kept)), (text, vec![Why::Unsafe]));
    assert_eq!(once(text, vec![risky], ALL).text, "fn f() { b; }");
}

#[test]
fn a_comment_goes_only_when_asked() {
    let text = "fn f() { g(a /* why */ + 0); }";
    let short = |new| vec![swap(text, "a /* why */ + 0", new)];
    let kept = once(text, short("a"), SAFE);
    assert_eq!((kept.text.as_str(), whys(&kept)), (text, vec![Why::LosesComment]));
    assert_eq!(once(text, short("a"), ALL).text, "fn f() { g(a); }");
    assert_eq!(once(text, short("a /* why */"), SAFE).text, "fn f() { g(a /* why */); }");
    // A change inside a comment leaves it there.
    assert_eq!(once(text, vec![swap(text, "why", "that")], SAFE).text, "fn f() { g(a /* that */ + 0); }");
}

/// A comment has to be left as a comment, and as often as it was there.
#[test]
fn a_comment_is_lost_if_only_its_text_is_left() {
    for (text, edits) in [
        ("fn f() { g(a, // why\nb // why\n); }", vec![edit(11, 28, "a // why")]),
        ("fn f() { g(a /* no */); }", vec![edit(11, 21, "\"/* no */\"")]),
        // The replacement alone would be a comment, but it is in a string.
        ("fn f() { g(/* no */); }", vec![edit(11, 11, "\""), edit(11, 19, "/* no */"), edit(19, 19, "\"")]),
        ("fn f() { g(a /* no */); }", vec![edit(13, 21, "/**/")]),
        ("fn f() { g(a /* no */); }", vec![edit(13, 21, "/* no, */")]),
    ] {
        let kept = once(text, vec![safe(edits.clone())], SAFE);
        assert_eq!((kept.text.as_str(), whys(&kept)), (text, vec![Why::LosesComment]), "{edits:?}");
    }
    // Moved from one edit to another of the same fix, it is still there.
    let text = "fn f() { g(a /* no */, b); }";
    let fixed = once(text, vec![safe(vec![edit(11, 21, "b"), edit(23, 24, "a /* no */")])], SAFE);
    assert_eq!(fixed.text, "fn f() { g(b, a /* no */); }");
    // To empty one is a change inside it.
    assert_eq!(once(text, vec![swap(text, " no ", "")], SAFE).text, "fn f() { g(a /**/, b); }");
}

#[test]
fn malformed_edits_are_refused() {
    let text = "fn f() { é; b; }";
    for edits in [
        vec![],
        vec![edit(9, 11, "é")],
        vec![edit(9, 10, "e")],
        vec![edit(12, 11, "x")],
        vec![edit(17, 18, "x")],
        vec![edit(13, 14, "x"), edit(13, 14, "y")],
        vec![edit(12, 14, "x"), edit(13, 15, "y")],
        vec![edit(13, 13, "x"), edit(13, 13, "y")],
    ] {
        let fixed = once(text, vec![safe(edits.clone())], ALL);
        assert_eq!((fixed.text.as_str(), whys(&fixed)), (text, vec![Why::Malformed]), "{edits:?}");
    }
}

#[test]
fn a_replacement_that_reaches_further_than_its_place_is_refused() {
    let text = "fn f() {\n    g(a, b); // c\n    h(\"s\", 1);\n}\n";
    for (old, new, why) in [
        // The rest of the line would be a comment.
        ("a", "a //", Why::BreaksSyntax),
        ("g(a, b)", "g(a, b); //", Why::Spills),
        ("h", "/* h", Why::BreaksSyntax),
        ("// c", "c", Why::LosesComment),
        ("\"s\"", "\"s", Why::BreaksSyntax),
        ("1", "1)", Why::BreaksSyntax),
    ] {
        let fixed = once(text, vec![swap(text, old, new)], SAFE);
        assert_eq!((fixed.text.as_str(), whys(&fixed)), (text, vec![why]), "{old} to {new}");
    }
}

#[test]
fn text_that_becomes_a_string_a_comment_or_part_of_another_token_is_refused() {
    for (text, edits) in [
        // The `,` would be inside a string.
        ("fn f() { g(a, b); }", vec![edit(11, 12, "\""), edit(14, 15, "\"")]),
        // `c` would be code.
        ("fn f() { a; // c\n }", vec![edit(12, 15, "")]),
        // `x` and `y` would be one name.
        ("fn f() { x; } fn y() {}", vec![edit(10, 17, "")]),
        ("fn f() { let x = a b; }", vec![edit(18, 19, "")]),
        // A comment would swallow the next one.
        ("fn f() { a // b\n; }", vec![edit(9, 10, "a //")]),
    ] {
        let fixed = once(text, vec![safe(edits.clone())], ALL);
        assert_eq!(fixed.text, text, "{edits:?}");
        assert!(matches!(whys(&fixed)[..], [Why::Spills | Why::BreaksSyntax]), "{edits:?}: {:?}", fixed.left);
    }
}

#[test]
fn one_bad_fix_among_many_is_the_only_one_refused() {
    let text = format!("fn f() {{ {} }}", "a; ".repeat(200));
    let all: Vec<_> = (0..200).map(|i| safe(vec![edit(9 + 3 * i, 10 + 3 * i, if i == 77 { ")" } else { "b" })])).collect();
    // The bad one is suggested again each time, as whoever finds it would.
    let fixed = fix(&text, SAFE, |now| if now == text { all.clone() } else { vec![all[77].clone()] }).unwrap();
    assert_eq!(fixed.text, format!("fn f() {{ {}a; {} }}", "b; ".repeat(77), "b; ".repeat(122)));
    assert_eq!(fixed.left, [Left { fix: all[77].clone(), why: Why::BreaksSyntax }]);
}

#[test]
fn a_fix_that_touches_a_refused_one_has_its_turn() {
    let text = "fn f() { a; }";
    let good = swap(text, "a", "b");
    let fixed = once(text, vec![swap(text, "a", ")"), good.clone()], SAFE);
    assert_eq!((fixed.text.as_str(), fixed.applied, fixed.rounds), ("fn f() { b; }", vec![good], 1));
}

#[test]
fn many_bad_fixes_end_in_a_bounded_number_of_tries() {
    let text = format!("fn f() {{ {} }}", "a; ".repeat(2000));
    let all: Vec<_> = (0..2000).map(|i| safe(vec![edit(9 + 3 * i, 10 + 3 * i, ")")])).collect();
    let fixed = once(&text, all, SAFE);
    assert_eq!((fixed.text == text, fixed.left.len()), (true, 2000));
    assert!(whys(&fixed).contains(&Why::GaveUp));
}

#[test]
fn a_syntax_error_can_be_fixed_and_others_can_stay() {
    let text = "fn f() { let a = 1 let b = 2; ) }";
    let at = text.find(" let b").unwrap();
    let fixed = once(text, vec![safe(vec![edit(at, at, ";")])], SAFE);
    assert_eq!(fixed.text, "fn f() { let a = 1; let b = 2; ) }");
}

/// An error that goes makes no room for the same one elsewhere.
#[test]
fn an_error_is_not_traded_for_the_same_one_in_another_place() {
    for text in ["fn f() { let a = 1 let b = 2; }", "fn f() { let a = 1 } fn g() { let b = 2; }"] {
        let (one, two) = (text.find('1').unwrap() + 1, text.find("2;").unwrap() + 1);
        let (good, bad) = (edit(one, one, ";"), edit(two, two + 1, ""));
        let whole = once(text, vec![safe(vec![good.clone(), bad.clone()])], ALL);
        assert_eq!((whole.text.as_str(), whys(&whole)), (text, vec![Why::BreaksSyntax]));
        // Of two fixes only the good one is applied, whichever comes first.
        for fixes in [[&good, &bad], [&bad, &good]] {
            let fixed = once(text, fixes.map(|e| safe(vec![e.clone()])).to_vec(), ALL);
            assert_eq!((fixed.text, fixed.applied), (text.replacen('1', "1;", 1), vec![safe(vec![good.clone()])]));
        }
    }
}

#[test]
fn an_error_next_to_an_edit_may_stay() {
    // The `)` that starts no statement, with something put before it, after it and on both sides.
    let text = "fn f() { a; ) b; }";
    for (edits, new) in [
        (vec![edit(12, 12, "c; ")], "fn f() { a; c; ) b; }"),
        (vec![edit(13, 13, " c;")], "fn f() { a; ) c; b; }"),
        (vec![edit(9, 12, "c; ")], "fn f() { c; ) b; }"),
        (vec![edit(9, 11, "c;"), edit(14, 15, "d")], "fn f() { c; ) d; }"),
    ] {
        assert_eq!(once(text, vec![safe(edits)], SAFE).text, new);
    }
    // One that is put in the place of another is new.
    let moved = once(text, vec![safe(vec![edit(11, 14, " c; ) ")])], SAFE);
    assert_eq!((moved.text.as_str(), whys(&moved)), (text, vec![Why::BreaksSyntax]));
}

#[test]
fn fixes_whose_edits_only_meet_take_turns() {
    let text = "fn f() { a+b; }";
    let both = vec![swap(text, "a", "c"), swap(text, "+", "-")];
    let fixed = once(text, both.clone(), SAFE);
    assert_eq!((fixed.text.as_str(), fixed.applied), ("fn f() { c+b; }", both[..1].to_vec()));
}

#[test]
fn a_fix_that_waits_for_ones_that_undo_each_other_is_left_too() {
    let turn = |now: &str| {
        let (old, new) = if now.contains("one") { ("one", "two") } else { ("two", "one") };
        vec![swap(now, old, new), swap(now, old, "three")]
    };
    let fixed = fix("fn f() { one; }", SAFE, turn).unwrap();
    assert_eq!((fixed.text.as_str(), whys(&fixed)), ("fn f() { one; }", vec![Why::Circular; 3]));
}

/// The three ways an edit can throw away a comment's words and leave a comment there.
#[test]
fn an_edit_that_crosses_the_border_of_a_comment_loses_it() {
    for (text, old, new) in [
        ("fn f() { g(a /* important note */ + 0); }", " important note */ + 0", "*/"),
        ("fn f() { g(0 + /* important note */ a); }", "0 + /* important note ", "/*"),
        ("fn f() { a; // important note\n b; }", " important note\n b", "\n c"),
    ] {
        let cut = vec![swap(text, old, new)];
        let kept = once(text, cut.clone(), SAFE);
        assert_eq!((kept.text.as_str(), whys(&kept)), (text, vec![Why::LosesComment]));
        assert_eq!(once(text, cut, ALL).text, text.replacen(old, new, 1), "asked for, it is made");
        // Wholly inside, up to the border, it is a change to the comment.
        assert_eq!(once(text, vec![swap(text, " important note", "")], SAFE).left, []);
    }
}

#[test]
fn fixes_refused_alone_are_applied_together_in_any_order_or_in_none() {
    let text = "fn f() { a + b; c; }";
    let [a, b, c] = [("a", "(a"), ("b", "b)"), ("c", ")")].map(|(old, new)| swap(text, old, new));
    let all = [&a, &b, &c];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let fixed = once(text, order.map(|i| all[i].clone()).to_vec(), SAFE);
        assert_eq!((fixed.text.as_str(), fixed.applied), ("fn f() { (a + b); c; }", vec![a.clone(), b.clone()]), "{order:?}");
    }
}

/// Fixes for random tokens, no two of which touch, some of them bad: the order they are given in changes nothing.
#[test]
fn the_order_of_fixes_that_are_apart_says_nothing() {
    let mut rng = Rng(2901);
    let (mut applied, mut refused) = (0, 0);
    for seed in 0..2_000 {
        let text = program(seed, false);
        let old = pieces(&text, &parse(&text).unwrap());
        let mut fixes = Vec::new();
        let mut free = 0;
        for &(kind, start, end) in &old {
            if kind == Kind::Ident && start > free && fixes.len() < 6 && rng.chance(10) {
                fixes.push(safe(vec![edit(start, end, rng.pick(&["x", "yy", "z", "(x", "x)"]))]));
                free = end;
            }
        }
        let result = |fixes: Vec<Fix>| {
            let mut out = once(&text, fixes, SAFE);
            out.left.sort_by_key(|l| l.fix.edits[0].span.start);
            out
        };
        let first = result(fixes.clone());
        applied += first.applied.len();
        refused += first.left.len();
        for _ in 0..3 {
            for i in (1..fixes.len()).rev() {
                fixes.swap(i, rng.below(i + 1));
            }
            assert_eq!(result(fixes.clone()), first, "{text:?}");
        }
    }
    assert!(applied > 1000 && refused > 200, "{applied} applied, {refused} refused");
}

/// Each round moves what those before it wrote.
#[test]
fn it_says_where_each_fix_is_in_the_new_text() {
    let steps = [("one", "eleven"), ("a;", "abc;"), ("eleven", "x"), ("z", "zz")];
    let suggest = |now: &str| steps.iter().filter(|(old, _)| now.contains(old)).map(|(old, new)| swap(now, old, new)).take(1).collect();
    let fixed = fix("fn f() { a; one; b; }", SAFE, suggest).unwrap();
    assert_eq!((fixed.text.as_str(), fixed.rounds), ("fn f() { abc; x; b; }", 3));
    let at: Vec<_> = fixed.at.iter().map(|s| &fixed.text[s.start as usize..s.end as usize]).collect();
    assert_eq!(at, ["x", "abc;", "x"]);
}

/// The tokens and comments of a text with where each is, whitespace left out.
fn pieces(text: &str, tree: &Tree) -> Vec<(Kind, usize, usize)> {
    let mut out = Vec::new();
    for t in 0..tree.tokens().len() {
        out.extend(trivia(text, tree.tokens().trivia_before(t)));
        out.push((tree.tokens().kind(t), tree.tokens().span(t)));
    }
    out.retain(|(kind, _)| !matches!(kind, Kind::Whitespace | Kind::Eof));
    out.into_iter().map(|(kind, s)| (kind, s.start as usize, s.end as usize)).collect()
}

/// Random edits to random programs, one fix of one or two edits at a time, checked with rules of its own:
/// what was let through is the edits and nothing else, brings no syntax error, and leaves the tokens and
/// comments before, between and after the edits as they were.
#[test]
fn whatever_is_suggested_only_the_edits_change() {
    let mut rng = Rng(2900);
    let (mut applied, mut refused) = (0, 0);
    for seed in 0..12_000 {
        let text = if seed % 4 == 0 { damaged(seed, &mut rng) } else { program(seed, false) };
        let tree = parse(&text).unwrap();
        let old = pieces(&text, &tree);
        let mut edits = Vec::new();
        for _ in 0..=rng.below(2) {
            let i = rng.below(old.len().max(1));
            let (_, start, end) = old.get(i).copied().unwrap_or((Kind::Eof, 0, 0));
            let (start, end) = match rng.below(4) {
                0 => (start, start),
                1 => (end, end),
                2 => (start, old.get(i + rng.below(3)).map_or(end, |p| p.2)),
                _ => (start, end),
            };
            let likely = &["x", "0", "f(x)", "(a + 1)", "", ";", ",", "u64", "/* c */ x"];
            let new = if rng.chance(70) { rng.pick(likely).to_string() } else { [rng.pick(PIECES), rng.pick(&["", " ", " x"])].concat() };
            edits.push(edit(start, end, &new));
        }
        let fixed = once(&text, vec![safe(edits.clone())], SAFE);
        let Some(done) = fixed.applied.first() else {
            assert_eq!(fixed.text, text);
            refused += 1;
            continue;
        };
        applied += 1;
        let mut expected = text.clone();
        for e in done.edits.iter().rev() {
            expected.replace_range(e.span.start as usize..e.span.end as usize, &e.replacement);
        }
        assert_eq!(fixed.text, expected);
        let after = parse(&fixed.text).unwrap();
        assert!(after.diagnostics().len() <= tree.diagnostics().len(), "{text:?} with {edits:?}");
        let new = pieces(&fixed.text, &after);
        // The gaps between the edits, as they are in the old text and in the new.
        let mut from = (0, 0);
        let mut at_start = true;
        let ends = done.edits.iter().map(|e| (e.span.start as usize, e.span.end as usize, e.replacement.len()));
        for (start, end, length) in ends.chain([(text.len() + 1, 0, 0)]) {
            let first = std::mem::take(&mut at_start);
            let gap = (from.1, from.1 + (start - from.0));
            let inside = |all: &[(Kind, usize, usize)], (from, to): (usize, usize)| {
                let strictly = |p: &&(Kind, usize, usize)| (p.1 > from || first) && p.2 < to;
                all.iter().filter(strictly).map(|p| (p.0, p.1 - from, p.2 - from)).collect::<Vec<_>>()
            };
            assert_eq!(inside(&old, (from.0, start)), inside(&new, gap), "{text:?} with {edits:?}");
            from = (end, gap.1 + length);
        }
        let comments =
            |t: &str, all: &[(Kind, usize, usize)]| all.iter().filter(|p| p.0.is_trivia()).map(|p| t[p.1..p.2].len()).sum::<usize>();
        let added: usize = done.edits.iter().map(|e| e.replacement.len()).sum();
        assert!(comments(&fixed.text, &new) + added >= comments(&text, &old), "a comment is gone: {text:?} with {edits:?}");
    }
    assert!(applied > 1000 && refused > 1000, "{applied} applied, {refused} refused");
}
