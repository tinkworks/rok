//! Whether a [`Body`] keeps the rules of docs/mir.md. One forward pass, which refuses anything else and panics
//! on nothing, so bytes from a shared cache can go through it. It runs in every test, and in debug builds on
//! every body the builder makes.
#![expect(clippy::many_single_char_names, reason = "two types that are compared, part by part")]

use std::fmt;

use super::{
    ArgsId, BinOp, Body, Builtin, CalleeId, CmpOp, InstId, List, LocalId, Op, Operand, Overflow, PlaceId, PlaceInfo, Step, Use, index,
    is_int, is_slice, is_value, part,
};
use crate::check::{Scalar, ScalarKind, Ty, TypeKind};
use crate::query::DefId;

/// How deep types may nest, as deep as the parser lets anyone write one, so that a reader may recurse.
const MAX_TYPE_DEPTH: u32 = 256;

/// What is wrong with a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
    /// The operation; `None` for something in a table.
    pub at: Option<InstId>,
    pub why: String,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.at {
            Some(InstId(i)) => write!(f, "operation {i}: {}", self.why),
            None => f.write_str(&self.why),
        }
    }
}

impl std::error::Error for Invalid {}

type Check<T = ()> = Result<T, String>;

macro_rules! ensure {
    ($ok:expr, $($why:tt)*) => {
        if !$ok {
            return Err(format!($($why)*));
        }
    };
}

/// Checks a body.
pub fn validate(body: &Body) -> Result<(), Invalid> {
    let table = |why| Invalid { at: None, why };
    let mut c = Checker {
        body,
        owner: vec![NOT_YET; body.insts.len()],
        locals: vec![Storage::NotYet; body.locals.len()],
        live: Vec::new(),
        holds: Holds::none(body.locals.len()),
        loops: Vec::new(),
        regions: vec![Region { opener: None, kind: Kind::Body, number: 0, live: body.params as usize, pending: 0 }],
        numbered: 0,
        reachable: true,
        calls: 0,
        addressed: vec![false; body.locals.len()],
        next: Next::default(),
        handlers: None,
        used: vec![false; body.types.made().len()],
    };
    c.tables().map_err(table)?;
    for (i, inst) in body.insts.iter().enumerate() {
        let id = InstId(index(i));
        c.op(id, inst.op).map_err(|why| Invalid { at: Some(id), why })?;
    }
    c.finish().map_err(table)
}

/// Checks that a set of functions agrees on how they call each other. `body` gives a function's, if it is one of them.
pub fn validate_calls<'b>(body: &'b Body, of: &dyn Fn(DefId) -> Option<&'b Body>) -> Result<(), Invalid> {
    for c in &body.callees {
        let Some(callee) = of(c.def) else { continue };
        let structs = body.structs.iter().filter_map(|s| Some((body.fields(s.def)?, callee.fields(s.def)?)));
        let params = body.ty_list(c.params).unwrap_or_default();
        let theirs = callee.locals.get(..callee.params as usize).unwrap_or_default();
        let same = params.len() == theirs.len()
            && params.iter().zip(theirs).all(|(&a, b)| same_type(body, a, callee, b.ty))
            && same_type(body, c.ret, callee, callee.ret)
            && c.exits == callee.exits
            && structs.into_iter().all(|(f, g)| f.len() == g.len() && f.iter().zip(g).all(|(&x, &y)| same_type(body, x, callee, y)));
        if !same {
            return Err(Invalid { at: None, why: format!("definition {} is called as something it isn't", c.def.0) });
        }
    }
    Ok(())
}

/// Whether a type of one body is one of another, a struct by its definition alone. Both are valid, so this ends.
fn same_type(a: &Body, x: Ty, b: &Body, y: Ty) -> bool {
    let (tx, ty) = (a.types.get(x), b.types.get(y));
    tx.marks == ty.marks
        && match (tx.kind, ty.kind) {
            (TypeKind::Array { elem: x, len: m }, TypeKind::Array { elem: y, len: n }) => m == n && same_type(a, x, b, y),
            (TypeKind::Slice { elem: x }, TypeKind::Slice { elem: y }) => same_type(a, x, b, y),
            (TypeKind::Ref { space: s, mutable: m, to: x }, TypeKind::Ref { space: t, mutable: n, to: y }) => {
                s == t && m == n && same_type(a, x, b, y)
            }
            (x, y) => x == y,
        }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Storage {
    NotYet,
    /// Since when, in calls.
    Live(u32),
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Body,
    Then,
    Else,
    Loop,
    OnExit,
}

struct Region {
    opener: Option<InstId>,
    kind: Kind,
    /// Which region it is, counting every one, so that a value knows its own.
    number: u32,
    /// How many locals were live when it began.
    live: usize,
    /// How many values were made in it and not used.
    pending: u32,
}

/// Of a value that wasn't made, or was used.
const NOT_YET: u32 = u32::MAX;
const USED: u32 = u32::MAX - 1;

/// The entries of the tables that no operation has used yet: each is used by one, in order.
#[derive(Default)]
struct Next {
    local: usize,
    place: usize,
    step: usize,
    arg: usize,
    constant: usize,
    string: usize,
    callee: usize,
}

/// Which locals hold something, as far as the innermost loop is concerned: certainly, or exactly if they do
/// at the start of each of its turns. In neither, a local may hold nothing.
#[derive(Clone, Debug)]
struct Holds {
    yes: Vec<u64>,
    if_before: Vec<u64>,
}

impl Holds {
    fn none(locals: usize) -> Holds {
        let words = locals.div_ceil(64);
        Holds { yes: vec![0; words], if_before: vec![0; words] }
    }

    fn set(&mut self, l: LocalId, holds: bool) {
        let (word, bit) = (l.index() / 64, 1 << (l.index() % 64));
        self.if_before[word] &= !bit;
        if holds {
            self.yes[word] |= bit;
        } else {
            self.yes[word] &= !bit;
        }
    }

    /// What holds whichever of the two ways was taken.
    fn meet(&mut self, other: &Holds) {
        for i in 0..self.yes.len() {
            let yes = self.yes[i] & other.yes[i];
            self.if_before[i] = (self.yes[i] | self.if_before[i]) & (other.yes[i] | other.if_before[i]) & !yes;
            self.yes[i] = yes;
        }
    }
}

/// Joins a way that leads somewhere with those found before.
fn join(at: &mut Option<Holds>, way: Holds) {
    match at {
        Some(h) => h.meet(&way),
        None => *at = Some(way),
    }
}

/// An `if` or a loop, and the ways that lead to its end and, for a loop, back to its start.
struct Flow {
    opener: InstId,
    /// What held when it began, seen from around it.
    before: Holds,
    /// Of a loop: the locals it reads that must hold something at the start of every turn.
    needs: Vec<u64>,
    to_end: Option<Holds>,
    to_start: Option<Holds>,
    /// Of a loop: ways to loops around it, as seen from it.
    out: Vec<(InstId, bool, Holds)>,
    handles: Option<Handler>,
}

/// One of the regions that follow a call with exits.
#[derive(Clone, Copy)]
struct Handler {
    exit: u32,
    /// How many exits there are.
    of: u32,
    /// Where the call's result goes, if not to a value.
    to: Option<LocalId>,
}

struct Checker<'b> {
    body: &'b Body,
    /// The number of the region each value was made in, until it is used.
    owner: Vec<u32>,
    locals: Vec<Storage>,
    live: Vec<LocalId>,
    holds: Holds,
    /// The open `if`s, loops and exits.
    loops: Vec<Flow>,
    regions: Vec<Region>,
    numbered: u32,
    reachable: bool,
    calls: u32,
    addressed: Vec<bool>,
    next: Next,
    /// After a call that has exits: the region that has to come next.
    handlers: Option<Handler>,
    /// Of the types this table made.
    used: Vec<bool>,
}

impl Checker<'_> {
    fn tables(&mut self) -> Check {
        let b = self.body;
        let mut depth: Vec<u32> = Vec::with_capacity(b.types.made().len());
        for (i, t) in b.types.made().iter().enumerate() {
            let inner = |ty: Ty| match ty.made_index() {
                None => Ok(0),
                Some(j) => depth.get(j).copied().ok_or("a type is made of one that comes after it"),
            };
            ensure!(!b.types.made()[..i].contains(t), "a type is in the table twice");
            let d = match t.kind {
                TypeKind::Array { elem, .. } | TypeKind::Slice { elem } => {
                    let d = inner(elem)?;
                    ensure!(self.storable(elem), "an element can't be stored");
                    d
                }
                TypeKind::Ref { to, .. } => {
                    let d = inner(to)?;
                    ensure!(self.sized(to) || is_slice(&b.types, to), "a reference to what has no size");
                    d
                }
                TypeKind::Struct(def) => {
                    ensure!(b.structs.iter().any(|s| s.def == def), "a struct isn't in the table");
                    0
                }
                TypeKind::Scalar(s) => {
                    ensure!(known(s), "a scalar of {} bits and {} lanes", s.bits, s.lanes);
                    0
                }
                TypeKind::Error | TypeKind::Never | TypeKind::Unit | TypeKind::Str => return Err("a built-in type is in the table".into()),
            };
            ensure!(d < MAX_TYPE_DEPTH, "a type nests more than {MAX_TYPE_DEPTH} deep");
            depth.push(d + 1);
        }

        // Every list of types belongs to one entry. The fields come after those of the structs they hold.
        let mut lists: Vec<List> = b.structs.iter().map(|s| s.fields).chain(b.callees.iter().map(|c| c.params)).collect();
        lists.sort_unstable_by_key(|l| (l.start, l.len));
        let mut end = 0;
        for l in lists {
            ensure!(l.start == end, "the lists of types overlap or leave some out");
            end = l.start.checked_add(l.len).ok_or("a list of types is too long")?;
        }
        ensure!(end as usize == b.tys.len(), "the lists of types leave some out");
        for (i, s) in b.structs.iter().enumerate() {
            ensure!(!b.structs[..i].iter().any(|t| t.def == s.def), "a struct is in the table twice");
            for &f in b.ty_list(s.fields).unwrap_or_default() {
                self.uses(f)?;
                ensure!(self.storable(f), "a field can't be stored");
                let mut of = f;
                while let TypeKind::Array { elem, .. } = b.types.kind(of) {
                    of = elem;
                }
                if let TypeKind::Struct(def) = b.types.kind(of) {
                    ensure!(b.structs[..i].iter().any(|t| t.def == def), "a struct comes before one it holds");
                }
            }
        }
        for (i, c) in b.callees.iter().enumerate() {
            ensure!(!b.callees[..i].iter().any(|d| d.def == c.def), "a callee is in the table twice");
            for &p in b.ty_list(c.params).unwrap_or_default() {
                self.uses(p)?;
                ensure!(self.sized(p), "a parameter has no size");
            }
            self.uses(c.ret)?;
            ensure!(c.ret == Ty::UNIT || self.sized(c.ret), "a call returns what has no size");
        }

        self.uses(b.ret)?;
        ensure!(b.ret == Ty::UNIT || self.sized(b.ret), "the function returns what has no size");
        for l in &b.locals {
            self.uses(l.ty)?;
            ensure!(self.sized(l.ty), "a local has no size");
        }
        ensure!(b.params as usize <= b.locals.len(), "there are more parameters than locals");
        for p in 0..b.params {
            self.locals[p as usize] = Storage::Live(0);
            self.live.push(LocalId(p));
            self.holds.set(LocalId(p), true);
        }
        self.next.local = self.live.len();
        for c in &b.consts {
            self.uses(c.ty)?;
            match b.types.kind(c.ty) {
                TypeKind::Str => {
                    let next = self.next.string as u64;
                    ensure!(c.bits <= next && c.bits < b.strings.len() as u64, "a string constant names no string, or not the next");
                    self.next.string += usize::from(c.bits == next);
                }
                TypeKind::Scalar(s) => ensure!(c.bits & !super::number::mask(s.bits) == 0, "a constant has bits that its type doesn't"),
                _ => return Err("a constant is no scalar and no string".into()),
            }
        }
        ensure!(self.next.string == b.strings.len(), "a string is never used");
        Ok(())
    }

    /// Notes that a type is used; an error if it isn't in the table.
    fn uses(&mut self, ty: Ty) -> Check {
        if let Some(i) = ty.made_index() {
            *self.used.get_mut(i).ok_or("a type isn't in the table")? = true;
        }
        Ok(())
    }

    /// A type that a field or an element can have.
    fn storable(&self, ty: Ty) -> bool {
        self.body.types.has(ty) && matches!(self.body.types.kind(ty), TypeKind::Scalar(_) | TypeKind::Struct(_) | TypeKind::Array { .. })
    }

    /// A type that a local can have.
    fn sized(&self, ty: Ty) -> bool {
        self.storable(ty) || (self.body.types.has(ty) && is_value(&self.body.types, ty))
    }

    fn finish(&mut self) -> Check {
        ensure!(self.regions.len() == 1, "a region is never closed");
        ensure!(!self.reachable, "the function's end is reached");
        ensure!(self.handlers.is_none(), "an exit of the last call isn't handled");
        self.close_locals(0)?;
        let (b, n) = (self.body, &self.next);
        ensure!(n.local == b.locals.len(), "a local never begins");
        ensure!(n.callee == b.callees.len(), "a callee is never called");
        ensure!(n.constant == b.consts.len(), "a constant is never used");
        ensure!(
            n.place == b.places.len() && n.step == b.steps.len() && n.arg == b.args.len(),
            "a place, a step or an argument is never used"
        );
        // What a type is made of comes before it.
        for (i, t) in b.types.made().iter().enumerate().rev() {
            ensure!(self.used[i], "a type is never used");
            if let TypeKind::Array { elem: of, .. } | TypeKind::Slice { elem: of } | TypeKind::Ref { to: of, .. } = t.kind {
                self.uses(of)?;
            }
        }
        for s in &b.structs {
            ensure!(b.types.made().iter().any(|t| t.kind == TypeKind::Struct(s.def)), "a struct is never used");
        }
        Ok(())
    }

    /// Ends the locals but for the first `keep`, and checks what is said of each.
    fn close_locals(&mut self, keep: usize) -> Check {
        while self.live.len() > keep {
            let Some(l) = self.live.pop() else { break };
            let (said, i) = (self.body.locals[l.index()], l.index());
            let Storage::Live(since) = self.locals[i] else { return Err(format!("_{i} is not live")) };
            self.locals[i] = Storage::Over;
            ensure!(said.addressed == self.addressed[i], "_{i} says wrongly whether its address is taken");
            ensure!(said.crosses_call == (since != self.calls), "_{i} says wrongly whether something is called while it is live");
        }
        Ok(())
    }

    fn region(&mut self) -> &mut Region {
        self.regions.last_mut().expect("the body's own region stays open")
    }

    // Operands and places.

    /// Uses a local's value.
    fn read(&mut self, l: LocalId) -> Check {
        let storage = self.locals.get(l.index()).ok_or("a local isn't in the table")?;
        ensure!(matches!(storage, Storage::Live(_)), "_{} is used outside its storage", l.0);
        let (word, bit) = (l.index() / 64, 1 << (l.index() % 64));
        if self.holds.yes[word] & bit == 0 {
            ensure!(self.holds.if_before[word] & bit != 0, "_{} is read and may hold nothing", l.0);
            if let Some(turn) = self.innermost_loop() {
                turn.needs[word] |= bit;
            }
        }
        Ok(())
    }

    fn innermost_loop(&mut self) -> Option<&mut Flow> {
        self.loops.iter_mut().rev().find(|f| !f.needs.is_empty())
    }

    /// Gives a whole local a value.
    fn write(&mut self, l: LocalId) -> Check<Ty> {
        let storage = self.locals.get(l.index()).ok_or("a local isn't in the table")?;
        ensure!(matches!(storage, Storage::Live(_)), "_{} is written outside its storage", l.0);
        self.holds.set(l, true);
        Ok(self.body.locals[l.index()].ty)
    }

    /// Uses an operand, and gives its type.
    fn operand(&mut self, o: Operand) -> Check<Ty> {
        match o.get() {
            Use::Value(v) => {
                let owner = self.owner.get_mut(v.index()).ok_or("a value isn't in the table")?;
                let number = self.regions.last().map_or(0, |r| r.number);
                match *owner {
                    NOT_YET => return Err(format!("the value of operation {} is used before it is made, or it makes none", v.0)),
                    USED => return Err(format!("the value of operation {} is used twice", v.0)),
                    n if n != number => return Err(format!("the value of operation {} is used in another region", v.0)),
                    _ => *owner = USED,
                }
                self.region().pending -= 1;
            }
            Use::Copy(l) => self.read(l)?,
            Use::Move(l) => {
                self.read(l)?;
                self.holds.set(l, false);
            }
            Use::Const(c) => {
                ensure!(
                    c.index() < self.body.consts.len() && c.index() <= self.next.constant,
                    "a constant isn't in the table, or not the next"
                );
                self.next.constant += usize::from(c.index() == self.next.constant);
            }
        }
        self.body.operand_ty(o).ok_or_else(|| "an operand has no type".into())
    }

    fn expect(&mut self, o: Operand, want: Ty) -> Check {
        let found = self.operand(o)?;
        self.same(found, want)
    }

    fn same(&self, found: Ty, want: Ty) -> Check {
        ensure!(found == want, "{} where {} is needed", self.show(found), self.show(want));
        Ok(())
    }

    fn show(&self, ty: Ty) -> String {
        super::print::type_name(self.body, ty, &|d| format!("d{}", d.0))
    }

    fn args(&mut self, first: ArgsId, want: &[Ty]) -> Check {
        ensure!(first.0 as usize == self.next.arg, "the arguments aren't the next ones");
        let args = self.body.args(first, want.len()).ok_or("there are too few arguments")?;
        self.next.arg += args.len();
        args.iter().zip(want).try_for_each(|(&a, &want)| self.expect(a, want))
    }

    /// A place, whose path is followed. `whole` says whether it may be a local with no path, which isn't read.
    fn place(&mut self, id: PlaceId, whole: bool) -> Check<PlaceInfo> {
        ensure!(id.index() == self.next.place, "a place isn't the next one");
        self.next.place += 1;
        let place = *self.body.places.get(id.index()).ok_or("a place isn't in the table")?;
        ensure!(place.steps.start as usize == self.next.step, "a place's steps aren't the next ones");
        let steps = self.body.steps(place).ok_or("a place's steps aren't in the table")?;
        self.next.step += steps.len();
        ensure!(whole || !steps.is_empty(), "a whole local is no part of one");
        if !steps.is_empty() {
            self.read(place.local)?;
        }
        for &s in steps {
            if let Step::Index(i) = s {
                self.expect(i, Ty::U64)?;
            }
        }
        self.body.place(id).ok_or_else(|| "a step doesn't fit what it is taken from".into())
    }

    /// A place that is read.
    fn source(&mut self, id: PlaceId) -> Check<PlaceInfo> {
        let info = self.place(id, true)?;
        let place = self.body.places[id.index()];
        if place.steps.len == 0 {
            self.read(place.local)?;
        }
        Ok(info)
    }

    fn target(&mut self, id: PlaceId, whole: bool) -> Check<Ty> {
        let info = self.place(id, whole)?;
        ensure!(info.mutable, "a place behind a `&` is written to");
        Ok(info.ty)
    }

    // Operations.

    fn op(&mut self, id: InstId, op: Op) -> Check {
        if let Some(Handler { exit, of, .. }) = self.handlers {
            ensure!(matches!(op, Op::OnExit { exit: e, .. } if e == exit), "exit {exit} of {of} isn't handled after the call");
        } else {
            ensure!(!matches!(op, Op::OnExit { .. }), "no call is before this");
        }
        ensure!(self.reachable || matches!(op, Op::Else { .. } | Op::End { .. }), "this is never reached");
        let value = self.effect(id, op)?;
        if let Some(ty) = value {
            self.uses(ty)?;
            ensure!(is_value(&self.body.types, ty), "{} is no type of a value", self.show(ty));
            self.owner[id.index()] = self.regions.last().map_or(0, |r| r.number);
            self.region().pending += 1;
        }
        Ok(())
    }

    /// Checks one operation, and gives the type of its value.
    fn effect(&mut self, id: InstId, op: Op) -> Check<Option<Ty>> {
        let types = &self.body.types;
        match op {
            Op::Live(l) => {
                ensure!(l.index() == self.next.local && l.index() < self.locals.len(), "_{} isn't the next local", l.0);
                ensure!(
                    self.body.locals[l.index()].node == self.body.insts[id.index()].node,
                    "_{} comes from another node than its beginning",
                    l.0
                );
                self.next.local += 1;
                self.locals[l.index()] = Storage::Live(self.calls);
                self.live.push(l);
            }
            Op::Dead(l) => {
                let floor = self.region().live;
                ensure!(self.live.len() > floor && self.live.last() == Some(&l), "_{} isn't the last local begun in this region", l.0);
                self.holds.set(l, false);
                self.close_locals(self.live.len() - 1)?;
            }
            Op::Set { to, value } => {
                let ty = self.operand(value)?;
                let want = self.write(to)?;
                self.same(ty, want)?;
            }
            Op::Load { ty, from } => {
                let found = self.source(from)?.ty;
                self.same(found, ty)?;
                return Ok(Some(ty));
            }
            Op::Store { to, value } => {
                let want = self.target(to, false)?;
                self.expect(value, want)?;
            }
            Op::Copy { to, from } => self.copy(to, from)?,
            Op::Make { to, parts } => {
                let ty = self.body.local_ty(to).ok_or("a local isn't in the table")?;
                match types.kind(ty) {
                    TypeKind::Struct(def) => self.args(parts, self.body.fields(def).unwrap_or_default())?,
                    TypeKind::Array { elem, len } => {
                        // As many as there are is checked before a list that long is made.
                        let len = usize::try_from(len).ok().filter(|&n| part(&self.body.args, parts.0, n).is_some());
                        self.args(parts, &vec![elem; len.ok_or("there are too few elements")?])?;
                    }
                    _ => return Err("only a struct or an array is made of parts".into()),
                }
                self.write(to)?;
            }
            Op::Fill { to, value } => {
                let ty = self.body.local_ty(to).ok_or("a local isn't in the table")?;
                let TypeKind::Array { elem, .. } = types.kind(ty) else { return Err("only an array is filled".into()) };
                self.expect(value, elem)?;
                self.write(to)?;
            }
            Op::Ref { ty, place } => {
                let info = self.source(place)?;
                let TypeKind::Ref { space, mutable, to } = types.kind(ty) else { return Err("a reference has another type".into()) };
                self.same(info.ty, to)?;
                ensure!(space == info.space, "a reference is to another address space");
                ensure!(info.mutable || !mutable, "a `&mut` into what is behind a `&`");
                if !info.indirect {
                    self.addressed[self.body.places[place.index()].local.index()] = true;
                }
                return Ok(Some(ty));
            }
            Op::Coerce { ty, value } => {
                let from = self.operand(value)?;
                let (TypeKind::Ref { space: s, mutable: m, to: a }, TypeKind::Ref { space: t, mutable: n, to: b }) =
                    (types.kind(from), types.kind(ty))
                else {
                    return Err("only a reference is coerced".into());
                };
                let sliced =
                    matches!((types.kind(a), types.kind(b)), (TypeKind::Array { elem: x, .. }, TypeKind::Slice { elem: y }) if x == y);
                ensure!(s == t && (m || !n) && (a == b || sliced) && from != ty, "{} doesn't become {}", self.show(from), self.show(ty));
                return Ok(Some(ty));
            }
            Op::Len { of } => {
                let ty = self.operand(of)?;
                let ok = ty == Ty::STR || matches!(types.kind(ty), TypeKind::Ref { to, .. } if is_slice(types, to));
                ensure!(ok, "{} has no length", self.show(ty));
                return Ok(Some(Ty::U64));
            }
            Op::Discard { value } => {
                ensure!(matches!(value.get(), Use::Value(_)), "only a value is discarded");
                self.operand(value)?;
            }
            Op::Call { .. } | Op::CallInto { .. } | Op::CallBuiltin { .. } => return self.call(op),
            Op::Bounds { .. } | Op::Binary { .. } | Op::Compare { .. } | Op::Neg { .. } | Op::Not { .. } | Op::Convert { .. } => {
                return self.arithmetic(op).map(Some);
            }
            _ => self.control(id, op)?,
        }
        Ok(None)
    }

    fn copy(&mut self, to: PlaceId, from: PlaceId) -> Check {
        let want = self.target(to, true)?;
        let found = self.source(from)?.ty;
        self.same(found, want)?;
        ensure!(self.sized(want) && !is_value(&self.body.types, want), "only what is no value is copied from place to place");
        let [t, f] = [to, from].map(|p| self.body.places[p.index()]);
        ensure!(t.steps.len + f.steps.len > 0, "a whole local is set, not copied");
        if t.steps.len == 0 {
            self.write(t.local)?;
        }
        Ok(())
    }

    fn arithmetic(&mut self, op: Op) -> Check<Ty> {
        let types = &self.body.types;
        let int = |ty: Ty| is_int(types, ty);
        let one_int = |ty: Ty| matches!(types.kind(ty), TypeKind::Scalar(s) if s.kind != ScalarKind::Bool && s.lanes == 1);
        let lanes = |ty: Ty| if let TypeKind::Scalar(s) = types.kind(ty) { s.lanes } else { 0 };
        Ok(match op {
            Op::Bounds { index, len } => {
                let ty = self.operand(index)?;
                ensure!(one_int(ty), "an index is no integer");
                self.expect(len, Ty::U64)?;
                Ty::U64
            }
            Op::Binary { op, overflow, ty, left, right } => {
                self.expect(left, ty)?;
                let r = self.operand(right)?;
                if op.is_shift() {
                    ensure!(int(r) && lanes(r) == lanes(ty), "a shift's amount is no integer");
                } else {
                    self.same(r, ty)?;
                }
                let bits = matches!(op, BinOp::And | BinOp::Or | BinOp::Xor);
                ensure!(int(ty) || (bits && ty == Ty::BOOL), "`{}` of {}", op.name(), self.show(ty));
                ensure!(op.can_overflow() || overflow == Overflow::Wraps, "`{}` can't overflow", op.name());
                ty
            }
            Op::Compare { op, ty, left, right } => {
                self.expect(left, ty)?;
                self.expect(right, ty)?;
                let ok = one_int(ty) || (ty == Ty::BOOL && matches!(op, CmpOp::Eq | CmpOp::Ne));
                ensure!(ok, "`{}` of {}", op.name(), self.show(ty));
                Ty::BOOL
            }
            Op::Neg { ty, of, .. } => {
                self.expect(of, ty)?;
                ensure!(int(ty), "`neg` of {}", self.show(ty));
                ty
            }
            Op::Not { ty, of } => {
                self.expect(of, ty)?;
                ensure!(int(ty) || ty == Ty::BOOL, "`not` of {}", self.show(ty));
                ty
            }
            Op::Convert { ty, of, .. } => {
                let from = self.operand(of)?;
                ensure!(
                    int(from) && int(ty) && lanes(from) == lanes(ty) && from != ty,
                    "{} doesn't convert to {}",
                    self.show(from),
                    self.show(ty)
                );
                ty
            }
            _ => return Err("this is no arithmetic".into()),
        })
    }

    fn call(&mut self, op: Op) -> Check<Option<Ty>> {
        let types = &self.body.types;
        let (callee, args, to) = match op {
            Op::Call { callee, args } => (callee, args, None),
            Op::CallInto { callee, args, to } => (callee, args, Some(to)),
            Op::CallBuiltin { which, ty, args } => {
                let found = self.body.args(args, which.arity()).and_then(|a| self.body.operand_ty(*a.first()?)).unwrap_or(Ty::ERROR);
                let (param, ok) = match which {
                    Builtin::Print => (Ty::STR, ty == Ty::UNIT),
                    Builtin::PrintI64 => (Ty::I64, ty == Ty::UNIT),
                    Builtin::AllocArray => {
                        let len = matches!(types.kind(found), TypeKind::Scalar(Scalar { kind, lanes: 1, .. }) if kind != ScalarKind::Bool);
                        let slice =
                            matches!(types.kind(ty), TypeKind::Ref { mutable: true, to, .. } if types.has(ty) && is_slice(types, to));
                        (if len { found } else { Ty::U64 }, slice)
                    }
                };
                self.args(args, &[param])?;
                ensure!(ok, "`{}` doesn't give this type", which.name());
                self.calls += 1;
                return Ok(Some(ty).filter(|&t| t != Ty::UNIT));
            }
            _ => return Err("this is no call".into()),
        };
        self.callee(callee)?;
        let c = self.body.callees[callee.index()];
        self.args(args, self.body.ty_list(c.params).unwrap_or_default())?;
        self.calls += 1;
        self.handlers = (c.exits > 0).then_some(Handler { exit: 1, of: c.exits, to });
        let value = is_value(types, c.ret);
        let Some(to) = to else {
            ensure!(value || c.ret == Ty::UNIT, "a call's result is no value and goes nowhere");
            return Ok(value.then_some(c.ret));
        };
        ensure!(!value && c.ret != Ty::UNIT, "a call into a local returns a value or nothing");
        let want = self.write(to)?;
        self.same(c.ret, want)?;
        if c.exits > 0 {
            // It holds nothing in the regions that handle an exit; after them it does.
            self.holds.set(to, false);
        }
        Ok(None)
    }

    fn callee(&mut self, id: CalleeId) -> Check {
        ensure!(id.index() < self.body.callees.len() && id.index() <= self.next.callee, "a callee isn't in the table, or not the next");
        self.next.callee += usize::from(id.index() == self.next.callee);
        Ok(())
    }

    // Regions.

    fn control(&mut self, id: InstId, op: Op) -> Check {
        match op {
            Op::If { cond, .. } => {
                self.expect(cond, Ty::BOOL)?;
                self.open(id, Kind::Then);
            }
            Op::Loop { .. } => {
                self.open(id, Kind::Loop);
                // From here on, what held before is only what held at the start of this turn.
                for (yes, before) in self.holds.yes.iter_mut().zip(&mut self.holds.if_before) {
                    *before |= std::mem::take(yes);
                }
            }
            Op::OnExit { .. } => {
                let handles = self.handlers.take();
                self.open(id, Kind::OnExit);
                self.flow(id)?.handles = handles;
            }
            Op::Else { of } => {
                ensure!(matches!(self.body.op(of), Some(Op::If { other, .. }) if other == id), "an `if` has its `else` elsewhere");
                self.close(of, Kind::Then)?;
                let before = self.loops.last().map(|f| f.before.clone()).ok_or("no `if` is open")?;
                if self.reachable {
                    let way = std::mem::replace(&mut self.holds, before);
                    self.flow(of)?.to_end = Some(way);
                } else {
                    self.holds = before;
                }
                self.reachable = true;
                self.push_region(of, Kind::Else);
            }
            Op::End { of } => self.end(id, of)?,
            Op::Break { of } => {
                self.way(of, true)?;
                self.reachable = false;
            }
            Op::BreakUnless { cond, of } => {
                self.expect(cond, Ty::BOOL)?;
                self.way(of, true)?;
            }
            Op::Continue { of } => {
                self.way(of, false)?;
                self.reachable = false;
            }
            Op::Return { value } => {
                match value {
                    Some(v) => self.expect(v, self.body.ret)?,
                    None => ensure!(self.body.ret == Ty::UNIT, "a `return` without the function's value"),
                }
                self.reachable = false;
            }
            Op::Exit { exit } => {
                ensure!((1..=self.body.exits).contains(&exit), "the function has no exit {exit}");
                self.reachable = false;
            }
            _ => return Err("this isn't about control".into()),
        }
        Ok(())
    }

    fn push_region(&mut self, opener: InstId, kind: Kind) {
        self.numbered += 1;
        self.regions.push(Region { opener: Some(opener), kind, number: self.numbered, live: self.live.len(), pending: 0 });
    }

    fn open(&mut self, opener: InstId, kind: Kind) {
        self.push_region(opener, kind);
        let needs = if kind == Kind::Loop { vec![0; self.holds.yes.len().max(1)] } else { Vec::new() };
        self.loops.push(Flow { opener, before: self.holds.clone(), needs, to_end: None, to_start: None, out: Vec::new(), handles: None });
    }

    fn flow(&mut self, opener: InstId) -> Check<&mut Flow> {
        self.loops.last_mut().filter(|f| f.opener == opener).ok_or_else(|| "the regions don't nest".into())
    }

    /// A way out of the innermost region to the end of a loop, or back to its start.
    fn way(&mut self, of: InstId, out: bool) -> Check {
        ensure!(self.regions.iter().any(|r| r.kind == Kind::Loop && r.opener == Some(of)), "operation {} opened no loop around this", of.0);
        let way = self.holds.clone();
        let turn = self.innermost_loop().ok_or("no loop is open")?;
        turn.leave(of, out, way);
        Ok(())
    }

    /// Closes the innermost region.
    fn close(&mut self, of: InstId, kind: Kind) -> Check {
        let r = self.regions.last().ok_or("no region is open")?;
        ensure!(r.opener == Some(of) && r.kind == kind, "this closes another region than the innermost");
        let live = r.live;
        if self.reachable {
            ensure!(r.pending == 0, "a value is never used");
            ensure!(self.live.len() == live, "a local is live at the end of its region");
        }
        for &l in &self.live[live..] {
            self.holds.set(l, false);
        }
        self.close_locals(live)?;
        self.regions.pop();
        Ok(())
    }

    fn end(&mut self, id: InstId, of: InstId) -> Check {
        let kind = self.regions.last().map_or(Kind::Body, |r| r.kind);
        let ends = match self.body.op(of) {
            Some(Op::If { other, end, .. }) => end == id && (kind == Kind::Else) == (other != end),
            Some(Op::Loop { end } | Op::OnExit { end, .. }) => end == id,
            _ => false,
        };
        ensure!(ends, "operation {} ends elsewhere", of.0);
        self.close(of, kind)?;
        let reached = self.reachable;
        let holds = self.holds.clone();
        let mut f = self.loops.pop().filter(|f| f.opener == of).ok_or("the regions don't nest")?;
        match kind {
            Kind::Then | Kind::Else => {
                if reached {
                    join(&mut f.to_end, holds);
                }
                if kind == Kind::Then {
                    join(&mut f.to_end, f.before);
                }
                self.reachable = f.to_end.is_some();
                if let Some(way) = f.to_end {
                    self.holds = way;
                }
            }
            Kind::OnExit => {
                ensure!(!reached, "the end of what handles an exit is reached");
                self.holds = f.before;
                self.reachable = true;
                // Then comes the next exit, or the call has its result.
                match f.handles.ok_or("no call is before this")? {
                    h if h.exit < h.of => self.handlers = Some(Handler { exit: h.exit + 1, ..h }),
                    Handler { to: Some(to), .. } => self.holds.set(to, true),
                    _ => {}
                }
            }
            Kind::Loop => {
                if reached {
                    join(&mut f.to_start, holds);
                }
                self.end_loop(f)?;
            }
            Kind::Body => return Err("no region is open".into()),
        }
        Ok(())
    }

    /// Turns what is known from the inside of a loop into what it means around it.
    fn end_loop(&mut self, f: Flow) -> Check {
        let words = self.holds.yes.len();
        // What a turn may leave empty holds nothing at the start of the next.
        let kept: Vec<u64> = match &f.to_start {
            Some(h) => (0..words).map(|i| h.yes[i] | h.if_before[i]).collect(),
            None => vec![u64::MAX; words],
        };
        for i in 0..words {
            let lost = f.needs[i] & !kept[i];
            ensure!(
                lost == 0,
                "_{} is read in a turn of a loop after another may have left it with nothing",
                i * 64 + lost.trailing_zeros() as usize
            );
        }
        let around = |inside: Holds| Holds {
            yes: (0..words).map(|i| inside.yes[i] | (inside.if_before[i] & kept[i] & f.before.yes[i])).collect(),
            if_before: (0..words).map(|i| inside.if_before[i] & kept[i] & f.before.if_before[i]).collect(),
        };
        if let Some(turn) = self.innermost_loop() {
            for i in 0..words {
                turn.needs[i] |= f.needs[i] & f.before.if_before[i];
            }
            for (of, out, way) in f.out {
                turn.leave(of, out, around(way));
            }
        }
        self.reachable = f.to_end.is_some();
        if let Some(way) = f.to_end {
            self.holds = around(way);
        }
        Ok(())
    }
}

impl Flow {
    /// Adds a way from inside this loop to the end or the start of a loop, this one or one around it.
    fn leave(&mut self, of: InstId, out: bool, way: Holds) {
        if of == self.opener {
            join(if out { &mut self.to_end } else { &mut self.to_start }, way);
        } else if let Some((.., at)) = self.out.iter_mut().find(|(o, w, _)| (*o, *w) == (of, out)) {
            at.meet(&way);
        } else {
            self.out.push((of, out, way));
        }
    }
}

/// A scalar or vector that the back ends and the interpreter are written for.
fn known(s: Scalar) -> bool {
    let bits = match s.kind {
        ScalarKind::Bool => s.bits == 1 && s.lanes == 1,
        ScalarKind::Signed | ScalarKind::Unsigned => matches!(s.bits, 8 | 16 | 32 | 64),
    };
    bits && s.lanes.is_power_of_two() && u32::from(s.bits) * u32::from(s.lanes) <= 128
}
