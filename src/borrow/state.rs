//! What is known at one point of a body: which variables hold a value, and for each reference what it may
//! refer to and whether something since made it unusable.
//!
//! There is one state, changed in place. Every change is written down with what was there before, so a branch
//! costs what it changes and not what the function has.

use std::collections::HashMap;
use std::rc::Rc;

use crate::check::ExprId;

/// A variable, by its number, or a reference that an expression is still working with, numbered after them.
pub(super) type Slot = u32;

/// Memory that something can refer to. Two that differ never overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Root {
    Local(Slot),
    /// What a parameter refers to. The caller made sure that no other parameter can change it.
    Param(Slot),
    /// What `alloc_array` gave, by its call. It is never given back.
    Heap(ExprId),
    /// A value without a variable, by the expression that refers to it. It is gone after its statement, or, if a
    /// `let` keeps it, with that one's block.
    Temp(ExprId),
}

/// A way from some memory to a part of it, in [`Paths`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct PathId(u32);

/// A step of a path. All elements are one: nothing here knows two indexes to differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Step {
    Field(u32),
    Element,
}

/// Paths, each once, so that two are the same if their numbers are.
#[derive(Default)]
pub(super) struct Paths {
    /// The path before the last step, that step, and how many there are. The empty path isn't here.
    all: Vec<(PathId, Step, u32)>,
    /// Where each is, once they are more than [`FEW`].
    known: HashMap<(PathId, Step), usize>,
}

/// Up to so many are found by looking through them.
const FEW: usize = 32;

impl Paths {
    pub(super) fn clear(&mut self) {
        self.all.clear();
        self.known.clear();
    }

    pub(super) fn then(&mut self, path: PathId, step: Step) -> PathId {
        let found = if self.all.len() <= FEW {
            self.all.iter().position(|p| (p.0, p.1) == (path, step))
        } else {
            self.known.get(&(path, step)).copied()
        };
        let i = found.unwrap_or_else(|| {
            let i = self.all.len();
            self.all.push((path, step, self.len(path) + 1));
            if i == FEW {
                self.known.extend(self.all.iter().enumerate().map(|(i, p)| ((p.0, p.1), i)));
            } else if i > FEW {
                self.known.insert((path, step), i);
            }
            i
        });
        PathId(u32::try_from(i + 1).expect("a body has fewer than 2^32 places"))
    }

    fn last(&self, path: PathId) -> Option<(PathId, Step, u32)> {
        path.0.checked_sub(1).map(|i| self.all[i as usize])
    }

    /// The path, and each on the way to it, the empty one last.
    fn up(&self, path: PathId) -> impl Iterator<Item = PathId> + '_ {
        std::iter::successors(Some(path), |&p| self.last(p).map(|l| l.0))
    }

    fn len(&self, path: PathId) -> u32 {
        self.last(path).map_or(0, |p| p.2)
    }

    /// `a`, and from there `b`.
    pub(super) fn join(&mut self, a: PathId, b: PathId) -> PathId {
        if a == PathId::default() {
            return b;
        }
        let mut steps = Vec::new();
        let mut at = b;
        while let Some((before, step, _)) = self.last(at) {
            steps.push(step);
            at = before;
        }
        steps.iter().rev().fold(a, |path, &step| self.then(path, step))
    }

    /// Whether the two may share memory: one is on the way to the other.
    pub(super) fn overlap(&self, a: PathId, b: PathId) -> bool {
        let n = self.len(a).min(self.len(b));
        self.first(a, n) == self.first(b, n)
    }

    /// How many steps longer one is than the other: what it takes to compare them.
    pub(super) fn apart(&self, a: PathId, b: PathId) -> usize {
        self.len(a).abs_diff(self.len(b)) as usize
    }

    /// Whether `b` is `a` or a part of it.
    pub(super) fn holds(&self, a: PathId, b: PathId) -> bool {
        let n = self.len(a);
        n <= self.len(b) && self.first(b, n) == a
    }

    fn first(&self, mut path: PathId, n: u32) -> PathId {
        while let Some((before, _, len)) = self.last(path)
            && len > n
        {
            path = before;
        }
        path
    }

    pub(super) fn has_element(&self, mut path: PathId) -> bool {
        while let Some((before, step, _)) = self.last(path) {
            if step == Step::Element {
                return true;
            }
            path = before;
        }
        false
    }
}

/// A set of variables. The first 64 take no memory of their own, and few functions have more.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Slots {
    first: u64,
    /// The others, in order.
    more: Vec<Slot>,
}

impl Slots {
    pub(super) fn contains(&self, slot: Slot) -> bool {
        if slot < 64 { self.first >> slot & 1 != 0 } else { self.more.binary_search(&slot).is_ok() }
    }

    pub(super) fn insert(&mut self, slot: Slot) {
        if slot < 64 {
            self.first |= 1 << slot;
        } else if let Err(i) = self.more.binary_search(&slot) {
            self.more.insert(i, slot);
        }
    }

    pub(super) fn remove(&mut self, slot: Slot) {
        if slot < 64 {
            self.first &= !(1 << slot);
        } else if let Ok(i) = self.more.binary_search(&slot) {
            self.more.remove(i);
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Slot> + '_ {
        (0..64).filter(|&s| self.contains(s)).chain(self.more.iter().copied())
    }

    pub(super) fn add(&mut self, other: &Slots) {
        self.first |= other.first;
        other.more.iter().for_each(|&s| self.insert(s));
    }
}

/// What made a reference unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    Read,
    /// Only its length was read, which is in no element.
    Measured,
    /// Read, to be changed after: `x += 1`.
    Updated,
    Changed,
    Borrowed {
        mutable: bool,
    },
    Moved,
    /// The block of its variable ended, or of the `let` that kept it.
    Scope,
    /// The statement that it was made in ended.
    Statement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Lost {
    pub(super) at: ExprId,
    pub(super) how: How,
    /// The reference waited for its call, and this was done as it may be before the call: see [`Waits`].
    pub(super) early: bool,
}

impl Lost {
    pub(super) fn new(at: ExprId, how: How) -> Lost {
        Lost { at, how, early: false }
    }
}

/// A `&mut` that is an argument, until its call begins: what it refers to can still be read, as if it were a `&`, but only in
/// the way that it was borrowed itself (docs/borrow.md, rule 6). In four bytes, for every reference has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Waits(u32);

impl Waits {
    /// It doesn't wait.
    pub(super) const NO: Waits = Waits(u32::MAX);
    /// It was borrowed straight from the variable that it refers to.
    const OWN: Waits = Waits(u32::MAX - 1);

    /// It was borrowed through this `&mut` variable, or through none.
    pub(super) fn by(by: Option<Slot>) -> Waits {
        by.map_or(Waits::OWN, Waits)
    }

    /// The `&mut` variable that it was borrowed through.
    pub(super) fn through(self) -> Option<Slot> {
        Some(self.0).filter(|&s| s < Waits::OWN.0)
    }
}

/// One thing a reference may refer to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Referred {
    pub(super) root: Root,
    pub(super) path: PathId,
    /// The expression that made it; a parameter has none.
    pub(super) made: Option<ExprId>,
    pub(super) lost: Option<Lost>,
}

impl Referred {
    fn place(&self) -> (Root, PathId) {
        (self.root, self.path)
    }
}

/// A reference, as far as it is known.
///
/// Two that are both usable, one of them a `&mut`, refer to different memory unless one was made from the other: making either
/// would else have made the other unusable. So whatever is done through a reference only concerns those made
/// from it, however alike what the two may refer to looks (docs/borrow.md, "How it is checked").
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Refs {
    pub(super) mutable: bool,
    pub(super) waits: Waits,
    /// The variables with a `&mut` that this one may have been made from, directly or not.
    pub(super) from: Slots,
    /// Each place once, in order.
    pub(super) to: Vec<Referred>,
}

impl Refs {
    /// A reference made from no other.
    pub(super) fn new(mutable: bool, root: Root, path: PathId, made: Option<ExprId>) -> Refs {
        Refs { mutable, waits: Waits::NO, from: Slots::default(), to: vec![Referred { root, path, made, lost: None }] }
    }

    pub(super) fn join(&self, other: &Refs) -> Refs {
        let mut from = self.from.clone();
        from.add(&other.from);
        let mut to: Vec<Referred> = Vec::with_capacity(self.to.len().max(other.to.len()));
        let mut others = other.to.iter().peekable();
        for t in &self.to {
            while let Some(o) = others.next_if(|o| o.place() < t.place()) {
                to.push(o.clone());
            }
            to.push(match others.next_if(|o| o.place() == t.place()) {
                Some(o) => Referred { made: t.made.or(o.made), lost: t.lost.or(o.lost), ..t.clone() },
                None => t.clone(),
            });
        }
        to.extend(others.cloned());
        // On one way it may have stopped waiting. If it still does on the other, it begins with the call.
        let waits = if self.waits == Waits::NO { other.waits } else { self.waits };
        Refs { mutable: self.mutable || other.mutable, waits, from, to }
    }

    /// About how long it takes to look at all of it.
    pub(super) fn weight(&self) -> usize {
        self.to.len() + self.from.more.len()
    }
}

/// Where many references point, so that each can be told from all others at once and not one by one.
#[derive(Default)]
pub(super) struct Crowd {
    /// Of all references, and of those that may have been made from each `&mut` variable that matters: how many refer to just this
    /// place, and how many to it or a part of it.
    places: HashMap<(Option<Slot>, Root, PathId), (u32, u32)>,
}

impl Crowd {
    /// Adds a reference to those made from `by`, or to all. How many places were looked at.
    pub(super) fn add(&mut self, by: Option<Slot>, refs: &Refs, paths: &Paths) -> usize {
        let mut work = 0;
        for t in &refs.to {
            self.places.entry((by, t.root, t.path)).or_default().0 += 1;
            for path in paths.up(t.path) {
                work += 1;
                self.places.entry((by, t.root, path)).or_default().1 += 1;
            }
        }
        work
    }

    /// Whether what this one, which is in it, refers to surely overlaps nothing that another of those made from `by` does.
    pub(super) fn is_alone(&self, by: Option<Slot>, refs: &Refs, paths: &Paths) -> bool {
        refs.to.iter().all(|t| {
            let count = |path| self.places.get(&(by, t.root, path)).copied().unwrap_or_default();
            count(t.path).1 <= 1 && paths.up(t.path).skip(1).all(|path| count(path).0 == 0)
        })
    }
}

/// Whether a variable holds a value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Given {
    /// It may hold none.
    pub(super) lacks: bool,
    /// It may have been given one before.
    pub(super) had: bool,
    /// If it may hold none because it was moved: where.
    pub(super) moved: Option<ExprId>,
}

impl Given {
    pub(super) const YES: Given = Given { lacks: false, had: true, moved: None };
    pub(super) const NEVER: Given = Given { lacks: true, had: false, moved: None };
}

/// What is known of a slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Cell {
    pub(super) given: Given,
    pub(super) refs: Option<Rc<Refs>>,
}

impl Cell {
    fn join(&self, other: &Cell) -> Cell {
        let given = Given {
            lacks: self.given.lacks || other.given.lacks,
            had: self.given.had || other.given.had,
            moved: self.given.moved.or(other.given.moved),
        };
        let refs = match (&self.refs, &other.refs) {
            (Some(a), Some(b)) if !Rc::ptr_eq(a, b) => Some(Rc::new(a.join(b))),
            (a, b) => a.clone().or_else(|| b.clone()),
        };
        Cell { given, refs }
    }
}

/// What one way through some code changed: each slot with what it held before and holds after.
pub(super) type Way = Vec<(Slot, Cell, Cell)>;

/// Both ways, which began in the same state. `None` is a way that nothing takes.
pub(super) fn either(one: Option<Way>, other: Option<Way>) -> Option<Way> {
    let (one, other) = match (one, other) {
        (Some(one), Some(other)) => (one, other),
        (one, other) => return one.or(other),
    };
    let mut out: Way = Vec::with_capacity(one.len().max(other.len()));
    let mut other = other.into_iter().peekable();
    // A slot that only one way changed is as it was before on the other.
    let alone = |(slot, before, now): (Slot, Cell, Cell)| {
        let now = before.join(&now);
        (slot, before, now)
    };
    for (slot, before, now) in one {
        while let Some(only) = other.next_if(|o| o.0 < slot) {
            out.push(alone(only));
        }
        out.push(match other.next_if(|o| o.0 == slot) {
            Some((_, _, then)) => (slot, before, now.join(&then)),
            None => alone((slot, before, now)),
        });
    }
    out.extend(other.map(alone));
    Some(out)
}

#[derive(Default)]
pub(super) struct State {
    pub(super) cells: Vec<Cell>,
    /// Whether anything gets here. If not, nothing changes and nothing is wrong.
    pub(super) reachable: bool,
    trail: Vec<(Slot, Cell)>,
    /// The number of the last [`State::changes`] that saw a slot.
    seen: Vec<u32>,
    round: u32,
}

impl State {
    pub(super) fn start(&mut self, locals: usize) {
        self.cells.clear();
        self.cells.resize(locals, Cell::default());
        self.reachable = true;
        self.trail.clear();
        self.seen.clear();
        self.round = 0;
    }

    pub(super) fn mark(&self) -> usize {
        self.trail.len()
    }

    pub(super) fn given(&self, slot: Slot) -> Given {
        self.cells[slot as usize].given
    }

    pub(super) fn refs(&self, slot: Slot) -> Option<&Rc<Refs>> {
        self.cells.get(slot as usize)?.refs.as_ref()
    }

    pub(super) fn set(&mut self, slot: Slot, cell: Cell) {
        if !self.reachable {
            return;
        }
        let i = slot as usize;
        if i >= self.cells.len() {
            self.cells.resize(i + 1, Cell::default());
        }
        let old = std::mem::replace(&mut self.cells[i], cell);
        self.trail.push((slot, old));
    }

    pub(super) fn set_given(&mut self, slot: Slot, given: Given) {
        if self.given(slot) != given {
            let refs = self.cells[slot as usize].refs.clone();
            self.set(slot, Cell { given, refs });
        }
    }

    pub(super) fn set_refs(&mut self, slot: Slot, refs: Option<Rc<Refs>>) {
        let given = self.cells.get(slot as usize).map_or(Given::default(), |c| c.given);
        self.set(slot, Cell { given, refs });
    }

    /// Forgets the reference an expression worked with.
    pub(super) fn clear(&mut self, slot: Slot) {
        if self.refs(slot).is_some() {
            self.set_refs(slot, None);
        }
    }

    /// What changed since `mark` in the slots that `keep` says are still there; `None` if nothing gets here.
    pub(super) fn changes(&mut self, mark: usize, keep: impl Fn(Slot) -> bool) -> Option<Way> {
        if !self.reachable {
            return None;
        }
        self.round += 1;
        self.seen.resize(self.cells.len(), 0);
        let mut out: Way = Vec::new();
        for (slot, old) in &self.trail[mark..] {
            let seen = &mut self.seen[*slot as usize];
            if *seen != self.round && keep(*slot) {
                *seen = self.round;
                out.push((*slot, old.clone(), self.cells[*slot as usize].clone()));
            }
        }
        out.sort_unstable_by_key(|c| c.0);
        Some(out)
    }

    /// Back to how it was at `mark`, where something got.
    pub(super) fn undo(&mut self, mark: usize) {
        while self.trail.len() > mark {
            let Some((slot, old)) = self.trail.pop() else { return };
            self.cells[slot as usize] = old;
        }
        self.reachable = true;
    }

    /// Takes a way from the state that it began in.
    pub(super) fn go(&mut self, way: Option<Way>) {
        match way {
            Some(way) => way.into_iter().for_each(|(slot, _, now)| self.set(slot, now)),
            None => self.reachable = false,
        }
    }

    /// Adds what a slot may hold otherwise. Whether that was new.
    pub(super) fn widen(&mut self, slot: Slot, other: &Cell) -> bool {
        let old = &self.cells[slot as usize];
        let new = old.join(other);
        let changed = new != *old;
        if changed {
            self.set(slot, new);
        }
        changed
    }
}
