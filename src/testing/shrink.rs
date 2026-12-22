//! Makes a failing tape simpler while it still fails at the same place.
//!
//! A tape is simpler with fewer choices, or with as many and a lower one at the first difference. Every accepted
//! step is simpler than the last, so shrinking ends, and a limit on runs and time ends it sooner.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::ops::Range;
use std::time::Duration;

use super::tape::{Entry, Source, group_end};
use super::{Failure, Outcome, Test};

/// The numbers after a number that are changed together with it: enough for the next two or three integers.
const NEAR: usize = 8;

/// Above this many items or different numbers, no pairs of them are tried.
const FEW: usize = 24;

/// The runs or the time are used up.
pub(super) struct Spent;

pub(super) struct Shrinker<'a> {
    pub(super) test: &'a mut dyn Test,
    pub(super) best: Vec<Entry>,
    pub(super) failure: Failure,
    pub(super) runs: u32,
    pub(super) max_runs: u32,
    pub(super) clock: &'a dyn Fn() -> Duration,
    pub(super) deadline: Duration,
    /// Hashes of the tapes tried, so that none runs twice.
    pub(super) tried: HashSet<u64>,
}

impl Shrinker<'_> {
    /// Ends when no step makes the tape simpler. The slow steps wait until the quick ones leave no choice out any more,
    /// but not until they are stuck: those can lower two numbers in turn by a little for ever, where a slow step lowers
    /// both at once.
    pub(super) fn shrink(&mut self) -> Result<(), Spent> {
        if choices(&self.best).all(|(_, v)| v == 0) {
            return Ok(());
        }
        loop {
            let before = self.best.clone();
            self.empty_groups()?;
            self.delete_items()?;
            self.lower_each()?;
            if choices(&self.best).count() < choices(&before).count() {
                continue;
            }
            self.change_equal()?;
            self.change_near()?;
            self.exchange_near()?;
            self.sort_items()?;
            if self.best != before {
                continue;
            }
            self.join_lists()?;
            self.delete_two()?;
            if self.best == before {
                return Ok(());
            }
        }
    }

    /// Every loop asks, also where it finds nothing to try: that takes long too on a large tape.
    fn in_time(&self) -> Result<(), Spent> {
        if (self.clock)() >= self.deadline { Err(Spent) } else { Ok(()) }
    }

    /// Runs `tape` and keeps it if it is simpler and fails at the same place.
    fn attempt(&mut self, tape: &[Entry]) -> Result<bool, Spent> {
        self.in_time()?;
        let mut hasher = DefaultHasher::new();
        tape.hash(&mut hasher);
        if !self.tried.insert(hasher.finish()) {
            return Ok(false);
        }
        if self.runs >= self.max_runs {
            return Err(Spent);
        }
        self.runs += 1;
        let mut source = Source::replay(tape);
        let Ok(Outcome::Fail(failure)) = self.test.run(&mut source) else { return Ok(false) };
        let tape = source.into_tape();
        if failure.place != self.failure.place || !is_simpler(&tape, &self.best) {
            return Ok(false);
        }
        self.best = tape;
        self.failure = failure;
        Ok(true)
    }

    /// Gives each value its simplest, the outermost first. In an item, this ends the list there.
    fn empty_groups(&mut self) -> Result<(), Spent> {
        let mut at = 0;
        while at < self.best.len() {
            self.in_time()?;
            if matches!(self.best[at], Entry::Value | Entry::Item) {
                let inside = at + 1..group_end(&self.best, at) - 1;
                if choices(&self.best[inside.clone()]).any(|(_, v)| v > 0) {
                    self.attempt(&without(&self.best, inside))?;
                }
            }
            at += 1;
        }
        Ok(())
    }

    /// Deletes items of each list: all, then halves, down to one at a time.
    fn delete_items(&mut self) -> Result<(), Spent> {
        let mut at = 0;
        while at < self.best.len() {
            self.in_time()?;
            let mut chunk = items(&self.best, at).len();
            while chunk > 0 {
                let mut from = 0;
                loop {
                    let items = items(&self.best, at);
                    let Some(first) = items.get(from) else { break };
                    let last = &items[(from + chunk).min(items.len()) - 1];
                    if !self.attempt(&without(&self.best, first.start..last.end))? {
                        from += chunk;
                    }
                }
                chunk /= 2;
            }
            at += 1;
        }
        Ok(())
    }

    fn lower_each(&mut self) -> Result<(), Spent> {
        let mut nth = 0;
        while nth < numbers(&self.best).count() {
            self.change(&[nth], &[])?;
            nth += 1;
        }
        Ok(())
    }

    /// Changes equal numbers together, since a bug may need them equal: lowers all with one value, then all with one of
    /// two values, which keeps the difference between the two, and exchanges the two everywhere.
    fn change_equal(&mut self) -> Result<(), Spent> {
        let mut values: Vec<u64> = amounts(&self.best).map(|(_, v)| v).collect();
        values.sort_unstable();
        values.dedup();
        for value in values.iter().rev() {
            self.change(&self.nths(&[*value]), &[])?;
        }
        if values.len() > FEW {
            return Ok(());
        }
        for (nth, high) in values.iter().enumerate().rev() {
            for low in &values[..nth] {
                self.change(&self.nths(&[*low, *high]), &[])?;
                let mut exchanged = self.best.clone();
                for (at, v) in amounts(&self.best).filter(|(_, v)| v == low || v == high) {
                    exchanged[at] = Entry::Number(if v == *low { *high } else { *low });
                }
                if is_simpler(&exchanged, &self.best) {
                    self.attempt(&exchanged)?;
                }
            }
        }
        Ok(())
    }

    /// Which numbers are amounts with one of these values.
    fn nths(&self, values: &[u64]) -> Vec<usize> {
        let equal = |(_, (at, v)): &(usize, (usize, u64))| values.contains(v) && matches!(self.best[*at], Entry::Number(_));
        numbers(&self.best).enumerate().filter(equal).map(|(nth, _)| nth).collect()
    }

    /// Lowers a number and one near it together, which keeps their difference, or raises the other as much, which
    /// keeps their sum.
    fn change_near(&mut self) -> Result<(), Spent> {
        let mut nth = 0;
        while nth < numbers(&self.best).count() {
            for other in nth + 1..=nth + NEAR {
                self.change(&[nth, other], &[])?;
                self.change(&[nth], &[other])?;
            }
            nth += 1;
        }
        Ok(())
    }

    /// Exchanges an amount and the next one, and the sign after that: 10 and 0 become 0 and -10, with the same difference.
    fn exchange_near(&mut self) -> Result<(), Spent> {
        let mut nth = 0;
        loop {
            self.in_time()?;
            let pair: Vec<(usize, u64)> = amounts(&self.best).skip(nth).take(2).collect();
            let [(a, high), (b, low)] = pair[..] else { return Ok(()) };
            if high > low
                && let Some(Entry::Choice(sign @ 0..=1)) = self.best.get(b + 1)
            {
                let mut tape = self.best.clone();
                tape[a] = Entry::Number(low);
                tape[b] = Entry::Number(high);
                tape[b + 1] = Entry::Choice(1 - sign);
                self.attempt(&tape)?;
            }
            nth += 1;
        }
    }

    /// Lowers some numbers, and raises others, by as much as still fails: first by the whole value, then by halves
    /// of it, then by multiples of small steps, for a bug that only one number in a few has. Numbers are named by
    /// their place among the numbers, which an accepted step can change; every step is checked, so that costs only runs.
    fn change(&mut self, lower: &[usize], raise: &[usize]) -> Result<(), Spent> {
        let lowest = |tape: &[Entry]| {
            let values: Vec<u64> = numbers(tape).map(|(_, v)| v).collect();
            lower.iter().map(|nth| values.get(*nth).copied().unwrap_or(0)).min().unwrap_or(0)
        };
        self.in_time()?;
        let mut by = lowest(&self.best);
        while by > 0 {
            // Twice, for what halving rounds off. More often could be one step for each multiple of `by`.
            let _ = self.change_by(lower, raise, by)? && self.change_by(lower, raise, by)?;
            by /= 2;
        }
        for small in 2..=8.min(lowest(&self.best)) {
            let mut by = small;
            while self.change_by(lower, raise, by)? {
                by = by.saturating_mul(2);
            }
            while by > small {
                by /= 2;
                self.change_by(lower, raise, by)?;
            }
        }
        Ok(())
    }

    fn change_by(&mut self, lower: &[usize], raise: &[usize], by: u64) -> Result<bool, Spent> {
        let mut tape = self.best.clone();
        let places: Vec<(usize, u64)> = numbers(&tape).collect();
        for (nths, lowers) in [(lower, true), (raise, false)] {
            for nth in nths {
                let changed = places.get(*nth).and_then(|(at, v)| {
                    let v = if lowers { v.checked_sub(by) } else { v.checked_add(by) };
                    v.map(|v| (*at, v))
                });
                let Some((at, v)) = changed else { return Ok(false) };
                set(&mut tape[at], v);
            }
        }
        self.attempt(&tape)
    }

    /// Swaps neighbors in a list when that is simpler, so that the same items end in the same order.
    fn sort_items(&mut self) -> Result<(), Spent> {
        let mut at = 0;
        while at < self.best.len() {
            self.in_time()?;
            let mut nth = 1;
            while let Some([a, b]) = items(&self.best, at).get(nth - 1..=nth) {
                let (first, second) = (&self.best[a.clone()], &self.best[b.clone()]);
                let tape = [&self.best[..a.start], second, first, &self.best[b.end..]].concat();
                let swapped = is_simpler(&tape, &self.best) && self.attempt(&tape)?;
                nth = if swapped { nth.saturating_sub(1).max(1) } else { nth + 1 };
            }
            at += 1;
        }
        Ok(())
    }

    /// Joins two lists that are next to each other in a list: a bug may need many items in all.
    fn join_lists(&mut self) -> Result<(), Spent> {
        let mut at = 0;
        while at < self.best.len() {
            self.in_time()?;
            let mut nth = 1;
            while let Some([a, b]) = items(&self.best, at).get(nth - 1..=nth) {
                // An item is `[1 (…)]`: its value opens two entries after its start.
                let (first, second) = (items(&self.best, a.start + 2), items(&self.best, b.start + 2));
                let joined = if let (Some(last), Some(next), Some(end)) = (first.last(), second.first(), second.last()) {
                    let tape = [&self.best[..last.end], &self.best[next.start..end.end], &self.best[end.end..]].concat();
                    self.attempt(&tape)?
                } else {
                    false
                };
                if !joined {
                    nth += 1;
                }
            }
            at += 1;
        }
        Ok(())
    }

    /// Deletes an item together with another, as an `open` and its `close`, or while lowering a number by one, as an
    /// index into what the items make.
    fn delete_two(&mut self) -> Result<(), Spent> {
        while self.delete_one_and_more()? {}
        Ok(())
    }

    fn delete_one_and_more(&mut self) -> Result<bool, Spent> {
        let all: Vec<Range<usize>> = (0..self.best.len()).flat_map(|at| items(&self.best, at)).collect();
        let before = self.best.clone();
        for (nth, a) in all.iter().enumerate() {
            for (at, value) in numbers(&before).filter(|(at, v)| *v > 0 && !a.contains(at)) {
                let mut tape = before.clone();
                set(&mut tape[at], value - 1);
                if self.attempt(&without(&tape, a.clone()))? {
                    return Ok(true);
                }
            }
            if all.len() > FEW {
                continue;
            }
            for b in all.iter().skip(nth + 1).filter(|b| b.start >= a.end) {
                // The later one first, so that the earlier one keeps its place.
                if self.attempt(&without(&without(&before, b.clone()), a.clone()))? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

/// The choices on a tape, with their index.
fn choices(tape: &[Entry]) -> impl Iterator<Item = (usize, u64)> {
    tape.iter().enumerate().filter_map(|(at, entry)| if let Entry::Choice(v) | Entry::Number(v) = entry { Some((at, *v)) } else { None })
}

fn set(entry: &mut Entry, to: u64) {
    if let Entry::Choice(v) | Entry::Number(v) = entry {
        *v = to;
    }
}

fn amounts(tape: &[Entry]) -> impl Iterator<Item = (usize, u64)> {
    tape.iter().enumerate().filter_map(|(at, entry)| if let Entry::Number(v) = entry { Some((at, *v)) } else { None })
}

/// The choices that say what a value is, and not whether a list has one more item: `empty_groups` changes those.
fn numbers(tape: &[Entry]) -> impl Iterator<Item = (usize, u64)> {
    choices(tape).filter(|(at, _)| at.checked_sub(1).is_none_or(|before| tape[before] != Entry::Item))
}

fn is_simpler(a: &[Entry], b: &[Entry]) -> bool {
    let len = |tape| choices(tape).count();
    let values = |tape| choices(tape).map(|(_, v)| v);
    len(a).cmp(&len(b)).then_with(|| values(a).cmp(values(b))).is_lt()
}

/// The items directly in the value that opens at `at`, without the one that ends the list. None if no value does.
fn items(tape: &[Entry], at: usize) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    if tape.get(at) != Some(&Entry::Value) {
        return found;
    }
    let mut next = at + 1;
    while tape.get(next) == Some(&Entry::Item) {
        let end = group_end(tape, next);
        if tape.get(next + 1) == Some(&Entry::Choice(1)) {
            found.push(next..end);
        }
        next = end;
    }
    found
}

fn without(tape: &[Entry], range: Range<usize>) -> Vec<Entry> {
    [&tape[..range.start], &tape[range.end..]].concat()
}
