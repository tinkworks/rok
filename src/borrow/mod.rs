//! Borrow checking (#5) of one typed body: that every variable has a value when it is read, that what isn't
//! `mut` stays as it is, and that nothing is changed or gone while a reference to it is still needed. The
//! rules are in docs/borrow.md.
//!
//! One walk over the body in the order it runs. A loop is walked again only if its end changes what is known
//! at its start. No other body is read, and there are no regions to solve for.

#[cfg(test)]
mod compiled;
#[cfg(test)]
mod machine;
mod report;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod written;

use std::cell::Cell as Shared;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use crate::check::{
    Ast, BinOp, Body, Builtin, Checked, Code, ExprId, ExprKind, Instance, Layout, List, LocalId, Sig, Target, Ty, TypeKind, Types,
};
use crate::query::{Cycle, DefId};
use state::{Cell, Crowd, Given, How, Lost, PathId, Paths, Referred, Refs, Root, Slot, Slots, State, Step, Waits, Way, either};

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
    /// It takes this many bytes, more than [`COPIED_BYTES`], or more than fit in 64 bits.
    Large(Option<u64>),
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
                TypeKind::Struct(Instance { def, .. }) => return Some(def),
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
                fields.push(Layout::of(&sig.types, f.ty, &COUNTED_ON, &mut |of| known.get(&of.def).copied().flatten()));
            }
            let layout = fields.into_iter().collect::<Option<Vec<_>>>().and_then(|f| Layout::fields(f, |_| ()));
            known.insert(def, layout);
            continue;
        }
        known.insert(def, None);
        todo.push((def, true));
        todo.extend(sig.fields().iter().filter_map(|f| inside(&sig.types, f.ty)).map(|d| (d, false)));
    }
    let layout = Layout::of(types, ty, &COUNTED_ON, &mut |of| known.get(&of.def).copied().flatten());
    let size = layout.map(|l| l.size);
    Ok(size.is_none_or(|s| s > COPIED_BYTES).then_some(Moves::Large(size)))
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
        /// Of an argument: a later one did it, and can be worked out before the call instead.
        early: bool,
    },
    /// A variable given another reference while the one it had is being used at `at`.
    Rebound {
        local: LocalId,
        at: ExprId,
    },
    /// The function would take too long to check.
    TooMany,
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
            Found::TooMany => (Code::TooManyBorrows, 0),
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

/// How many references may be looked at, one after the other, for one function. How long that takes, half a second or up to
/// 2, is in docs/borrow.md, "How it is checked". What is needed grows with the references that are in use at once and with how they
/// are passed round in loops. No program that does something comes near.
const MOST_WORK: usize = if cfg!(test) { 20_000_000 } else { 100_000_000 };

/// For a call with more arguments than this, what each needs to know of the others is found for all at once.
const FEW_ARGS: usize = 8;

/// How many steps along places that may take for one function. A call that needs more is looked at one argument at a time, and so is
/// each after it.
const MOST_CROWD_STEPS: usize = MOST_WORK / 20;

/// How much work each of those steps counts as: it looks something up, and is slower than going on to the next reference.
const CROWD_STEP: usize = 8;

/// [`FEW_ARGS`], which tests change to see that both ways say the same.
fn few_args() -> usize {
    #[cfg(test)]
    return tests::FEW.get();
    #[cfg(not(test))]
    FEW_ARGS
}

/// What the arguments of a call name: for each variable the last expression that does, and the last that names a reference.
struct Named {
    locals: HashMap<LocalId, usize>,
    reference: Option<usize>,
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
    /// Those that are references and will be used again.
    refs: Vec<Slot>,
    /// Of each variable that is a reference, the expression after which it isn't, and the first there is among `refs`.
    last: Vec<usize>,
    soonest: usize,
    /// How many places were found and are not used yet.
    waiting: usize,
    /// How many `&mut`s are arguments whose call hasn't begun: those that have [`Waits`], and maybe more.
    deferred: usize,
    /// Of each variable, the first expression after its `let`; of a parameter, the first of all.
    defined: Vec<usize>,
    /// The values without a variable that something refers to.
    temps: Vec<ExprId>,
    /// In the initializer being walked, the `&`s whose value lives as long as the `let`'s variable.
    long: Vec<ExprId>,
    /// Those of the `let`s so far, each with its variable's place in `scope`.
    kept: Vec<(ExprId, usize)>,
    loops: Vec<Loop>,
    /// What each loop was found to change of its own start, for when a loop around it runs again.
    heads: HashMap<ExprId, BTreeMap<Slot, Cell>>,
    /// Places being read, outermost first.
    chain: Vec<ExprId>,
    spine: Vec<ExprId>,
    /// Types that are structs or arrays, and whether they are copied.
    copied: Vec<(Ty, bool)>,
    found: Vec<Found>,
    /// The mistakes among these.
    said: HashSet<(Code, u32)>,
    /// How much more work there may be: see [`MOST_WORK`].
    left: usize,
    /// How many more steps there may be for calls with many arguments: see [`MOST_CROWD_STEPS`].
    crowd_left: usize,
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
        self.said.clear();
        self.left = MOST_WORK;
        self.crowd_left = MOST_CROWD_STEPS;
        all(&mut self.last, locals, 0);
        all(&mut self.defined, locals, 0);
        self.soonest = usize::MAX;
        self.waiting = 0;
        self.deferred = 0;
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

/// About how long it takes to look at all that a way changed.
fn weight(way: &Way) -> usize {
    way.iter().map(|(_, _, now)| 1 + now.refs.as_ref().map_or(0, |r| r.weight())).sum()
}

/// Which of `to` are usable and overlap one of `places`, or if `measured`, refer to all of one: what refers to an element says nothing
/// of a length. Both are in the order of their roots, so they are walked together. Adds
/// to `work` how much was compared.
fn overlapping(places: &[(Root, PathId)], to: &[Referred], measured: bool, paths: &Paths, work: &Shared<usize>) -> Vec<usize> {
    let (mut hit, mut first, mut done) = (Vec::new(), 0, to.len());
    for (i, t) in to.iter().enumerate().filter(|(_, t)| t.lost.is_none()) {
        while places.get(first).is_some_and(|p| p.0 < t.root) {
            first += 1;
        }
        for p in places[first..].iter().take_while(|p| p.0 == t.root) {
            done += 1 + paths.apart(t.path, p.1);
            if if measured { paths.holds(t.path, p.1) } else { paths.overlap(t.path, p.1) } {
                hit.push(i);
                break;
            }
        }
    }
    work.set(work.get() + done + first);
    hit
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
                let mutable = self.is_mut_ref(self.body.locals[i as usize].ty);
                self.room.state.set_refs(i, Some(Rc::new(Refs::new(mutable, Root::Param(i), PathId::default(), None))));
            }
        }
        self.last_uses();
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
        if !WATCHED || self.room.left == 0 {
            return;
        }
        let mut todo = vec![self.body.root];
        while let Some(e) = todo.pop() {
            let kind = self.kind(e);
            assert!(self.room.seen[e.index()], "borrow checking passed over {e:?}, {kind:?}");
            self.body.parts(kind, |p| todo.push(p));
        }
    }

    /// Finds after which expression each variable that is a reference is never used again: the last one that names it, or
    /// the end of a loop around that which began after the variable did. From there on nothing has to be known of it.
    fn last_uses(&mut self) {
        let body = self.body;
        if !body.locals.iter().any(|l| self.is_ref(l.ty)) {
            return;
        }
        let Room { last, defined, .. } = &mut self.room;
        // For most, only parameters are references, and they are there from the start.
        if body.locals[body.params as usize..].iter().any(|l| matches!(body.types.kind(l.ty), TypeKind::Ref { .. })) {
            for (i, e) in body.exprs().iter().enumerate() {
                if let ExprKind::Let { local, .. } = e.kind {
                    defined[local.0 as usize] = i + 1;
                }
            }
        }
        // From the end; the loops around, outermost first, each with where it starts. An expression comes after all that is in it.
        let mut around: Vec<(usize, usize)> = Vec::new();
        for (i, e) in body.exprs().iter().enumerate().rev() {
            while around.last().is_some_and(|l| i < l.0) {
                around.pop();
            }
            match e.kind {
                ExprKind::While { .. } | ExprKind::Loop { .. } => {
                    let (mut start, mut least) = (i, i);
                    loop {
                        body.parts(body.exprs()[start].kind, |p| least = least.min(p.index()));
                        if least == start {
                            break;
                        }
                        start = least;
                    }
                    around.push((start, i));
                }
                ExprKind::Local(l) => {
                    let l = l.0 as usize;
                    let end = around.iter().find(|a| a.0 >= defined[l]).map_or(i, |a| a.1);
                    last[l] = last[l].max(end);
                }
                _ => {}
            }
        }
    }

    /// Counts work, and gives the function up when it is too much.
    fn spend(&mut self, n: usize) {
        if self.room.left > 0 {
            self.room.left = self.room.left.saturating_sub(n);
            if self.room.left == 0 {
                self.room.found.push(Found::TooMany);
                self.room.state.reachable = false;
            }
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
        if self.room.state.reachable && self.room.left > 0 && self.room.said.insert(found.key()) {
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
            self.room.soonest = self.room.soonest.min(self.room.last[i]);
        }
        self.room.state.set_given(local.0, if begun { Given::YES } else { Given::NEVER });
    }

    /// A variable has another reference, so nothing was made from the one it has.
    fn forget(&mut self, local: Slot) {
        if !self.room.parent[local as usize] {
            return;
        }
        self.change_refs(|_, refs| {
            refs.from.contains(local).then(|| {
                let mut refs = refs.clone();
                refs.from.remove(local);
                refs
            })
        });
    }

    /// Changes every reference that is still needed and for which `new` gives another.
    fn change_refs(&mut self, new: impl Fn(Slot, &Refs) -> Option<Refs>) {
        let Room { state, refs, .. } = &mut self.room;
        if !state.reachable {
            return;
        }
        let end = Slot::try_from(state.cells.len()).expect("a body has fewer than 2^32 slots");
        let free = Slot::try_from(self.body.locals.len()).expect("a body has fewer than 2^32 variables");
        // Most of a call's arguments so far are only passed over, which is quick.
        let mut work = refs.len() + (end - free) as usize / 4;
        for slot in refs.iter().copied().chain(free..end) {
            if let Some(new) = state.refs(slot).and_then(|r| new(slot, r)) {
                work += new.weight();
                state.set_refs(slot, Some(Rc::new(new)));
            }
        }
        self.spend(work);
    }

    /// Something happens to these places: references that overlap one are lost. If it happens through the variable
    /// `by`, only those that may have been made from it: any other that overlaps was lost when the later of the two was made. Reading
    /// a place loses only `&mut`s.
    fn touch(&mut self, places: &[(Root, PathId)], by: Option<Slot>, lost: Lost) {
        self.touch_others(places, by, lost, None);
    }

    /// The same, but for the reference in the slot `but`.
    fn touch_others(&mut self, places: &[(Root, PathId)], by: Option<Slot>, lost: Lost, but: Option<Slot>) {
        let reads = matches!(lost.how, How::Read | How::Measured | How::Updated | How::Borrowed { mutable: false });
        let paths = std::mem::take(&mut self.room.paths);
        // What was compared counts, found or not, and nothing more is once that is too much.
        let (left, work) = (self.room.left, Shared::new(0usize));
        self.change_refs(|slot, refs| {
            let waited = refs.waits == Waits::by(by);
            if reads && (!refs.mutable || waited) || Some(slot) == but || by.is_some_and(|b| !refs.from.contains(b)) || work.get() > left {
                return None;
            }
            let hit = overlapping(places, &refs.to, lost.how == How::Measured, &paths, &work);
            if hit.is_empty() {
                return None;
            }
            let mut refs = refs.clone();
            for i in hit {
                refs.to[i].lost = Some(Lost { early: waited, ..lost });
            }
            Some(refs)
        });
        self.room.paths = paths;
        self.spend(work.get());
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
        self.use_arg(slot, at, 0..0)
    }

    /// The same for one of a call's arguments, those that are references being in `all`.
    fn use_arg(&mut self, slot: Slot, at: ExprId, all: Range<Slot>) -> Option<Rc<Refs>> {
        if !self.room.state.reachable {
            return None;
        }
        let refs = self.room.state.refs(slot)?.clone();
        self.spend(refs.to.len());
        let Some((t, lost)) = refs.to.iter().find_map(|t| Some((t, t.lost?))) else { return Some(refs) };
        let elements = self.room.paths.has_element(t.path);
        let work = Shared::new(0);
        let early = lost.early && self.alone(slot, &refs, all, &work);
        self.wrong(Found::Lost { lost, made: t.made.unwrap_or(lost.at), at, root: t.root, mutable: refs.mutable, elements, early });
        self.spend(work.get());
        let mut again = Refs::clone(&refs);
        again.to.iter_mut().for_each(|t| t.lost = None);
        let again = Rc::new(again);
        self.room.state.set_refs(slot, Some(again.clone()));
        Some(again)
    }

    /// Reads, changes or borrows what is behind the reference in a slot, or a part of it. Gives the new reference if
    /// it is borrowed.
    fn through(&mut self, slot: Slot, path: PathId, at: ExprId, how: How) -> Option<Refs> {
        let refs = self.use_ref(slot, at)?;
        let is_local = (slot as usize) < self.body.locals.len();
        let mut to: Vec<Referred> = Vec::new();
        // Nothing but a `&` is made from a `&`, and none is lost by what a `&` allows. Nor is any made from a
        // reference that isn't in a variable while that is still used.
        let concerns = refs.mutable && is_local && self.room.parent[slot as usize];
        if let How::Borrowed { mutable } = how {
            self.spend(refs.weight());
            for t in &refs.to {
                to.push(Referred { path: self.room.paths.join(t.path, path), made: Some(at), ..t.clone() });
            }
            if path != PathId::default() {
                to.sort_unstable_by_key(|t| (t.root, t.path));
            }
            if concerns {
                let places: Vec<_> = to.iter().map(|t| (t.root, t.path)).collect();
                self.touch(&places, Some(slot), Lost::new(at, how));
            }
            let mut from = refs.from.clone();
            if is_local && refs.mutable {
                from.insert(slot);
                self.room.parent[slot as usize] = true;
            }
            return Some(Refs { mutable, waits: Waits::NO, from, to });
        }
        if concerns {
            let places: Vec<_> = refs.to.iter().map(|t| (t.root, self.room.paths.join(t.path, path))).collect();
            self.touch(&places, Some(slot), Lost::new(at, how));
        }
        None
    }

    /// Lends what a variable refers to: what using the variable as a value does, so no `&mut` is ever moved.
    fn lend(&mut self, local: LocalId, mutable: bool, at: ExprId, to: Slot) {
        self.need(local, at);
        let was_mutable = self.is_mut_ref(self.body.locals[local.0 as usize].ty);
        let old = self.room.state.refs(local.0).cloned();
        let mut refs = self.through(local.0, PathId::default(), at, How::Borrowed { mutable });
        if !was_mutable && let (Some(refs), Some(old)) = (&mut refs, old) {
            // A copy of a `&`: it was made where that was.
            refs.to.iter_mut().zip(&old.to).for_each(|(t, o)| t.made = o.made.or(t.made));
        }
        self.room.state.set_refs(to, refs.map(Rc::new));
    }

    /// Walks what runs between finding a place and using it. The reference that the place starts at is named before, and
    /// needed after.
    fn while_waiting(&mut self, e: ExprId, to: Slot) {
        self.room.waiting += 1;
        self.eval(e, to);
        self.room.waiting -= 1;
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
                    self.while_waiting(index, to + 1);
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

    /// Reads, changes or borrows a place. Gives the reference if it is borrowed.
    fn access(&mut self, spot: Spot, at: ExprId, how: How) -> Option<Refs> {
        match spot {
            Spot::Of { local, path } => {
                let root = Root::Local(local.0);
                if self.room.lent[local.0 as usize] {
                    self.touch(&[(root, path)], None, Lost::new(at, how));
                }
                let How::Borrowed { mutable } = how else { return None };
                self.room.lent[local.0 as usize] = true;
                Some(Refs::new(mutable, root, path, Some(at)))
            }
            Spot::Behind { slot, path, turn, .. } => {
                if let Some(&now) = self.room.turns.get(slot as usize)
                    && now != turn
                {
                    self.wrong(Found::Rebound { local: LocalId(slot), at });
                }
                self.through(slot, path, at, how)
            }
            Spot::Value => None,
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
        if self.room.deferred > 0 {
            // What was borrowed through the reference it had can't wait any longer: nothing says from here on what else was.
            let end = Slot::try_from(self.room.state.cells.len()).expect("a body has fewer than 2^32 slots");
            for s in self.first_free()..end {
                let Some(refs) = self.room.state.refs(s).filter(|r| r.waits.through() == Some(local.0)).cloned() else { continue };
                self.exclude(s, &refs);
                self.room.state.set_refs(s, Some(Rc::new(Refs { waits: Waits::NO, ..Refs::clone(&refs) })));
            }
        }
        let refs = self.room.state.refs(from).cloned();
        self.room.state.clear(from);
        self.room.state.set_refs(local.0, refs);
        self.forget(local.0);
    }

    // Expressions.

    /// Walks an expression. If it gives a reference, that is then in `to`; it may use the slots after it.
    fn eval(&mut self, e: ExprId, to: Slot) {
        if self.room.left == 0 {
            return;
        }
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
                self.while_waiting(value, to + 1);
                self.assign(spot, place, to + 1);
                self.room.state.clear(to);
            }
            ExprKind::AssignOp { to: place, value, .. } => {
                let spot = self.place(place, to);
                if let Spot::Of { local, .. } = spot {
                    self.need(local, place);
                }
                self.access(spot, place, How::Updated);
                self.while_waiting(value, to + 1);
                self.assign(spot, place, to + 1);
                self.room.state.clear(to);
            }
            ExprKind::Call { args, .. } => self.call(e, args, to),
            ExprKind::CallBuiltin { which: Builtin::Len, args } => self.body.list(args).iter().for_each(|&a| self.measure(a, to)),
            ExprKind::CallBuiltin { which, args } => {
                for &a in self.body.list(args) {
                    self.eval(a, to);
                }
                // `x.copy()` borrows `x` and is done with it: nothing is moved.
                self.room.state.clear(to);
                if which == Builtin::AllocArray {
                    self.room.state.set_refs(to, Some(Rc::new(Refs::new(true, Root::Heap(e), PathId::default(), Some(e)))));
                }
            }
            ExprKind::Struct { inits } => self.body.inits(inits).iter().for_each(|i| self.eval(i.value, to)),
            ExprKind::Array { elems } => self.body.list(elems).iter().for_each(|&x| self.eval(x, to)),
            ExprKind::Block { stmts, value } => {
                let scope = self.room.scope.len();
                self.statements(stmts, to);
                if let Some(v) = value {
                    let temps = self.room.temps.len();
                    self.eval(v, to);
                    self.end_statement(temps, v);
                }
                self.end_scope(scope, e);
                self.room.scope.truncate(scope);
                self.room.kept.retain(|k| k.1 < scope);
                while self.room.refs.last().is_some_and(|&r| self.room.depth[r as usize] >= scope) {
                    self.room.refs.pop();
                }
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
                self.leave(e, |l| &mut l.breaks);
            }
            ExprKind::Continue => self.leave(e, |l| &mut l.nexts),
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
        let refs = if let Spot::Value = spot {
            if !self.room.long.contains(&e) {
                self.room.temps.push(e);
            }
            Some(Refs::new(mutable, Root::Temp(e), PathId::default(), Some(e)))
        } else {
            self.access(spot, e, How::Borrowed { mutable })
        };
        self.room.state.set_refs(to, refs.map(Rc::new));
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
            let refs = Refs { mutable, ..Refs::clone(refs) };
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
        let args = self.body.list(args);
        let (mut slot, mut deferred) = (to, 0);
        let named = if args.len() > few_args() { self.names_in(args) } else { None };
        for (i, &a) in args.iter().enumerate() {
            let reference = match self.body.types.kind(self.body.expr(a).ty) {
                TypeKind::Ref { mutable, .. } => Some(mutable),
                _ => None,
            };
            if reference == Some(true)
                && i + 1 < args.len()
                && let Some(last) = args.last()
                && self.wait(a, *last, named.as_ref(), slot)
            {
                deferred += 1;
                self.room.deferred += 1;
            } else {
                self.eval(a, slot);
            }
            slot += u32::from(reference.is_some());
        }
        if deferred > 0 {
            self.room.deferred -= deferred;
            // The call begins. The last one first, so that of two that overlap the earlier is lost. They needn't be told that they don't
            // wait any more: nothing is read from here to the call.
            let crowd = if deferred > few_args() { self.crowd(to..slot) } else { None };
            for s in (to..slot).rev() {
                if let Some(refs) = self.room.state.refs(s).filter(|r| r.waits != Waits::NO).cloned() {
                    if crowd.as_ref().is_some_and(|c| c.is_alone(refs.waits.through(), &refs, &self.room.paths)) {
                        continue;
                    }
                    self.exclude(s, &refs);
                }
            }
        }
        let ret = self.body.expr(e).ty;
        let (returns, mutable) = (self.is_ref(ret), self.is_mut_ref(ret));
        let mut out: Option<Refs> = None;
        for s in to..slot {
            let Some(refs) = self.use_arg(s, e, to..slot) else { continue };
            // What a function returns comes from a reference it was given, and a `&mut` only from a `&mut`.
            if returns && (refs.mutable || !mutable) {
                self.spend(refs.weight() + out.as_ref().map_or(0, Refs::weight));
                let refs = Refs { mutable, waits: Waits::NO, ..Refs::clone(&refs) };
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
            let none = Refs { mutable, waits: Waits::NO, from: Slots::default(), to: Vec::new() };
            self.room.state.set_refs(to, Some(Rc::new(out.unwrap_or(none))));
        }
    }

    /// Every reference that is still needed, for the arguments of a call that have waited for it. `None` if that takes too many steps.
    #[cold]
    fn crowd(&mut self, args: Range<Slot>) -> Option<Crowd> {
        let mut crowd = Crowd::default();
        // The variables that they were borrowed through: only what was made from the same one concerns each.
        let through: HashSet<Slot> = args.filter_map(|s| self.room.state.refs(s)?.waits.through()).collect();
        let Room { state, refs, paths, crowd_left, .. } = &self.room;
        let end = Slot::try_from(state.cells.len()).expect("a body has fewer than 2^32 slots");
        let slots = refs.iter().copied().chain(self.first_free()..end);
        let (most, mut steps) = (*crowd_left, 0);
        // The limit is looked at after each reference and each variable that it was made from, not once all is done.
        let done = slots.filter_map(|s| state.refs(s)).all(|refs| {
            steps += 1 + crowd.add(None, refs, paths);
            steps <= most
                && refs.from.iter().all(|by| {
                    steps += 1 + if through.contains(&by) { crowd.add(Some(by), refs, paths) } else { 0 };
                    steps <= most
                })
        });
        #[cfg(test)]
        tests::CROWD_STEPS.set(tests::CROWD_STEPS.get() + steps);
        self.room.crowd_left = most.saturating_sub(steps);
        // Only once in a function can so many come to nothing, so these don't take much from what looking one by one needs.
        self.spend(if done { steps.saturating_mul(CROWD_STEP) } else { steps });
        done.then_some(crowd)
    }

    /// What is named in the arguments of a call, all looked through once.
    #[cold]
    fn names_in(&mut self, args: &[ExprId]) -> Option<Named> {
        // The first without what weakens it, which comes after the others.
        let (mut first, last) = (*args.first()?, args.last()?.index());
        while let ExprKind::Coerce(of) = self.kind(first) {
            first = of;
        }
        let first = first.index();
        let mut named = Named { locals: HashMap::new(), reference: None };
        for (i, e) in self.body.exprs().iter().enumerate().take(last + 1).skip(first) {
            if let ExprKind::Local(l) = e.kind {
                named.locals.insert(l, i);
                if self.is_ref(self.body.locals[l.0 as usize].ty) {
                    named.reference = Some(i);
                }
            }
        }
        self.spend(last - first);
        Some(named)
    }

    /// Walks an argument that is a `&mut` with others after it, if it can wait for the call: `&mut` of a variable or of a part of what one
    /// is or refers to, or the name of a `&mut` variable. Any other isn't walked, nor one for which waiting makes no difference to those up to
    /// `last`. Until the call begins it is borrowed as a `&` is.
    #[inline(never)]
    fn wait(&mut self, arg: ExprId, last: ExprId, named: Option<&Named>, to: Slot) -> bool {
        let mut e = arg;
        while let ExprKind::Coerce(of) = self.kind(e) {
            e = of;
        }
        let start = match self.kind(e) {
            ExprKind::Local(local) => Some(local),
            ExprKind::Ref { mutable: true, to: of } => self.named(of),
            _ => None,
        };
        let Some(start) = start else { return false };
        // An expression comes after those it is made of, and after what is written before it. If none of these names the variable or a
        // reference, none is about what this refers to.
        let found = if let Some(named) = named {
            named.locals.get(&start).copied().max(named.reference).is_some_and(|i| i > e.index())
        } else {
            let later = self.body.exprs().get(e.index() + 1..=last.index()).unwrap_or_default();
            let concerns = |l: LocalId| l == start || self.is_ref(self.body.locals[l.0 as usize].ty);
            let found = later.iter().position(|x| matches!(x.kind, ExprKind::Local(l) if concerns(l)));
            self.spend(found.unwrap_or(later.len()));
            found.is_some()
        };
        if !found {
            return false;
        }
        let (refs, by) = if let ExprKind::Ref { to: of, .. } = self.kind(e) {
            let spot = self.place(of, to);
            if let Spot::Of { local, .. } = spot {
                self.need(local, of);
            }
            self.may_change(spot, of, e, true);
            let by = if let Spot::Behind { slot, .. } = spot { Some(slot) } else { None };
            (self.access(spot, e, How::Borrowed { mutable: false }), by)
        } else {
            self.need(start, e);
            (self.through(start.0, PathId::default(), e, How::Borrowed { mutable: false }), Some(start.0))
        };
        let mut walked = arg;
        while let ExprKind::Coerce(of) = self.kind(walked) {
            self.see(walked);
            walked = of;
        }
        self.see(e);
        self.room.state.set_refs(to, refs.map(|r| Rc::new(Refs { mutable: true, waits: Waits::by(by), ..r })));
        true
    }

    /// The variable that a place is a part of, or that refers to what it is a part of. None if it starts at something else.
    fn named(&self, mut place: ExprId) -> Option<LocalId> {
        loop {
            place = match self.kind(place) {
                ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
                ExprKind::Local(local) => return Some(local),
                ExprKind::Deref(of) => return if let ExprKind::Local(local) = self.kind(of) { Some(local) } else { None },
                _ => return None,
            }
        }
    }

    /// What `refs`, in this slot, may refer to excludes every other use from here on: what overlaps it is lost. It has waited for that.
    #[inline(never)]
    fn exclude(&mut self, slot: Slot, refs: &Refs) {
        let places: Vec<_> = refs.to.iter().filter(|t| t.lost.is_none()).map(|t| (t.root, t.path)).collect();
        let Some(at) = refs.to.first().and_then(|t| t.made).filter(|_| !places.is_empty()) else { return };
        self.touch_others(&places, refs.waits.through(), Lost::new(at, How::Borrowed { mutable: true }), Some(slot));
    }

    /// Whether no other argument of the call refers to what `refs` does, or was lost for another reason. Adds to `work` how much was
    /// compared.
    #[cold]
    fn alone(&self, slot: Slot, refs: &Refs, mut all: Range<Slot>, work: &Shared<usize>) -> bool {
        let places: Vec<_> = refs.to.iter().map(|t| (t.root, t.path)).collect();
        all.all(|s| {
            let Some(other) = self.room.state.refs(s).filter(|_| s != slot) else { return true };
            let usable: Vec<_> = other.to.iter().map(|t| Referred { lost: None, ..t.clone() }).collect();
            other.to.iter().all(|t| t.lost.is_none_or(|l| l.early))
                && overlapping(&places, &usable, false, &self.room.paths, work).is_empty()
        })
    }

    /// The argument of `x.len()`. The length is no part of any element, so a reference to one may be in use, whatever kind it is.
    #[inline(never)]
    fn measure(&mut self, arg: ExprId, to: Slot) {
        let mut e = arg;
        while let ExprKind::Coerce(of) = self.kind(e) {
            self.see(e);
            e = of;
        }
        match self.kind(e) {
            ExprKind::Local(local) => {
                self.see(e);
                self.need(local, e);
                self.through(local.0, PathId::default(), e, How::Measured);
            }
            ExprKind::Ref { to: of, .. } if self.named(of).is_some() => {
                self.see(e);
                let spot = self.place(of, to);
                if let Spot::Of { local, .. } = spot {
                    self.need(local, of);
                }
                self.access(spot, e, How::Measured);
            }
            _ => self.eval(e, to),
        }
        self.room.state.clear(to);
    }

    /// The function gives the reference in a slot, if `v` is one, to its caller.
    fn returned(&mut self, v: ExprId, slot: Slot) {
        if !self.is_ref(self.body.expr(v).ty) {
            return;
        }
        let own = self.room.state.refs(slot).and_then(|r| r.to.iter().find(|t| !matches!(t.root, Root::Param(_)))).cloned();
        match own {
            // That it is gone, too, is the same mistake.
            Some(t) => self.wrong(Found::ReturnsOwn { made: t.made.unwrap_or(v), root: t.root }),
            None => drop(self.use_ref(slot, v)),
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
            // Those that nothing after this names. Few variables are looked at often, so this isn't kept in order.
            if self.room.soonest <= s.index() && self.room.waiting == 0 {
                let Room { refs, last, soonest, .. } = &mut self.room;
                refs.retain(|&r| last[r as usize] > s.index());
                *soonest = refs.iter().map(|&r| last[r as usize]).min().unwrap_or(usize::MAX);
                let work = refs.len();
                self.spend(work);
            }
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
            self.touch(&[(root, PathId::default())], None, Lost::new(at, How::Statement));
        }
    }

    /// The variables since `scope` are gone.
    fn end_scope(&mut self, scope: usize, at: ExprId) {
        for i in (0..self.room.kept.len()).rev() {
            let (value, place) = self.room.kept[i];
            if place < scope {
                break;
            }
            self.touch(&[(Root::Temp(value), PathId::default())], None, Lost::new(at, How::Scope));
        }
        for i in scope..self.room.scope.len() {
            let local = self.room.scope[i];
            if self.room.lent[local.0 as usize] {
                self.touch(&[(Root::Local(local.0), PathId::default())], None, Lost::new(at, How::Scope));
            }
        }
    }

    fn changes(&mut self, mark: usize, scope: usize, to: Slot) -> Option<Way> {
        let mut state = std::mem::take(&mut self.room.state);
        let way = state.changes(mark, |slot| self.room.stays(slot, scope, to));
        self.room.state = state;
        self.spend(way.as_ref().map_or(0, weight));
        way
    }

    /// Both ways, and the work of joining them.
    fn either(&mut self, one: Option<Way>, other: Option<Way>) -> Option<Way> {
        if one.is_some() && other.is_some() {
            self.spend(one.iter().chain(&other).map(weight).sum());
        }
        either(one, other)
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
            taken = self.either(taken, way);
            self.undo(mark, here);
            let Some(other) = other else { break };
            e = other;
            if !matches!(self.kind(e), ExprKind::If { .. }) {
                self.eval(e, to);
                break;
            }
        }
        let way = self.changes(start, scope, to);
        taken = self.either(taken, way);
        self.undo(start, was);
        if was {
            self.room.state.go(taken);
        }
    }

    /// Leaves the innermost loop, or this round of it.
    fn leave(&mut self, at: ExprId, ways: impl Fn(&mut Loop) -> &mut Option<Way>) {
        let Some(l) = self.room.loops.last() else { return };
        let (mark, (scope, temps), to) = (l.mark, l.scope, l.to);
        self.lose_temps(temps, at);
        self.end_scope(scope, at);
        let way = self.changes(mark, scope, to);
        let before = self.room.loops.last_mut().and_then(|l| ways(l).take());
        let both = self.either(before, way);
        if let Some(l) = self.room.loops.last_mut() {
            *ways(l) = both;
        }
        self.room.state.reachable = false;
    }

    /// A loop. It is walked until its end tells its start nothing new.
    fn repeat(&mut self, e: ExprId, cond: Option<ExprId>, body: ExprId, to: Slot) {
        let was = self.room.state.reachable;
        // Only a loop inside another is come to again.
        let inner = !self.room.loops.is_empty();
        let mut head = if inner { self.room.heads.remove(&e).unwrap_or_default() } else { BTreeMap::new() };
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
                    head.insert(slot, self.room.state.cells[slot as usize].clone());
                }
            }
            if !more || self.room.left == 0 {
                if inner && !head.is_empty() {
                    self.room.heads.insert(e, head);
                }
                if was {
                    self.room.state.go(l.breaks);
                }
                return;
            }
        }
    }
}
