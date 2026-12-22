//! Makes edits and checks what they did: the text still parses, and what is outside them is what it was.

use std::collections::BTreeMap;
use std::ops::Range;

use super::{Edit, Fix, Why};
use crate::syntax::{Kind, Span, TooLarge, Tree, lex, parse, trivia};

/// A text and what the checks need of it.
pub(super) struct Source {
    pub(super) text: String,
    /// The tokens and the comments, in order. Only whitespace isn't here.
    items: Vec<(Kind, Span)>,
    /// Where it has each syntax error, in order.
    errors: Vec<(u32, &'static str)>,
    /// How many more it has that the tree doesn't keep.
    omitted: usize,
}

fn is_comment(kind: Kind) -> bool {
    kind.is_trivia()
}

/// Text in a comment, in a string and elsewhere are never the same.
fn class(kind: Kind) -> u8 {
    match kind {
        Kind::Str => 1,
        k if is_comment(k) => 2,
        _ => 0,
    }
}

impl Source {
    pub(super) fn new(text: String) -> Result<Source, TooLarge> {
        let tree = parse(&text)?;
        let mut errors: Vec<_> = tree.diagnostics().iter().map(|d| (d.span.start, d.message)).collect();
        errors.sort_unstable();
        let items = items(&tree, &text);
        Ok(Source { text, items, errors, omitted: tree.omitted() })
    }

    /// The text with the fixes made, or why it can't be. They are well-formed and don't touch each other.
    pub(super) fn apply(&self, fixes: &[Fix], comments_too: bool) -> Result<Result<Source, Why>, TooLarge> {
        let mut edits: Vec<(&Edit, usize)> = fixes.iter().enumerate().flat_map(|(n, f)| f.edits.iter().map(move |e| (e, n))).collect();
        edits.sort_by_key(|(e, _)| (e.span.start, e.span.end));
        // Where each fix's replacements are in the new text.
        let mut places = vec![Vec::new(); fixes.len()];
        let mut out = String::with_capacity(self.text.len());
        let mut from = 0;
        for &(e, n) in &edits {
            out.push_str(self.text.get(from..e.span.start as usize).unwrap_or_default());
            let start = out.len();
            out.push_str(&e.replacement);
            if let Some(places) = places.get_mut(n) {
                places.push(start..out.len());
            }
            from = e.span.end as usize;
        }
        out.push_str(self.text.get(from..).unwrap_or_default());
        let new = Source::new(out)?;
        let kept = |fix: &Fix, places: &[Range<usize>]| {
            let of = self.covered(&fix.edits);
            of.is_empty() || !missing(of, places.iter().flat_map(|p| new.comments_from(p)))
        };
        if !comments_too && !fixes.iter().zip(&places).all(|(fix, places)| kept(fix, places)) {
            return Ok(Err(Why::LosesComment));
        }
        let edits: Vec<&Edit> = edits.into_iter().map(|(e, _)| e).collect();
        if !self.had_errors_of(&new, &edits) {
            return Ok(Err(Why::BreaksSyntax));
        }
        Ok(if self.kept(&new, &edits) { Ok(new) } else { Err(Why::Spills) })
    }

    /// Whether each syntax error of the new text is one that this text has, in the same place. A count of them
    /// isn't enough: one that goes may not make room for one that comes elsewhere. One where an edit starts or
    /// ends may be on either side of what was put there. One inside what was replaced is gone, so an error in
    /// the replacement is new.
    fn had_errors_of(&self, new: &Source, edits: &[&Edit]) -> bool {
        // By message and place in the new text, the old errors that can be there.
        let mut places: BTreeMap<(&str, i64), Vec<usize>> = BTreeMap::new();
        let mut passed = edits.iter().peekable();
        let mut moved = 0i64;
        for (n, &(at, message)) in self.errors.iter().enumerate() {
            while let Some(e) = passed.next_if(|e| e.span.end < at) {
                moved = moved.saturating_add(growth(e));
            }
            let mut put = |moved| places.entry((message, i64::from(at).saturating_add(moved))).or_default().push(n);
            let mut after = moved;
            // It is free on the left if nothing that ends here has started before.
            let mut inside = false;
            let mut left = true;
            for e in passed.clone().take_while(|e| e.span.start <= at) {
                inside |= e.span.start < at && at < e.span.end;
                left &= e.span.start == at;
                if e.span.end == at {
                    after = after.saturating_add(growth(e));
                }
            }
            if !inside && left {
                put(moved);
            }
            if !inside && (!left || after != moved) {
                put(after);
            }
        }
        let mut used = vec![false; self.errors.len()];
        let mut had = |&(at, message): &(u32, &'static str)| {
            let old = places.get(&(message, i64::from(at)))?.iter().copied().find(|&n| used.get(n) == Some(&false))?;
            used.get_mut(old).map(|used| *used = true)
        };
        new.omitted <= self.omitted && new.errors.iter().all(|e| had(e).is_some())
    }

    /// The comments that edits cover whole.
    fn covered(&self, edits: &[Edit]) -> Vec<&str> {
        let of = |e: &Edit| {
            let first = self.items.partition_point(|(_, s)| s.start < e.span.start);
            let end = e.span.end;
            self.items.iter().skip(first).take_while(move |(_, s)| s.end <= end)
        };
        edits.iter().flat_map(of).filter_map(|item| self.comment(item)).collect()
    }

    /// The comments that start in a part of the text.
    fn comments_from(&self, part: &Range<usize>) -> impl Iterator<Item = &str> {
        let first = self.items.partition_point(|(_, s)| (s.start as usize) < part.start);
        let end = part.end;
        self.items.iter().skip(first).take_while(move |(_, s)| (s.start as usize) < end).filter_map(|item| self.comment(item))
    }

    fn comment(&self, (kind, span): &(Kind, Span)) -> Option<&str> {
        self.text.get(span.start as usize..span.end as usize).filter(|_| is_comment(*kind))
    }

    /// Whether an edit takes a part of a comment together with something outside it. What is left would be a comment with
    /// other words, or none, and nobody could tell that from a change to the comment itself.
    pub(super) fn cuts_into_comment(&self, edits: &[Edit]) -> bool {
        let crosses = |e: &Edit| {
            let first = self.items.partition_point(|(_, s)| s.end <= e.span.start);
            let touched = self.items.iter().skip(first).take_while(|(_, s)| s.start < e.span.end);
            touched.filter(|(kind, _)| is_comment(*kind)).any(|(_, s)| {
                let inside = s.start <= e.span.start && e.span.end <= s.end;
                let covers = e.span.start <= s.start && s.end <= e.span.end;
                !inside && !covers
            })
        };
        edits.iter().any(crosses)
    }

    /// Whether edits cover a whole comment that is no comment of the new text put there. `apply` looks again, at what
    /// the replacements are where they stand; this only spares it a parse.
    pub(super) fn surely_loses_comment(&self, edits: &[Edit]) -> bool {
        let covered = self.covered(edits);
        !covered.is_empty() && missing(covered, edits.iter().flat_map(|e| comments(&e.replacement)))
    }

    /// Whether every token and comment outside the edits is in the new text, the same and in its place. One
    /// that an edit cuts or meets may have changed, as `0` does when `u64` is put after it, but what is left
    /// of it has to be in one piece, on its own, and be text of the same class.
    fn kept(&self, new: &Source, edits: &[&Edit]) -> bool {
        let mut edits = edits.iter().peekable();
        // How far the text after the last edit that was passed has moved.
        let mut moved = 0i64;
        let mut at = 0usize;
        // The item of the new text that has what is left of the last one.
        let mut holds: Option<usize> = None;
        for &(kind, span) in &self.items {
            // Edits that end before it.
            while let Some(e) = edits.next_if(|e| e.span.end < span.start) {
                moved = moved.saturating_add(growth(e));
            }
            // What is left of it between the edits that cut or meet it. The last of them may meet the next
            // item too, so they are only looked at here.
            let mut ahead = edits.clone();
            let (mut start, mut shift) = (span.start, moved);
            let mut whole = true;
            let mut own = None;
            loop {
                let edit = ahead.next_if(|e| e.span.start <= span.end);
                let end = edit.map_or(span.end, |e| e.span.start);
                whole &= edit.is_none();
                if start < end {
                    let (from, to) = (i64::from(start).saturating_add(shift), i64::from(end).saturating_add(shift));
                    while new.items.get(at).is_some_and(|(_, s)| i64::from(s.end) <= from) {
                        at = at.saturating_add(1);
                    }
                    let Some(&(found, s)) = new.items.get(at) else { return false };
                    let (s, e) = (i64::from(s.start), i64::from(s.end));
                    if from < s || e < to || class(found) != class(kind) || holds == Some(at) {
                        return false;
                    }
                    if whole && (found, s, e) != (kind, from, to) {
                        return false;
                    }
                    own = Some(at);
                }
                let Some(e) = edit else { break };
                start = start.max(e.span.end);
                shift = shift.saturating_add(growth(e));
            }
            holds = own.or(holds);
        }
        true
    }
}

/// Whether some of `wanted` isn't in `found`, each as often as it is there.
fn missing<'a>(mut wanted: Vec<&'a str>, found: impl Iterator<Item = &'a str>) -> bool {
    for f in found {
        if let Some(i) = wanted.iter().position(|w| *w == f) {
            wanted.swap_remove(i);
        }
    }
    !wanted.is_empty()
}

/// The comments of a text on its own.
fn comments(text: &str) -> Vec<&str> {
    let Ok(tokens) = lex(text) else { return Vec::new() };
    let all = (0..tokens.len()).flat_map(|t| trivia(text, tokens.trivia_before(t)));
    all.filter(|(kind, _)| *kind != Kind::Whitespace).filter_map(|(_, s)| text.get(s.start as usize..s.end as usize)).collect()
}

pub(super) fn growth(e: &Edit) -> i64 {
    let new = i64::try_from(e.replacement.len()).unwrap_or(i64::MAX);
    new.saturating_sub(i64::from(e.span.end.saturating_sub(e.span.start)))
}

fn items(tree: &Tree, text: &str) -> Vec<(Kind, Span)> {
    let tokens = tree.tokens();
    let mut out = Vec::with_capacity(tokens.len());
    for t in 0..tokens.len() {
        out.extend(trivia(text, tokens.trivia_before(t)).filter(|(kind, _)| *kind != Kind::Whitespace));
        if tokens.kind(t) != Kind::Eof {
            out.push((tokens.kind(t), tokens.span(t)));
        }
    }
    out
}
