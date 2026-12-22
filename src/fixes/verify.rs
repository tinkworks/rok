//! Makes edits and checks what they did: the text still parses, and what is outside them is what it was.

use std::collections::BTreeMap;

use super::{Edit, Fix, Why};
use crate::syntax::{Kind, Span, TooLarge, Tree, parse, trivia};

/// A text and what the checks need of it.
pub(super) struct Source {
    pub(super) text: String,
    /// The tokens and the comments, in order. Only whitespace isn't here.
    items: Vec<(Kind, Span)>,
    /// How often it has each syntax error.
    errors: BTreeMap<&'static str, usize>,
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
        let mut errors = BTreeMap::new();
        for d in tree.diagnostics() {
            let n: &mut usize = errors.entry(d.message).or_default();
            *n = n.saturating_add(1);
        }
        let items = items(&tree, &text);
        Ok(Source { text, items, errors })
    }

    /// The text with the fixes made, or why it can't be. They are well-formed and don't touch each other.
    pub(super) fn apply(&self, fixes: &[Fix]) -> Result<Result<Source, Why>, TooLarge> {
        let mut edits: Vec<&Edit> = fixes.iter().flat_map(|f| &f.edits).collect();
        edits.sort_by_key(|e| (e.span.start, e.span.end));
        let mut out = String::with_capacity(self.text.len());
        let mut from = 0;
        for e in &edits {
            out.push_str(self.text.get(from..e.span.start as usize).unwrap_or_default());
            out.push_str(&e.replacement);
            from = e.span.end as usize;
        }
        out.push_str(self.text.get(from..).unwrap_or_default());
        let new = Source::new(out)?;
        if new.errors.iter().any(|(message, n)| self.errors.get(message).is_none_or(|before| n > before)) {
            return Ok(Err(Why::BreaksSyntax));
        }
        Ok(if self.kept(&new, &edits) { Ok(new) } else { Err(Why::Spills) })
    }

    /// Whether an edit covers a whole comment that isn't in the fix's new text.
    pub(super) fn loses_comment(&self, edits: &[Edit]) -> bool {
        edits.iter().any(|e| {
            let first = self.items.partition_point(|(_, s)| s.start < e.span.start);
            let covered = self.items.iter().skip(first).take_while(|(_, s)| s.end <= e.span.end);
            covered.filter(|(kind, _)| is_comment(*kind)).any(|(_, s)| {
                let comment = self.text.get(s.start as usize..s.end as usize).unwrap_or_default();
                !edits.iter().any(|e| e.replacement.contains(comment))
            })
        })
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

fn growth(e: &Edit) -> i64 {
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
