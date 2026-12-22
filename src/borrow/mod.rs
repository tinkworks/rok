//! Borrow checking (#5) of one typed body: that every variable has a value when it is read, that what isn't
//! `mut` stays as it is, and that nothing is changed or gone while a reference to it is still needed. The
//! rules are in docs/borrow.md.
//!
//! One walk over the body in the order it runs. A loop is walked again only if its end changes what is known
//! at its start. No other body is read, and there are no regions to solve for.

#[cfg(test)]
mod machine;
mod report;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod written;

use std::cell::Cell as Shared;
use std::collections::HashMap;
use std::rc::Rc;

use crate::check::{Ast, BinOp, Body, Builtin, Checked, Code, ExprId, ExprKind, Layout, List, LocalId, Sig, Target, Ty, TypeKind, Types};
use crate::query::{Cycle, DefId};
use state::{Cell, Given, How, Lost, PathId, Paths, Referred, Refs, Root, Slot, Slots, State, Step, Way, either};

/// What decides whether a value is copied, for the check and for lowering.
pub(crate) trait Structs<'a> {
    fn signature(&mut self, def: DefId) -> Result<&'a Sig, Cycle>;

    /// Whether a struct's values are moved whatever its fields are. None is yet: `Box` and `Vec` will be.
    fn owns(&self, _: DefId) -> bool {
        false
    }
}

/// What the check may ask of the definitions: their signatures, never their bodies.
pub(crate) trait Env<'a>: Structs<'a> {
    /// The definition's name.
    fn name(&self, def: DefId) -> &'a str;

    /// The function's own tree, read only to word an error.
    fn ast(&mut self) -> Result<Option<Ast<'a>>, Cycle>;
}

/// The most bytes that a struct or an array may take and still be copied by itself.
pub(crate) const COPIED_BYTES: u64 = 64;

/// What sizes are counted on when they decide that: the same for every target, so that a program means the same on
/// all of them. How a target lays a value out is another matter.
const COUNTED_ON: Target = Target { pointer_bytes: 8 };

/// Why using a value takes it out of where it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moves {
    /// It, or something in it, owns memory.
    Owns,
    /// It takes this many bytes, more than [`COPIED_BYTES`].
    Large(u64),
}

/// Whether using a value of this type leaves it where it was: the one place that decides it (docs/borrow.md,
/// rule 2).
pub(crate) fn copied<'a>(types: &Types, ty: Ty, env: &mut impl Structs<'a>) -> Result<bool, Cycle> {
    Ok(moves(types, ty, env)?.is_none())
}

/// Why a value of this type is moved; `None` if it is copied.
pub(crate) fn moves<'a>(types: &Types, ty: Ty, env: &mut impl Structs<'a>) -> Result<Option<Moves>, Cycle> {
    fn inside(types: &Types, mut ty: Ty) -> Option<DefId> {
        loop {
            match types.kind(ty) {
                TypeKind::Array { elem, .. } => ty = elem,
                TypeKind::Struct(def) => return Some(def),
                _ => return None,
            }
        }
    }
    if !matches!(types.kind(ty), TypeKind::Struct(_) | TypeKind::Array { .. }) {
        return Ok(None);
    }
    // Each struct's layout, after those of the structs in it. No recursion: they can nest as deep as a file is long.
    let mut known: HashMap<DefId, Option<Layout>> = HashMap::new();
    let mut todo: Vec<(DefId, bool)> = inside(types, ty).map(|def| (def, false)).into_iter().collect();
    while let Some((def, ready)) = todo.pop() {
        if !ready && known.contains_key(&def) {
            continue;
        }
        if env.owns(def) {
            return Ok(Some(Moves::Owns));
        }
        let sig = env.signature(def)?;
        if ready {
            let mut fields = Vec::with_capacity(sig.fields().len());
            for f in sig.fields() {
                fields.push(Layout::of(&sig.types, f.ty, &COUNTED_ON, &mut |d| known.get(&d).copied().flatten()));
            }
            let layout = fields.into_iter().collect::<Option<Vec<_>>>().and_then(|f| Layout::fields(f, |_| ()));
            known.insert(def, layout);
            continue;
        }
        known.insert(def, None);
        todo.push((def, true));
        todo.extend(sig.fields().iter().filter_map(|f| inside(&sig.types, f.ty)).map(|d| (d, false)));
    }
    let layout = Layout::of(types, ty, &COUNTED_ON, &mut |d| known.get(&d).copied().flatten());
    // One whose size doesn't fit in 64 bits is large.
    let size = layout.map_or(u64::MAX, |l| l.size);
    Ok((size > COPIED_BYTES).then_some(Moves::Large(size)))
}

/// Checks a function's body. The result has no body: only what is wrong, in the order of the text, and whether
/// the function may be compiled.
pub(crate) fn check<'a>(checked: &Checked, env: &mut impl Env<'a>) -> Result<Checked, Cycle> {
    let mut out = Checked::gone();
    let Some(body) = checked.body() else {
        // A struct, or a function whose errors were reported.
        out.broken = checked.broken;
        return Ok(out);
    };
    let mut room = ROOM.take();
    room.clear(body.locals.len(), body.exprs().len());
    let mut c = Checker { body, env, room, cycle: None };
    c.function();
    let Checker { room, cycle, .. } = c;
    let found = if let Some(cycle) = cycle { Err(cycle) } else { report::diagnostics(body, env, &room.found) };
    ROOM.set(room);
    out.diagnostics = found?;
    out.broken = !out.diagnostics.is_empty();
    Ok(out)
}

/// What is wrong, before it has words.
#[derive(Clone, Copy, Debug)]
enum Found {
    /// A variable that isn't `mut`: changed, or borrowed as `&mut`.
    NotMut {
        local: LocalId,
        at: ExprId,
        borrowed: bool,
    },
    /// Through a `&`: a variable's, if it has one.
    BehindShared {
        local: Option<LocalId>,
        at: ExprId,
    },
    NotGiven {
        local: LocalId,
        at: ExprId,
        ever: bool,
    },
    UsedAfterMove {
        local: LocalId,
        at: ExprId,
        moved: ExprId,
    },
    /// Out of a part of a variable or from behind a reference, or into `[x; n]`.
    CantMove {
        at: ExprId,
        repeated: bool,
    },
    /// A reference used at `at`, made at `made`, that `lost` made unusable.
    Lost {
        lost: Lost,
        made: ExprId,
        at: ExprId,
        root: Root,
        mutable: bool,
        elements: bool,
    },
    /// A variable given another reference while the one it had is being used at `at`.
    Rebound {
        local: LocalId,
        at: ExprId,
    },
    ReturnsOwn {
        made: ExprId,
        root: Root,
    },
}

impl Found {
    /// The mistake: what is found twice with the same is one.
    fn key(&self) -> (Code, u32) {
        let expr = |e: ExprId| u32::try_from(e.index()).unwrap_or(u32::MAX);
        match *self {
            Found::NotMut { local, .. } => (Code::NotMut, local.0),
            // Variables from the end down, expressions from the start up.
            Found::BehindShared { local: Some(local), .. } => (Code::BehindShared, u32::MAX - local.0),
            Found::BehindShared { at, .. } => (Code::BehindShared, expr(at)),
            Found::NotGiven { local, .. } => (Code::NotGiven, local.0),
            Found::UsedAfterMove { moved, .. } => (Code::UsedAfterMove, expr(moved)),
            Found::CantMove { at, .. } => (Code::CantMove, expr(at)),
            Found::Lost { lost: Lost { how: How::Scope | How::Statement, .. }, made, .. } => (Code::Outlived, expr(made)),
            Found::Lost { lost, .. } => (Code::StillBorrowed, expr(lost.at)),
            Found::Rebound { at, .. } => (Code::StillBorrowed, expr(at)),
            Found::ReturnsOwn { made, .. } => (Code::ReturnsOwn, expr(made)),
        }
    }
}

/// A place, once the expressions in it have run.
#[derive(Clone, Copy)]
enum Spot {
    /// A variable or a part of it.
    Of { local: LocalId, path: PathId },
    /// Behind the reference in a slot.
    Behind {
        slot: Slot,
        path: PathId,
        /// If the slot is a variable's: how often it had been given a reference when this one was read.
        turn: u32,
        mutable: bool,
    },
    /// No place, but a value that was just made.
    Value,
}

/// A loop that is being walked.
struct Loop {
    mark: usize,
    /// How many variables and values without one there were at its start.
    scope: (usize, usize),
    /// Where the value of a `break` goes.
    to: Slot,
    breaks: Option<Way>,
    nexts: Option<Way>,
}

/// Whether each walk is checked to have come to every expression: in debug builds and in tests.
const WATCHED: bool = cfg!(any(debug_assertions, test));

/// Room that a thread uses again for each body.
#[derive(Default)]
struct Room {
    state: State,
    paths: Paths,
    /// Of each variable, whether it had a value from the start: a parameter, or a `let` with one.
    begun: Vec<bool>,
    /// Of each variable, whether anything was ever made to refer to it.
    lent: Vec<bool>,
    /// Of each variable that is a reference, whether another was ever made from it.
    parent: Vec<bool>,
    /// Of each variable that is a reference, how often it was given one.
    turns: Vec<u32>,
    /// The variables that are there now, and of each variable its place among them.
    scope: Vec<LocalId>,
    depth: Vec<usize>,
    /// Those that are references.
    refs: Vec<Slot>,
    /// The values without a variable that something refers to.
    temps: Vec<ExprId>,
    /// In the initializer being walked, the `&`s whose value lives as long as the `let`'s variable.
    long: Vec<ExprId>,
    /// Those of the `let`s so far, each with its variable's place in `scope`.
    kept: Vec<(ExprId, usize)>,
    loops: Vec<Loop>,
    /// What each loop was found to change of its own start, for when a loop around it runs again.
    heads: Vec<(ExprId, Vec<(Slot, Cell)>)>,
    /// Places being read, outermost first.
    chain: Vec<ExprId>,
    spine: Vec<ExprId>,
    /// Types that are structs or arrays, and whether they are copied.
    copied: Vec<(Ty, bool)>,
    found: Vec<Found>,
    /// Of each expression, whether the walk came to it, if that is [`WATCHED`].
    seen: Vec<bool>,
}

thread_local! {
    static ROOM: Shared<Room> = Shared::default();
}

impl Room {
    fn clear(&mut self, locals: usize, exprs: usize) {
        fn all<T: Clone>(v: &mut Vec<T>, n: usize, x: T) {
            v.clear();
            v.resize(n, x);
        }
        self.state.start(locals);
        self.paths.clear();
        all(&mut self.begun, locals, false);
        all(&mut self.lent, locals, false);
        all(&mut self.parent, locals, false);
        all(&mut self.turns, locals, 0);
        all(&mut self.depth, locals, usize::MAX);
        self.scope.clear();
        self.refs.clear();
        self.temps.clear();
        self.long.clear();
        self.kept.clear();
        self.loops.clear();
        self.heads.clear();
        self.chain.clear();
        self.spine.clear();
        self.copied.clear();
        self.found.clear();
        all(&mut self.seen, if WATCHED { exprs } else { 0 }, false);
    }

    /// Whether a slot still means something once `scope` variables are left, and references up to `to`.
    fn stays(&self, slot: Slot, scope: usize, to: Slot) -> bool {
        match self.depth.get(slot as usize) {
            Some(&d) => d < scope && self.scope.get(d) == Some(&LocalId(slot)),
            None => slot <= to,
        }
    }
}

struct Checker<'c, E> {
    body: &'c Body,
    env: &'c mut E,
    room: Room,
    /// A query that this one waits for waits for this one.
    cycle: Option<Cycle>,
}

impl<'a, E: Env<'a>> Checker<'_, E> {
    fn function(&mut self) {
        for i in 0..self.body.params {
            self.declare(LocalId(i), true);
            if self.is_ref(self.body.locals[i as usize].ty) {
                let target = Referred { root: Root::Param(i), path: PathId::default(), from: Slots::default(), made: None, lost: None };
                let mutable = self.is_mut_ref(self.body.locals[i as usize].ty);
                self.room.state.set_refs(i, Some(Rc::new(Refs { mutable, to: vec![target] })));
            }
        }
        let to = self.first_free();
        // The function's block, whose value may be weakened on the way out: `&mut T` as `&T`. Its variables end only
        // once the value was looked at, so that a reference to one is said to be returned.
        let mut root = self.body.root;
        self.see(root);
        while let ExprKind::Coerce(of) = self.kind(root) {
            root = of;
            self.see(root);
        }
        let value = if let ExprKind::Block { stmts, value } = self.kind(root) {
            self.statements(stmts, to);
            value
        } else {
            Some(root)
        };
        if let Some(v) = value {
            self.eval(v, to);
            self.returned(v, to);
        }
        self.saw_all();
    }

    /// The walk came to this expression.
    fn see(&mut self, e: ExprId) {
        if WATCHED {
            self.room.seen[e.index()] = true;
        }
    }

    /// The walk came to every expression there is: one that is passed over is one whose errors nobody hears of. It asks
    /// the body itself what is in it, so a new kind of expression can't be forgotten here.
    fn saw_all(&self) {
        if !WATCHED {
            return;
        }
        let mut todo = vec![self.body.root];
        while let Some(e) = todo.pop() {
            let kind = self.kind(e);
            assert!(self.room.seen[e.index()], "borrow checking passed over {e:?}, {kind:?}");
            self.body.parts(kind, |p| todo.push(p));
        }
    }

    // What the state is asked and told.

    /// The first slot that is no variable's.
    fn first_free(&self) -> Slot {
        Slot::try_from(self.body.locals.len()).expect("a body has fewer than 2^32 variables")
    }

    fn kind(&self, e: ExprId) -> ExprKind {
        self.body.expr(e).kind
    }

    fn is_ref(&self, ty: Ty) -> bool {
        matches!(self.body.types.kind(ty), TypeKind::Ref { .. })
    }

    fn is_mut_ref(&self, ty: Ty) -> bool {
        matches!(self.body.types.kind(ty), TypeKind::Ref { mutable: true, .. })
    }

    fn copied(&mut self, ty: Ty) -> bool {
        if !matches!(self.body.types.kind(ty), TypeKind::Struct(_) | TypeKind::Array { .. }) {
            return true;
        }
        if let Some(known) = self.room.copied.iter().find(|c| c.0 == ty) {
            return known.1;
        }
        let copied = copied(&self.body.types, ty, self.env).unwrap_or_else(|cycle| {
            self.cycle = Some(cycle);
            true
        });
        self.room.copied.push((ty, copied));
        copied
    }

    fn owns(&mut self, ty: Ty) -> bool {
        if self.copied(ty) {
            return false;
        }
        match moves(&self.body.types, ty, self.env) {
            Ok(why) => why == Some(Moves::Owns),
            Err(cycle) => {
                self.cycle = Some(cycle);
                false
            }
        }
    }

    /// Something wrong here, if anything gets here.
    fn wrong(&mut self, found: Found) {
        if self.room.state.reachable && self.room.found.iter().all(|f| f.key() != found.key()) {
            self.room.found.push(found);
        }
    }

    /// Something that is wrong even if nothing gets here.
    fn wrong_anywhere(&mut self, found: Found) {
        let reachable = std::mem::replace(&mut self.room.state.reachable, true);
        self.wrong(found);
        self.room.state.reachable = reachable;
    }

    fn declare(&mut self, local: LocalId, begun: bool) {
        let i = local.0 as usize;
        self.room.begun[i] = begun;
        self.room.depth[i] = self.room.scope.len();
        self.room.scope.push(local);
        if self.is_ref(self.body.locals[i].ty) {
            // What the variable held the last time round a loop is no more.
            self.forget(local.0);
            self.room.refs.push(local.0);
        }
        self.room.state.set_given(local.0, if begun { Given::YES } else { Given::NEVER });
    }

    /// A variable has another reference, so nothing was made from the one it has.
    fn forget(&mut self, local: Slot) {
        if !self.room.parent[local as usize] {
            return;
        }
        self.change_refs(|_, refs| {
            refs.to.iter().any(|t| t.from.contains(local)).then(|| {
                let mut refs = refs.clone();
                refs.to.iter_mut().for_each(|t| t.from.remove(local));
                refs
            })
        });
    }

    /// Changes every reference there is for which `new` gives another.
    fn change_refs(&mut self, new: impl Fn(Slot, &Refs) -> Option<Refs>) {
        let Room { state, refs, .. } = &mut self.room;
        if !state.reachable {
            return;
        }
        let end = Slot::try_from(state.cells.len()).expect("a body has fewer than 2^32 slots");
        let free = Slot::try_from(self.body.locals.len()).expect("a body has fewer than 2^32 variables");
        for slot in refs.iter().copied().chain(free..end) {
            if let Some(new) = state.refs(slot).and_then(|r| new(slot, r)) {
                state.set_refs(slot, Some(Rc::new(new)));
            }
        }
    }

    /// Something happens to a place: references that overlap it are lost, but for `by`, through which it
    /// happens, and those that `by` was made from. Reading a place loses only `&mut`s.
    fn touch(&mut self, (root, path): (Root, PathId), by: Option<(Slot, &Slots)>, lost: Lost) {
        let reads = matches!(lost.how, How::Read | How::Updated | How::Borrowed { mutable: false });
        let paths = std::mem::take(&mut self.room.paths);
        let hit = |t: &Referred| t.lost.is_none() && t.root == root && paths.overlap(t.path, path);
        self.change_refs(|slot, refs| {
            if reads && !refs.mutable || by.is_some_and(|(b, from)| b == slot || from.contains(slot)) || !refs.to.iter().any(hit) {
                return None;
            }
            let mut refs = refs.clone();
            refs.to.iter_mut().filter(|t| hit(t)).for_each(|t| t.lost = Some(lost));
            Some(refs)
        });
        self.room.paths = paths;
    }

    /// The variable has a value to use here.
    fn need(&mut self, local: LocalId, at: ExprId) {
        let given = self.room.state.given(local.0);
        if self.room.state.reachable && given.lacks {
            self.wrong(match given.moved {
                Some(moved) => Found::UsedAfterMove { local, at, moved },
                None => Found::NotGiven { local, at, ever: given.had },
            });
            // Said once.
            self.room.state.set_given(local.0, Given::YES);
        }
    }

    /// Uses the reference in a slot: nothing may have made it unusable.
    fn use_ref(&mut self, slot: Slot, at: ExprId) -> Option<Rc<Refs>> {
        if !self.room.state.reachable {
            return None;
        }
        let refs = self.room.state.refs(slot)?.clone();
        let Some((t, lost)) = refs.to.iter().find_map(|t| Some((t, t.lost?))) else { return Some(refs) };
        let elements = self.room.paths.has_element(t.path);
        self.wrong(Found::Lost { lost, made: t.made.unwrap_or(lost.at), at, root: t.root, mutable: refs.mutable, elements });
        let mut again = Refs::clone(&refs);
        again.to.iter_mut().for_each(|t| t.lost = None);
        let again = Rc::new(again);
        self.room.state.set_refs(slot, Some(again.clone()));
        Some(again)
    }

    /// Reads, changes or borrows what is behind the reference in a slot, or a part of it. Gives where that is.
    fn through(&mut self, slot: Slot, path: PathId, at: ExprId, how: How) -> Vec<Referred> {
        let Some(refs) = self.use_ref(slot, at) else { return Vec::new() };
        let is_local = (slot as usize) < self.body.locals.len();
        let borrows = matches!(how, How::Borrowed { .. });
        let mut out = Vec::with_capacity(if borrows { refs.to.len() } else { 0 });
        for t in &refs.to {
            let path = self.room.paths.join(t.path, path);
            self.touch((t.root, path), Some((slot, &t.from)), Lost { at, how });
            if borrows {
                let mut from = t.from.clone();
                if is_local {
                    from.insert(slot);
                }
                out.push(Referred { root: t.root, path, from, made: Some(at), lost: None });
            }
        }
        if borrows && is_local {
            self.room.parent[slot as usize] = true;
        }
        out
    }

    /// Lends what a variable refers to: what using the variable as a value does, so no `&mut` is ever moved.
    fn lend(&mut self, local: LocalId, mutable: bool, at: ExprId, to: Slot) {
        self.need(local, at);
        let was_mutable = self.is_mut_ref(self.body.locals[local.0 as usize].ty);
        let old = self.room.state.refs(local.0).cloned();
        let mut targets = self.through(local.0, PathId::default(), at, How::Borrowed { mutable });
        if !was_mutable && let Some(old) = old {
            // A copy of a `&`: it was made where that was.
            targets.iter_mut().zip(&old.to).for_each(|(t, o)| t.made = o.made.or(t.made));
        }
        self.room.state.set_refs(to, Some(Rc::new(Refs { mutable, to: targets })));
    }

    // Places.

    /// Runs what is in a place, base first. What it goes through, if that isn't a variable, is left in `to`.
    fn place(&mut self, e: ExprId, to: Slot) -> Spot {
        let start = self.room.chain.len();
        let mut at = e;
        while let ExprKind::Field { base, .. } | ExprKind::Index { base, .. } = self.kind(at) {
            self.see(at);
            self.room.chain.push(at);
            at = base;
        }
        self.see(at);
        let mut path = PathId::default();
        let mut spot = match self.kind(at) {
            ExprKind::Local(local) => Spot::Of { local, path },
            ExprKind::Deref(of) => {
                let mutable = self.is_mut_ref(self.body.expr(of).ty);
                if let ExprKind::Local(l) = self.kind(of) {
                    self.see(of);
                    self.need(l, of);
                    Spot::Behind { slot: l.0, path, turn: self.room.turns[l.0 as usize], mutable }
                } else {
                    self.eval(of, to);
                    Spot::Behind { slot: to, path, turn: 0, mutable }
                }
            }
            _ => {
                self.eval(at, to);
                Spot::Value
            }
        };
        while self.room.chain.len() > start {
            let Some(step) = self.room.chain.pop() else { break };
            let step = match self.kind(step) {
                ExprKind::Field { index, .. } => Step::Field(index),
                ExprKind::Index { index, .. } => {
                    self.eval(index, to + 1);
                    Step::Element
                }
                _ => continue,
            };
            path = self.room.paths.then(path, step);
        }
        if let Spot::Of { path: p, .. } | Spot::Behind { path: p, .. } = &mut spot {
            *p = path;
        }
        spot
    }

    /// Reads, changes or borrows a place. Gives where it is if it is borrowed.
    fn access(&mut self, spot: Spot, at: ExprId, how: How) -> Vec<Referred> {
        match spot {
            Spot::Of { local, path } => {
                let root = Root::Local(local.0);
                if self.room.lent[local.0 as usize] {
                    self.touch((root, path), None, Lost { at, how });
                }
                if !matches!(how, How::Borrowed { .. }) {
                    return Vec::new();
                }
                self.room.lent[local.0 as usize] = true;
                vec![Referred { root, path, from: Slots::default(), made: Some(at), lost: None }]
            }
            Spot::Behind { slot, path, turn, .. } => {
                if let Some(&now) = self.room.turns.get(slot as usize)
                    && now != turn
                {
                    self.wrong(Found::Rebound { local: LocalId(slot), at });
                }
                self.through(slot, path, at, how)
            }
            Spot::Value => Vec::new(),
        }
    }

    /// A place, used for its value.
    fn value_of(&mut self, e: ExprId, to: Slot) {
        let ty = self.body.expr(e).ty;
        if let ExprKind::Local(local) = self.kind(e)
            && self.is_ref(ty)
        {
            return self.lend(local, self.is_mut_ref(ty), e, to);
        }
        debug_assert!(!self.is_ref(ty), "a reference is in a variable of its own: `Types::storable`");
        let spot = self.place(e, to);
        if let Spot::Of { local, .. } = spot {
            self.need(local, e);
        }
        if matches!(spot, Spot::Value) || self.copied(ty) {
            self.access(spot, e, How::Read);
        } else if let Spot::Of { local, path } = spot
            && path == PathId::default()
        {
            self.access(spot, e, How::Moved);
            self.room.state.set_given(local.0, Given { lacks: true, had: true, moved: Some(e) });
        } else {
            self.access(spot, e, How::Read);
            self.wrong(Found::CantMove { at: e, repeated: false });
        }
        self.room.state.clear(to);
    }

    /// Whether a place may be changed or lent as `&mut`, given that `at` does.
    fn may_change(&mut self, spot: Spot, e: ExprId, at: ExprId, borrowed: bool) {
        match spot {
            Spot::Of { local, .. } if !self.body.locals[local.0 as usize].mutable => {
                self.wrong_anywhere(Found::NotMut { local, at, borrowed });
            }
            Spot::Behind { mutable: false, slot, .. } => {
                let local = ((slot as usize) < self.body.locals.len()).then_some(LocalId(slot));
                self.wrong_anywhere(Found::BehindShared { local, at: e });
            }
            _ => {}
        }
    }

    /// Puts a value in a place. If it is a reference, it is in the slot `value`.
    fn assign(&mut self, spot: Spot, e: ExprId, value: Slot) {
        let whole = match spot {
            Spot::Of { local, path } if path == PathId::default() => local,
            _ => {
                if let Spot::Of { local, .. } = spot {
                    self.need(local, e);
                }
                self.may_change(spot, e, e, false);
                self.access(spot, e, How::Changed);
                return;
            }
        };
        let i = whole.0 as usize;
        if self.room.begun[i] {
            self.may_change(spot, e, e, false);
        } else if !self.body.locals[i].mutable && self.room.state.given(whole.0).had {
            self.wrong(Found::NotMut { local: whole, at: e, borrowed: false });
        }
        self.access(spot, e, How::Changed);
        if self.is_ref(self.body.locals[i].ty) {
            self.keep(whole, value);
        }
        self.room.state.set_given(whole.0, Given::YES);
    }

    /// Moves a reference from a slot to a variable.
    fn keep(&mut self, local: LocalId, from: Slot) {
        self.room.turns[local.0 as usize] += 1;
        let refs = self.room.state.refs(from).cloned();
        self.room.state.clear(from);
        self.room.state.set_refs(local.0, refs);
        self.forget(local.0);
    }

    // Expressions.

    /// Walks an expression. If it gives a reference, that is then in `to`; it may use the slots after it.
    fn eval(&mut self, e: ExprId, to: Slot) {
        self.see(e);
        match self.kind(e) {
            ExprKind::Error | ExprKind::Int { .. } | ExprKind::Bool(_) | ExprKind::Str(_) => {}
            ExprKind::Local(_) | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_) => self.value_of(e, to),
            ExprKind::Ref { mutable, to: of } => self.reference(e, mutable, of, to),
            ExprKind::Coerce(of) => self.coerce(e, of, to),
            ExprKind::Unary { of, .. } | ExprKind::Convert { of, .. } => self.eval(of, to),
            ExprKind::Repeat { value } => {
                self.eval(value, to);
                // That many copies are asked for in so many words, so a large value is no mistake.
                if self.owns(self.body.expr(value).ty) {
                    self.wrong(Found::CantMove { at: value, repeated: true });
                }
            }
            ExprKind::Binary { .. } => self.binary(e, to),
            ExprKind::Assign { to: place, value } => {
                let spot = self.place(place, to);
                self.eval(value, to + 1);
                self.assign(spot, place, to + 1);
                self.room.state.clear(to);
            }
            ExprKind::AssignOp { to: place, value, .. } => {
                let spot = self.place(place, to);
                if let Spot::Of { local, .. } = spot {
                    self.need(local, place);
                }
                self.access(spot, place, How::Updated);
                self.eval(value, to + 1);
                self.assign(spot, place, to + 1);
                self.room.state.clear(to);
            }
            ExprKind::Call { args, .. } => self.call(e, args, to),
            ExprKind::CallBuiltin { which, args } => {
                for &a in self.body.list(args) {
                    self.eval(a, to);
                }
                if which == Builtin::AllocArray {
                    let target =
                        Referred { root: Root::Heap(e), path: PathId::default(), from: Slots::default(), made: Some(e), lost: None };
                    self.room.state.set_refs(to, Some(Rc::new(Refs { mutable: true, to: vec![target] })));
                }
            }
            ExprKind::Struct { inits } => self.body.inits(inits).iter().for_each(|i| self.eval(i.value, to)),
            ExprKind::Array { elems } => self.body.list(elems).iter().for_each(|&x| self.eval(x, to)),
            ExprKind::Block { stmts, value } => {
                let scope = self.room.scope.len();
                let refs = self.room.refs.len();
                self.statements(stmts, to);
                if let Some(v) = value {
                    let temps = self.room.temps.len();
                    self.eval(v, to);
                    self.end_statement(temps, v);
                }
                self.end_scope(scope, e);
                self.room.scope.truncate(scope);
                self.room.kept.retain(|k| k.1 < scope);
                self.room.refs.truncate(refs);
            }
            ExprKind::Let { local, init } => {
                if let Some(init) = init {
                    let start = self.room.long.len();
                    if self.is_ref(self.body.expr(init).ty) {
                        self.live_long(init);
                    }
                    self.eval(init, to);
                    let place = self.room.scope.len();
                    let Room { long, kept, .. } = &mut self.room;
                    kept.extend(long.drain(start..).map(|e| (e, place)));
                }
                self.declare(local, init.is_some());
                if init.is_some() && self.is_ref(self.body.locals[local.0 as usize].ty) {
                    self.keep(local, to);
                }
            }
            ExprKind::If { .. } => self.branch(e, to),
            ExprKind::While { cond, body } => self.repeat(e, Some(cond), body, to),
            ExprKind::Loop { body, .. } => self.repeat(e, None, body, to),
            ExprKind::Break(value) => {
                let into = self.room.loops.last().map_or(to, |l| l.to);
                if let Some(v) = value {
                    self.eval(v, into);
                }
                self.leave(e, |l, way| l.breaks = either(l.breaks.take(), way));
            }
            ExprKind::Continue => self.leave(e, |l, way| l.nexts = either(l.nexts.take(), way)),
            ExprKind::Return(value) => {
                if let Some(v) = value {
                    self.eval(v, to);
                    self.returned(v, to);
                }
                self.room.state.reachable = false;
            }
        }
    }

    /// Finds the `&`s in a `let`'s initializer whose value, if it is in no variable, lives as long as the `let`'s: the
    /// `&` that the initializer is, or that a block or an `if` in its place ends with (docs/borrow.md, rule 10).
    fn live_long(&mut self, mut e: ExprId) {
        loop {
            e = match self.kind(e) {
                ExprKind::Ref { .. } => return self.behind_long(e),
                ExprKind::Coerce(of) => of,
                ExprKind::Block { value: Some(v), .. } => v,
                ExprKind::If { then, other: Some(other), .. } => {
                    self.live_long(then);
                    other
                }
                _ => return,
            }
        }
    }

    /// The same for a `&` in the place that such a `&` refers to, as in `&*&5`.
    fn behind_long(&mut self, mut e: ExprId) {
        loop {
            e = match self.kind(e) {
                ExprKind::Ref { to, .. } => {
                    self.room.long.push(e);
                    to
                }
                ExprKind::Field { base: x, .. } | ExprKind::Index { base: x, .. } | ExprKind::Deref(x) | ExprKind::Coerce(x) => x,
                _ => return,
            }
        }
    }

    fn reference(&mut self, e: ExprId, mutable: bool, of: ExprId, to: Slot) {
        let spot = self.place(of, to);
        if let Spot::Of { local, .. } = spot {
            self.need(local, of);
        }
        if mutable {
            self.may_change(spot, of, e, true);
        }
        let targets = if let Spot::Value = spot {
            if !self.room.long.contains(&e) {
                self.room.temps.push(e);
            }
            vec![Referred { root: Root::Temp(e), path: PathId::default(), from: Slots::default(), made: Some(e), lost: None }]
        } else {
            self.access(spot, e, How::Borrowed { mutable })
        };
        self.room.state.set_refs(to, Some(Rc::new(Refs { mutable, to: targets })));
    }

    fn coerce(&mut self, e: ExprId, of: ExprId, to: Slot) {
        let mutable = self.is_mut_ref(self.body.expr(e).ty);
        if let ExprKind::Local(local) = self.kind(of) {
            self.see(of);
            return self.lend(local, mutable, of, to);
        }
        self.eval(of, to);
        if !mutable && let Some(refs) = self.room.state.refs(to).filter(|r| r.mutable) {
            // Nothing is changed through it from here on.
            let refs = Refs { mutable, to: refs.to.clone() };
            self.room.state.set_refs(to, Some(Rc::new(refs)));
        }
    }

    /// A chain of operators can be tens of thousands long, so it takes no stack.
    fn binary(&mut self, e: ExprId, to: Slot) {
        let start = self.room.spine.len();
        let mut at = e;
        while let ExprKind::Binary { left, .. } = self.kind(at) {
            self.see(at);
            self.room.spine.push(at);
            at = left;
        }
        self.eval(at, to);
        while self.room.spine.len() > start {
            let Some(ExprKind::Binary { op, right, .. }) = self.room.spine.pop().map(|b| self.kind(b)) else { break };
            if matches!(op, BinOp::And | BinOp::Or) {
                let (mark, scope, was) = (self.room.state.mark(), self.room.scope.len(), self.room.state.reachable);
                let temps = self.room.temps.len();
                self.eval(right, to);
                self.end_statement(temps, right);
                let way = self.changes(mark, scope, to);
                self.undo(mark, was);
                if was {
                    self.room.state.go(either(way, Some(Way::new())));
                }
            } else {
                self.eval(right, to);
            }
        }
    }

    fn call(&mut self, e: ExprId, args: List, to: Slot) {
        let mut slot = to;
        for &a in self.body.list(args) {
            self.eval(a, slot);
            slot += u32::from(self.is_ref(self.body.expr(a).ty));
        }
        let ret = self.body.expr(e).ty;
        let (returns, mutable) = (self.is_ref(ret), self.is_mut_ref(ret));
        let mut out: Option<Refs> = None;
        for s in to..slot {
            let Some(refs) = self.use_ref(s, e) else { continue };
            // What a function returns comes from a reference it was given, and a `&mut` only from a `&mut`.
            if returns && (refs.mutable || !mutable) {
                let refs = Refs { mutable, to: refs.to.clone() };
                out = Some(match out {
                    Some(o) => o.join(&refs),
                    None => refs,
                });
            }
        }
        for s in to..slot {
            self.room.state.clear(s);
        }
        if returns {
            let none = Refs { mutable, to: Vec::new() };
            self.room.state.set_refs(to, Some(Rc::new(out.unwrap_or(none))));
        }
    }

    /// The function gives the reference in a slot, if `v` is one, to its caller.
    fn returned(&mut self, v: ExprId, slot: Slot) {
        if !self.is_ref(self.body.expr(v).ty) {
            return;
        }
        let Some(refs) = self.use_ref(slot, v) else { return };
        if let Some(t) = refs.to.iter().find(|t| !matches!(t.root, Root::Param(_))) {
            self.wrong(Found::ReturnsOwn { made: t.made.unwrap_or(v), root: t.root });
        }
        self.room.state.clear(slot);
    }

    // Statements, branches and loops.

    fn statements(&mut self, stmts: List, to: Slot) {
        for &s in self.body.list(stmts) {
            let temps = self.room.temps.len();
            self.eval(s, to);
            self.room.state.clear(to);
            self.end_statement(temps, s);
        }
    }

    /// The values without a variable since `temps` are gone.
    fn end_statement(&mut self, temps: usize, at: ExprId) {
        self.lose_temps(temps, at);
        self.room.temps.truncate(temps);
    }

    fn lose_temps(&mut self, temps: usize, at: ExprId) {
        for i in temps..self.room.temps.len() {
            let root = Root::Temp(self.room.temps[i]);
            self.touch((root, PathId::default()), None, Lost { at, how: How::Statement });
        }
    }

    /// The variables since `scope` are gone.
    fn end_scope(&mut self, scope: usize, at: ExprId) {
        for i in (0..self.room.kept.len()).rev() {
            let (value, place) = self.room.kept[i];
            if place < scope {
                break;
            }
            self.touch((Root::Temp(value), PathId::default()), None, Lost { at, how: How::Scope });
        }
        for i in scope..self.room.scope.len() {
            let local = self.room.scope[i];
            if self.room.lent[local.0 as usize] {
                self.touch((Root::Local(local.0), PathId::default()), None, Lost { at, how: How::Scope });
            }
        }
    }

    fn changes(&mut self, mark: usize, scope: usize, to: Slot) -> Option<Way> {
        let mut state = std::mem::take(&mut self.room.state);
        let way = state.changes(mark, |slot| self.room.stays(slot, scope, to));
        self.room.state = state;
        way
    }

    fn undo(&mut self, mark: usize, reachable: bool) {
        self.room.state.undo(mark);
        self.room.state.reachable = reachable;
    }

    /// An `if` with its `else if`s, of which there can be tens of thousands.
    fn branch(&mut self, mut e: ExprId, to: Slot) {
        let (start, scope, was) = (self.room.state.mark(), self.room.scope.len(), self.room.state.reachable);
        let mut taken = None;
        while let ExprKind::If { cond, then, other } = self.kind(e) {
            self.see(e);
            let temps = self.room.temps.len();
            self.eval(cond, to);
            self.end_statement(temps, cond);
            let (mark, here) = (self.room.state.mark(), self.room.state.reachable);
            self.eval(then, to);
            let way = self.changes(start, scope, to);
            taken = either(taken, way);
            self.undo(mark, here);
            let Some(other) = other else { break };
            e = other;
            if !matches!(self.kind(e), ExprKind::If { .. }) {
                self.eval(e, to);
                break;
            }
        }
        let way = self.changes(start, scope, to);
        taken = either(taken, way);
        self.undo(start, was);
        if was {
            self.room.state.go(taken);
        }
    }

    /// Leaves the innermost loop, or this round of it.
    fn leave(&mut self, at: ExprId, join: impl FnOnce(&mut Loop, Option<Way>)) {
        let Some(l) = self.room.loops.last() else { return };
        let (mark, (scope, temps), to) = (l.mark, l.scope, l.to);
        self.lose_temps(temps, at);
        self.end_scope(scope, at);
        let way = self.changes(mark, scope, to);
        if let Some(l) = self.room.loops.last_mut() {
            join(l, way);
        }
        self.room.state.reachable = false;
    }

    /// A loop. It is walked until its end tells its start nothing new.
    fn repeat(&mut self, e: ExprId, cond: Option<ExprId>, body: ExprId, to: Slot) {
        let was = self.room.state.reachable;
        // Only a loop inside another is come to again.
        let inner = !self.room.loops.is_empty();
        let known = if inner { self.room.heads.iter().position(|h| h.0 == e) } else { None };
        let mut head = known.map_or_else(Vec::new, |i| self.room.heads.swap_remove(i).1);
        if was {
            for (slot, cell) in &head {
                self.room.state.widen(*slot, cell);
            }
        }
        let scope = (self.room.scope.len(), self.room.temps.len());
        loop {
            let mark = self.room.state.mark();
            self.room.loops.push(Loop { mark, scope, to, breaks: None, nexts: None });
            if let Some(cond) = cond {
                self.eval(cond, to);
                self.end_statement(scope.1, cond);
                let way = self.changes(mark, scope.0, to);
                if let Some(l) = self.room.loops.last_mut() {
                    l.breaks = either(l.breaks.take(), way);
                }
            }
            self.eval(body, to);
            self.room.state.clear(to);
            let end = self.changes(mark, scope.0, to);
            self.undo(mark, was);
            let Some(l) = self.room.loops.pop() else { return };
            let mut more = false;
            for (slot, _, now) in either(l.nexts, end).into_iter().flatten() {
                // The slot of its own value is empty at its start.
                if slot != to && self.room.state.widen(slot, &now) {
                    more = true;
                    head.retain(|h| h.0 != slot);
                    head.push((slot, self.room.state.cells[slot as usize].clone()));
                }
            }
            if !more {
                if inner && !head.is_empty() {
                    self.room.heads.push((e, head));
                }
                if was {
                    self.room.state.go(l.breaks);
                }
                return;
            }
        }
    }
}
