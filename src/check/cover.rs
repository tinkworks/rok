//! Whether the arms of a `when` cover every case (#104): what is missing, which arms never run and why, and in
//! what order to test the value. It knows patterns and kinds as data, and nothing of trees or types.
//!
//! One walk answers all three. It holds a group of arms that may still fit, takes the first test that the
//! first arm needs, and sorts the arms by their answers to it: one that doesn't ask goes to every answer. The
//! cases that no arm of the group names are one answer more. A group without arms is a missing case; one whose
//! first arm asks nothing more has found its arm. An arm with a condition covers nothing: the rest of its group
//! goes on after it.
//!
//! `x | y` isn't written out as two arms, for `A(x | y, x | y, …)` would be 2, 4, 8, … of them. An arm chooses when
//! the place is tested, and answers that leave the same to do go on as one group, which knows all that was chosen.
//!
//! The problem is NP-complete, so the walk counts steps and gives up at [`LIMIT`]: a number and not a time, so
//! that a program is accepted on every machine or on none. Nothing here calls itself, whatever the patterns.
#![cfg_attr(not(test), expect(dead_code, reason = "the checker calls it once `when` parses (#104)"))]

use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// Only looked up, never gone through, so no result depends on an order.
type Map<K, V> = HashMap<K, V, BuildHasherDefault<IndexHasher>>;

/// A fast hash of indices. `known` also hashes numbers from the source; ones chosen to collide only make a
/// `when` slower, and the limit on steps bounds that.
#[derive(Default)]
struct IndexHasher(u64);

impl Hasher for IndexHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.write_u64(n.into());
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(n.into());
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517C_C1B7_2722_0A95);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn finish(&self) -> u64 {
        // A table reads the low bits and the highest seven.
        self.0 ^ (self.0 >> 32)
    }
}

/// How many steps a `when` may take. A step is an arm looked at in a group, or a test it still has to make there.
pub(super) const LIMIT: usize = 100_000;
/// How many examples of missing cases there are at most.
pub(super) const EXAMPLES: usize = 8;
/// How many arms are named as the reason that another never runs.
pub(super) const REASONS: usize = 3;
/// How many groups without an arm are looked at for examples.
const LEAVES: usize = 256;
/// The parts of a case are left out of an example if they are longer than this.
const LONG: usize = 120;

/// The `when` takes more steps than [`LIMIT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TooMany;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct KindId(u32);

/// What values a type has, as far as patterns can tell them apart.
#[derive(Clone, Debug)]
pub(super) enum Kind<'n> {
    /// An enum's cases, `false` and `true`, `none` and `ok(…)`, or a struct as its only case. At least one.
    Cases(Vec<Case<'n>>),
    /// The integers from `first` to `last`.
    Numbers { first: i128, last: i128 },
    /// Any other type, and any that no pattern looks into.
    Whole,
}

#[derive(Clone, Debug)]
pub(super) struct Case<'n> {
    /// As an example should show it.
    pub(super) name: &'n str,
    pub(super) parts: Vec<KindId>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Kinds<'n>(Vec<Kind<'n>>);

impl<'n> Kinds<'n> {
    pub(super) fn add(&mut self, kind: Kind<'n>) -> KindId {
        self.0.push(kind);
        KindId(index(self.0.len() - 1))
    }

    /// Says what a kind is after its parts are there: a type can contain itself behind a `Box`.
    pub(super) fn set(&mut self, id: KindId, kind: Kind<'n>) {
        self.0[id.0 as usize] = kind;
    }

    fn cases(&self, id: KindId) -> &[Case<'n>] {
        match &self.0[id.0 as usize] {
            Kind::Cases(cases) => cases,
            kind => panic!("a case's pattern stands at {kind:?}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct PatternId(u32);

#[derive(Clone, Debug)]
pub(super) enum Pattern {
    /// `_`, and `else` as the pattern of an arm.
    Any,
    /// A variable: it takes anything too.
    Name,
    /// A case and a pattern for each of its parts.
    Case { case: u32, parts: Vec<PatternId> },
    /// The numbers from `first` to `last`; one number is both.
    Numbers { first: i128, last: i128 },
    /// What `|` separates: the first that fits is chosen. All of them name the same variables.
    AnyOf(Vec<PatternId>),
}

/// The patterns of a `when`, each after its parts. One that `|` separates from others is in one place only.
#[derive(Clone, Debug, Default)]
pub(super) struct Patterns(Vec<Pattern>);

impl Patterns {
    pub(super) fn add(&mut self, pattern: Pattern) -> PatternId {
        if let Pattern::Case { parts, .. } | Pattern::AnyOf(parts) = &pattern {
            assert!(parts.iter().all(|p| (p.0 as usize) < self.0.len()), "a pattern comes after its parts");
        }
        self.0.push(pattern);
        PatternId(index(self.0.len() - 1))
    }

    /// The same, with every other alternative gone where this one is, or what it is in.
    fn with_only(&self, alternative: PatternId) -> Patterns {
        let mut all = self.clone();
        let mut around = vec![false; all.0.len()];
        around[alternative.0 as usize] = true;
        // A pattern comes after its parts.
        for i in 0..all.0.len() {
            if let Pattern::Case { parts, .. } | Pattern::AnyOf(parts) = &all.0[i]
                && let Some(&part) = parts.iter().find(|p| around[p.0 as usize])
            {
                around[i] = true;
                if let Pattern::AnyOf(any_of) = &mut all.0[i] {
                    *any_of = vec![part];
                }
            }
        }
        all
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Arm {
    pub(super) pattern: PatternId,
    /// Whether an `if` follows it. It runs at most once for a value, with the first alternatives that fit.
    pub(super) condition: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cover {
    /// Cases that no arm takes, those with the fewest cases and numbers in them first.
    pub(super) missing: Vec<Example>,
    /// There may be missing cases that no example shows.
    pub(super) more: bool,
    /// In the order of the arms.
    pub(super) unreached: Vec<Unreached>,
    /// If nothing is missing.
    pub(super) decision: Option<Decision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Example {
    /// As a pattern is written, `_` standing for anything.
    pub(super) text: String,
    /// Whether the text as an arm would take exactly this. If not, a number in it is one of several that are
    /// missing, or long parts are left out as `…`. A negative number alone is `-1`, which an arm has to write
    /// as `(-1)`.
    pub(super) exact: bool,
}

/// An arm that never runs, or one of the alternatives in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Unreached {
    pub(super) arm: u32,
    /// The alternative of an [`Pattern::AnyOf`] that is never chosen, if the arm does run. Those in it aren't listed.
    pub(super) alternative: Option<PatternId>,
    /// The arms that take its values before it: one if one alone does, else the first [`REASONS`]. For an
    /// alternative the arm itself can be a reason: an earlier alternative takes the same.
    pub(super) by: Vec<u32>,
    /// It takes more arms than those.
    pub(super) more: bool,
}

/// How to find the arm of a value. No two nodes are equal, so an arm that several ways lead to is one node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    /// Place 0 is the value itself, and a part comes after what it is a part of.
    pub(super) places: Vec<Place>,
    /// A node comes after those it leads to: the last one is where to start.
    pub(super) nodes: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    /// The place it is a part of, the case that one is in, and which part.
    pub(super) of: Option<(u32, u32, u32)>,
    pub(super) kind: KindId,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Node {
    /// Looks at a place. A node is only reached with values that have it.
    Test {
        place: u32,
        /// No two lead to the same node, nor does one lead where `rest` does. In the order of their first labels.
        ways: Vec<Way>,
        /// For what no label names; `None` if they name everything.
        rest: Option<u32>,
    },
    /// The arm to run, if its condition holds; else go on.
    Arm {
        arm: u32,
        /// The alternatives chosen, of those with variables in them, in order: they say which places the
        /// variables are.
        chosen: Vec<PatternId>,
        /// Where to go if the condition fails; `None` for an arm without one.
        otherwise: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Way {
    /// In order, and no two ranges touch.
    pub(super) labels: Vec<Label>,
    pub(super) to: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Label {
    Case(u32),
    /// From the first to the last.
    Numbers(i128, i128),
}

/// Checks the arms of a `when` on a value of this kind. The patterns have to fit it: a `when` with a pattern
/// that was reported isn't checked.
pub(super) fn cover(kinds: &Kinds<'_>, on: KindId, patterns: &Patterns, arms: &[Arm]) -> Result<Cover, TooMany> {
    cover_in(&When { kinds, on, patterns }, arms, LIMIT).map(|(cover, _)| cover)
}

/// What a walk reads.
struct When<'a, 'n> {
    kinds: &'a Kinds<'n>,
    on: KindId,
    patterns: &'a Patterns,
}

/// [`cover`] with another limit, and how many steps it took.
fn cover_in(when: &When<'_, '_>, arms: &[Arm], limit: usize) -> Result<(Cover, usize), TooMany> {
    // Whether a pattern has a variable in it.
    let mut names: Vec<bool> = Vec::with_capacity(when.patterns.0.len());
    for pattern in &when.patterns.0 {
        names.push(match pattern {
            Pattern::Name => true,
            Pattern::Case { parts, .. } | Pattern::AnyOf(parts) => parts.iter().any(|p| names[p.0 as usize]),
            Pattern::Any | Pattern::Numbers { .. } => false,
        });
    }
    let mut walk = Walk::new(when, &names, arms, limit);
    walk.run()?;
    let steps = limit - walk.steps.left;
    let (missing, more) = walk.examples();
    let mut unreached = walk.unreached();
    simplest(when, &names, arms, &mut unreached);
    let decision = missing.is_empty().then(|| walk.decision());
    Ok((Cover { missing, more, unreached, decision }, steps))
}

/// Where several arms are the reason, looks for one that is reason enough, by a walk over that one and the arm
/// that never runs. Those walks have a limit together: past it the reasons stay as they are, which is right too.
fn simplest(when: &When<'_, '_>, names: &[bool], arms: &[Arm], unreached: &mut [Unreached]) {
    let mut steps = Steps { left: LIMIT };
    // The last arm looked at, and which of its alternatives never run even without the other arms.
    let mut alone: Option<(u32, Vec<Unreached>)> = None;
    for u in unreached.iter_mut().filter(|u| u.by.len() > 1) {
        let arm = arms[u.arm as usize];
        let mut only = None;
        if let Some(alternative) = u.alternative {
            if alone.as_ref().is_none_or(|a| a.0 != u.arm) {
                let itself = [arm];
                let mut walk = Walk::new(when, names, &itself, steps.left);
                if walk.run().is_err() {
                    return;
                }
                steps.left = walk.steps.left;
                alone = Some((u.arm, walk.unreached()));
            }
            if alone.iter().flat_map(|a| &a.1).any(|a| a.alternative == u.alternative) {
                (u.by, u.more) = (vec![u.arm], false);
                continue;
            }
            // From here on the arm as if it had only this alternative.
            if steps.take(when.patterns.0.len()).is_err() {
                return;
            }
            only = Some(when.patterns.with_only(alternative));
        }
        let when = When { patterns: only.as_ref().unwrap_or(when.patterns), ..*when };
        for taker in (0..u.arm).filter(|a| !arms[*a as usize].condition) {
            let two = [arms[taker as usize], arm];
            let mut walk = Walk::new(&when, names, &two, steps.left);
            if walk.run().is_err() {
                return;
            }
            steps.left = walk.steps.left;
            if !walk.reached[1] {
                (u.by, u.more) = (vec![taker], false);
                break;
            }
        }
    }
}

struct Steps {
    left: usize,
}

impl Steps {
    fn take(&mut self, n: usize) -> Result<(), TooMany> {
        self.left = self.left.checked_sub(n).ok_or(TooMany)?;
        Ok(())
    }
}

/// What a pattern asks of a place. Places with one possible answer aren't asked.
#[derive(Clone, Copy, Debug)]
struct Test {
    place: u32,
    is: Is,
    /// The tests of its parts, or the alternatives. They come after it.
    parts: (u32, u32),
    /// Whether there are alternatives in it.
    chooses: bool,
}

#[derive(Clone, Copy, Debug)]
enum Is {
    Label(Label),
    AnyOf {
        /// The place itself has one possible answer, so an arm chooses as soon as it gets here.
        now: bool,
    },
}

/// One of the patterns that `|` separates.
struct Alternative {
    pattern: PatternId,
    /// Its outermost tests: none if it takes anything, else one at the same place, unless that one has one
    /// possible answer.
    tests: (u32, u32),
    reached: bool,
    takers: Takers,
}

/// What an arm chose on the way to a group.
struct Choice {
    /// `NONE` for one that stands for `before` and `other`: groups that went on as one.
    alternative: u32,
    before: u32,
    other: u32,
    arm: u32,
    reached: bool,
    takers: Takers,
}

/// An arm in a group. It is there more than once if several of its alternatives may still fit.
#[derive(Clone, Copy)]
struct Row {
    arm: u32,
    /// The last [`Choice`].
    chosen: u32,
    /// The choices that matter for its variables: an index into [`Walk::named`].
    named: u32,
    /// Where its tests end; they start where those of the row before end.
    end: u32,
}

/// Arms that may still fit, and the tests each still has to pass, in the order written.
#[derive(Clone, Default)]
struct Group {
    rows: Vec<Row>,
    tests: Vec<u32>,
    /// The last row takes all that is left.
    full: bool,
}

impl Group {
    fn start(&self, row: usize) -> usize {
        if row == 0 { 0 } else { self.rows[row - 1].end as usize }
    }

    fn tests(&self, row: usize) -> &[u32] {
        &self.tests[self.start(row)..self.rows[row].end as usize]
    }

    /// The same for groups in which the same is left to do.
    fn key(&self) -> Vec<u32> {
        self.rows.iter().flat_map(|r| [r.arm, r.named, r.end]).chain(self.tests.iter().copied()).collect()
    }
}

/// Which arms take values before another: the first few.
#[derive(Clone, Default)]
struct Takers {
    arms: Vec<u32>,
    more: bool,
}

impl Takers {
    fn add(&mut self, arm: u32) {
        if let Err(i) = self.arms.binary_search(&arm) {
            self.arms.insert(i, arm);
            self.more |= self.arms.len() > REASONS;
            self.arms.truncate(REASONS);
        }
    }

    fn add_all(&mut self, others: &Takers) {
        others.arms.iter().for_each(|a| self.add(*a));
        self.more |= others.more;
    }
}

/// Which link of a node leads to a group.
#[derive(Clone, Copy)]
enum Link {
    Start,
    Way(u32, u32),
    Rest(u32),
    Otherwise(u32),
}

/// What is known of a value on the way to a group: which way it took at a test. `NONE` is `rest`.
#[derive(Clone, Copy)]
struct Fact {
    before: u32,
    node: u32,
    way: u32,
    /// How many there are up to here.
    depth: u32,
}

const NONE: u32 = u32::MAX;

struct Walk<'a, 'n> {
    when: &'a When<'a, 'n>,
    /// Whether a pattern has a variable in it.
    names: &'a [bool],
    arms: &'a [Arm],
    steps: Steps,
    places: Vec<Place>,
    /// By the place, the case and the part.
    place_of: Map<(u32, u32, u32), u32>,
    tests: Vec<Test>,
    alternatives: Vec<Alternative>,
    /// For each arm: where all its tests are and where the outermost, whether it is reached, and what takes its values.
    ranges: Vec<((u32, u32), (u32, u32))>,
    reached: Vec<bool>,
    takers: Vec<Takers>,
    choices: Vec<Choice>,
    /// The last alternative chosen with variables in it, and those before it; each list is there once.
    named: Vec<(u32, u32)>,
    named_at: Map<(u32, u32), u32>,
    /// Where an arm got no further with these tests still to do, and what took the values.
    stopped: Vec<(u32, u32)>,
    /// A node before those it leads to. If something is missing, some links lead nowhere.
    nodes: Vec<Node>,
    /// For nodes with a `rest`: the numbers it takes, or the cases it doesn't. In order.
    rests: Vec<(u32, Vec<Label>)>,
    facts: Vec<Fact>,
    /// Groups without an arm: how many facts lead there, the how-manieth it is, and the last fact. The first
    /// [`LEAVES`] of those with the fewest facts are kept.
    leaves: BinaryHeap<(u32, u32, u32)>,
    found: u32,
    more: bool,
}

impl<'a, 'n> Walk<'a, 'n> {
    fn new(when: &'a When<'a, 'n>, names: &'a [bool], arms: &'a [Arm], limit: usize) -> Self {
        Walk {
            when,
            names,
            arms,
            steps: Steps { left: limit },
            places: vec![Place { of: None, kind: when.on }],
            place_of: Map::default(),
            tests: Vec::new(),
            alternatives: Vec::new(),
            ranges: Vec::new(),
            reached: vec![false; arms.len()],
            takers: vec![Takers::default(); arms.len()],
            choices: Vec::new(),
            named: Vec::new(),
            named_at: Map::default(),
            stopped: Vec::new(),
            nodes: Vec::new(),
            rests: Vec::new(),
            facts: Vec::new(),
            leaves: BinaryHeap::new(),
            found: 0,
            more: false,
        }
    }
}

impl Walk<'_, '_> {
    /// The arms' patterns as tests, all in one group.
    fn start(&mut self) -> Result<Group, TooMany> {
        let patterns = self.when.patterns;
        let mut all = Group::default();
        for (i, arm) in self.arms.iter().enumerate() {
            let start = self.tests.len();
            // The pattern of each test from `start` on.
            let mut from = Vec::new();
            let outer = self.flatten(vec![(arm.pattern, 0)], &mut from)?;
            let mut next = 0;
            while let Some(&pattern) = from.get(next) {
                let test = start + next;
                let place = self.tests[test].place;
                match &patterns.0[pattern.0 as usize] {
                    Pattern::Case { case, parts } => {
                        let inside = self.parts(place, *case, parts);
                        self.tests[test].parts = self.flatten(inside, &mut from)?;
                    }
                    Pattern::AnyOf(any_of) => {
                        let first = index(self.alternatives.len());
                        for &pattern in any_of {
                            let tests = self.flatten(vec![(pattern, place)], &mut from)?;
                            self.alternatives.push(Alternative { pattern, tests, reached: false, takers: Takers::default() });
                        }
                        self.tests[test].parts = (first, index(self.alternatives.len()));
                    }
                    _ => {}
                }
                next += 1;
            }
            for test in (start..self.tests.len()).rev() {
                let Test { is, parts, .. } = self.tests[test];
                let inside = || self.tests[parts.0 as usize..parts.1 as usize].iter().any(|t| t.chooses);
                self.tests[test].chooses = matches!(is, Is::AnyOf { .. }) || inside();
            }
            self.ranges.push(((index(start), index(self.tests.len())), outer));
            self.push(&mut all, Row { arm: index(i), chosen: NONE, named: NONE, end: 0 }, (outer.0..outer.1).collect())?;
        }
        Ok(all)
    }

    /// Adds the outermost tests of these patterns, the last pattern first.
    fn flatten(&mut self, mut stack: Vec<(PatternId, u32)>, from: &mut Vec<PatternId>) -> Result<(u32, u32), TooMany> {
        let start = index(self.tests.len());
        while let Some((id, place)) = stack.pop() {
            let kind = &self.when.kinds.0[self.places[place as usize].kind.0 as usize];
            let is = match &self.when.patterns.0[id.0 as usize] {
                Pattern::Any | Pattern::Name => continue,
                Pattern::AnyOf(any_of) => {
                    self.steps.take(1 + any_of.len())?;
                    assert!(!any_of.is_empty(), "there is an alternative");
                    let now = match kind {
                        Kind::Cases(cases) => cases.len() == 1,
                        Kind::Numbers { .. } => false,
                        Kind::Whole => true,
                    };
                    Is::AnyOf { now }
                }
                Pattern::Case { case, parts } => {
                    self.steps.take(1 + parts.len())?;
                    let Kind::Cases(cases) = kind else { panic!("a case's pattern stands at {kind:?}") };
                    assert_eq!(cases[*case as usize].parts.len(), parts.len(), "a pattern for each part");
                    if cases.len() == 1 {
                        stack.extend(self.parts(place, *case, parts));
                        continue;
                    }
                    Is::Label(Label::Case(*case))
                }
                &Pattern::Numbers { first, last } => {
                    self.steps.take(1)?;
                    let &Kind::Numbers { first: least, last: most } = kind else { panic!("a number's pattern stands at {kind:?}") };
                    assert!(least <= first && first <= last && last <= most, "a pattern's numbers are the type's");
                    if (first, last) == (least, most) {
                        continue;
                    }
                    Is::Label(Label::Numbers(first, last))
                }
            };
            self.tests.push(Test { place, is, parts: (0, 0), chooses: false });
            from.push(id);
        }
        Ok((start, index(self.tests.len())))
    }

    /// The patterns of a case's parts that ask something, and their places, the last first.
    fn parts(&mut self, of: u32, case: u32, parts: &[PatternId]) -> Vec<(PatternId, u32)> {
        let kinds = &self.when.kinds.cases(self.places[of as usize].kind)[case as usize].parts;
        let mut out = Vec::new();
        for (part, (&id, &kind)) in parts.iter().zip(kinds).enumerate().rev() {
            if !matches!(self.when.patterns.0[id.0 as usize], Pattern::Any | Pattern::Name) {
                let key = (of, case, index(part));
                let place = *self.place_of.entry(key).or_insert_with(|| {
                    self.places.push(Place { of: Some(key), kind });
                    index(self.places.len() - 1)
                });
                out.push((id, place));
            }
        }
        out
    }

    /// `row` with one more alternative chosen.
    fn choose(&mut self, row: Row, alternative: u32) -> Row {
        let choice = Choice { alternative, before: row.chosen, other: NONE, arm: row.arm, reached: false, takers: Takers::default() };
        self.choices.push(choice);
        let mut named = row.named;
        if self.names[self.alternatives[alternative as usize].pattern.0 as usize] {
            named = *self.named_at.entry((alternative, row.named)).or_insert_with(|| {
                self.named.push((alternative, row.named));
                index(self.named.len() - 1)
            });
        }
        Row { chosen: index(self.choices.len() - 1), named, ..row }
    }

    /// Puts an arm in a group with these tests to do, once for each alternative it has to choose from now.
    fn push(&mut self, group: &mut Group, row: Row, tests: Vec<u32>) -> Result<(), TooMany> {
        let mut next = Some((row, tests));
        let mut stack = Vec::new();
        while let Some((row, tests)) = next.take().or_else(|| stack.pop()) {
            let now = tests.iter().position(|t| matches!(self.tests[*t as usize].is, Is::AnyOf { now: true }));
            let Some(i) = now else {
                self.add(group, row, &tests)?;
                continue;
            };
            let (first, last) = self.tests[tests[i] as usize].parts;
            for alternative in (first..last).rev() {
                self.steps.take(1 + tests.len())?;
                let inside = self.alternatives[alternative as usize].tests;
                stack.push((self.choose(row, alternative), with_inside(&tests, i, inside)));
            }
        }
        Ok(())
    }

    /// Puts a row in a group, unless nothing is left for it there.
    fn add(&mut self, group: &mut Group, row: Row, tests: &[u32]) -> Result<(), TooMany> {
        self.steps.take(1 + tests.len())?;
        if group.full {
            let taker = group.rows[group.rows.len() - 1].arm;
            self.stop(row, tests, taker);
            return Ok(());
        }
        // An alternative before it that has the same to do is chosen wherever this one could be.
        for i in (0..group.rows.len()).rev().take_while(|i| group.rows[*i].arm == row.arm) {
            self.steps.take(1)?;
            if group.tests(i) == tests {
                return self.same(row, group.rows[i]);
            }
        }
        group.tests.extend(tests);
        group.rows.push(Row { end: index(group.tests.len()), ..row });
        group.full = tests.is_empty() && !self.arms[row.arm as usize].condition;
        Ok(())
    }

    /// Notes that a row gets no value here, since `taker` takes them all.
    fn stop(&mut self, row: Row, tests: &[u32], taker: u32) {
        match self.choices.get_mut(row.chosen as usize) {
            Some(choice) => choice.takers.add(taker),
            None => self.takers[row.arm as usize].add(taker),
        }
        self.stopped.extend(tests.iter().filter(|t| self.tests[**t as usize].chooses).map(|t| (*t, taker)));
    }

    /// Notes that a row isn't needed beside `kept`, one of the same arm. What both chose goes on there, so only
    /// the alternatives that `kept` didn't choose are stopped.
    fn same(&mut self, row: Row, kept: Row) -> Result<(), TooMany> {
        // Choices from the last to the first, and which of the two rows made them.
        let mut left = BTreeMap::from([(kept.chosen, (false, true))]);
        left.entry(row.chosen).or_insert((false, false)).0 = true;
        let (mut only, mut by_kept) = (Vec::new(), HashSet::new());
        // Before a choice that is in both, all is.
        while left.values().any(|by| *by != (true, true)) {
            self.steps.take(left.len())?;
            let Some((id, by)) = left.pop_last() else { break };
            let Some(choice) = self.choices.get(id as usize) else { continue };
            if choice.alternative != NONE {
                if by.0 {
                    only.push(choice.alternative);
                }
                if by.1 {
                    by_kept.insert(choice.alternative);
                }
            }
            for before in [choice.before, choice.other] {
                let both = left.entry(before).or_insert((false, false));
                *both = (both.0 || by.0, both.1 || by.1);
            }
        }
        for alternative in only.into_iter().filter(|a| !by_kept.contains(a)) {
            self.alternatives[alternative as usize].takers.add(row.arm);
        }
        Ok(())
    }

    /// Notes that a value gets to a row's arm.
    fn reach(&mut self, row: Row) {
        self.reached[row.arm as usize] = true;
        let mut stack = vec![row.chosen];
        while let Some(choice) = stack.pop() {
            let Some(choice) = self.choices.get_mut(choice as usize).filter(|c| !c.reached) else { continue };
            choice.reached = true;
            stack.extend([choice.before, choice.other]);
            if let Some(alternative) = self.alternatives.get_mut(choice.alternative as usize) {
                alternative.reached = true;
            }
        }
    }

    /// Goes through all groups, in the order of the cases.
    fn run(&mut self) -> Result<(), TooMany> {
        let mut stack = vec![(self.start()?, Link::Start, NONE)];
        while let Some((group, mut link, fact)) = stack.pop() {
            // Arms with a condition that need no further test: each is followed by the rest of the group.
            let mut first = 0;
            loop {
                let Some(&row) = group.rows.get(first) else {
                    let depth = self.facts.get(fact as usize).map_or(0, |f| f.depth);
                    self.leaves.push((depth, self.found, fact));
                    self.found += 1;
                    if self.leaves.len() > LEAVES {
                        self.leaves.pop();
                        self.more = true;
                    }
                    break;
                };
                if !group.tests(first).is_empty() {
                    self.split(&group, first, link, fact, &mut stack)?;
                    break;
                }
                self.reach(row);
                let mut chosen = Vec::new();
                let mut next = row.named;
                while let Some(&(alternative, before)) = self.named.get(next as usize) {
                    self.steps.take(1)?;
                    chosen.push(self.alternatives[alternative as usize].pattern);
                    next = before;
                }
                chosen.sort_unstable();
                let node = self.node(link, Node::Arm { arm: row.arm, chosen, otherwise: None });
                if !self.arms[row.arm as usize].condition {
                    break;
                }
                link = Link::Otherwise(node);
                first += 1;
                // The arm had its turn: its other alternatives don't try the condition again.
                while let Some(&other) = group.rows.get(first).filter(|r| r.arm == row.arm) {
                    self.stop(other, group.tests(first), row.arm);
                    first += 1;
                }
            }
        }
        Ok(())
    }

    fn node(&mut self, link: Link, node: Node) -> u32 {
        let id = index(self.nodes.len());
        self.nodes.push(node);
        match link {
            Link::Start => {}
            Link::Way(from, way) => {
                if let Node::Test { ways, .. } = &mut self.nodes[from as usize] {
                    ways[way as usize].to = id;
                }
            }
            Link::Rest(from) => {
                if let Node::Test { rest, .. } = &mut self.nodes[from as usize] {
                    *rest = Some(id);
                }
            }
            Link::Otherwise(from) => {
                if let Node::Arm { otherwise, .. } = &mut self.nodes[from as usize] {
                    *otherwise = Some(id);
                }
            }
        }
        id
    }

    /// What the rows of a group from `first` on say of a place: the row, which of its tests is there, and the
    /// label it wants, as a test. `None` takes anything. A row is there once for each alternative.
    fn answers(&mut self, group: &Group, first: usize, place: u32) -> Result<Vec<Answer>, TooMany> {
        let mut out = Vec::with_capacity(group.rows.len() - first);
        for i in first..group.rows.len() {
            let (row, tests) = (group.rows[i], group.tests(i));
            self.steps.take(1 + tests.len())?;
            let at = tests.iter().position(|&t| self.tests[t as usize].place == place);
            let mut stack = vec![(row, at.map(|at| tests[at]))];
            while let Some((row, test)) = stack.pop() {
                if let Some(Test { is: Is::AnyOf { .. }, parts, .. }) = test.map(|t| self.tests[t as usize]) {
                    self.steps.take((parts.1 - parts.0) as usize)?;
                    for alternative in (parts.0..parts.1).rev() {
                        let (start, end) = self.alternatives[alternative as usize].tests;
                        stack.push((self.choose(row, alternative), (start < end).then_some(start)));
                    }
                } else {
                    out.push(Answer { row, of: i, at, test });
                }
            }
        }
        Ok(out)
    }

    /// Sorts a group's rows from `first` on by the first test of the first one.
    fn split(&mut self, group: &Group, first: usize, link: Link, fact: u32, stack: &mut Vec<(Group, Link, u32)>) -> Result<(), TooMany> {
        let place = self.tests[group.tests(first)[0] as usize].place;
        let answers = self.answers(group, first, place)?;
        let label = |walk: &Self, test: u32| match walk.tests[test as usize].is {
            Is::Label(label) => label,
            Is::AnyOf { .. } => unreachable!("`answers` has chosen"),
        };
        let labels: Vec<Label> = answers.iter().filter_map(|a| a.test.map(|t| label(self, t))).collect();
        // What `rest` takes, for numbers, or doesn't, for cases.
        let (labels, has_rest, mut rest_is) = match &self.when.kinds.0[self.places[place as usize].kind.0 as usize] {
            Kind::Numbers { first, last } => {
                let (taken, left) = pieces(*first, *last, &labels);
                (taken, !left.is_empty(), left)
            }
            Kind::Cases(cases) => {
                let mut named = labels;
                named.sort_unstable();
                named.dedup();
                (named.clone(), named.len() < cases.len(), named)
            }
            Kind::Whole => unreachable!("`flatten` lets no test through here"),
        };
        let mut groups = vec![Group::default(); labels.len()];
        let mut rest = Group::default();
        for Answer { row, of, at, test } in &answers {
            let tests = group.tests(*of);
            let Some((at, test)) = at.zip(*test) else {
                // Without the test here, if it was one that takes anything.
                let tests = at.map_or_else(|| tests.to_vec(), |at| with_inside(tests, at, (0, 0)));
                for group in &mut groups {
                    self.push(group, *row, tests.clone())?;
                }
                if has_rest {
                    self.push(&mut rest, *row, tests)?;
                }
                continue;
            };
            let wants = label(self, test);
            let tests = with_inside(tests, at, self.tests[test as usize].parts);
            // The first way the row takes; a range takes all up to its end.
            let mut way = labels.partition_point(|l| below(*l, wants));
            while labels.get(way).is_some_and(|l| !below(wants, *l)) {
                self.push(&mut groups[way], *row, tests.clone())?;
                way += 1;
            }
        }
        // Only these can leave the same to do for two answers.
        let may_join = answers.iter().any(|a| a.at.is_some_and(|at| self.tests[group.tests(a.of)[at] as usize].chooses))
            || labels.iter().any(|l| matches!(l, Label::Numbers(from, to) if from < to));
        let mut ways: Vec<Vec<Label>> = Vec::with_capacity(labels.len());
        if may_join {
            let numbers = matches!(labels.first(), Some(Label::Numbers(..)));
            let (joined, with_rest) = self.join(labels, &mut groups, has_rest.then_some(&mut rest))?;
            ways = joined;
            if numbers {
                rest_is.extend(with_rest);
                rest_is.sort_unstable();
            } else {
                rest_is.retain(|l| with_rest.binary_search(l).is_err());
            }
        } else {
            ways.extend(labels.into_iter().map(|l| vec![l]));
        }
        let count = index(ways.len());
        let ways = ways.into_iter().map(|labels| Way { labels, to: NONE }).collect();
        let node = self.node(link, Node::Test { place, ways, rest: None });
        if has_rest {
            self.rests.push((node, rest_is));
            stack.push((rest, Link::Rest(node), self.fact(fact, node, NONE)));
        }
        for (way, group) in (0..count).zip(groups).rev() {
            stack.push((group, Link::Way(node, way), self.fact(fact, node, way)));
        }
        Ok(())
    }

    /// Makes one of the groups that leave the same to do. Gives the labels of each that is left, and those that
    /// went to `rest`.
    fn join(
        &mut self,
        labels: Vec<Label>,
        groups: &mut Vec<Group>,
        mut rest: Option<&mut Group>,
    ) -> Result<(Vec<Vec<Label>>, Vec<Label>), TooMany> {
        let mut seen: Map<Vec<u32>, Option<usize>> = Map::default();
        if let Some(rest) = &rest {
            seen.insert(rest.key(), None);
        }
        let (mut ways, mut with_rest, mut kept): (Vec<Vec<Label>>, _, Vec<Group>) = (Vec::new(), Vec::new(), Vec::new());
        for (label, group) in labels.into_iter().zip(std::mem::take(groups)) {
            self.steps.take(1 + group.rows.len())?;
            let way = *seen.entry(group.key()).or_insert(Some(ways.len()));
            let same = match way {
                None => {
                    with_rest.push(label);
                    rest.as_deref_mut()
                }
                Some(way) if way == ways.len() => {
                    ways.push(vec![label]);
                    kept.push(group);
                    continue;
                }
                Some(way) => {
                    ways[way].push(label);
                    kept.get_mut(way)
                }
            };
            for (row, other) in same.into_iter().flat_map(|g| &mut g.rows).zip(&group.rows) {
                if row.chosen != other.chosen {
                    let (before, other, arm) = (row.chosen, other.chosen, row.arm);
                    self.choices.push(Choice { alternative: NONE, before, other, arm, reached: false, takers: Takers::default() });
                    row.chosen = index(self.choices.len() - 1);
                }
            }
        }
        *groups = kept;
        Ok((ways, with_rest))
    }

    fn fact(&mut self, before: u32, node: u32, way: u32) -> u32 {
        let depth = self.facts.get(before as usize).map_or(0, |f| f.depth) + 1;
        self.facts.push(Fact { before, node, way, depth });
        index(self.facts.len() - 1)
    }

    /// The arms and alternatives that no value reaches. Once, after the walk.
    fn unreached(&mut self) -> Vec<Unreached> {
        // What stopped an arm after a choice stopped that choice, and those before it.
        for i in (0..self.choices.len()).rev() {
            let Choice { alternative, before, other, arm, .. } = self.choices[i];
            let takers = std::mem::take(&mut self.choices[i].takers);
            if let Some(a) = self.alternatives.get_mut(alternative as usize) {
                a.takers.add_all(&takers);
            }
            // The first of a list has nothing before it, and no `other`.
            for before in [before, if alternative == NONE { other } else { before }] {
                match self.choices.get_mut(before as usize) {
                    Some(choice) => choice.takers.add_all(&takers),
                    None => self.takers[arm as usize].add_all(&takers),
                }
            }
        }
        // What stopped it before a choice stopped all that it could have chosen.
        let mut takers = vec![Takers::default(); self.tests.len()];
        for (test, taker) in std::mem::take(&mut self.stopped) {
            takers[test as usize].add(taker);
        }
        let mut hidden = vec![false; self.tests.len()];
        let mut out = Vec::new();
        for arm in 0..self.arms.len() {
            if !self.reached[arm] {
                let Takers { arms, more } = std::mem::take(&mut self.takers[arm]);
                let by = arms.into_iter().filter(|a| *a as usize != arm).collect();
                out.push(Unreached { arm: index(arm), alternative: None, by, more });
                continue;
            }
            let start = out.len();
            let ((first, last), _) = self.ranges[arm];
            for test in (first as usize..last as usize).filter(|t| self.tests[*t].chooses) {
                let stopped = std::mem::take(&mut takers[test]);
                let Test { is, parts: (first, last), .. } = self.tests[test];
                for part in first as usize..last as usize {
                    if let Is::Label(_) = is {
                        takers[part].add_all(&stopped);
                        hidden[part] = hidden[test];
                        continue;
                    }
                    let Alternative { pattern, tests, reached, takers: own } = &mut self.alternatives[part];
                    own.add_all(&stopped);
                    if !*reached && !hidden[test] {
                        let Takers { arms, more } = std::mem::take(own);
                        out.push(Unreached { arm: index(arm), alternative: Some(*pattern), by: arms, more });
                    }
                    for inside in tests.0 as usize..tests.1 as usize {
                        takers[inside].add_all(&stopped);
                        hidden[inside] = hidden[test] || !*reached;
                    }
                }
            }
            out[start..].sort_unstable_by_key(|u| u.alternative);
        }
        out
    }
}

/// What a row of a group says of a place.
struct Answer {
    row: Row,
    /// Which row that is.
    of: usize,
    /// Which of its tests is at the place.
    at: Option<usize>,
    /// The test that it chose there. `None` takes anything.
    test: Option<u32>,
}

/// These tests with others in place of the one at `at`.
fn with_inside(tests: &[u32], at: usize, inside: (u32, u32)) -> Vec<u32> {
    tests[..at].iter().copied().chain(inside.0..inside.1).chain(tests[at + 1..].iter().copied()).collect()
}

/// Whether all of `a` comes before all of `b`.
fn below(a: Label, b: Label) -> bool {
    match (a, b) {
        (Label::Case(a), Label::Case(b)) => a < b,
        (Label::Numbers(_, a), Label::Numbers(b, _)) => a < b,
        _ => unreachable!("a place has one kind"),
    }
}

fn meets(a: Label, b: Label) -> bool {
    !below(a, b) && !below(b, a)
}

/// Whether one of these, which are in order, meets `is`.
fn any_meets(labels: &[Label], is: Label) -> bool {
    labels.get(labels.partition_point(|l| below(*l, is))).is_some_and(|l| meets(*l, is))
}

/// Cuts the numbers from `first` to `last` at the ends of the ranges: the pieces that a range takes, and the others.
fn pieces(first: i128, last: i128, ranges: &[Label]) -> (Vec<Label>, Vec<Label>) {
    // Where a piece starts, and how many more ranges take it than the one before.
    let mut cuts = vec![(first, 0i64)];
    for range in ranges {
        if let Label::Numbers(from, to) = *range {
            cuts.push((from, 1));
            if to < last {
                cuts.push((to + 1, -1));
            }
        }
    }
    cuts.sort_unstable();
    let (mut taken, mut left, mut depth) = (Vec::new(), Vec::new(), 0);
    for (i, &(from, change)) in cuts.iter().enumerate() {
        depth += change;
        let to = match cuts.get(i + 1) {
            Some(&(next, _)) if next == from => continue,
            Some(&(next, _)) => next - 1,
            None => last,
        };
        if depth > 0 { &mut taken } else { &mut left }.push(Label::Numbers(from, to));
    }
    (taken, left)
}

/// What a place holds in an example.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Holds {
    Case(u32),
    /// A number, and whether it is the only one that is missing there.
    Number(i128, bool),
}

/// What an example says of a place.
#[derive(Clone, Copy)]
struct Known {
    place: u32,
    is: KnownAs,
}

#[derive(Clone, Copy)]
enum KnownAs {
    /// All that goes this way at a node; `NONE` is `rest`.
    Way(u32, u32),
    Case(u32),
}

// Examples: only for a `when` that is an error.
impl Walk<'_, '_> {
    /// Missing cases as patterns, the smallest first, and whether there may be others.
    fn examples(&mut self) -> (Vec<Example>, bool) {
        self.steps.left = LIMIT;
        let mut found: Vec<(usize, Vec<(u32, Holds)>)> = Vec::new();
        let mut more = self.more;
        let mut leaves = std::mem::take(&mut self.leaves).into_vec();
        // In the order of the cases again.
        leaves.sort_unstable_by_key(|l| l.1);
        for (_, _, mut next) in leaves {
            let mut known = Vec::new();
            while next != NONE {
                let Fact { before, node, way, .. } = self.facts[next as usize];
                let Node::Test { place, .. } = self.nodes[node as usize] else { unreachable!("a fact is of a test") };
                known.push(Known { place, is: KnownAs::Way(node, way) });
                next = before;
            }
            known.reverse();
            self.widen(&mut known);
            let choices: Vec<Vec<KnownAs>> = known.iter().map(|k| self.cases_of(*k)).collect();
            // One choice for each place, the last place changing fastest.
            let mut at = vec![0; choices.len()];
            for _ in 0..=EXAMPLES {
                let one = known.iter().zip(&choices).zip(&at).map(|((k, is), i)| Known { is: is[*i], ..*k });
                let mut one: Vec<Known> = one.collect();
                if choices.iter().any(|c| c.len() > 1) {
                    // Less may have to be said of this case than of all of them.
                    self.widen(&mut one);
                }
                let mut example: Vec<(u32, Holds)> = one.iter().map(|k| (k.place, self.holds(k.is))).collect();
                example.sort_unstable_by_key(|e| e.0);
                found.push((self.with_wholes(&example).len(), example));
                let Some(i) = (0..at.len()).rev().find(|&i| at[i] + 1 < choices[i].len()) else { break };
                at[i] += 1;
                at[i + 1..].fill(0);
            }
        }
        // Stable, so that equal ones stay in the order of the cases.
        found.sort_by_key(|f| f.0);
        let mut seen = HashSet::new();
        let mut kept: Vec<&Vec<(u32, Holds)>> = Vec::new();
        for (_, example) in &found {
            let has = |e: &(u32, Holds)| example.binary_search_by_key(&e.0, |x| x.0).is_ok_and(|i| example[i].1 == e.1);
            // One can be in another only if the steps ran out before it was as general as it can be.
            if !seen.insert(example) || kept.iter().any(|k| k.iter().all(has)) {
                continue;
            }
            if kept.len() == EXAMPLES {
                more = true;
                break;
            }
            kept.push(example);
        }
        (kept.into_iter().map(|e| self.show(e)).collect(), more)
    }

    /// Whether some value of which `is` is known passes a test for `label` there.
    fn allows(&self, is: KnownAs, label: Label) -> bool {
        match is {
            KnownAs::Case(case) => label == Label::Case(case),
            KnownAs::Way(node, NONE) => any_meets(self.rest_is(node), label) == matches!(label, Label::Numbers(..)),
            KnownAs::Way(node, way) => any_meets(self.labels(node, way), label),
        }
    }

    fn labels(&self, node: u32, way: u32) -> &[Label] {
        let Node::Test { ways, .. } = &self.nodes[node as usize] else { unreachable!("a fact is of a test") };
        &ways[way as usize].labels
    }

    fn rest_is(&self, node: u32) -> &[Label] {
        self.rests.binary_search_by_key(&node, |r| r.0).map_or(&[], |i| &self.rests[i].1)
    }

    /// Drops what needn't be known for the example to be missing, from the outside in. Dropping something drops
    /// what is known of the parts of its place. Each is tried once: what can't be dropped now can't be later,
    /// when more values are meant.
    fn widen(&mut self, all: &mut Vec<Known>) {
        let by_place: Map<u32, usize> = all.iter().enumerate().map(|(i, k)| (k.place, i)).collect();
        // For each the closest one that its place is inside of. That one was found first.
        let mut inside = Vec::with_capacity(all.len());
        for Known { mut place, .. } in all.iter().copied() {
            inside.push(loop {
                let Some((of, ..)) = self.places[place as usize].of else { break None };
                if self.steps.take(1).is_err() {
                    return;
                }
                if let Some(&i) = by_place.get(&of) {
                    break Some(i);
                }
                place = of;
            });
        }
        let mut known = vec![true; all.len()];
        for drop in 0..all.len() {
            if !known[drop] {
                continue;
            }
            let mut fewer = known.clone();
            fewer[drop] = false;
            for i in drop + 1..all.len() {
                fewer[i] &= inside[i].is_none_or(|of| fewer[of]);
            }
            if self.steps.take(all.len()).is_err() {
                break;
            }
            match self.none_fits(all, &by_place, &fewer) {
                Ok(true) => known = fewer,
                Ok(false) => {}
                Err(TooMany) => break,
            }
        }
        let mut known = known.into_iter();
        all.retain(|_| known.next() == Some(true));
    }

    /// Whether no arm without a condition takes any value of which the `known` ones of these hold.
    fn none_fits(&mut self, all: &[Known], by_place: &Map<u32, usize>, known: &[bool]) -> Result<bool, TooMany> {
        // Whether some value passes a test. A test comes before those in it.
        let mut passes: Vec<bool> = Vec::new();
        for arm in (0..self.arms.len()).filter(|a| !self.arms[*a].condition) {
            let ((start, end), outer) = self.ranges[arm];
            self.steps.take(1 + (end - start) as usize)?;
            passes.clear();
            passes.resize((end - start) as usize, true);
            for test in (start..end).rev() {
                let Test { place, is, parts, .. } = self.tests[test as usize];
                let all_pass = |(first, last): (u32, u32)| (first..last).all(|t| passes[(t - start) as usize]);
                let pass = match is {
                    Is::Label(label) => by_place.get(&place).is_none_or(|&i| !known[i] || self.allows(all[i].is, label)) && all_pass(parts),
                    Is::AnyOf { .. } => (parts.0..parts.1).any(|a| all_pass(self.alternatives[a as usize].tests)),
                };
                passes[(test - start) as usize] = pass;
            }
            if (outer.0..outer.1).all(|t| passes[(t - start) as usize]) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The cases that a place can hold, a few at most. Numbers stay together.
    fn cases_of(&self, Known { place, is }: Known) -> Vec<KnownAs> {
        let KnownAs::Way(node, way) = is else { return vec![is] };
        let Kind::Cases(cases) = &self.when.kinds.0[self.places[place as usize].kind.0 as usize] else { return vec![is] };
        if way != NONE {
            let case = |l: &Label| if let Label::Case(case) = l { KnownAs::Case(*case) } else { is };
            return self.labels(node, way).iter().take(EXAMPLES + 1).map(case).collect();
        }
        let named = self.rest_is(node);
        let others = (0..index(cases.len())).filter(|c| named.binary_search(&Label::Case(*c)).is_err());
        others.take(EXAMPLES + 1).map(KnownAs::Case).collect()
    }

    fn holds(&self, is: KnownAs) -> Holds {
        let ranges = match is {
            KnownAs::Case(case) => return Holds::Case(case),
            KnownAs::Way(node, NONE) => self.rest_is(node),
            KnownAs::Way(node, way) => self.labels(node, way),
        };
        let closest = ranges.iter().filter_map(|l| match *l {
            Label::Numbers(from, to) => Some(if from > 0 { from } else { to.min(0) }),
            Label::Case(_) => None,
        });
        // The closest to 0, and the positive one of two.
        let number = closest.min_by_key(|n| (n.unsigned_abs(), *n < 0)).unwrap_or(0);
        Holds::Number(number, matches!(ranges, [Label::Numbers(from, to)] if from == to))
    }

    /// An example with the structs around its places too.
    fn with_wholes(&self, example: &[(u32, Holds)]) -> BTreeMap<u32, Holds> {
        let mut all: BTreeMap<u32, Holds> = example.iter().copied().collect();
        for &(mut place, _) in example {
            while let Some((of, case, _)) = self.places[place as usize].of {
                if all.insert(of, Holds::Case(case)).is_some() {
                    break;
                }
                place = of;
            }
        }
        all
    }

    fn show(&self, example: &[(u32, Holds)]) -> Example {
        let mut texts: Map<u32, String> = Map::default();
        let mut exact = true;
        // A part comes after what it is in, so its text is there first.
        for (place, holds) in self.with_wholes(example).into_iter().rev() {
            let text = match holds {
                Holds::Number(n, only) => {
                    exact &= only;
                    n.to_string()
                }
                Holds::Case(case) => {
                    let Case { name, parts } = &self.when.kinds.cases(self.places[place as usize].kind)[case as usize];
                    let mut inside = String::new();
                    for part in 0..index(parts.len()) {
                        let text = self.place_of.get(&(place, case, part)).and_then(|p| texts.get(p));
                        inside.push_str(if part == 0 { "" } else { ", " });
                        inside.push_str(text.map_or("_", String::as_str));
                        if inside.len() > LONG {
                            inside = "…".into();
                            exact = false;
                            break;
                        }
                    }
                    if parts.is_empty() { (*name).to_string() } else { format!("{name}({inside})") }
                }
            };
            texts.insert(place, text);
        }
        Example { text: texts.remove(&0).unwrap_or_else(|| "_".into()), exact }
    }
}

impl Walk<'_, '_> {
    /// The nodes again from the last to the first, each once: ways that lead to the same node become one, and
    /// a test that leads to one node only isn't made.
    fn decision(&mut self) -> Decision {
        let mut nodes: Vec<Node> = Vec::new();
        let mut known: Map<Node, u32> = Map::default();
        let mut new = vec![NONE; self.nodes.len()];
        // For each node the last test that leads to it, and by which way.
        let mut way_to = vec![(usize::MAX, 0); self.nodes.len()];
        for (i, node) in std::mem::take(&mut self.nodes).into_iter().enumerate().rev() {
            let node = match node {
                Node::Arm { arm, chosen, otherwise } => Node::Arm { arm, chosen, otherwise: otherwise.map(|n| new[n as usize]) },
                Node::Test { place, ways, rest } => {
                    let rest = rest.map(|n| new[n as usize]);
                    let mut fewer: Vec<Way> = Vec::with_capacity(ways.len());
                    for Way { mut labels, to } in ways {
                        let to = new[to as usize];
                        if Some(to) == rest {
                            continue;
                        }
                        let (test, way) = way_to[to as usize];
                        if test == i {
                            fewer[way].labels.append(&mut labels);
                        } else {
                            way_to[to as usize] = (i, fewer.len());
                            fewer.push(Way { labels, to });
                        }
                    }
                    match (&fewer[..], &rest) {
                        ([], Some(to)) | ([Way { to, .. }], &None) => {
                            new[i] = *to;
                            continue;
                        }
                        _ => {
                            for way in &mut fewer {
                                tidy(&mut way.labels);
                            }
                            Node::Test { place, ways: fewer, rest }
                        }
                    }
                }
            };
            new[i] = *known.entry(node).or_insert_with_key(|node| {
                nodes.push(node.clone());
                index(nodes.len() - 1)
            });
        }
        Decision { places: std::mem::take(&mut self.places), nodes }
    }
}

/// Puts labels in order and joins ranges that touch.
fn tidy(labels: &mut Vec<Label>) {
    labels.sort_unstable();
    labels.dedup_by(|next, before| match (before, next) {
        (Label::Numbers(_, to), Label::Numbers(from, last)) if *to + 1 == *from => {
            *to = *last;
            true
        }
        _ => false,
    });
}

/// An index as it is stored. The limit on steps keeps them all far below.
fn index(i: usize) -> u32 {
    u32::try_from(i).expect("fewer than 2^32 of anything in one `when`")
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    use std::time::Instant;

    use super::*;
    use crate::testgen::Rng;

    /// Patterns are written as text here, as in the language: `Card(_, Home | Gold(n))`, `3`, and `1..4` for a range,
    /// which has no syntax yet. An arm is its pattern, and ` if` after it for a condition.
    struct Reader<'a> {
        kinds: &'a Kinds<'a>,
        patterns: Patterns,
        rest: &'a str,
    }

    impl<'a> Reader<'a> {
        fn eat(&mut self, token: &str) -> bool {
            let rest = self.rest.strip_prefix(token);
            self.rest = rest.unwrap_or(self.rest).trim_start();
            rest.is_some()
        }

        fn word(&mut self) -> &'a str {
            let end = self.rest.find(|c: char| !(c.is_alphanumeric() || "_-.".contains(c))).unwrap_or(self.rest.len());
            let (word, rest) = self.rest.split_at(end);
            self.rest = rest.trim_start();
            word
        }

        fn pattern(&mut self, kind: KindId) -> PatternId {
            let mut any_of = vec![self.one(kind)];
            while self.eat("|") {
                any_of.push(self.one(kind));
            }
            if any_of.len() == 1 { any_of[0] } else { self.patterns.add(Pattern::AnyOf(any_of)) }
        }

        fn one(&mut self, kind: KindId) -> PatternId {
            let word = self.word();
            let pattern = match &self.kinds.0[kind.0 as usize] {
                _ if word == "_" => Pattern::Any,
                Kind::Cases(cases) if cases.iter().any(|c| c.name == word) => {
                    let case = cases.iter().position(|c| c.name == word).unwrap();
                    let mut parts = Vec::new();
                    for (i, part) in cases[case].parts.iter().enumerate() {
                        assert!(self.eat(if i == 0 { "(" } else { "," }), "{}", self.rest);
                        parts.push(self.pattern(*part));
                    }
                    assert!(parts.is_empty() || self.eat(")"), "{}", self.rest);
                    Pattern::Case { case: index(case), parts }
                }
                Kind::Numbers { .. } if word.starts_with(|c: char| c == '-' || c.is_ascii_digit()) => {
                    let (first, last) = word.split_once("..").unwrap_or((word, word));
                    Pattern::Numbers { first: first.parse().unwrap(), last: last.parse().unwrap() }
                }
                _ => {
                    assert!(word.starts_with(char::is_lowercase), "{word}");
                    Pattern::Name
                }
            };
            self.patterns.add(pattern)
        }
    }

    fn read(kinds: &Kinds<'_>, on: KindId, arms: &[&str]) -> (Patterns, Vec<Arm>) {
        let mut patterns = Patterns::default();
        let mut out = Vec::new();
        for arm in arms {
            let (text, condition) = arm.strip_suffix(" if").map_or((*arm, false), |a| (a, true));
            let mut reader = Reader { kinds, patterns, rest: text };
            let pattern = reader.pattern(on);
            assert_eq!(reader.rest, "");
            patterns = reader.patterns;
            out.push(Arm { pattern, condition });
        }
        (patterns, out)
    }

    fn check(kinds: &Kinds<'_>, on: KindId, arms: &[&str]) -> Cover {
        let (patterns, arms) = read(kinds, on, arms);
        cover(kinds, on, &patterns, &arms).unwrap()
    }

    fn case<'n>(name: &'n str, parts: &[KindId]) -> Case<'n> {
        Case { name, parts: parts.to_vec() }
    }

    /// A few kinds: `bool`, `i64`, an enum in an enum, a value that may be missing, and a struct.
    struct Shop {
        kinds: Kinds<'static>,
        bool: KindId,
        i64: KindId,
        payment: KindId,
        maybe: KindId,
        pair: KindId,
        trio: KindId,
    }

    fn shop() -> Shop {
        let mut kinds = Kinds::default();
        let bool = kinds.add(Kind::Cases(vec![case("false", &[]), case("true", &[])]));
        let i64 = kinds.add(Kind::Numbers { first: i64::MIN.into(), last: i64::MAX.into() });
        let whole = kinds.add(Kind::Whole);
        let bank = kinds.add(Kind::Cases(vec![case("Home", &[]), case("Gold", &[i64]), case("Other", &[whole])]));
        let payment = kinds.add(Kind::Cases(vec![case("Card", &[i64, bank]), case("Cash", &[]), case("Voucher", &[bool])]));
        let maybe = kinds.add(Kind::Cases(vec![case("none", &[]), case("ok", &[payment])]));
        let pair = kinds.add(Kind::Cases(vec![case("Pair", &[bool, payment])]));
        let trio = kinds.add(Kind::Cases(vec![case("Trio", &[payment, bool])]));
        Shop { kinds, bool, i64, payment, maybe, pair, trio }
    }

    /// The examples, `~` before one that isn't exact, and `...` if there may be more.
    fn missing(cover: &Cover) -> Vec<String> {
        let mut out: Vec<String> = cover.missing.iter().map(|e| format!("{}{}", if e.exact { "" } else { "~" }, e.text)).collect();
        out.extend(cover.more.then(|| "...".to_string()));
        out
    }

    #[test]
    fn missing_cases_are_named_the_most_general_first() {
        let s = shop();
        let tests: &[(KindId, &[&str], &[&str])] = &[
            (s.payment, &[], &["_"]),
            (s.payment, &["Card(n, _)"], &["Cash", "Voucher(_)"]),
            (s.payment, &["Card(_, Home)", "Cash", "Voucher(true)"], &["Card(_, Gold(_))", "Card(_, Other(_))", "Voucher(false)"]),
            (s.payment, &["Card(_, Home | Gold(1)) | Cash", "Voucher(false | true)"], &["Card(_, Other(_))", "~Card(_, Gold(0))"]),
            // A condition covers nothing.
            (s.payment, &["Card(_, _) if", "Cash | Voucher(_)"], &["Card(_, _)"]),
            (s.payment, &["_ if"], &["_"]),
            (s.payment, &["Card(1, Home)", "Cash", "Voucher(_)"], &["Card(_, Gold(_))", "Card(_, Other(_))", "~Card(0, _)"]),
            (s.i64, &["0", "1", "-1"], &["~2"]),
            (s.i64, &["-9223372036854775808..4", "6..9223372036854775807"], &["5"]),
            (s.bool, &["true"], &["false"]),
            (s.maybe, &["ok(Cash)"], &["none", "ok(Card(_, _))", "ok(Voucher(_))"]),
            (s.pair, &["Pair(true, Cash)", "Pair(false, Cash)"], &["Pair(_, Card(_, _))", "Pair(_, Voucher(_))"]),
            (s.pair, &["Pair(true, _)"], &["Pair(false, _)"]),
            // Found for `false` and for all but `Cash`; of `Card` alone less has to be said.
            (
                s.pair,
                &["Pair(true, Voucher(false))", "Pair(false, Cash)"],
                &["Pair(_, Card(_, _))", "Pair(false, Voucher(_))", "Pair(_, Voucher(true))", "Pair(true, Cash)"],
            ),
            // `Card` has to stay for the `bool` to go, though what is known inside it would do without.
            (
                s.trio,
                &["Trio(Card(_, _), true) if", "Trio(Cash | Voucher(_), false)", "Trio(Card(_, Home | Other(_)), _)"],
                &["Trio(Card(_, Gold(_)), _)", "Trio(Cash, true)", "Trio(Voucher(_), true)"],
            ),
        ];
        for (on, arms, want) in tests {
            let cover = check(&s.kinds, *on, arms);
            assert_eq!(missing(&cover), *want, "{arms:?}");
            assert_eq!(cover.decision, None);
        }
    }

    #[test]
    fn examples_are_few_and_short() {
        let mut kinds = Kinds::default();
        let names: Vec<String> = (0..1000).map(|i| format!("C{i}")).collect();
        let many = kinds.add(Kind::Cases(names.iter().map(|n| case(n, &[])).collect()));
        let wide = kinds.add(Kind::Cases(vec![case("Small", &[]), case("Wide", &vec![many; 1000])]));
        let cover = check(&kinds, many, &["C1"]);
        assert_eq!(missing(&cover), ["C0", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "..."]);
        assert_eq!(missing(&check(&kinds, wide, &["Small"])), ["~Wide(…)"]);
        let all: Vec<&str> = names.iter().skip(EXAMPLES).map(String::as_str).collect();
        assert_eq!(missing(&check(&kinds, many, &all)).len(), EXAMPLES, "exactly as many as fit");
    }

    #[test]
    fn an_arm_that_never_runs_has_a_reason() {
        let s = shop();
        // The arm, or an alternative in it as text, and the arms that are the reason.
        let tests: &[(KindId, &[&str], &[&str])] = &[
            (s.payment, &["Cash", "Cash", "_"], &["1: 0"]),
            (s.payment, &["Cash if", "Cash", "_"], &[]),
            // Together, and an `else` with nothing left.
            (s.bool, &["true", "false", "_"], &["2: 0 1"]),
            // One that takes all of it is named alone, though another takes a part of it first.
            (s.payment, &["Card(1, _)", "Card(_, _)", "Card(_, Home)", "_"], &["2: 1"]),
            (s.payment, &["Cash | Voucher(_) | Cash", "_"], &["0 Cash: 0"]),
            (s.payment, &["Cash", "Voucher(_) | Cash", "_"], &["1 Cash: 0"]),
            (s.payment, &["_ | Cash"], &["0 Cash: 0"]),
            // In a part, and only the outermost of those inside each other.
            (s.payment, &["Card(_, Home)", "Card(_, Home | Gold(_))", "_"], &["1 Home: 0"]),
            (s.payment, &["Card(_, _)", "Cash | Card(_, Home | Gold(1 | 2))", "_"], &["1 Card(_, Home | Gold(1 | 2)): 0"]),
            (s.payment, &["Voucher(true)", "Voucher(false)", "Cash | Voucher(true | false)", "_"], &["2 Voucher(true | false): 0 1"]),
            // The arm was stopped before it chose here, and after it chose there.
            (s.pair, &["Pair(true, _)", "Pair(_, Cash)", "Pair(_, Cash | Voucher(_))", "_"], &["2 Cash: 1"]),
            (s.pair, &["Pair(true, Cash)", "Pair(false, Cash)", "Pair(_, Cash | Voucher(_))", "_"], &["2 Cash: 0 1"]),
            // Two that went on as one group are stopped together.
            (
                s.trio,
                &["Trio(Cash | Voucher(_), true)", "Trio(Cash | Voucher(_) | Card(_, _), true)", "_"],
                &["1 Cash: 0", "1 Voucher(_): 0"],
            ),
            // A condition isn't tried again with the arm's next alternative.
            (s.payment, &["Cash | Cash if", "_"], &["0 Cash: 0"]),
            (s.payment, &["_", "Cash | Voucher(_) if"], &["1: 0"]),
            (s.i64, &["1", "2", "3", "4", "5", "1..5", "_"], &["5: 0 1 2 ..."]),
        ];
        for (on, arms, want) in tests {
            let (patterns, read) = read(&s.kinds, *on, arms);
            let cover = cover(&s.kinds, *on, &patterns, &read).unwrap();
            let mut got = Vec::new();
            for u in cover.unreached {
                let which = u
                    .alternative
                    .map_or(String::new(), |p| format!(" {}", written(&s.kinds, *on, &patterns, read[u.arm as usize].pattern, p)));
                let by = u.by.iter().map(|a| format!(" {a}")).collect::<Vec<_>>().concat();
                got.push(format!("{}{which}:{by}{}", u.arm, if u.more { " ..." } else { "" }));
            }
            assert_eq!(got, *want, "{arms:?}");
        }
    }

    /// The pattern `wanted` in another one, as it was written.
    fn written(kinds: &Kinds<'_>, on: KindId, patterns: &Patterns, within: PatternId, wanted: PatternId) -> String {
        let mut found = None;
        let mut stack = vec![(within, on)];
        while let Some((id, kind)) = stack.pop() {
            if id == wanted {
                found = Some(kind);
            }
            match &patterns.0[id.0 as usize] {
                Pattern::AnyOf(any_of) => stack.extend(any_of.iter().map(|p| (*p, kind))),
                Pattern::Case { case, parts } => {
                    stack.extend(parts.iter().copied().zip(kinds.cases(kind)[*case as usize].parts.iter().copied()));
                }
                _ => {}
            }
        }
        text(kinds, found.unwrap(), patterns, wanted)
    }

    fn text(kinds: &Kinds<'_>, kind: KindId, patterns: &Patterns, id: PatternId) -> String {
        match &patterns.0[id.0 as usize] {
            Pattern::Any => "_".into(),
            Pattern::Name => "n".into(),
            Pattern::Numbers { first, last } if first == last => first.to_string(),
            Pattern::Numbers { first, last } => format!("{first}..{last}"),
            Pattern::AnyOf(any_of) => any_of.iter().map(|p| text(kinds, kind, patterns, *p)).collect::<Vec<_>>().join(" | "),
            Pattern::Case { case, parts } => {
                let case = &kinds.cases(kind)[*case as usize];
                let parts: Vec<_> = parts.iter().zip(&case.parts).map(|(p, k)| text(kinds, *k, patterns, *p)).collect();
                if parts.is_empty() { case.name.into() } else { format!("{}({})", case.name, parts.join(", ")) }
            }
        }
    }

    /// The nodes as text, from the last to the first.
    fn shown(cover: &Cover) -> Vec<String> {
        let show = |(i, node): (usize, &Node)| match node {
            Node::Arm { arm, chosen, otherwise } => {
                let chosen = chosen.iter().map(|p| format!(" #{}", p.0)).collect::<Vec<_>>().concat();
                format!("{i}: arm {arm}{chosen}{}", otherwise.map_or(String::new(), |n| format!(" else {n}")))
            }
            Node::Test { place, ways, rest } => {
                let ways = ways.iter().map(|w| {
                    let label = |l: &Label| match l {
                        Label::Case(c) => c.to_string(),
                        Label::Numbers(a, b) => format!("{a}..{b}"),
                    };
                    format!(" {}->{}", w.labels.iter().map(label).collect::<Vec<_>>().join(","), w.to)
                });
                format!("{i}: place {place}{}{}", ways.collect::<String>(), rest.map_or(String::new(), |n| format!(" _->{n}")))
            }
        };
        cover.decision.as_ref().unwrap().nodes.iter().enumerate().rev().map(show).collect()
    }

    #[test]
    fn a_decision_asks_only_what_it_needs() {
        let s = shop();
        let tests: &[(KindId, &[&str], &[&str])] = &[
            (s.payment, &["_"], &["0: arm 0"]),
            // Cases that share an arm are one way, unless a variable makes them differ: `#` is the pattern chosen.
            (s.payment, &["Cash | Voucher(_)", "Card(_, _)"], &["2: place 0 0->1 1,2->0", "1: arm 1", "0: arm 0"]),
            (s.payment, &["Card(n, _) | Voucher(n)", "Cash"], &["3: place 0 0->2 1->1 2->0", "2: arm 0 #2", "1: arm 1", "0: arm 0 #4"]),
            (s.payment, &["Cash | Voucher(_) | Card(_, _)"], &["0: arm 0"]),
            (s.payment, &["Voucher(true | false) | Cash", "_"], &["2: place 0 1,2->1 _->0", "1: arm 0", "0: arm 1"]),
            // A condition that needs no test comes first, and is there once.
            (s.payment, &["n if", "Cash", "_"], &["3: arm 0 else 2", "2: place 0 1->1 _->0", "1: arm 1", "0: arm 2"]),
            (
                s.i64,
                &["1..5", "7", "6 | 9", "_"],
                &["4: place 0 1..5->3 6..6,9..9->2 7..7->1 _->0", "3: arm 0", "2: arm 2", "1: arm 1", "0: arm 3"],
            ),
            (s.i64, &["2 | 1 | 3 | 5", "_"], &["2: place 0 1..3,5..5->1 _->0", "1: arm 0", "0: arm 1"]),
            (s.i64, &["3 if", "1..5", "_"], &["3: place 0 1..2,4..5->1 3..3->2 _->0", "2: arm 0 else 1", "1: arm 1", "0: arm 2"]),
        ];
        for (on, arms, want) in tests {
            assert_eq!(shown(&check(&s.kinds, *on, arms)), *want, "{arms:?}");
        }
        // The struct itself isn't tested, and its part is a place of its own.
        let cover = check(&s.kinds, s.pair, &["Pair(_, Cash)", "_"]);
        assert_eq!(shown(&cover), ["2: place 1 1->1 _->0", "1: arm 0", "0: arm 1"]);
        let of = Some((0, 0, 1));
        assert_eq!(cover.decision.unwrap().places, [Place { of: None, kind: s.pair }, Place { of, kind: s.payment }]);
    }

    #[test]
    fn the_ends_of_128_bits_are_numbers_too() {
        let mut kinds = Kinds::default();
        let all = kinds.add(Kind::Numbers { first: i128::MIN, last: i128::MAX });
        let (low, high) = (i128::MIN.to_string(), i128::MAX.to_string());
        let cover = check(&kinds, all, &[&low, &high]);
        assert_eq!(missing(&cover), ["~0"]);
        let rest = format!("{}..{}", i128::MIN + 1, i128::MAX - 1);
        assert!(check(&kinds, all, &[&low, &high, &rest]).decision.is_some());
        assert_eq!(missing(&check(&kinds, all, &[&low, &rest])), [high]);
    }

    /// A value: a case with its parts, or a number.
    #[derive(Clone, Debug)]
    enum Value {
        Case(u32, Vec<Value>),
        Number(i128),
    }

    fn values(kinds: &Kinds<'_>, kind: KindId) -> Vec<Value> {
        match &kinds.0[kind.0 as usize] {
            Kind::Numbers { first, last } => (*first..=*last).map(Value::Number).collect(),
            Kind::Whole => vec![Value::Number(0)],
            Kind::Cases(cases) => {
                let mut out = Vec::new();
                for (i, case) in cases.iter().enumerate() {
                    let mut all = vec![Vec::new()];
                    for part in &case.parts {
                        let more = values(kinds, *part);
                        all =
                            all.iter().flat_map(|v: &Vec<Value>| more.iter().map(|m| [&v[..], std::slice::from_ref(m)].concat())).collect();
                    }
                    out.extend(all.into_iter().map(|parts| Value::Case(index(i), parts)));
                }
                out
            }
        }
    }

    /// Whether a pattern fits, and if it does, the alternatives chosen: the first that fits of each `AnyOf`.
    fn fits(patterns: &Patterns, pattern: PatternId, value: &Value) -> Option<Vec<PatternId>> {
        match (&patterns.0[pattern.0 as usize], value) {
            (Pattern::Any | Pattern::Name, _) => Some(vec![]),
            (Pattern::Case { case, parts }, Value::Case(is, values)) if case == is => {
                let parts: Option<Vec<_>> = parts.iter().zip(values).map(|(p, v)| fits(patterns, *p, v)).collect();
                Some(parts?.concat())
            }
            (Pattern::Numbers { first, last }, Value::Number(n)) => (first <= n && n <= last).then(Vec::new),
            (Pattern::AnyOf(any_of), _) => any_of.iter().find_map(|p| Some([&fits(patterns, *p, value)?[..], &[*p]].concat())),
            _ => None,
        }
    }

    fn has_name(patterns: &Patterns, pattern: PatternId) -> bool {
        match &patterns.0[pattern.0 as usize] {
            Pattern::Name => true,
            Pattern::Case { parts, .. } | Pattern::AnyOf(parts) => parts.iter().any(|p| has_name(patterns, *p)),
            _ => false,
        }
    }

    fn some_pattern(rng: &mut Rng, kinds: &Kinds<'_>, kind: KindId, patterns: &mut Patterns) -> PatternId {
        let any = if rng.chance(25) { Pattern::Name } else { Pattern::Any };
        let pattern = match &kinds.0[kind.0 as usize] {
            _ if rng.chance(20) => Pattern::AnyOf((0..2 + rng.below(2)).map(|_| some_pattern(rng, kinds, kind, patterns)).collect()),
            _ if rng.chance(33) => any,
            Kind::Whole => any,
            Kind::Numbers { first, last } => {
                let mut n = || first + i128::try_from(rng.below(usize::try_from(last - first + 1).unwrap())).unwrap();
                let (a, b) = (n(), n());
                Pattern::Numbers { first: a.min(b), last: if rng.chance(50) { a.min(b) } else { a.max(b) } }
            }
            Kind::Cases(cases) => {
                let case = rng.below(cases.len());
                let parts = cases[case].parts.iter().map(|k| some_pattern(rng, kinds, *k, patterns)).collect();
                Pattern::Case { case: index(case), parts }
            }
        };
        patterns.add(pattern)
    }

    /// Types of at most 100 or so values, and which of them to look at.
    fn small() -> (Kinds<'static>, Vec<KindId>) {
        let mut kinds = Kinds::default();
        let bool = kinds.add(Kind::Cases(vec![case("false", &[]), case("true", &[])]));
        let number = kinds.add(Kind::Numbers { first: -3, last: 3 });
        let whole = kinds.add(Kind::Whole);
        let one = kinds.add(Kind::Cases(vec![case("A", &[bool]), case("B", &[]), case("C", &[number, bool])]));
        let maybe = kinds.add(Kind::Cases(vec![case("none", &[]), case("ok", &[one])]));
        let two = kinds.add(Kind::Cases(vec![case("D", &[one, bool]), case("E", &[maybe]), case("F", &[]), case("G", &[whole])]));
        let pair = kinds.add(Kind::Cases(vec![case("Pair", &[bool, one])]));
        let nested = kinds.add(Kind::Cases(vec![case("Nested", &[pair, bool])]));
        let bools = kinds.add(Kind::Cases(vec![case("Bools", &[bool; 5])]));
        let bank = kinds.add(Kind::Cases(vec![case("H", &[]), case("I", &[]), case("J", &[pair]), case("K", &[number])]));
        (kinds, vec![number, one, maybe, two, pair, nested, bools, bank])
    }

    /// Follows the decision for a value: the conditions it runs, and the arm and pattern it ends in.
    fn follow(decision: &Decision, value: &Value, holds: u64) -> (Vec<u32>, (u32, Vec<PatternId>)) {
        let mut tried = Vec::new();
        let mut at = decision.nodes.len() - 1;
        loop {
            let next = match &decision.nodes[at] {
                Node::Arm { arm, chosen, otherwise } => {
                    if otherwise.is_some() {
                        tried.push(*arm);
                    }
                    match otherwise {
                        Some(next) if holds >> arm & 1 == 0 => *next,
                        _ => return (tried, (*arm, chosen.clone())),
                    }
                }
                Node::Test { place, ways, rest } => {
                    let mut path = Vec::new();
                    let mut p = *place;
                    while let Some((of, case, part)) = decision.places[p as usize].of {
                        path.push((case, part));
                        p = of;
                    }
                    let mut there = value;
                    for (case, part) in path.into_iter().rev() {
                        let Value::Case(is, parts) = there else { panic!("a part of a number") };
                        assert_eq!(*is, case, "a place that this value doesn't have");
                        there = &parts[part as usize];
                    }
                    let takes = |l: &Label| match (l, there) {
                        (Label::Case(c), Value::Case(is, _)) => c == is,
                        (Label::Numbers(a, b), Value::Number(n)) => a <= n && n <= b,
                        _ => panic!("a label of another kind"),
                    };
                    let mut found = ways.iter().filter(|w| w.labels.iter().any(takes)).map(|w| w.to);
                    let way = found.next();
                    assert_eq!(found.next(), None, "a label is there once");
                    way.or(*rest).expect("a way for every value")
                }
            };
            assert!((next as usize) < at, "a node comes after those it leads to");
            at = next as usize;
        }
    }

    /// Compares one random `when` with trying every value.
    #[expect(clippy::too_many_lines, reason = "one thing after the other that has to hold")]
    fn compare(rng: &mut Rng, kinds: &Kinds<'_>, on: KindId, all: &[Value], seen: &mut [usize; 5]) {
        let mut patterns = Patterns::default();
        let mut arms: Vec<Arm> = Vec::new();
        for _ in 0..rng.below(8) {
            // Alternatives in alternatives can grow without an end: not past what the limit allows.
            let start = patterns.0.len();
            let pattern = loop {
                patterns.0.truncate(start);
                let pattern = some_pattern(rng, kinds, on, &mut patterns);
                if patterns.0.len() - start <= 40 {
                    break pattern;
                }
            };
            arms.push(Arm { pattern, condition: rng.chance(25) });
        }
        if rng.chance(60) {
            arms.push(Arm { pattern: patterns.add(Pattern::Any), condition: false });
        }
        let what = || {
            let show = |a: &Arm| format!("{}{}", text(kinds, on, &patterns, a.pattern), if a.condition { " if" } else { "" });
            format!("{on:?} {:#?}", arms.iter().map(show).collect::<Vec<_>>())
        };
        let cover = cover(kinds, on, &patterns, &arms).unwrap();

        // What each value does, by the rules: the first arm that fits, with the first alternatives that fit.
        let fit = |arm: &Arm, v: &Value| fits(&patterns, arm.pattern, v);
        let mut reached = vec![false; arms.len()];
        let mut chosen = HashSet::new();
        let mut untaken = Vec::new();
        for value in all {
            let mut taken = false;
            for (i, arm) in arms.iter().enumerate() {
                if let Some(alternatives) = fit(arm, value) {
                    reached[i] = true;
                    chosen.extend(alternatives);
                    taken = !arm.condition;
                }
                if taken {
                    break;
                }
            }
            if !taken {
                untaken.push(value);
            }
        }

        let mut want = Vec::new();
        for (i, arm) in arms.iter().enumerate() {
            if !reached[i] {
                want.push((index(i), None));
                continue;
            }
            let mut never = Vec::new();
            let mut stack = vec![arm.pattern];
            while let Some(id) = stack.pop() {
                match &patterns.0[id.0 as usize] {
                    Pattern::Case { parts, .. } => stack.extend(parts),
                    Pattern::AnyOf(any_of) => {
                        stack.extend(any_of.iter().filter(|p| chosen.contains(p)));
                        never.extend(any_of.iter().filter(|p| !chosen.contains(p)).map(|p| (index(i), Some(*p))));
                    }
                    _ => {}
                }
            }
            never.sort_unstable();
            want.append(&mut never);
        }
        assert_eq!(cover.unreached.iter().map(|u| (u.arm, u.alternative)).collect::<Vec<_>>(), want, "{}", what());
        for u in &cover.unreached {
            // The values that would get here: with every alternative but this one gone from its `AnyOf`.
            let mut only = patterns.clone();
            // The pattern and those it is in, which come after it.
            let mut around: HashSet<PatternId> = u.alternative.into_iter().collect();
            for (i, pattern) in only.0.iter_mut().enumerate() {
                if let Pattern::Case { parts: inside, .. } | Pattern::AnyOf(inside) = pattern
                    && let Some(p) = inside.iter().copied().find(|p| around.contains(p))
                {
                    around.insert(PatternId(index(i)));
                    if let Pattern::AnyOf(any_of) = pattern {
                        *any_of = vec![p];
                    }
                }
            }
            let mine = arms[u.arm as usize].pattern;
            let values: Vec<&Value> = all.iter().filter(|v| fits(&only, mine, v).is_some()).collect();
            // Of the arm itself, what it takes with other alternatives.
            let itself = |v: &Value| u.alternative.is_some_and(|a| fits(&patterns, mine, v).is_some_and(|c| !c.contains(&a)));
            let takes = |by: u32, v: &Value| if by == u.arm { itself(v) } else { fit(&arms[by as usize], v).is_some() };
            assert!(!u.by.is_empty() && u.by.is_sorted() && u.by.len() <= REASONS, "{u:?} {}", what());
            let may = |by: u32| by == u.arm && u.alternative.is_some() || by < u.arm && !arms[by as usize].condition;
            assert!(u.by.iter().all(|by| may(*by)), "{u:?} {}", what());
            assert!(u.more || values.iter().all(|v| u.by.iter().any(|by| takes(*by, v))), "{u:?} is not all: {}", what());
            // Where one arm is reason enough, only that is named.
            if (0..=u.arm).any(|by| may(by) && values.iter().all(|v| takes(by, v))) {
                seen[3] += 1;
                assert!(u.by.len() == 1 && !u.more, "{u:?} {}", what());
            }
        }

        assert_eq!(cover.missing.is_empty(), untaken.is_empty(), "{}", what());
        assert_eq!(cover.decision.is_some(), untaken.is_empty(), "{}", what());
        assert!(cover.missing.len() <= EXAMPLES && (!cover.more || !cover.missing.is_empty()));
        let is_missing = |v: &Value| !arms.iter().any(|a| !a.condition && fit(a, v).is_some());
        let mut shown: Vec<(Patterns, PatternId)> = Vec::new();
        for example in &cover.missing {
            let mut reader = Reader { kinds, patterns: Patterns::default(), rest: &example.text };
            let id = reader.pattern(on);
            assert_eq!(reader.rest, "");
            let example_patterns = reader.patterns;
            let of = |patterns: &Patterns| all.iter().filter(|v| fits(patterns, id, v).is_some()).all(is_missing);
            assert!(of(&example_patterns), "{example:?} isn't missing: {}", what());
            // An inexact one stands for others, so what holds for its number says nothing of them.
            for i in 0..if example.exact { example_patterns.0.len() } else { 0 } {
                if !matches!(example_patterns.0[i], Pattern::Any) && has_choice(kinds, on, &example_patterns, i) {
                    let mut wider = example_patterns.clone();
                    wider.0[i] = Pattern::Any;
                    assert!(!of(&wider), "{example:?} could be more general: {}", what());
                }
            }
            shown.push((example_patterns, id));
        }
        if !cover.more && cover.missing.iter().all(|e| e.exact) {
            seen[4] += 1;
            assert!(
                untaken.iter().all(|v| shown.iter().any(|(p, id)| fits(p, *id, v).is_some())),
                "{:?} isn't all: {}",
                cover.missing,
                what()
            );
        }

        let Some(decision) = &cover.decision else {
            seen[0] += 1;
            return;
        };
        seen[1] += 1;
        seen[2] += usize::from(!cover.unreached.is_empty());
        let nodes: HashSet<&Node> = decision.nodes.iter().collect();
        assert_eq!(nodes.len(), decision.nodes.len(), "a node is there once");
        for value in all {
            let holds = rng.next();
            let mut tried = Vec::new();
            let mut ends = None;
            for (i, arm) in arms.iter().enumerate() {
                let Some(mut chosen) = fit(arm, value) else { continue };
                if arm.condition {
                    tried.push(index(i));
                }
                if !arm.condition || holds >> i & 1 == 1 {
                    chosen.retain(|p| has_name(&patterns, *p));
                    chosen.sort_unstable();
                    ends = Some((index(i), chosen));
                    break;
                }
            }
            assert_eq!(follow(decision, value, holds), (tried, ends.unwrap()), "{value:?} {}", what());
        }
    }

    /// Whether pattern `i` says something: the only case of a struct with nothing said of its parts is as good as `_`,
    /// and is written out all the same.
    fn has_choice(kinds: &Kinds<'_>, on: KindId, patterns: &Patterns, i: usize) -> bool {
        let mut kind_of = vec![on; patterns.0.len()];
        for (at, pattern) in patterns.0.iter().enumerate().rev() {
            if let Pattern::Case { case, parts } = pattern {
                for (part, kind) in parts.iter().zip(&kinds.cases(kind_of[at])[*case as usize].parts) {
                    kind_of[part.0 as usize] = *kind;
                }
            }
        }
        !matches!(&kinds.0[kind_of[i].0 as usize], Kind::Cases(cases) if cases.len() == 1)
    }

    /// `ROK_WHENS` says how many, for a longer run.
    #[test]
    fn random_whens_agree_with_trying_every_value() {
        let count = std::env::var("ROK_WHENS").ok().and_then(|n| n.parse().ok()).unwrap_or(8_000);
        let (kinds, on) = small();
        let all: Vec<Vec<Value>> = on.iter().map(|k| values(&kinds, *k)).collect();
        let mut rng = Rng(104);
        let mut seen = [0; 5];
        for i in 0..count {
            let i = i % on.len();
            compare(&mut rng, &kinds, on[i], &all[i], &mut seen);
        }
        println!("{count}: missing, covered, covered with an arm never reached, one reason, all shown: {seen:?}");
        assert!(seen.iter().all(|s| *s > count / 100), "each kind of answer comes up: {seen:?}");
    }

    /// A `when` to time or count: its kinds, the value's, its patterns and its arms.
    type Sample = (Kinds<'static>, KindId, Patterns, Vec<Arm>);

    fn plain(pattern: PatternId) -> Arm {
        Arm { pattern, condition: false }
    }

    /// An arm for each of `n` cases with `parts` numbers, and one with a condition before it if they have any.
    fn cases(n: u32, parts: usize) -> Sample {
        let mut kinds = Kinds::default();
        let number = kinds.add(Kind::Numbers { first: i64::MIN.into(), last: i64::MAX.into() });
        let on = kinds.add(Kind::Cases((0..n).map(|_| case("C", &vec![number; parts])).collect()));
        let (mut patterns, mut arms) = (Patterns::default(), Vec::new());
        for case in 0..n {
            for condition in [true, false].into_iter().skip(usize::from(parts == 0)) {
                let parts = (0..parts).map(|_| patterns.add(Pattern::Name)).collect();
                arms.push(Arm { pattern: patterns.add(Pattern::Case { case, parts }), condition });
            }
        }
        (kinds, on, patterns, arms)
    }

    /// Two values of `n` cases: the equal pairs, and `else`.
    fn pairs(n: u32) -> Sample {
        let mut kinds = Kinds::default();
        let one = kinds.add(Kind::Cases((0..n).map(|_| case("C", &[])).collect()));
        let on = kinds.add(Kind::Cases(vec![case("Pair", &[one, one])]));
        let (mut patterns, mut arms) = (Patterns::default(), Vec::new());
        for case in 0..n {
            let parts = (0..2).map(|_| patterns.add(Pattern::Case { case, parts: vec![] })).collect();
            arms.push(plain(patterns.add(Pattern::Case { case: 0, parts })));
        }
        arms.push(plain(patterns.add(Pattern::Any)));
        (kinds, on, patterns, arms)
    }

    /// Enums of 10 cases inside each other, `depth` deep: at each level the other 9 cases have an arm.
    fn nested(depth: usize) -> Sample {
        let mut kinds = Kinds::default();
        let mut on = kinds.add(Kind::Whole);
        for _ in 0..depth {
            on = kinds.add(Kind::Cases((0..10).map(|_| case("C", &[on])).collect()));
        }
        let (mut patterns, mut arms) = (Patterns::default(), Vec::new());
        for level in 0..depth {
            for last in u32::from(level + 1 < depth)..10 {
                let mut pattern = patterns.add(Pattern::Name);
                for case in std::iter::once(last).chain(std::iter::repeat_n(0, level)) {
                    pattern = patterns.add(Pattern::Case { case, parts: vec![pattern] });
                }
                arms.push(plain(pattern));
            }
        }
        (kinds, on, patterns, arms)
    }

    /// `n` numbers, each with an arm, and `else`.
    fn numbers(n: i128) -> Sample {
        let mut kinds = Kinds::default();
        let on = kinds.add(Kind::Numbers { first: i64::MIN.into(), last: i64::MAX.into() });
        let mut patterns = Patterns::default();
        let mut arms: Vec<Arm> = (0..n).map(|k| plain(patterns.add(Pattern::Numbers { first: k * 3, last: k * 3 }))).collect();
        arms.push(plain(patterns.add(Pattern::Any)));
        (kinds, on, patterns, arms)
    }

    /// Made to be hard: `2 * n` `bool`s, an arm for each way that the first and the second half agree at one place.
    fn bools(n: usize) -> Sample {
        let mut kinds = Kinds::default();
        let bool = kinds.add(Kind::Cases(vec![case("false", &[]), case("true", &[])]));
        let on = kinds.add(Kind::Cases(vec![case("Bools", &vec![bool; 2 * n])]));
        let (mut patterns, mut arms) = (Patterns::default(), Vec::new());
        let any = patterns.add(Pattern::Any);
        for i in 0..n {
            for case in 0..2 {
                let mut parts = vec![any; 2 * n];
                parts[i] = patterns.add(Pattern::Case { case, parts: vec![] });
                parts[n + i] = parts[i];
                arms.push(plain(patterns.add(Pattern::Case { case: 0, parts })));
            }
        }
        arms.push(plain(any));
        (kinds, on, patterns, arms)
    }

    /// `n` parts of `cases` cases, each of them one of `any_of` of these; and `else`. With names, a `Name` in each.
    fn multiplied(n: usize, cases: u32, any_of: u32, name: bool) -> Sample {
        let mut kinds = Kinds::default();
        let whole = kinds.add(Kind::Whole);
        let one = kinds.add(Kind::Cases((0..cases).map(|_| case("C", &[whole])).collect()));
        let on = kinds.add(Kind::Cases(vec![case("A", &vec![one; n]), case("B", &[])]));
        let mut patterns = Patterns::default();
        let mut parts = Vec::new();
        for _ in 0..n {
            let mut part = Vec::new();
            for case in 0..any_of {
                let inside = patterns.add(if name { Pattern::Name } else { Pattern::Any });
                part.push(patterns.add(Pattern::Case { case, parts: vec![inside] }));
            }
            parts.push(patterns.add(Pattern::AnyOf(part)));
        }
        let arms = vec![plain(patterns.add(Pattern::Case { case: 0, parts })), plain(patterns.add(Pattern::Any))];
        (kinds, on, patterns, arms)
    }

    #[test]
    fn alternatives_dont_multiply() {
        for (parts, cases, any_of, most) in [(30, 3, 2, 3_000), (200, 2, 2, 70_000), (50, 20, 10, 20_000)] {
            let when = multiplied(parts, cases, any_of, false);
            let steps = steps(&when).expect("within the limit");
            assert!(steps <= most, "{parts} {cases} {any_of}: {steps}");
            let (kinds, on, patterns, arms) = when;
            let decision = cover(&kinds, on, &patterns, &arms).unwrap().decision.unwrap();
            assert!(decision.nodes.len() <= parts + 3, "one test for each part");
        }
        // Nor do `x | _`, both of which fit an `x`.
        let (kinds, on, mut patterns, arms) = multiplied(30, 3, 2, false);
        let any = PatternId(0);
        assert!(matches!(patterns.0[0], Pattern::Any));
        for pattern in &mut patterns.0 {
            if let Pattern::AnyOf(any_of) = pattern {
                any_of[1] = any;
            }
        }
        assert!(steps(&(kinds, on, patterns, arms)).is_some_and(|s| s < 5_000));
        // A step is also each test that an arm still has to make, so wide patterns count for what they cost.
        assert!(steps(&multiplied(200, 2, 2, false)).is_some_and(|s| s > 200 * 200));
        // With a variable in each, every way sets other variables, and there are 2^20.
        assert_eq!(steps(&multiplied(20, 3, 2, true)), None);
        assert!(steps(&multiplied(4, 3, 2, true)).is_some());
    }

    fn steps((kinds, on, patterns, arms): &Sample) -> Option<usize> {
        cover_in(&When { kinds, on: *on, patterns }, arms, LIMIT).ok().map(|(_, steps)| steps)
    }

    #[test]
    fn ordinary_whens_are_far_below_the_limit_and_hard_ones_stop_there() {
        // The numbers change with the walk, never with the machine.
        for (when, most) in [(cases(1000, 0), 7_000), (cases(1000, 2), 20_000), (numbers(1000), 10_000), (nested(20), 20_000)] {
            let steps = steps(&when).expect("within the limit");
            assert!(steps <= most, "{steps}");
        }
        let (kinds, on, patterns, arms) = bools(20);
        assert_eq!(cover(&kinds, on, &patterns, &arms), Err(TooMany));
        // Exactly the limit is enough, and one less isn't.
        let (kinds, on, patterns, arms) = pairs(10);
        let when = When { kinds: &kinds, on, patterns: &patterns };
        let (_, steps) = cover_in(&when, &arms, LIMIT).unwrap();
        assert!(cover_in(&when, &arms, steps).is_ok());
        assert_eq!(cover_in(&when, &arms, steps - 1), Err(TooMany));
    }

    #[test]
    fn a_deep_pattern_needs_no_deep_stack() {
        let mut kinds = Kinds::default();
        let list = kinds.add(Kind::Whole);
        kinds.set(list, Kind::Cases(vec![case("Nil", &[]), case("Cons", &[list])]));
        for (depth, fits) in [(10_000, true), (200_000, false)] {
            let mut patterns = Patterns::default();
            let mut pattern = patterns.add(Pattern::Case { case: 0, parts: vec![] });
            for _ in 0..depth {
                pattern = patterns.add(Pattern::Case { case: 1, parts: vec![pattern] });
            }
            let cover = cover(&kinds, list, &patterns, &[plain(pattern)]);
            assert_eq!(cover.is_ok(), fits);
            if let Ok(cover) = cover {
                assert_eq!(missing(&cover)[..3], ["Nil", "Cons(Nil)", "Cons(Cons(Nil))"]);
                assert!(cover.more);
            }
        }
    }

    /// `cargo test --release --lib check::cover -- --ignored --nocapture`
    #[test]
    #[ignore = "a benchmark: see bench/README.md"]
    fn how_long_it_takes() {
        let without = |(kinds, on, patterns, mut arms): Sample, arm: usize| {
            arms.remove(arm);
            (kinds, on, patterns, arms)
        };
        let twice = |(kinds, on, patterns, arms): Sample| (kinds, on, patterns, [&arms[..], &arms[..]].concat());
        let whens = [
            ("10 cases, one arm each", cases(10, 0)),
            ("100 cases", cases(100, 0)),
            ("1,000 cases", cases(1000, 0)),
            ("10 cases with 2 parts, each also with a condition", cases(10, 2)),
            ("100 cases with 2 parts, the same", cases(100, 2)),
            ("1,000 cases with 2 parts, the same", cases(1000, 2)),
            ("10 cases in 10 cases, 3 deep", nested(3)),
            ("the same 20 deep", nested(20)),
            ("two values of 100 cases, the equal pairs, `else`", pairs(100)),
            ("two values of 200 cases, the same", pairs(200)),
            ("1,000 numbers and `else`", numbers(1000)),
            ("30 parts, each one of 2 of 3 cases, `else`", multiplied(30, 3, 2, false)),
            ("50 parts, each one of 10 of 20 cases, `else`", multiplied(50, 20, 10, false)),
            ("8 parts, each one of 2 cases with a variable", multiplied(8, 3, 2, true)),
            ("20 parts, the same", multiplied(20, 3, 2, true)),
            ("1,000 cases, one missing", without(cases(1000, 0), 500)),
            ("1,000 cases, each twice", twice(cases(1000, 0))),
            ("two values of 100 cases, no `else`", without(pairs(100), 100)),
            ("hard: 16 `bool`s compared in pairs", bools(8)),
            ("hard: 16 `bool`s, no `else`", without(bools(8), 16)),
            ("hard: 40 `bool`s", bools(20)),
        ];
        for (name, when) in &whens {
            let (kinds, on, patterns, arms) = when;
            let time = |_| {
                let t = Instant::now();
                black_box(cover(black_box(kinds), *on, patterns, arms)).ok();
                t.elapsed()
            };
            let mut all: Vec<_> = (0..200).map(time).collect();
            all.sort();
            let steps = steps(when).map_or("over the limit".into(), |s| format!("{s} steps"));
            println!("{name:52} {steps:>14}  min {:>9.1?}  median {:>9.1?}", all[0], all[100]);
        }
    }
}
