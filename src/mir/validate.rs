//! Whether a [`Body`] keeps the rules of docs/mir.md. One forward pass, which refuses anything else and panics
//! on nothing, so bytes from a shared cache can go through it. It runs in every test, and in debug builds on
//! every body the builder makes.
#![expect(clippy::many_single_char_names, reason = "two types that are compared, part by part")]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use super::{
    ArgsId, BinOp, Body, Builtin, Called, CalleeId, CmpOp, Extent, InstId, Instance, List, LocalId, MAX_TYPE_DEPTH, MAX_TYPE_PARAMS, Op,
    Operand, Overflow, PlaceId, PlaceInfo, Step, Use, can_be_given, extent, index, is_int, is_slice, is_storable, is_value, part,
};
use crate::check::{Marks, Scalar, ScalarKind, Ty, TypeData, TypeKind};
use crate::query::DefId;

/// What each open region remembers of the locals that were live when it began, all of them together, in words of
/// 64 bits: 32 MB. Regions may nest as deep as an `else if` chain is long, and that needs a word or two for each.
/// Only many thousand locals under as many regions reach this.
const MAX_HELD: usize = 1 << 22;

/// The same, but all that is ever written, so that a long body with many live locals ends too: 4 GB.
const MAX_WORK: usize = 1 << 29;

const TOO_DEEP: &str = "too many locals are live in regions nested too deep";
const TOO_LONG: &str = "too many locals are live in too many regions";

/// What is wrong with a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
    /// The operation; `None` for something in a table.
    pub at: Option<InstId>,
    pub why: String,
}

impl Invalid {
    /// Whether nothing is known to be wrong, but the body is too large to check.
    pub fn is_limit(&self) -> bool {
        self.why == TOO_DEEP || self.why == TOO_LONG
    }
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
        holds: Holds::default(),
        loops: Vec::new(),
        turns: Vec::new(),
        held: 0,
        work: 0,
        structs: HashMap::new(),
        regions: vec![Region { opener: None, kind: Kind::Body, number: 0, live: body.params as usize, pending: 0 }],
        numbered: 0,
        reachable: true,
        calls: 0,
        addressed: vec![false; body.locals.len()],
        next: Next::default(),
        handlers: None,
        used: vec![false; body.types.made().len()],
        used_args: vec![false; body.types.arg_lists().len()],
        given: HashMap::new(),
    };
    c.tables().map_err(table)?;
    for (i, inst) in body.insts.iter().enumerate() {
        let id = InstId(index(i));
        c.op(id, inst.op).map_err(|why| Invalid { at: Some(id), why })?;
    }
    c.finish().map_err(table)
}

/// Checks that a set of functions agrees on how they call each other. `of` gives a function's, if it is one of them, with
/// its type parameters if it has any: what is called has to be that with the types that it is given.
pub fn validate_calls<'b>(body: &'b Body, of: &dyn Fn(DefId) -> Option<&'b Body>) -> Result<(), Invalid> {
    for (i, c) in body.callees.iter().enumerate() {
        let Called::Fn(Instance { def, args }) = c.of;
        let Some(callee) = of(def) else { continue };
        let given = body.types.args(args);
        let same_types = |x: &[Ty], y: &[Ty]| x.len() == y.len() && x.iter().zip(y).all(|(&x, &y)| same_type(body, x, callee, y, given));
        // Of two structs that are one once the types are filled in, either will do.
        let same_struct = |x: Instance, y: Instance| x.def == y.def && same_types(body.types.args(x.args), callee.types.args(y.args));
        let types = |b: &Body, l: List| b.ty_list(l).unwrap_or_default().to_vec();
        let params: Vec<Ty> = callee.locals.iter().take(callee.params as usize).map(|l| l.ty).collect();
        let mut structs = body.structs.iter().filter_map(|s| Some((s, callee.structs.iter().find(|t| same_struct(s.of, t.of))?)));
        let same = given.len() == callee.type_params as usize
            && same_types(&types(body, c.params), &params)
            && same_type(body, c.ret, callee, callee.ret, given)
            && same_types(&types(body, c.exits), &types(callee, callee.exits))
            && structs.all(|(s, t)| same_types(&types(body, s.fields), &types(callee, t.fields)));
        if !same {
            let calls = |op: Op| matches!(op, Op::Call { callee, .. } | Op::CallInto { callee, .. } if callee.index() == i);
            let at = body.insts.iter().position(|i| calls(i.op)).map(|i| InstId(index(i)));
            return Err(Invalid { at, why: format!("definition {} is called as something it isn't", def.0) });
        }
    }
    Ok(())
}

/// Whether a type of one body is one of another whose type parameters are `given`, types of the first; a struct by its
/// definition and what that is given. Both are valid, so this ends.
fn same_type(a: &Body, x: Ty, b: &Body, y: Ty, given: &[Ty]) -> bool {
    let same_type = |a, x, b, y| same_type(a, x, b, y, given);
    let (tx, ty) = (a.types.get(x), b.types.get(y));
    if let TypeKind::Param(n) = ty.kind {
        return given.get(n as usize) == Some(&x);
    }
    tx.marks == ty.marks
        && match (tx.kind, ty.kind) {
            (TypeKind::Array { elem: x, len: m }, TypeKind::Array { elem: y, len: n }) => m == n && same_type(a, x, b, y),
            (TypeKind::Slice { elem: x }, TypeKind::Slice { elem: y }) => same_type(a, x, b, y),
            (TypeKind::Ref { space: s, mutable: m, to: x }, TypeKind::Ref { space: t, mutable: n, to: y }) => {
                s == t && m == n && same_type(a, x, b, y)
            }
            (TypeKind::Struct(x), TypeKind::Struct(y)) => {
                let (left, right) = (a.types.args(x.args), b.types.args(y.args));
                x.def == y.def && left.len() == right.len() && left.iter().zip(right).all(|(&x, &y)| same_type(a, x, b, y))
            }
            (x, y) => x == y,
        }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Storage {
    NotYet,
    Live {
        /// Since when, in calls.
        since: u32,
        /// Its place among those that are live, which is its bit in [`Holds`].
        at: usize,
    },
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

/// Which of the live locals hold something, a bit for each in the order they began, as far as the innermost loop is
/// concerned: certainly, or exactly if they do at the start of each of its turns. In neither, a local may hold nothing.
#[derive(Clone, Debug, Default)]
struct Holds {
    yes: Vec<u64>,
    if_before: Vec<u64>,
}

impl Holds {
    fn set(&mut self, at: usize, holds: bool) {
        let (word, bit) = (at / 64, 1 << (at % 64));
        if self.yes.len() <= word {
            self.yes.resize(word + 1, 0);
            self.if_before.resize(word + 1, 0);
        }
        self.if_before[word] &= !bit;
        if holds {
            self.yes[word] |= bit;
        } else {
            self.yes[word] &= !bit;
        }
    }

    /// What it says of the first `live` locals.
    fn of_first(&self, live: usize) -> Holds {
        let first = |all: &[u64]| {
            let mut out = vec![0; live.div_ceil(64)];
            for (to, from) in out.iter_mut().zip(all) {
                *to = *from;
            }
            if let Some(last) = out.last_mut().filter(|_| !live.is_multiple_of(64)) {
                *last &= (1 << (live % 64)) - 1;
            }
            out
        };
        Holds { yes: first(&self.yes), if_before: first(&self.if_before) }
    }

    /// What holds whichever of the two ways was taken. Both are of the same locals.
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

/// An `if`, a loop or an exit, and the ways that lead to its end and, for a loop, back to its start. Each says only what
/// holds of the locals that were live when it began.
struct Flow {
    opener: InstId,
    live: usize,
    /// What held when it began, seen from around it. An `if` needs it no more after its `else`.
    before: Holds,
    /// Of a loop: the locals it reads that must hold something at the start of every turn.
    needs: Vec<u64>,
    to_end: Option<Holds>,
    to_start: Option<Holds>,
    /// Of a loop: ways to loops around it, to the end or to the start, as seen from it.
    out: BTreeMap<(InstId, bool), Holds>,
    handles: Option<Handler>,
    /// Its part of [`Checker::held`].
    held: usize,
}

/// One of the regions that follow a call with exits.
#[derive(Clone, Copy)]
struct Handler {
    exit: u16,
    /// Those of the callee.
    exits: List,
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
    /// Which of them are loops.
    turns: Vec<usize>,
    /// The words of all [`Holds`] in `loops`, at the most, and of all that there ever were.
    held: usize,
    work: usize,
    /// The place of each struct in its table.
    structs: HashMap<Instance, usize>,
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
    /// Of what definitions are given.
    used_args: Vec<bool>,
    /// How many types each definition is given, if any is given some.
    given: HashMap<DefId, usize>,
}

impl<'b> Checker<'b> {
    fn tables(&mut self) -> Check {
        let b = self.body;
        ensure!(b.type_params as usize <= MAX_TYPE_PARAMS, "there are more than {MAX_TYPE_PARAMS} type parameters");
        // Then two instances are the same if they are equal.
        ensure!(distinct(b.types.arg_lists().iter()), "types that a definition is given are in the table twice");
        ensure!(distinct(b.types.made().iter()), "a type is in the table twice");
        for (i, s) in b.structs.iter().enumerate() {
            self.instance(s.of)?;
            ensure!(self.structs.insert(s.of, i).is_none(), "a struct is in the table twice");
        }
        let mut extents: Vec<Extent> = Vec::with_capacity(b.types.made().len());
        for t in b.types.made() {
            let inner = |ty: Ty| match ty.made_index() {
                Some(j) if j >= extents.len() => Err("a type is made of one that comes after it"),
                _ => Ok(()),
            };
            self.type_made(*t, inner)?;
            let extent = extent(&b.types, &extents, t.kind).ok_or("a type isn't in the table")?;
            ensure!(extent.depth <= MAX_TYPE_DEPTH, "a type nests more than {MAX_TYPE_DEPTH} deep");
            extents.push(extent);
        }

        // Every list of types belongs to one entry. The fields come after those of the structs they hold.
        let of_callees = b.callees.iter().flat_map(|c| [c.params, c.exits]);
        let mut lists: Vec<List> = b.structs.iter().map(|s| s.fields).chain(of_callees).chain([b.exits]).collect();
        lists.sort_unstable_by_key(|l| (l.start, l.len));
        let mut end = 0;
        for l in lists {
            ensure!(l.len > 0 || l.start == 0, "an empty list doesn't start at 0");
            if l.len == 0 {
                continue;
            }
            ensure!(l.start == end, "the lists of types overlap or leave some out");
            end = l.start.checked_add(l.len).ok_or("a list of types is too long")?;
        }
        ensure!(end as usize == b.tys.len(), "the lists of types leave some out");
        for (i, s) in b.structs.iter().enumerate() {
            for &f in b.ty_list(s.fields).unwrap_or_default() {
                self.uses(f)?;
                ensure!(self.storable(f), "a field can't be stored");
                let mut of = f;
                while let TypeKind::Array { elem, .. } = b.types.kind(of) {
                    of = elem;
                }
                if let TypeKind::Struct(of) = b.types.kind(of) {
                    ensure!(self.structs.get(&of).is_some_and(|&j| j < i), "a struct comes before one it holds");
                }
            }
        }
        ensure!(distinct(b.callees.iter().map(|c| c.of)), "a callee is in the table twice");
        for c in &b.callees {
            let Called::Fn(of) = c.of;
            self.instance(of)?;
            for &p in b.ty_list(c.params).unwrap_or_default() {
                self.uses(p)?;
                ensure!(self.sized(p), "a parameter has no size");
            }
            self.uses(c.ret)?;
            ensure!(c.ret == Ty::UNIT || self.sized(c.ret), "a call returns what has no size");
            self.exits(c.exits)?;
        }
        self.exits(b.exits)?;

        self.uses(b.ret)?;
        ensure!(b.ret == Ty::UNIT || self.sized(b.ret), "the function returns what has no size");
        for l in &b.locals {
            self.uses(l.ty)?;
            ensure!(self.sized(l.ty), "a local has no size");
        }
        ensure!(b.params as usize <= b.locals.len(), "there are more parameters than locals");
        for p in 0..b.params {
            self.begin(LocalId(p), true);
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

    /// What a type is made of, of which `before` says whether each comes before it.
    fn type_made(&self, t: TypeData, before: impl Fn(Ty) -> Result<(), &'static str>) -> Check {
        match t.kind {
            TypeKind::Array { elem, .. } | TypeKind::Slice { elem } => {
                before(elem)?;
                ensure!(self.storable(elem), "an element can't be stored");
            }
            TypeKind::Ref { to, .. } => {
                before(to)?;
                ensure!(self.sized(to) || is_slice(&self.body.types, to), "a reference to what has no size");
            }
            TypeKind::Struct(of) => {
                ensure!(self.structs.contains_key(&of), "a struct isn't in the table");
                self.body.types.args(of.args).iter().try_for_each(|&ty| before(ty))?;
            }
            TypeKind::Scalar(s) => ensure!(known(s), "a scalar of {} bits and {} lanes", s.bits, s.lanes),
            TypeKind::Param(n) => {
                ensure!(n < self.body.type_params, "the function has no type parameter {n}");
                ensure!(t.marks == Marks::default(), "a type parameter has marks");
            }
            TypeKind::Error | TypeKind::Never | TypeKind::Unit | TypeKind::Str => return Err("a built-in type is in the table".into()),
        }
        Ok(())
    }

    /// A definition with what it is given.
    fn instance(&mut self, of: Instance) -> Check {
        let types = &self.body.types;
        if types.arg_lists().is_empty() && of.args.is_none() {
            return Ok(());
        }
        let len = types.args(of.args).len();
        ensure!(*self.given.entry(of.def).or_insert(len) == len, "a definition is given another number of types");
        let Some(i) = of.args.index() else { return Ok(()) };
        let args = types.arg_lists().get(i).ok_or("what a definition is given isn't in the table")?;
        ensure!(!args.is_empty() && args.len() <= MAX_TYPE_PARAMS, "a definition is given no types, or too many");
        ensure!(args.iter().all(|&ty| self.storable(ty)), "a definition is given a type that can't be stored");
        ensure!(can_be_given(types, args).is_some(), "what a definition is given nests too deep or names too many types");
        self.used_args[i] = true;
        args.iter().try_for_each(|&ty| self.uses(ty))
    }

    /// What the ways to leave a function carry.
    fn exits(&mut self, exits: List) -> Check {
        ensure!(u16::try_from(exits.len).is_ok(), "there are too many exits");
        for &ty in self.body.ty_list(exits).unwrap_or_default() {
            self.uses(ty)?;
            ensure!(ty == Ty::UNIT || self.sized(ty), "an exit carries what has no size");
        }
        Ok(())
    }

    /// The types of a struct's fields: [`Body::fields`], in the same time however many structs there are.
    fn fields(&self, ty: Ty) -> Option<&'b [Ty]> {
        let TypeKind::Struct(of) = self.body.types.kind(ty) else { return None };
        self.body.ty_list(self.body.structs[*self.structs.get(&of)?].fields)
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
        is_storable(&self.body.types, ty)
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
        for t in b.types.made() {
            if let TypeKind::Struct(of) = t.kind {
                self.structs.remove(&of);
            }
        }
        ensure!(self.structs.is_empty(), "a struct is never used");
        ensure!(self.used_args.iter().all(|&u| u), "what a definition is given is never used");
        Ok(())
    }

    /// Begins a local.
    fn begin(&mut self, l: LocalId, holds: bool) {
        let at = self.live.len();
        self.locals[l.index()] = Storage::Live { since: self.calls, at };
        self.live.push(l);
        self.holds.set(at, holds);
    }

    /// Begins the local that an operation says it does.
    fn next_local(&mut self, id: InstId, l: LocalId, holds: bool) -> Check {
        ensure!(l.index() == self.next.local && l.index() < self.locals.len(), "_{} isn't the next local", l.0);
        ensure!(
            self.body.locals[l.index()].node == self.body.insts[id.index()].node,
            "_{} comes from another node than its beginning",
            l.0
        );
        self.next.local += 1;
        self.begin(l, holds);
        Ok(())
    }

    /// Ends the locals but for the first `keep`, and checks what is said of each.
    fn close_locals(&mut self, keep: usize) -> Check {
        while self.live.len() > keep {
            let Some(l) = self.live.pop() else { break };
            let (said, i) = (self.body.locals[l.index()], l.index());
            let Storage::Live { since, .. } = self.locals[i] else { return Err(format!("_{i} is not live")) };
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

    /// Where a live local's bit is.
    fn bit(&self, l: LocalId) -> Check<usize> {
        match self.locals.get(l.index()).ok_or("a local isn't in the table")? {
            Storage::Live { at, .. } => Ok(*at),
            _ => Err(format!("_{} is used outside its storage", l.0)),
        }
    }

    /// Uses a local's value.
    fn read(&mut self, l: LocalId) -> Check {
        let at = self.bit(l)?;
        let (word, bit) = (at / 64, 1 << (at % 64));
        if self.holds.yes[word] & bit == 0 {
            ensure!(self.holds.if_before[word] & bit != 0, "_{} is read and may hold nothing", l.0);
            // It was live when the loop began, or it couldn't depend on what held then.
            if let Some(needs) = self.turns.last().and_then(|&i| self.loops[i].needs.get_mut(word)) {
                *needs |= bit;
            }
        }
        Ok(())
    }

    /// Gives a whole local a value.
    fn write(&mut self, l: LocalId) -> Check<Ty> {
        let at = self.bit(l)?;
        self.holds.set(at, true);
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
                let at = self.bit(l)?;
                self.holds.set(at, false);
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
        super::print::type_name(&self.body.types, ty, &|d| format!("d{}", d.0))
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
        let mut at = self.body.start(place.local).ok_or("a local isn't in the table")?;
        for &s in steps {
            if let Step::Index(i) = s {
                self.expect(i, Ty::U64)?;
                if let (Use::Const(c), TypeKind::Array { len, .. }) = (i.get(), self.body.types.kind(at.ty)) {
                    let i = self.body.consts[c.index()].bits;
                    ensure!(i < len, "element {i} of an array of {len}");
                }
            }
            at = self.body.step(at, s, |ty| self.fields(ty)).ok_or("a step doesn't fit what it is taken from")?;
        }
        Ok(at)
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
        if let Some(Handler { exit, exits, .. }) = self.handlers {
            let of = exits.len;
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
                self.next_local(id, l, false)?;
            }
            Op::Dead(l) => {
                let floor = self.region().live;
                ensure!(self.live.len() > floor && self.live.last() == Some(&l), "_{} isn't the last local begun in this region", l.0);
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
                    TypeKind::Struct(_) => self.args(parts, self.fields(ty).unwrap_or_default())?,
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
        ensure!(self.storable(want), "only what can be stored is copied from place to place");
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
                    Builtin::Debug => {
                        let shows = [Ty::I64, Ty::U64, Ty::BOOL, Ty::STR].contains(&found);
                        (if shows { found } else { Ty::I64 }, ty == Ty::UNIT)
                    }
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
        self.handlers = (c.exits.len > 0).then_some(Handler { exit: 1, exits: c.exits, to });
        let value = is_value(types, c.ret);
        let Some(to) = to else {
            ensure!(value || c.ret == Ty::UNIT, "a call's result is no value and goes nowhere");
            return Ok(value.then_some(c.ret));
        };
        ensure!(self.storable(c.ret), "a call into a local returns what can't be stored, or nothing");
        let want = self.write(to)?;
        self.same(c.ret, want)?;
        if c.exits.len > 0 {
            // It holds nothing in the regions that handle an exit; after them it does.
            let at = self.bit(to)?;
            self.holds.set(at, false);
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
                self.open(id, Kind::Then)?;
            }
            Op::Loop { .. } => {
                self.open(id, Kind::Loop)?;
                // From here on, what held before is only what held at the start of this turn.
                for (yes, before) in self.holds.yes.iter_mut().zip(&mut self.holds.if_before) {
                    *before |= std::mem::take(yes);
                }
            }
            Op::OnExit { to, .. } => {
                let h = self.handlers.take().ok_or("no call is before this")?;
                self.open(id, Kind::OnExit)?;
                self.flow(id)?.handles = Some(h);
                match (self.body.exit_ty(h.exits, h.exit), to) {
                    (Some(Ty::UNIT), None) => {}
                    (Some(ty), Some(l)) if ty != Ty::UNIT => {
                        self.next_local(id, l, true)?;
                        self.same(ty, self.body.locals[l.index()].ty)?;
                    }
                    (_, None) => return Err(format!("what exit {} carries goes nowhere", h.exit)),
                    (_, Some(_)) => return Err(format!("exit {} carries nothing", h.exit)),
                }
            }
            Op::Else { of } => {
                ensure!(matches!(self.body.op(of), Some(Op::If { other, .. }) if other == id), "an `if` has its `else` elsewhere");
                self.close(of, Kind::Then)?;
                let reached = self.reachable;
                let f = self.loops.last_mut().filter(|f| f.opener == of).ok_or("no `if` is open")?;
                let way = std::mem::replace(&mut self.holds, std::mem::take(&mut f.before));
                f.to_end = reached.then(|| way.of_first(f.live));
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
            Op::Exit { exit, value } => {
                let ty = self.body.exit_ty(self.body.exits, exit).ok_or_else(|| format!("the function has no exit {exit}"))?;
                match value {
                    Some(v) if ty != Ty::UNIT => self.expect(v, ty)?,
                    Some(_) => return Err(format!("exit {exit} carries nothing")),
                    None => ensure!(ty == Ty::UNIT, "exit {exit} without the value it carries"),
                }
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

    fn open(&mut self, opener: InstId, kind: Kind) -> Check {
        self.push_region(opener, kind);
        let live = self.live.len();
        let needs = if kind == Kind::Loop { vec![0; live.div_ceil(64)] } else { Vec::new() };
        if kind == Kind::Loop {
            self.turns.push(self.loops.len());
        }
        let before = self.holds.of_first(live);
        let (to_end, to_start, out) = (None, None, BTreeMap::new());
        self.loops.push(Flow { opener, live, before, needs, to_end, to_start, out, handles: None, held: 0 });
        // `before`, `needs`, and a way to the end and to the start.
        self.hold(self.loops.len() - 1, live.div_ceil(64) * 7)
    }

    /// Pays for the words that an open region holds.
    fn hold(&mut self, flow: usize, words: usize) -> Check {
        self.loops[flow].held += words;
        self.held += words;
        self.work(words)?;
        ensure!(self.held <= MAX_HELD, "{TOO_DEEP}");
        Ok(())
    }

    fn work(&mut self, words: usize) -> Check {
        self.work += words;
        ensure!(self.work <= MAX_WORK, "{TOO_LONG}");
        Ok(())
    }

    fn flow(&mut self, opener: InstId) -> Check<&mut Flow> {
        self.loops.last_mut().filter(|f| f.opener == opener).ok_or_else(|| "the regions don't nest".into())
    }

    /// A way out of the innermost region to the end of a loop, or back to its start.
    fn way(&mut self, of: InstId, out: bool) -> Check {
        // Those around are in the order they began.
        let found = self.turns.binary_search_by_key(&of, |&i| self.loops[i].opener);
        let to = found.map_err(|_| format!("operation {} opened no loop around this", of.0))?;
        let way = self.holds.of_first(self.loops[self.turns[to]].live);
        self.leave(of, out, way)
    }

    /// Adds a way from inside the innermost loop to the end or the start of a loop, that one or one around it.
    fn leave(&mut self, of: InstId, out: bool, way: Holds) -> Check {
        let i = *self.turns.last().ok_or("no loop is open")?;
        let (f, words) = (&mut self.loops[i], way.yes.len() * 2);
        if of == f.opener {
            join(if out { &mut f.to_end } else { &mut f.to_start }, way);
        } else if let Some(at) = f.out.get_mut(&(of, out)) {
            at.meet(&way);
        } else {
            f.out.insert((of, out), way);
            // With what an entry takes itself.
            return self.hold(i, words + 8);
        }
        self.work(words)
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
        let mut f = self.loops.pop().filter(|f| f.opener == of).ok_or("the regions don't nest")?;
        self.held -= f.held;
        let holds = self.holds.of_first(f.live);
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
                    h if u32::from(h.exit) < h.exits.len => self.handlers = Some(Handler { exit: h.exit + 1, ..h }),
                    Handler { to: Some(to), .. } => {
                        let at = self.bit(to)?;
                        self.holds.set(at, true);
                    }
                    _ => {}
                }
            }
            Kind::Loop => {
                self.turns.pop();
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
        // What a turn may leave empty holds nothing at the start of the next.
        let kept: Vec<u64> = match &f.to_start {
            Some(h) => h.yes.iter().zip(&h.if_before).map(|(yes, before)| yes | before).collect(),
            None => vec![u64::MAX; f.needs.len()],
        };
        for (i, (needs, kept)) in f.needs.iter().zip(&kept).enumerate() {
            let lost = needs & !kept;
            if lost != 0 {
                let l = self.live[i * 64 + lost.trailing_zeros() as usize];
                return Err(format!("_{} is read in a turn of a loop after another may have left it with nothing", l.0));
            }
        }
        // A way to a loop around this one is of fewer locals.
        let around = |inside: Holds| {
            let words = 0..inside.yes.len();
            Holds {
                yes: words.clone().map(|i| inside.yes[i] | (inside.if_before[i] & kept[i] & f.before.yes[i])).collect(),
                if_before: words.map(|i| inside.if_before[i] & kept[i] & f.before.if_before[i]).collect(),
            }
        };
        if let Some(&turn) = self.turns.last() {
            for (to, (needs, before)) in self.loops[turn].needs.iter_mut().zip(f.needs.iter().zip(&f.before.if_before)) {
                *to |= needs & before;
            }
            for ((of, out), way) in f.out {
                self.leave(of, out, around(way))?;
            }
        }
        self.reachable = f.to_end.is_some();
        if let Some(way) = f.to_end {
            self.holds = around(way);
        }
        Ok(())
    }
}

/// Whether no two are the same. Most tables have a few entries, which are compared faster than hashed.
fn distinct<T: Eq + Hash>(all: impl ExactSizeIterator<Item = T> + Clone) -> bool {
    if all.len() <= 8 {
        return all.clone().enumerate().all(|(i, x)| !all.clone().take(i).any(|y| x == y));
    }
    let mut seen = HashSet::with_capacity(all.len());
    all.into_iter().all(|x| seen.insert(x))
}

/// A scalar or vector that the back ends and the interpreter are written for.
fn known(s: Scalar) -> bool {
    let bits = match s.kind {
        ScalarKind::Bool => s.bits == 1 && s.lanes == 1,
        ScalarKind::Signed | ScalarKind::Unsigned => matches!(s.bits, 8 | 16 | 32 | 64),
    };
    bits && s.lanes.is_power_of_two() && u32::from(s.bits) * u32::from(s.lanes) <= 128
}
