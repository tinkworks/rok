//! `rok fix`: applies the changes that diagnostics suggest to one file, in rounds, and trusts none of them.
//!
//! A round asks what is wrong with the text as it is now and applies every fix that touches no other, each
//! whole or not at all. The next round sees the new text, so a fix that had to wait, or that another one made
//! possible, gets its turn. It ends when a round applies nothing.
//!
//! After each round the text is parsed again (`verify.rs`). A fix is refused if it brings a syntax error, or if
//! code or a comment outside its edits is no longer what it was, as after a replacement that opens a comment.
//!
//! That it means what was meant is for whoever suggests it: `b` replaced by `b + c` in `a * b` parses, so the parentheses
//! it needs have to be in the replacement.

#![deny(clippy::arithmetic_side_effects)]

mod verify;

use std::collections::BTreeMap;
use std::fmt;

use crate::syntax::{Span, TooLarge};
use verify::Source;

/// Text to put in place of `span`: an empty span inserts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub replacement: String,
}

/// A change that would remove one diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    /// The diagnostic's code.
    pub code: Option<&'static str>,
    pub message: String,
    /// The program surely means what its author meant. Any other fix is applied only when asked for.
    pub safe: bool,
    /// Made together or not at all. None overlap.
    pub edits: Vec<Edit>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Apply fixes that aren't marked safe too, and those that remove a comment.
    pub also_unsafe: bool,
}

/// The rounds after which it gives up. Fixes that need more are more likely to go on for ever.
pub const ROUNDS: usize = 10;

/// How often one round tries again without some fixes, after one that had to be refused.
const TRIES: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fixed {
    pub text: String,
    /// Round by round, and those of a round in the order of the text. The spans are those of the text of their round.
    pub applied: Vec<Fix>,
    /// Of each of them, where what its first edit wrote is in `text`.
    pub at: Vec<Span>,
    /// What was still suggested at the end and not applied.
    pub left: Vec<Left>,
    /// How many rounds changed the text.
    pub rounds: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    pub fix: Fix,
    pub why: Why,
}

/// Why a fix wasn't applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Why {
    /// It isn't marked safe.
    Unsafe,
    /// It would remove a comment, or cut one from outside. One that is changed by an edit wholly inside it, or emptied, is
    /// no loss: that is what such a fix is about.
    LosesComment,
    /// Its edits overlap, lie outside the text or cut a character, or it changes nothing.
    Malformed,
    /// The file would have a syntax error that it doesn't have now.
    BreaksSyntax,
    /// Code or a comment outside its edits would become something else.
    Spills,
    /// It and others undo each other, round after round.
    Circular,
    /// There were too many rounds, or too many refused fixes in one.
    GaveUp,
}

/// As the reason why a fix wasn't applied.
impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Why::Unsafe => "it may not be what you mean",
            Why::LosesComment => "it would remove a comment",
            Why::Malformed => "its edits can't be made here",
            Why::BreaksSyntax => "it would bring a syntax error",
            Why::Spills => "it would change what is around it",
            Why::Circular => "it and others undo each other",
            Why::GaveUp => "there were too many fixes to try",
        })
    }
}

/// Applies what `suggest` finds in the text, until it finds nothing more to apply. `suggest` is given the text
/// of each round, and where two fixes touch, the one it gives first wins.
pub fn fix(text: &str, options: Options, mut suggest: impl FnMut(&str) -> Vec<Fix>) -> Result<Fixed, TooLarge> {
    let mut now = Source::new(text.to_string())?;
    let mut applied: Vec<Fix> = Vec::new();
    let mut at: Vec<Span> = Vec::new();
    // The text at the start of each round, and how many fixes had been applied.
    let mut before: Vec<(String, usize)> = Vec::new();
    loop {
        let round = Round::run(&now, suggest(&now.text), options)?;
        let mut left = round.left;
        let give_up = |fixes: Vec<Fix>, why| fixes.into_iter().map(move |fix| Left { fix, why });
        let Some(next) = round.next else {
            return Ok(Fixed { text: now.text, applied, at, left, rounds: before.len() });
        };
        if before.len() >= ROUNDS {
            left.extend(give_up(round.applied, Why::GaveUp).chain(give_up(round.waiting, Why::GaveUp)));
            return Ok(Fixed { text: now.text, applied, at, left, rounds: before.len() });
        }
        before.push((std::mem::replace(&mut now, next).text, applied.len()));
        let moves = Moves::new(&round.applied);
        for s in &mut at {
            *s = Span { start: moves.of(s.start), end: moves.of(s.end) };
        }
        at.extend(round.applied.iter().filter_map(|f| f.edits.first()).map(|e| {
            let start = moves.of(e.span.start);
            Span { start, end: start.saturating_add(u32::try_from(e.replacement.len()).unwrap_or(u32::MAX)) }
        }));
        applied.extend(round.applied);
        if let Some(first) = before.iter().position(|(text, _)| *text == now.text) {
            // Back to a text it has been at: what was applied since then came to nothing.
            let undone = applied.split_off(before.get(first).map_or(0, |b| b.1));
            // The texts are the same, so those before it are where they were then: each round moved them there and back.
            at.truncate(applied.len());
            left.extend(give_up(undone, Why::Circular).chain(give_up(round.waiting, Why::Circular)));
            return Ok(Fixed { text: now.text, applied, at, left, rounds: first });
        }
    }
}

/// Where places in a text are after edits to it.
struct Moves {
    /// Each edit's span, in order, and how much longer the text is before it.
    edits: Vec<(Span, i64)>,
    /// How much longer it is after the last.
    all: i64,
}

impl Moves {
    fn new(fixes: &[Fix]) -> Moves {
        // The edits of one fix may be in the gaps of another.
        let mut edits: Vec<&Edit> = fixes.iter().flat_map(|f| &f.edits).collect();
        edits.sort_by_key(|e| (e.span.start, e.span.end));
        let mut all = 0i64;
        let place = |e: &Edit| {
            let before = all;
            all = all.saturating_add(verify::growth(e));
            (e.span, before)
        };
        let edits = edits.into_iter().map(place).collect();
        Moves { edits, all }
    }

    /// A place inside what an edit replaces goes to where that starts.
    fn of(&self, at: u32) -> u32 {
        let next = self.edits.partition_point(|(s, _)| s.start < at);
        let after = self.edits.get(next).map_or(self.all, |e| e.1);
        let (at, by) = match next.checked_sub(1).and_then(|i| self.edits.get(i)) {
            Some(&(span, before)) if at < span.end => (span.start, before),
            _ => (at, after),
        };
        u32::try_from(i64::from(at).saturating_add(by)).unwrap_or(0)
    }
}

/// What one round came to.
struct Round {
    /// The new text; `None` if nothing was applied.
    next: Option<Source>,
    applied: Vec<Fix>,
    /// Those that touch one that was applied.
    waiting: Vec<Fix>,
    left: Vec<Left>,
}

impl Round {
    fn run(now: &Source, fixes: Vec<Fix>, options: Options) -> Result<Round, TooLarge> {
        let mut left = Vec::new();
        let mut waiting = Vec::new();
        for mut fix in fixes {
            // An insertion goes before a replacement that starts at the same place.
            fix.edits.sort_by_key(|e| (e.span.start, e.span.end));
            let why = if malformed(&now.text, &fix.edits) {
                Why::Malformed
            } else if !fix.safe && !options.also_unsafe {
                Why::Unsafe
            } else if !options.also_unsafe && (now.cuts_into_comment(&fix.edits) || now.surely_loses_comment(&fix.edits)) {
                Why::LosesComment
            } else {
                waiting.push(fix);
                continue;
            };
            left.push(Left { fix, why });
        }
        let mut tries = TRIES;
        loop {
            let (mut chosen, others) = apart(waiting);
            waiting = others;
            // They don't touch, so their order says nothing, and mustn't: `admit` tries some of them together.
            chosen.sort_by_key(|f| f.edits.first().map(|e| e.span.start));
            let (next, applied) = admit(now, chosen, options, &mut left, &mut tries)?;
            // If all were refused, those that touch them can have their place in this round.
            if next.is_some() || waiting.is_empty() {
                return Ok(Round { next, applied, waiting, left });
            }
        }
    }
}

/// Whether edits, in order, can't be made as they say. Two insertions at one place have no order.
fn malformed(text: &str, edits: &[Edit]) -> bool {
    let overlap = |(a, b): (&Edit, &Edit)| b.span.start < a.span.end || a.span == b.span;
    let of = |e: &Edit| text.get(e.span.start as usize..e.span.end as usize);
    edits.iter().zip(edits.iter().skip(1)).any(overlap)
        || edits.iter().any(|e| of(e).is_none())
        || edits.iter().all(|e| of(e) == Some(&e.replacement))
}

/// The fixes that touch none before them, and the others. Two edits that only meet, with nothing between
/// them, touch: each may count on what the other changes.
fn apart(fixes: Vec<Fix>) -> (Vec<Fix>, Vec<Fix>) {
    let mut taken: BTreeMap<u32, u32> = BTreeMap::new();
    fixes.into_iter().partition(|fix| {
        // The taken spans are in order, so the last that starts early enough also ends last.
        let touches = |s: Span| taken.range(..=s.end).next_back().is_some_and(|(_, &end)| end >= s.start);
        let free = !fix.edits.iter().any(|e| touches(e.span));
        if free {
            // In order, so of an insertion and a replacement at one place the longer stays.
            taken.extend(fix.edits.iter().map(|e| (e.span.start, e.span.end)));
        }
        free
    })
}

/// Applies fixes that don't touch each other, without those that do harm. All at once if none does; else by
/// halves, so that one bad fix among many costs few tries.
fn admit(
    now: &Source,
    fixes: Vec<Fix>,
    options: Options,
    left: &mut Vec<Left>,
    tries: &mut usize,
) -> Result<(Option<Source>, Vec<Fix>), TooLarge> {
    let (mut next, mut good) = (None, Vec::new());
    let mut todo = vec![fixes];
    while let Some(mut some) = todo.pop() {
        if some.is_empty() {
            continue;
        }
        if *tries == 0 {
            left.extend(some.into_iter().map(|fix| Left { fix, why: Why::GaveUp }));
            continue;
        }
        let known = good.len();
        good.append(&mut some);
        let why = match now.apply(&good, options.also_unsafe)? {
            Ok(source) => {
                next = Some(source);
                continue;
            }
            Err(why) => why,
        };
        *tries = tries.saturating_sub(1);
        let mut some = good.split_off(known);
        if some.len() == 1 {
            left.extend(some.into_iter().map(|fix| Left { fix, why }));
        } else {
            let half = some.split_off(some.len().div_ceil(2));
            todo.push(half);
            todo.push(some);
        }
    }
    Ok((next, good))
}

#[cfg(test)]
mod tests;
