//! What changed from one text to another, as a unified diff that `patch` and `git apply` take.

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// How many lines around a change are shown.
const AROUND: usize = 3;

/// The changed lines it looks for the shortest diff of. Beyond, the changed part is one hunk: right, but longer.
const MOST: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line<'a> {
    Same(&'a str),
    Gone(&'a str),
    New(&'a str),
}

/// Empty if the texts are the same.
pub(super) fn unified(path: &str, old: &str, new: &str) -> String {
    let all = lines(old, new);
    let changed: Vec<usize> = (0..all.len()).filter(|&i| !matches!(all[i], Line::Same(_))).collect();
    let mut out = String::new();
    if changed.is_empty() {
        return out;
    }
    // `patch` takes a name with a space in it only if a tab follows, which git writes too.
    let end = if path.contains(' ') { "\t" } else { "" };
    let _ = write!(out, "--- {path}{end}\n+++ {path}{end}\n");
    // The first line of each text that isn't before `done`.
    let (mut a, mut b, mut done) = (1, 1, 0);
    let count = |of: &[Line<'_>]| {
        let new = of.iter().filter(|l| matches!(l, Line::New(_))).count();
        let gone = of.iter().filter(|l| matches!(l, Line::Gone(_))).count();
        (of.len() - new, of.len() - gone)
    };
    for hunk in changed.chunk_by(|x, y| y - x <= 2 * AROUND + 1) {
        let from = hunk[0].saturating_sub(AROUND);
        let to = (hunk[hunk.len() - 1] + 1 + AROUND).min(all.len());
        let (skipped, _) = count(&all[done..from]);
        (a, b) = (a + skipped, b + skipped);
        let (old, new) = count(&all[from..to]);
        // Of no lines, the number is that of the line before.
        let start = |at: usize, n: usize| if n == 0 { at - 1 } else { at };
        let _ = writeln!(out, "@@ -{},{old} +{},{new} @@", start(a, old), start(b, new));
        for line in &all[from..to] {
            let (mark, text) = match line {
                Line::Same(t) => (' ', t),
                Line::Gone(t) => ('-', t),
                Line::New(t) => ('+', t),
            };
            let _ = write!(out, "{mark}{text}");
            if !text.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
        (a, b, done) = (a + old, b + new, to);
    }
    out
}

/// Every line of both texts, in order.
fn lines<'a>(old: &'a str, new: &'a str) -> Vec<Line<'a>> {
    let (a, b): (Vec<_>, Vec<_>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (gone, put) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let mut out: Vec<_> = a[..start].iter().map(|l| Line::Same(l)).collect();
    match shortest(gone, put) {
        Some(middle) => out.extend(middle),
        None => out.extend(gone.iter().map(|l| Line::Gone(l)).chain(put.iter().map(|l| Line::New(l)))),
    }
    out.extend(a[a.len() - end..].iter().map(|l| Line::Same(l)));
    // Lines that are gone are shown before the new ones in their place.
    let is_same = |l: &Line<'_>| matches!(l, Line::Same(_));
    out.chunk_by_mut(|x, y| is_same(x) == is_same(y)).for_each(|run| run.sort_by_key(|l| matches!(l, Line::New(_))));
    out
}

/// Myers' algorithm: with `d` changed lines, how far each diagonal gets, for `d` from 0 on. `None` past [`MOST`].
fn shortest<'a>(a: &[&'a str], b: &[&'a str]) -> Option<Vec<Line<'a>>> {
    // By diagonal, the lines of `b` taken less those of `a`: how many of `b` were.
    let mut rows: Vec<BTreeMap<isize, usize>> = Vec::new();
    let taken = |x: usize, k: isize| x.checked_add_signed(-k);
    // Where a path to a diagonal comes from: the one below by a new line, the one above by one that is gone.
    let from = |row: &BTreeMap<isize, usize>, k: isize| {
        let new = row.get(&(k - 1)).map(|&x| (x + 1, k - 1)).filter(|&(x, _)| x <= b.len());
        let gone = row.get(&(k + 1)).map(|&x| (x, k + 1)).filter(|&(x, _)| taken(x, k).is_some_and(|y| y <= a.len()));
        new.max(gone)
    };
    for d in 0..=MOST {
        let mut row = BTreeMap::new();
        let reach = d.cast_signed();
        for k in (-reach..=reach).step_by(2) {
            let start = if d == 0 { Some(0) } else { from(&rows[d - 1], k).map(|(x, _)| x) };
            let Some((mut x, mut y)) = start.and_then(|x| Some((x, taken(x, k)?))) else { continue };
            while x < b.len() && y < a.len() && a[y] == b[x] {
                (x, y) = (x + 1, y + 1);
            }
            row.insert(k, x);
            if (x, y) == (b.len(), a.len()) {
                rows.push(row);
                return Some(back(a, b, &rows, k, from));
            }
        }
        rows.push(row);
    }
    None
}

/// The lines on the way to the end, which is on diagonal `k` of the last row.
fn back<'a>(
    a: &[&'a str],
    b: &[&'a str],
    rows: &[BTreeMap<isize, usize>],
    mut k: isize,
    from: impl Fn(&BTreeMap<isize, usize>, isize) -> Option<(usize, isize)>,
) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    let mut x = b.len();
    for d in (0..rows.len()).rev() {
        let step = if d == 0 { None } else { from(&rows[d - 1], k) };
        let start = step.map_or(0, |(x, _)| x);
        out.extend(b[start..x].iter().rev().map(|l| Line::Same(l)));
        let Some((_, before)) = step else { break };
        if before < k {
            out.push(Line::New(b[start - 1]));
            x = start - 1;
        } else {
            // `start` of `b` were taken, and one more of `a` than on the diagonal it comes from.
            out.push(Line::Gone(a[start.saturating_add_signed(-k) - 1]));
            x = start;
        }
        k = before;
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testgen::Rng;

    #[test]
    fn a_change_is_shown_with_the_lines_around_it() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15";
        let new = old.replace("2\n3", "two\n3").replace("15", "15\n16\n");
        let expected = "--- a.rok\n+++ a.rok\n@@ -1,5 +1,5 @@\n 1\n-2\n+two\n 3\n 4\n 5\n\
            @@ -12,4 +12,5 @@\n 12\n 13\n 14\n-15\n\\ No newline at end of file\n+15\n+16\n";
        assert_eq!(unified("a.rok", old, &new), expected);
        assert_eq!(unified("a", "", "x\n"), "--- a\n+++ a\n@@ -0,0 +1,1 @@\n+x\n");
        assert_eq!(unified("a", "x\n", ""), "--- a\n+++ a\n@@ -1,1 +0,0 @@\n-x\n");
        assert_eq!(unified("a", "x\n", "x\n"), "");
        assert!(unified("a b", "", "x\n").starts_with("--- a b\t\n+++ a b\t\n@@"));
    }

    /// The text that a diff makes of `old`, read by the rules of the format and checked against `old`.
    fn patched(old: &str, diff: &str) -> String {
        let old: Vec<_> = old.split_inclusive('\n').collect();
        let (mut out, mut at) = (String::new(), 0);
        let text = diff.replace("\n\\ No newline at end of file\n", "\u{0}");
        for line in text.split_inclusive(['\n', '\0']).skip(2) {
            if let Some(range) = line.strip_prefix("@@ -") {
                let (start, count) = range.split_once(' ').unwrap().0.split_once(',').unwrap();
                let start = start.parse::<usize>().unwrap() - usize::from(count != "0");
                out.extend(old[at..start].iter().copied());
                at = start;
                continue;
            }
            let body = line[1..].trim_end_matches('\0');
            if !line.starts_with('+') {
                assert_eq!(old[at], body);
                at += 1;
            }
            if !line.starts_with('-') {
                out.push_str(body);
            }
        }
        out.extend(old[at..].iter().copied());
        out
    }

    #[test]
    fn a_diff_makes_the_new_text_of_the_old_one() {
        let mut rng = Rng(2902);
        for round in 0..3_000 {
            // Now and then more changes than it looks for.
            let length = if round % 500 == 0 { 700 } else { 30 };
            let mut text =
                || (0..rng.below(length)).map(|_| rng.pick(&["a\n", "b\n", "c\n", "\n"])).collect::<String>() + rng.pick(&["", "x"]);
            let (old, new) = (text(), text());
            let diff = unified("a", &old, &new);
            if old == new {
                assert_eq!(diff, "");
            } else {
                assert_eq!(patched(&old, &diff), new, "{diff}");
            }
        }
    }
}
