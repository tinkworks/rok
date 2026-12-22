//! The choices a value is made from, in groups: one group for each value and one for each item of a list.
//!
//! The groups keep a changed tape in step with what reads it. A value reads only its own group: what it leaves is
//! dropped and what is missing is 0, the simplest choice. So an edit inside one value never shifts another's choices,
//! an empty group is the simplest value of any type, and every tape is a valid one.

use std::fmt::Write as _;

use super::Undrawable;

/// The most entries on one tape, without the [`Entry::Close`]s: a group that was opened can always be closed. It
/// bounds the memory and the time of a case.
pub const LIMIT: usize = 16_384;

/// The most items in one list.
pub const LONGEST: u64 = 64;

/// What the end of a list takes, `[0]`. A list has room for it from its start, so ending one never fails.
const END: usize = 2;

/// How deep values may nest, so that a chain of types can't overflow the stack.
const DEEPEST: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Entry {
    /// One of a few: a variant, a sign, whether a list goes on. From 0, the simplest, to a maximum that whoever draws
    /// it knows.
    Choice(u64),
    /// The same, but an amount. Only shrinking looks at the difference, and the text of a tape doesn't have it.
    Number(u64),
    /// The start of a value's group.
    Value,
    /// The start of a list item's group: its first choice says whether there is an item (1) or the list ends (0).
    Item,
    Close,
}

/// The index after the group that opens at `open`.
pub(super) fn group_end(tape: &[Entry], open: usize) -> usize {
    let mut depth = 0_usize;
    for (i, entry) in tape.iter().enumerate().skip(open) {
        match entry {
            Entry::Choice(_) | Entry::Number(_) => {}
            Entry::Value | Entry::Item => depth += 1,
            Entry::Close => depth = depth.saturating_sub(1),
        }
        if depth == 0 {
            return i + 1;
        }
    }
    tape.len()
}

/// `(5 0)` is a value and `[1 (5 0)]` an item with one.
pub fn to_text(tape: &[Entry]) -> String {
    let mut out = String::new();
    let mut opened = Vec::new();
    for (i, entry) in tape.iter().enumerate() {
        if i > 0 && *entry != Entry::Close && !matches!(tape[i - 1], Entry::Value | Entry::Item) {
            out.push(' ');
        }
        match entry {
            Entry::Choice(v) | Entry::Number(v) => {
                let _ = write!(out, "{v}");
            }
            Entry::Value => {
                out.push('(');
                opened.push(')');
            }
            Entry::Item => {
                out.push('[');
                opened.push(']');
            }
            Entry::Close => out.push(opened.pop().unwrap_or(')')),
        }
    }
    out
}

/// Reads what [`to_text`] wrote. `None` for anything else, and for a tape over the limit.
pub fn from_text(text: &str) -> Option<Vec<Entry>> {
    let mut tape = Vec::new();
    let mut opened = Vec::new();
    let mut closed = 0;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let mut taken = c.len_utf8();
        match c {
            ' ' => {}
            '(' => {
                tape.push(Entry::Value);
                opened.push(')');
            }
            '[' => {
                tape.push(Entry::Item);
                opened.push(']');
            }
            ')' | ']' => {
                if opened.pop() != Some(c) {
                    return None;
                }
                tape.push(Entry::Close);
                closed += 1;
            }
            _ => {
                taken = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                tape.push(Entry::Choice(rest[..taken].parse().ok()?));
            }
        }
        if tape.len() - closed > LIMIT {
            return None;
        }
        rest = &rest[taken..];
    }
    opened.is_empty().then_some(tape)
}

/// `SplitMix64`: enough randomness for test input, and no dependency.
struct Rng(u64);

impl Rng {
    fn random(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// From 0 to `max`, both included.
    fn up_to(&mut self, max: u64) -> u64 {
        let n = self.random();
        max.checked_add(1).map_or(n, |values| n % values)
    }

    /// Mostly numbers that bugs sit at: small ones, the maximum, and those around a power of two.
    fn number(&mut self, max: u64) -> u64 {
        let n = match self.up_to(9) {
            0..=3 => self.up_to(16),
            4 | 5 => max.saturating_sub(self.up_to(2)),
            6 | 7 => (1_u64 << self.up_to(63)).saturating_add(self.up_to(2)).saturating_sub(1),
            _ => {
                let bits = self.up_to(63);
                self.random() >> bits
            }
        };
        if n <= max { n } else { self.up_to(max) }
    }
}

enum Input<'a> {
    Random {
        rng: Rng,
        /// The most items a list gets: the first cases are small.
        size: u64,
        /// Drawn before in this case. Drawing one again finds bugs that need two equal values.
        numbers: Vec<u64>,
    },
    Tape {
        tape: &'a [Entry],
        at: usize,
        /// How many groups are open that the tape doesn't have: everything in them is 0.
        missing: usize,
    },
}

/// Where a case's choices come from, random or a tape. It records those it gave.
pub struct Source<'a> {
    input: Input<'a>,
    record: Vec<Entry>,
    /// How much of [`LIMIT`] is taken.
    used: usize,
    depth: usize,
    lists: u32,
}

impl<'a> Source<'a> {
    /// The random case with this number in the run with this seed. A case doesn't depend on those before it.
    pub fn random(seed: u64, case: u32) -> Self {
        let mut rng = Rng(seed ^ Rng(u64::from(case)).random());
        rng.random();
        Self::new(Input::Random { rng, size: u64::from(case).min(LONGEST), numbers: Vec::new() })
    }

    pub fn replay(tape: &'a [Entry]) -> Self {
        Self::new(Input::Tape { tape, at: 0, missing: 0 })
    }

    fn new(input: Input<'a>) -> Self {
        Self { input, record: Vec::new(), used: 0, depth: 0, lists: 0 }
    }

    /// The choices given so far, each within its maximum.
    pub fn into_tape(self) -> Vec<Entry> {
        self.record
    }

    fn push(&mut self, entry: Entry) -> Result<(), Undrawable> {
        if entry != Entry::Close {
            self.take(1)?;
        }
        self.record.push(entry);
        Ok(())
    }

    fn take(&mut self, entries: usize) -> Result<(), Undrawable> {
        if LIMIT - self.used < entries {
            return Err(Undrawable::TooLarge);
        }
        self.used += entries;
        Ok(())
    }

    /// A choice from 0 to `max`, recorded as `entry` makes it. `random` picks it when there is no tape.
    fn choose(
        &mut self,
        entry: fn(u64) -> Entry,
        max: u64,
        random: impl FnOnce(&mut Rng, &mut Vec<u64>) -> u64,
    ) -> Result<u64, Undrawable> {
        let choice = match &mut self.input {
            Input::Random { rng, numbers, .. } => random(rng, numbers),
            Input::Tape { tape, at, missing: 0 } => match tape.get(*at) {
                Some(Entry::Choice(v) | Entry::Number(v)) => {
                    *at += 1;
                    *v
                }
                _ => 0,
            },
            Input::Tape { .. } => 0,
        };
        let choice = choice.min(max);
        self.push(entry(choice))?;
        Ok(choice)
    }

    /// Any choice from 0 to `max` is as likely as another.
    pub fn index(&mut self, max: u64) -> Result<u64, Undrawable> {
        self.choose(Entry::Choice, max, |rng, _| rng.up_to(max))
    }

    /// Edge cases, and numbers this case has already, are more likely.
    pub fn number(&mut self, max: u64) -> Result<u64, Undrawable> {
        self.choose(Entry::Number, max, |rng, numbers| {
            let seen = u64::try_from(numbers.len()).unwrap_or(0);
            let again = if seen > 0 && rng.up_to(7) == 0 { usize::try_from(rng.up_to(seen - 1)).ok() } else { None };
            let n = again.and_then(|i| numbers.get(i).copied()).unwrap_or_else(|| rng.number(max));
            numbers.push(n);
            n
        })
    }

    /// Draws one value in a group of its own.
    pub fn value<T>(&mut self, draw: impl FnOnce(&mut Self) -> Result<T, Undrawable>) -> Result<T, Undrawable> {
        self.group(Entry::Value, draw)
    }

    /// Draws items until `item` returns false or the list ends: at most [`LONGEST`].
    pub fn list(&mut self, mut item: impl FnMut(&mut Self) -> Result<bool, Undrawable>) -> Result<(), Undrawable> {
        let target = match &mut self.input {
            // A list in a list is shorter, or a case would have thousands of items. But it can always have one.
            Input::Random { rng, size, .. } => {
                let most = (*size >> self.lists.saturating_mul(2).min(63)).max(1.min(*size));
                let most = if rng.up_to(1) == 0 { most.min(4) } else { most };
                rng.up_to(most)
            }
            Input::Tape { .. } => 0,
        };
        self.lists += 1;
        self.value(|s| {
            s.take(END)?;
            for i in 0..=LONGEST {
                s.used -= END;
                let go_on = s.group(Entry::Item, |s| {
                    let more = s.choose(Entry::Choice, u64::from(i < LONGEST), |_, _| u64::from(i < target))?;
                    if more == 0 {
                        return Ok(false);
                    }
                    s.take(END)?;
                    item(s)
                })?;
                if !go_on {
                    break;
                }
            }
            Ok(())
        })?;
        self.lists -= 1;
        Ok(())
    }

    fn group<T>(&mut self, open: Entry, draw: impl FnOnce(&mut Self) -> Result<T, Undrawable>) -> Result<T, Undrawable> {
        if self.depth == DEEPEST {
            return Err(Undrawable::TooLarge);
        }
        self.depth += 1;
        self.push(open)?;
        let mut inside = None;
        if let Input::Tape { tape, at, missing } = &mut self.input {
            if *missing == 0 {
                while matches!(tape.get(*at), Some(Entry::Choice(_) | Entry::Number(_))) {
                    *at += 1;
                }
            }
            if *missing == 0 && matches!(tape.get(*at), Some(Entry::Value | Entry::Item)) {
                inside = Some(group_end(tape, *at));
                *at += 1;
            } else {
                *missing += 1;
            }
        }
        let value = draw(self)?;
        if let Input::Tape { at, missing, .. } = &mut self.input {
            match inside {
                Some(end) => *at = end,
                None => *missing -= 1,
            }
        }
        self.push(Entry::Close)?;
        self.depth -= 1;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Entry::{Choice, Close, Item, Value};

    /// A list of pairs, then one number.
    fn draw(source: &mut Source<'_>) -> (Vec<(u64, u64)>, u64) {
        let mut pairs = Vec::new();
        source
            .list(|s| {
                pairs.push(s.value(|s| Ok((s.number(100)?, s.number(1)?)))?);
                Ok(true)
            })
            .unwrap();
        (pairs, source.value(|s| s.number(u64::MAX)).unwrap())
    }

    #[test]
    fn a_tape_gives_the_same_values_and_the_same_tape() {
        for case in 0..500 {
            let mut random = Source::random(7, case);
            let values = draw(&mut random);
            let tape = random.into_tape();
            let mut replay = Source::replay(&tape);
            assert_eq!(draw(&mut replay), values);
            assert_eq!(replay.into_tape(), tape);
            let read = from_text(&to_text(&tape)).unwrap();
            let mut replay = Source::replay(&read);
            assert_eq!(draw(&mut replay), values);
            assert_eq!(replay.into_tape(), tape);
        }
    }

    #[test]
    fn an_edit_in_one_value_leaves_the_others() {
        let tape = from_text("([1 (5 1)] [1 (6 0)] [0]) (9)").unwrap();
        assert_eq!(draw(&mut Source::replay(&tape)), (vec![(5, 1), (6, 0)], 9));
        for (text, pairs) in [
            ("([1 (5 1 3 (4))] [1 (6 0)] [0] 8 [1]) (9)", vec![(5, 1), (6, 0)]),
            ("([1 ()] [1 (6)] [0]) (9)", vec![(0, 0), (6, 0)]),
            ("([1 (500 7)]) (9)", vec![(100, 1)]),
            ("() (9)", vec![]),
        ] {
            assert_eq!(draw(&mut Source::replay(&from_text(text).unwrap())), (pairs, 9), "{text}");
        }
    }

    #[test]
    fn any_tape_is_a_valid_one() {
        let mut rng = Rng(3);
        for _ in 0..5_000 {
            let tape: Vec<Entry> = (0..rng.up_to(40))
                .map(|_| match rng.up_to(4) {
                    0 => Value,
                    1 => Item,
                    2 => Close,
                    _ => Choice(rng.number(u64::MAX)),
                })
                .collect();
            let mut once = Source::replay(&tape);
            let values = draw(&mut once);
            assert!(values.0.iter().all(|p| p.0 <= 100 && p.1 <= 1));
            let clean = once.into_tape();
            let mut twice = Source::replay(&clean);
            assert_eq!(draw(&mut twice), values, "{tape:?}");
            assert_eq!(twice.into_tape(), clean);
        }
    }

    #[test]
    fn text_that_is_no_tape_is_refused() {
        for text in ["(", ")", "(]", "[)", "x", "-1", "1,2", "18446744073709551616", "(1))"] {
            assert_eq!(from_text(text), None, "{text}");
        }
        assert_eq!(from_text(&"1 ".repeat(LIMIT + 1)), None);
    }
}
