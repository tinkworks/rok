//! Makes a [`Body`] in one pass, for lowering, borrow checking and the text form's parser.
//!
//! It adds to a table when an operation first needs the entry, so the same calls give the same body. It
//! leaves out code that is never reached: after a `break`, `continue`, `return` or `exit`, what is asked for
//! up to the end of the region is not made, and what is asked for gives [`Arg::Unreachable`]. So whoever
//! lowers a body needn't know what is reached, but may ask ([`Builder::reachable`]) to save the work.

use std::collections::HashSet;

use super::{
    Args, ArgsId, BinOp, Body, Builtin, Called, Callee, CalleeId, CmpOp, Const, ConstId, Fit, Inst, InstId, Instance, Invalid, List, Local,
    LocalId, Op, Operand, Overflow, Place, PlaceId, Step, Struct, Use, can_be_given, index, is_value, seen::Seen,
};
use crate::check::{Marks, ScalarKind, Ty, TypeData, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::NodeId;

/// What lowering asks about other definitions: what [`Sig`](crate::query::Sig) says of them.
pub trait Defs {
    /// The table the types below are of; `None` for a definition that isn't known.
    fn types(&self, def: DefId) -> Option<&Types>;
    /// The type of a function's parameter or a struct's field, `None` after the last.
    fn part(&self, def: DefId, i: usize) -> Option<Ty>;
    /// What a function returns.
    fn ret(&self, def: DefId) -> Ty;
    /// What a function's exit carries, [`Ty::UNIT`] for nothing; `None` after the last. The first is `i` 0.
    fn exit(&self, _def: DefId, _i: usize) -> Option<Ty> {
        None
    }
    /// The definition to ask about instead for one that is given types of `types`, if its types are filled in already.
    /// Otherwise the types above are those of the definition, with its type parameters.
    fn filled(&self, _of: Instance, _types: &Types) -> Option<DefId> {
        None
    }
}

/// Whose type parameters are in a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Params {
    /// Those of the function that is made.
    Own,
    /// Those of a definition that is given these types.
    Given(Args),
}

/// More structs that are given types than one body can need, unless they are made of each other without end.
const MAX_GIVEN_STRUCTS: usize = 1 << 14;

const CONTAINS_ITSELF: &str = "a struct contains itself through what it is given";
const NOT_KNOWN: &str = "a definition that is given types isn't known";
const NOT_GIVEN: &str = "a definition is given fewer types than it has parameters";
const GIVEN_TOO_MUCH: &str = "the types that a definition is given nest too deep or name too many types";
const TOO_MANY_STRUCTS: &str = "the structs that a function names are given types in too many ways";

/// An operand for the builder, constants by value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
    Value(InstId),
    Copy(LocalId),
    Move(LocalId),
    /// A scalar, or every lane of a vector, by its bits: those that `ty` doesn't have are cleared. For a string,
    /// what [`Builder::text`] gives.
    Bits(Ty, u64),
    /// What an operation gives that is never reached.
    Unreachable,
}

impl Arg {
    pub fn i64(x: i64) -> Self {
        Arg::Bits(Ty::I64, x.cast_unsigned())
    }

    pub fn u64(x: u64) -> Self {
        Arg::Bits(Ty::U64, x)
    }

    pub fn bool(x: bool) -> Self {
        Arg::Bits(Ty::BOOL, u64::from(x))
    }
}

/// One step of a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proj {
    Deref,
    Field(u32),
    /// By a [`Builder::bounds`], or an index that is proved to be in bounds.
    Index(Arg),
}

/// A loop, to leave or to go on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(InstId);

/// Of a loop or local that is never reached.
const NOWHERE: u32 = u32::MAX;

/// An index filled in when its region is closed.
const LATER: InstId = InstId(u32::MAX);

/// Constants are looked for among this many of the last ones, so a table of numbers doesn't take quadratic time.
const CONSTS_SEEN: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    If,
    /// Whether the first region of the `if` reached its end.
    Else {
        then: bool,
    },
    Loop {
        left: bool,
    },
    OnExit,
}

#[derive(Debug)]
struct Region {
    kind: Kind,
    opener: InstId,
    /// How many locals were live when it began.
    live: usize,
}

/// Makes bodies, one after another, and reuses its memory.
#[derive(Debug)]
pub struct Builder {
    body: Body,
    node: NodeId,
    regions: Vec<Region>,
    /// Regions opened where nothing is reached.
    skipped: usize,
    reachable: bool,
    /// The locals that are live, and how many calls there had been when each began.
    live: Vec<(LocalId, u32)>,
    calls: u32,
    /// Types of a list that is being made.
    tys: Vec<Ty>,
    // Where the entries of the body's tables are.
    seen_types: Seen<TypeData>,
    seen_args: Seen<Box<[Ty]>>,
    seen_structs: Seen<Instance>,
    seen_callees: Seen<Called>,
    /// Structs that a definition is given, which may not be in the table yet. Nothing holds them, so they come last.
    later: Vec<Instance>,
    /// How many structs are given types.
    given_structs: usize,
    /// Why there will be no body.
    fault: Option<&'static str>,
}

impl Default for Builder {
    fn default() -> Self {
        Builder::new()
    }
}

impl Builder {
    pub fn new() -> Builder {
        Builder {
            body: Body {
                types: Types::default(),
                structs: Vec::new(),
                callees: Vec::new(),
                tys: Vec::new(),
                type_params: 0,
                params: 0,
                ret: Ty::UNIT,
                exits: List::default(),
                locals: Vec::new(),
                insts: Vec::new(),
                places: Vec::new(),
                steps: Vec::new(),
                args: Vec::new(),
                consts: Vec::new(),
                strings: Vec::new(),
            },
            node: NodeId(0),
            regions: Vec::new(),
            skipped: 0,
            reachable: true,
            live: Vec::new(),
            calls: 0,
            tys: Vec::new(),
            seen_types: Seen::default(),
            seen_args: Seen::default(),
            seen_structs: Seen::default(),
            seen_callees: Seen::default(),
            later: Vec::new(),
            given_structs: 0,
            fault: None,
        }
    }

    /// Whether what is asked for next would be made.
    pub fn reachable(&self) -> bool {
        self.reachable
    }

    /// The node that the operations after this come from.
    pub fn at(&mut self, node: NodeId) {
        self.node = node;
    }

    // Types.

    /// This table's type for one of another's. Ask when an operation needs it: a type nothing uses is an error.
    pub fn ty(&mut self, from: &Types, ty: Ty, defs: &dyn Defs) -> Ty {
        self.ty_with(from, ty, Params::Own, defs)
    }

    fn ty_with(&mut self, from: &Types, ty: Ty, params: Params, defs: &dyn Defs) -> Ty {
        if ty.made_index().is_none() {
            return ty;
        }
        if !self.reachable {
            return Ty::ERROR;
        }
        if let Some(of) = self.missing(from, ty, params) {
            self.add_struct(of, defs);
        }
        let ty = self.import(from, ty, params);
        if !self.later.is_empty() {
            self.add_later(defs);
        }
        ty
    }

    /// A definition that is given types of this table, to call it. As [`Builder::ty`], only when it is needed.
    pub fn instance(&mut self, def: DefId, given: &[Ty]) -> Instance {
        Instance { def, args: if self.reachable { self.add_args(given) } else { Args::NONE } }
    }

    /// The type of a struct that is given types of this table. As [`Builder::ty`], only when it is needed.
    pub fn struct_ty(&mut self, def: DefId, given: &[Ty], defs: &dyn Defs) -> Ty {
        if !self.reachable {
            return Ty::ERROR;
        }
        let of = self.instance(def, given);
        if !self.has_struct(of) {
            self.add_struct(of, defs);
        }
        self.add_later(defs);
        self.kind(TypeKind::Struct(of))
    }

    /// Why there will be no body, if a definition can't be given the types that it is. [`Builder::try_finish`] says it too.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault
    }

    fn has_struct(&mut self, of: Instance) -> bool {
        let structs = &self.body.structs;
        self.seen_structs.find(of, structs.len(), |i| structs[i].of).is_some()
    }

    /// The struct that a type is or is made of, if the table doesn't have it.
    fn missing(&mut self, from: &Types, mut ty: Ty, params: Params) -> Option<Instance> {
        loop {
            match from.kind(ty) {
                TypeKind::Array { elem: of, .. } | TypeKind::Slice { elem: of } | TypeKind::Ref { to: of, .. } => ty = of,
                TypeKind::Struct(of) => {
                    let of = self.import_instance(from, of, params);
                    return if self.has_struct(of) { None } else { Some(of) };
                }
                TypeKind::Param(n) => return if let Params::Given(args) = params { self.missing_own(self.given(args, n)) } else { None },
                _ => return None,
            }
        }
    }

    /// The same for a type of this table.
    #[cold]
    fn missing_own(&mut self, mut ty: Ty) -> Option<Instance> {
        loop {
            match self.body.types.kind(ty) {
                TypeKind::Array { elem: of, .. } | TypeKind::Slice { elem: of } | TypeKind::Ref { to: of, .. } => ty = of,
                TypeKind::Struct(of) => return if self.has_struct(of) { None } else { Some(of) },
                _ => return None,
            }
        }
    }

    /// The type given for a parameter.
    fn given(&self, args: Args, n: u32) -> Ty {
        self.body.types.args(args).get(n as usize).copied().unwrap_or(Ty::ERROR)
    }

    /// Adds a struct, after those it holds. Not by recursion: structs may be in each other as deep as a program is long.
    /// The type checker refuses one that holds itself, but for one that does so only with what it is given.
    fn add_struct(&mut self, of: Instance, defs: &dyn Defs) {
        // Each with whom to ask about it, how many of its fields are done, and where their types begin in `self.tys`.
        let mut open = Vec::new();
        // Those in `open`, once one of them is given types.
        let mut opened: HashSet<Instance> = HashSet::new();
        let mut next = Some(of);
        loop {
            if let Some(of) = next.take() {
                if !of.args.is_none() {
                    self.given_structs += 1;
                    if self.given_structs > MAX_GIVEN_STRUCTS {
                        self.fail(TOO_MANY_STRUCTS);
                    }
                    if opened.is_empty() {
                        opened.extend(open.iter().map(|&(of, ..): &(Instance, _, _, _, _)| of));
                    }
                }
                if (!opened.is_empty() || !of.args.is_none()) && !opened.insert(of) {
                    self.fail(CONTAINS_ITSELF);
                }
                let (def, params) = self.whom(of, defs);
                open.push((of, def, params, 0, self.tys.len()));
            }
            let Some((of, def, params, done, first)) = open.last_mut() else { return };
            if self.fault.is_some() {
                self.tys.truncate(open[0].4);
                return;
            }
            if let Some((from, ty)) = defs.types(*def).zip(defs.part(*def, *done)) {
                next = self.missing(from, ty, *params);
                if next.is_none() {
                    let ty = self.import(from, ty, *params);
                    self.tys.push(ty);
                    *done += 1;
                }
            } else {
                let fields = self.list(*first);
                self.body.structs.push(Struct { of: *of, fields });
                opened.remove(of);
                open.pop();
            }
        }
    }

    /// Adds the structs that something was given, and those that these are given.
    fn add_later(&mut self, defs: &dyn Defs) {
        while let Some(of) = self.later.pop() {
            if self.fault.is_none() && !self.has_struct(of) {
                self.add_struct(of, defs);
            }
        }
    }

    /// The definition that says what an instance is made of, and what the type parameters in that are.
    fn whom(&mut self, of: Instance, defs: &dyn Defs) -> (DefId, Params) {
        if of.args.is_none() {
            return (of.def, Params::Given(Args::NONE));
        }
        let (def, params) = match defs.filled(of, &self.body.types) {
            Some(def) => (def, Params::Own),
            None => (of.def, Params::Given(of.args)),
        };
        if defs.types(def).is_none() {
            self.fail(NOT_KNOWN);
        }
        (def, params)
    }

    /// The first reason is the one that is given.
    fn fail(&mut self, why: &'static str) {
        self.fault.get_or_insert(why);
    }

    /// This table's type for one of another's whose struct is in the table. Types nest no deeper than the parser allows.
    fn import(&mut self, from: &Types, ty: Ty, params: Params) -> Ty {
        if ty.made_index().is_none() {
            return ty;
        }
        let TypeData { kind, marks } = from.get(ty);
        let kind = match kind {
            TypeKind::Array { elem, len } => TypeKind::Array { elem: self.import(from, elem, params), len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: self.import(from, elem, params) },
            TypeKind::Ref { space, mutable, to } => TypeKind::Ref { space, mutable, to: self.import(from, to, params) },
            TypeKind::Struct(of) => TypeKind::Struct(self.import_instance(from, of, params)),
            TypeKind::Param(n) => match params {
                Params::Own => TypeKind::Param(n),
                Params::Given(args) => return self.import_param(args, n),
            },
            kind => kind,
        };
        self.add_type(TypeData { kind, marks })
    }

    #[cold]
    fn import_param(&mut self, args: Args, n: u32) -> Ty {
        let ty = self.given(args, n);
        if ty == Ty::ERROR {
            self.fail(NOT_GIVEN);
        }
        ty
    }

    /// The same for a struct with what it is given. The structs in that are added later.
    fn import_instance(&mut self, from: &Types, of: Instance, params: Params) -> Instance {
        if of.args.is_none() { of } else { self.import_given(from, of, params) }
    }

    #[cold]
    fn import_given(&mut self, from: &Types, of: Instance, params: Params) -> Instance {
        let args: Vec<Ty> = from.args(of.args).iter().map(|&ty| self.import(from, ty, params)).collect();
        for &ty in &args {
            let missing = self.missing_own(ty);
            self.later.extend(missing);
        }
        Instance { args: self.add_args(&args), ..of }
    }

    fn add_args(&mut self, args: &[Ty]) -> Args {
        let lists = self.body.types.arg_lists();
        let found = if args.is_empty() { None } else { self.seen_args.find_as(args, lists.len(), |i| &lists[i]) };
        if found.is_none() && can_be_given(&self.body.types, args).is_none() {
            // Not in the table: what is made of it would be deeper still.
            self.fail(GIVEN_TOO_MUCH);
            return Args::NONE;
        }
        self.body.types.add_args_at(args, found)
    }

    fn add_type(&mut self, data: TypeData) -> Ty {
        let made = self.body.types.made();
        let found = self.seen_types.find(data, made.len(), |i| made[i]);
        self.body.types.add(data, found)
    }

    /// The type of this shape, made of types of this table. As [`Builder::ty`], only when it is needed.
    pub fn kind(&mut self, kind: TypeKind) -> Ty {
        if self.reachable { self.add_type(TypeData { kind, marks: Marks::default() }) } else { Ty::ERROR }
    }

    /// The types so far.
    pub fn types(&self) -> &Types {
        &self.body.types
    }

    /// The type of an operand.
    pub fn arg_ty(&self, arg: Arg) -> Ty {
        let ty = match arg {
            Arg::Value(v) => self.body.value_ty(v),
            Arg::Copy(l) | Arg::Move(l) => self.body.local_ty(l),
            Arg::Bits(ty, _) => Some(ty),
            Arg::Unreachable => None,
        };
        ty.unwrap_or(Ty::ERROR)
    }

    /// The types of a definition that `part` gives, up to the first `None`, in a list.
    fn parts(&mut self, def: DefId, params: Params, defs: &dyn Defs, part: impl Fn(usize) -> Option<Ty>) -> List {
        let first = self.tys.len();
        if let Some(from) = defs.types(def) {
            for ty in (0..).map_while(part) {
                let ty = self.ty_with(from, ty, params, defs);
                self.tys.push(ty);
            }
        }
        self.list(first)
    }

    /// The types from `first` on in `self.tys`, as a list of the body.
    fn list(&mut self, first: usize) -> List {
        if first == self.tys.len() {
            return List::default();
        }
        let start = index(self.body.tys.len());
        self.body.tys.extend(self.tys.drain(first..));
        List { start, len: index(self.body.tys.len()) - start }
    }

    // The function.

    /// How many type parameters it has: its types may name those below.
    pub fn type_params(&mut self, n: u32) {
        self.body.type_params = n;
    }

    /// The next parameter. All of them come before anything else.
    pub fn param(&mut self, ty: Ty, node: NodeId) -> LocalId {
        let id = LocalId(index(self.body.locals.len()));
        self.body.locals.push(Local { ty, node, addressed: false, crosses_call: false });
        self.body.params += 1;
        self.live.push((id, 0));
        id
    }

    /// What the function returns, if not nothing.
    pub fn returns(&mut self, ty: Ty) {
        self.body.ret = ty;
    }

    /// What each way it has to leave but returning carries, [`Ty::UNIT`] for nothing. Asked for once.
    pub fn exits(&mut self, exits: &[Ty]) {
        let first = self.tys.len();
        self.tys.extend(exits);
        self.body.exits = self.list(first);
    }

    /// The body, whose end returns if the function returns nothing. The builder is empty again.
    ///
    /// # Panics
    /// As [`Builder::try_finish`], and in debug builds if that gives an error.
    pub fn finish(&mut self) -> Body {
        self.try_finish().unwrap_or_else(|e| panic!("the MIR can't be checked: {e}"))
    }

    /// The same, for code that may be of any size: an error if the body is too large to check
    /// ([`Invalid::is_limit`]), which only debug builds find, or if a definition can't be given the types that it is.
    ///
    /// # Panics
    /// If a region is open, and in debug builds if the body isn't valid.
    pub fn try_finish(&mut self) -> Result<Body, Invalid> {
        assert!(self.regions.is_empty() && self.skipped == 0, "a region is open");
        if self.body.ret == Ty::UNIT {
            self.ret(None);
        }
        let fault = self.fault;
        let body = self.take();
        if let Some(why) = fault {
            return Err(Invalid { at: None, why: why.into() });
        }
        #[cfg(debug_assertions)]
        if let Err(e) = super::validate(&body) {
            if e.is_limit() {
                return Err(e);
            }
            panic!("the MIR is wrong: {e}\n{}", super::print(&[(DefId(0), &body)], &|d| format!("d{}", d.0)));
        }
        Ok(body)
    }

    /// What there is, valid or not.
    pub(super) fn take(&mut self) -> Body {
        self.end_locals(0);
        // Copies have no spare room, and what was here is used for the next body.
        let body = Body { strings: std::mem::take(&mut self.body.strings), ..self.body.clone() };
        let b = &mut self.body;
        b.types.clear();
        b.structs.clear();
        b.callees.clear();
        b.tys.clear();
        (b.type_params, b.params, b.ret, b.exits) = (0, 0, Ty::UNIT, List::default());
        b.locals.clear();
        b.insts.clear();
        b.places.clear();
        b.steps.clear();
        b.args.clear();
        b.consts.clear();
        self.seen_types.clear();
        self.seen_args.clear();
        self.seen_structs.clear();
        self.seen_callees.clear();
        self.later.clear();
        (self.given_structs, self.fault) = (0, None);
        self.node = NodeId(0);
        self.regions.clear();
        (self.skipped, self.reachable, self.calls) = (0, true, 0);
        body
    }

    // Locals and places.

    /// Begins a new local, declared by the node the operations now come from.
    pub fn local(&mut self, ty: Ty) -> LocalId {
        if !self.reachable {
            return LocalId(NOWHERE);
        }
        let id = self.begin(ty);
        self.push(Op::Live(id));
        id
    }

    /// A new local, which the next operation begins.
    fn begin(&mut self, ty: Ty) -> LocalId {
        let id = LocalId(index(self.body.locals.len()));
        self.body.locals.push(Local { ty, node: self.node, addressed: false, crosses_call: false });
        self.live.push((id, self.calls));
        id
    }

    /// Ends a local: of those that are live, the one that began last.
    pub fn dead(&mut self, local: LocalId) {
        if self.reachable {
            self.push(Op::Dead(local));
            self.end_locals(self.live.len().saturating_sub(1));
        }
    }

    /// Ends the locals but for the first `keep`.
    fn end_locals(&mut self, keep: usize) {
        for (id, calls) in self.live.drain(keep.min(self.live.len())..) {
            self.body.locals[id.index()].crosses_call = calls != self.calls;
        }
    }

    pub fn set(&mut self, to: LocalId, value: Arg) {
        if self.reachable {
            let value = self.operand(value);
            self.push(Op::Set { to, value });
        }
    }

    /// The value in a place. For one of a type that is no value, [`Builder::copy`].
    pub fn load(&mut self, local: LocalId, path: &[Proj]) -> Arg {
        self.value(|b| {
            let from = b.place(local, path);
            Op::Load { ty: b.place_ty(from), from }
        })
    }

    /// Into a place that is no whole local, which [`Builder::set`] is for.
    pub fn store(&mut self, local: LocalId, path: &[Proj], value: Arg) {
        if self.reachable {
            let to = self.place(local, path);
            let value = self.operand(value);
            self.push(Op::Store { to, value });
        }
    }

    /// From place to place, of a type that is no value or may turn out to be none. One of them is a part of a local, or behind a reference.
    pub fn copy(&mut self, to: LocalId, path: &[Proj], from: LocalId, from_path: &[Proj]) {
        if self.reachable {
            let to = self.place(to, path);
            let from = self.place(from, from_path);
            self.push(Op::Copy { to, from });
        }
    }

    /// A struct of its fields or an array of its elements, in the local.
    pub fn make(&mut self, to: LocalId, parts: &[Arg]) {
        if self.reachable {
            let parts = self.args(parts);
            self.push(Op::Make { to, parts });
        }
    }

    /// An array of one element.
    pub fn fill(&mut self, to: LocalId, value: Arg) {
        if self.reachable {
            let value = self.operand(value);
            self.push(Op::Fill { to, value });
        }
    }

    /// A reference to a place. One into a local puts that in memory.
    pub fn reference(&mut self, mutable: bool, local: LocalId, path: &[Proj]) -> Arg {
        self.value(|b| {
            let place = b.place(local, path);
            if !path.contains(&Proj::Deref)
                && let Some(l) = b.body.locals.get_mut(local.index())
            {
                l.addressed = true;
            }
            let ty = b.body.place(place).map_or(Ty::ERROR, |p| b.kind(TypeKind::Ref { space: p.space, mutable, to: p.ty }));
            Op::Ref { ty, place }
        })
    }

    // Values.

    /// A reference as one of type `ty`, which allows less.
    pub fn coerce(&mut self, value: Arg, ty: Ty) -> Arg {
        self.value(|b| Op::Coerce { value: b.operand(value), ty })
    }

    /// A string constant, for the next operation.
    pub fn text(&mut self, s: &str) -> Arg {
        if !self.reachable {
            return Arg::Unreachable;
        }
        let n = self.body.strings.len();
        let i = self.body.strings.iter().rev().take(CONSTS_SEEN).position(|x| **x == *s).map_or(n, |back| n - 1 - back);
        if i == n {
            self.body.strings.push(s.into());
        }
        Arg::Bits(Ty::STR, i as u64)
    }

    /// A slice's length, or a string's.
    pub fn len(&mut self, of: Arg) -> Arg {
        self.value(|b| Op::Len { of: b.operand(of) })
    }

    /// An index that is below `len`, or the program stops.
    pub fn bounds(&mut self, index: Arg, len: Arg) -> Arg {
        self.value(|b| Op::Bounds { index: b.operand(index), len: b.operand(len) })
    }

    /// `overflow` is ignored for an operation that can't.
    pub fn binary(&mut self, op: BinOp, overflow: Overflow, left: Arg, right: Arg) -> Arg {
        self.value(|b| {
            let overflow = if op.can_overflow() { overflow } else { Overflow::Wraps };
            Op::Binary { op, overflow, ty: b.arg_ty(left), left: b.operand(left), right: b.operand(right) }
        })
    }

    pub fn compare(&mut self, op: CmpOp, left: Arg, right: Arg) -> Arg {
        self.value(|b| Op::Compare { op, ty: b.arg_ty(left), left: b.operand(left), right: b.operand(right) })
    }

    pub fn neg(&mut self, overflow: Overflow, of: Arg) -> Arg {
        self.value(|b| Op::Neg { overflow, ty: b.arg_ty(of), of: b.operand(of) })
    }

    pub fn not(&mut self, of: Arg) -> Arg {
        self.value(|b| Op::Not { ty: b.arg_ty(of), of: b.operand(of) })
    }

    pub fn convert(&mut self, fit: Fit, of: Arg, ty: Ty) -> Arg {
        self.value(|b| Op::Convert { fit, ty, of: b.operand(of) })
    }

    /// Uses up a value nobody wants. Anything else needs no such thing.
    pub fn discard(&mut self, value: Arg) {
        if self.reachable && matches!(value, Arg::Value(_)) {
            let value = self.operand(value);
            self.push(Op::Discard { value });
        }
    }

    // Calls.

    /// Calls a function that returns nothing or a value. `None` if it returns nothing.
    pub fn call(&mut self, of: impl Into<Instance>, defs: &dyn Defs, args: &[Arg]) -> Option<Arg> {
        let of = of.into();
        let value = self.value(|b| {
            let callee = b.callee(of, defs);
            b.calls += 1;
            Op::Call { callee, args: b.args(args) }
        });
        let Arg::Value(id) = value else { return (defs.ret(of.def) != Ty::UNIT).then_some(value) };
        self.body.value_ty(id).map(|_| value)
    }

    /// Calls a function whose result goes to a local, because it is no value or may turn out to be none.
    pub fn call_into(&mut self, to: LocalId, of: impl Into<Instance>, defs: &dyn Defs, args: &[Arg]) {
        if self.reachable {
            let callee = self.callee(of.into(), defs);
            let args = self.args(args);
            self.push(Op::CallInto { callee, args, to });
            self.calls += 1;
        }
    }

    /// Whether a type is one that [`Builder::call`] returns.
    pub fn is_value(&self, ty: Ty) -> bool {
        is_value(&self.body.types, ty)
    }

    pub fn print(&mut self, text: Arg) {
        self.builtin(Builtin::Print, Ty::UNIT, text);
    }

    pub fn print_i64(&mut self, number: Arg) {
        self.builtin(Builtin::PrintI64, Ty::UNIT, number);
    }

    pub fn debug(&mut self, value: Arg) {
        self.builtin(Builtin::Debug, Ty::UNIT, value);
    }

    /// `ty` is the `&mut [T]` it gives.
    pub fn alloc_array(&mut self, len: Arg, ty: Ty) -> Arg {
        self.builtin(Builtin::AllocArray, ty, len)
    }

    pub(super) fn builtin(&mut self, which: Builtin, ty: Ty, arg: Arg) -> Arg {
        self.value(|b| {
            b.calls += 1;
            Op::CallBuiltin { which, ty, args: b.args(&[arg]) }
        })
    }

    fn callee(&mut self, of: Instance, defs: &dyn Defs) -> CalleeId {
        let called = Called::Fn(of);
        let callees = &self.body.callees;
        if let Some(i) = self.seen_callees.find(called, callees.len(), |i| callees[i].of) {
            return CalleeId(index(i));
        }
        let (def, given) = self.whom(of, defs);
        let params = self.parts(def, given, defs, |i| defs.part(def, i));
        let ret = defs.types(def).map_or(Ty::ERROR, |from| self.ty_with(from, defs.ret(def), given, defs));
        let exits = self.parts(def, given, defs, |i| defs.exit(def, i));
        self.body.callees.push(Callee { of: called, params, ret, exits });
        CalleeId(index(self.body.callees.len() - 1))
    }

    // Regions.

    pub fn begin_if(&mut self, cond: Arg) {
        if self.reachable {
            let cond = self.operand(cond);
            let opener = self.push(Op::If { cond, other: LATER, end: LATER });
            self.open(Kind::If, opener);
        } else {
            self.skipped += 1;
        }
    }

    /// Ends the region that runs if the condition holds, and begins the other one.
    ///
    /// # Panics
    /// If the innermost region isn't an `if`'s first.
    pub fn begin_else(&mut self) {
        if self.skipped > 0 {
            return;
        }
        let region = self.regions.last_mut().filter(|r| r.kind == Kind::If).expect("an `else` is in an `if`");
        region.kind = Kind::Else { then: self.reachable };
        let (of, live) = (region.opener, region.live);
        self.end_locals(live);
        let at = self.push(Op::Else { of });
        if let Op::If { other, .. } = self.op_mut(of) {
            *other = at;
        }
        self.reachable = true;
    }

    pub fn begin_loop(&mut self) -> Label {
        if !self.reachable {
            self.skipped += 1;
            return Label(InstId(NOWHERE));
        }
        let opener = self.push(Op::Loop { end: LATER });
        self.open(Kind::Loop { left: false }, opener);
        Label(opener)
    }

    /// What runs if the call just made leaves by this exit. It leaves the region itself, and there is one for
    /// each exit of the callee, in order. `carries` is the exit's type; if that isn't [`Ty::UNIT`], a new local of
    /// the region holds the value. It ends when the region is left.
    pub fn begin_on_exit(&mut self, exit: u16, carries: Ty) -> Option<LocalId> {
        let carries = Some(carries).filter(|&ty| ty != Ty::UNIT);
        if !self.reachable {
            self.skipped += 1;
            return carries.map(|_| LocalId(NOWHERE));
        }
        let live = self.live.len();
        let to = carries.map(|ty| self.begin(ty));
        let opener = self.push(Op::OnExit { exit, end: LATER, to });
        self.regions.push(Region { kind: Kind::OnExit, opener, live });
        to
    }

    /// Ends the innermost region.
    ///
    /// # Panics
    /// If there is none.
    pub fn end(&mut self) {
        if self.skipped > 0 {
            self.skipped -= 1;
            return;
        }
        let region = self.regions.pop().expect("a region is open");
        self.end_locals(region.live);
        let at = self.push(Op::End { of: region.opener });
        match self.op_mut(region.opener) {
            Op::If { other, end, .. } => {
                if region.kind == Kind::If {
                    *other = at;
                }
                *end = at;
            }
            Op::Loop { end } | Op::OnExit { end, .. } => *end = at,
            _ => {}
        }
        self.reachable = match region.kind {
            Kind::If | Kind::OnExit => true,
            Kind::Else { then } => then || self.reachable,
            Kind::Loop { left } => left,
        };
    }

    fn open(&mut self, kind: Kind, opener: InstId) {
        self.regions.push(Region { kind, opener, live: self.live.len() });
    }

    pub fn break_(&mut self, from: Label) {
        self.leaves(from);
        self.jump(Op::Break { of: from.0 });
    }

    /// Leaves the loop if not `cond`: how a `while` begins.
    pub fn break_unless(&mut self, cond: Arg, from: Label) {
        if self.reachable {
            self.leaves(from);
            let cond = self.operand(cond);
            self.push(Op::BreakUnless { cond, of: from.0 });
        }
    }

    fn leaves(&mut self, from: Label) {
        if let Some(r) = self.regions.iter_mut().rev().find(|r| r.opener == from.0).filter(|_| self.reachable) {
            r.kind = Kind::Loop { left: true };
        }
    }

    pub fn continue_(&mut self, with: Label) {
        self.jump(Op::Continue { of: with.0 });
    }

    pub fn ret(&mut self, value: Option<Arg>) {
        if self.reachable {
            let value = value.map(|v| self.operand(v));
            self.jump(Op::Return { value });
        }
    }

    /// Leaves the call by one of its exits, with the value that it carries, if it has a type.
    pub fn exit(&mut self, exit: u16, value: Option<Arg>) {
        if self.reachable {
            let value = value.map(|v| self.operand(v));
            self.jump(Op::Exit { exit, value });
        }
    }

    fn jump(&mut self, op: Op) {
        if self.reachable {
            self.push(op);
            self.reachable = false;
        }
    }

    // The arrays.

    /// How many operations there are.
    pub(super) fn count(&self) -> usize {
        self.body.insts.len()
    }

    /// How many locals there are.
    pub(super) fn locals(&self) -> usize {
        self.body.locals.len()
    }

    fn push(&mut self, op: Op) -> InstId {
        self.body.insts.push(Inst { op, node: self.node });
        InstId(index(self.body.insts.len() - 1))
    }

    fn op_mut(&mut self, id: InstId) -> &mut Op {
        &mut self.body.insts[id.index()].op
    }

    fn value(&mut self, op: impl FnOnce(&mut Self) -> Op) -> Arg {
        if !self.reachable {
            return Arg::Unreachable;
        }
        let op = op(self);
        Arg::Value(self.push(op))
    }

    fn operand(&mut self, arg: Arg) -> Operand {
        Operand::new(match arg {
            Arg::Value(v) => Use::Value(v),
            Arg::Copy(l) => Use::Copy(l),
            Arg::Move(l) => Use::Move(l),
            Arg::Bits(ty, bits) => {
                let kept = match self.body.types.kind(ty) {
                    TypeKind::Scalar(s) if s.kind == ScalarKind::Bool => bits & 1,
                    TypeKind::Scalar(s) => bits & super::number::mask(s.bits),
                    _ => bits,
                };
                Use::Const(self.constant(Const { ty, bits: kept }))
            }
            Arg::Unreachable => panic!("a value of code that is never reached is used by code that is"),
        })
    }

    fn constant(&mut self, c: Const) -> ConstId {
        let n = self.body.consts.len();
        let i = self.body.consts.iter().rev().take(CONSTS_SEEN).position(|x| *x == c).map_or(n, |back| n - 1 - back);
        if i == n {
            self.body.consts.push(c);
        }
        ConstId(index(i))
    }

    fn args(&mut self, args: &[Arg]) -> ArgsId {
        let first = ArgsId(index(self.body.args.len()));
        for &a in args {
            let a = self.operand(a);
            self.body.args.push(a);
        }
        first
    }

    fn place(&mut self, local: LocalId, path: &[Proj]) -> PlaceId {
        let start = index(self.body.steps.len());
        for &p in path {
            let step = match p {
                Proj::Deref => Step::Deref,
                Proj::Field(i) => Step::Field(i),
                Proj::Index(i) => Step::Index(self.operand(i)),
            };
            self.body.steps.push(step);
        }
        self.body.places.push(Place { local, steps: List { start, len: index(path.len()) } });
        PlaceId(index(self.body.places.len() - 1))
    }

    fn place_ty(&self, place: PlaceId) -> Ty {
        self.body.place(place).map_or(Ty::ERROR, |p| p.ty)
    }
}
