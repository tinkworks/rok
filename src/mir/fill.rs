//! Makes what can run from a function with type parameters: [`fill`] puts the types it is given in its tables, and
//! [`Instances`] finds every instance that a program needs and makes each once. docs/mir.md, "Type parameters".

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::{
    Args, Body, Called, Callee, CalleeId, Code, Const, Extent, Inst, Instance, List, Local, Op, Struct, can_be_given, extent, index,
    is_storable, seen::Seen,
};
use crate::check::{Ty, TypeData, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::NodeId;

/// Why an instance can't be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfit {
    /// It is given more or fewer types than it has parameters.
    Count,
    /// It is given a type that still has a parameter in it.
    Open,
    /// It is given a type that no field can have, such as a reference.
    NotStorable,
    /// What it is given nests too deep or names too many types. Most often it would for ever: `f<T>` calls `f<List<T>>`.
    Given,
    /// A type that it has nests too deep once what it is given is in it.
    Type,
    /// There are more instances than [`Bounds::instances`].
    Instances,
    /// They have more in them than [`Bounds::entries`].
    Entries,
    /// The MIR isn't valid.
    Invalid,
}

impl fmt::Display for Unfit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Unfit::Count => "a definition is given another number of types than it has parameters",
            Unfit::Open => "a definition is given a type that isn't known yet",
            Unfit::NotStorable => "a definition is given a type that no field can have",
            Unfit::Given => "the types that a definition is given nest too deep or name too many types",
            Unfit::Type => "a type nests too deep with what a definition is given",
            Unfit::Instances => "there are too many instances",
            Unfit::Entries => "the instances are too large",
            Unfit::Invalid => "the MIR isn't valid",
        })
    }
}

impl std::error::Error for Unfit {}

type Fit<T = ()> = Result<T, Unfit>;

/// A definition with the types it is given, none of them a parameter, and all that is needed to know them: the structs in
/// them too. It says nothing of the body it was read from: two are equal if they are the same instance.
#[derive(Clone, Debug)]
pub struct Key {
    pub def: DefId,
    types: Types,
    extents: Vec<Extent>,
    structs: Vec<Struct>,
    tys: Vec<Ty>,
    args: Vec<Ty>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        // The extents follow from the types.
        (self.def, &self.args, &self.types, &self.structs, &self.tys) == (other.def, &other.args, &other.types, &other.structs, &other.tys)
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.def.hash(state);
        self.args.hash(state);
        self.types.made().hash(state);
        self.types.arg_lists().hash(state);
    }
}

impl Key {
    /// The instance that a valid body names.
    pub fn of(body: &Body, of: Instance) -> Result<Key, Unfit> {
        Source::new(body).key(of)
    }

    /// As it is written: `largest<Pair<i64, u8>>`.
    pub fn name(&self, name: &dyn Fn(DefId) -> String) -> String {
        let args: Vec<String> = self.args.iter().map(|&ty| super::print::type_name(&self.types, ty, name)).collect();
        if args.is_empty() { name(self.def) } else { format!("{}<{}>", name(self.def), args.join(", ")) }
    }

    /// How much there is in its tables.
    pub(super) fn entries(&self) -> usize {
        self.args.len() + self.types.made().len() + self.structs.len() + self.tys.len()
    }
}

/// The tables that types are read from, a body's or a key's.
struct Source<'b> {
    types: &'b Types,
    structs: &'b [Struct],
    tys: &'b [Ty],
    /// The place of each struct.
    places: HashMap<Instance, usize>,
}

impl<'b> Source<'b> {
    fn new(body: &'b Body) -> Self {
        Source::over(&body.types, &body.structs, &body.tys)
    }

    fn over(types: &'b Types, structs: &'b [Struct], tys: &'b [Ty]) -> Self {
        Source { types, structs, tys, places: structs.iter().enumerate().map(|(i, s)| (s.of, i)).collect() }
    }

    fn fields(&self, of: Instance) -> Fit<&'b [Ty]> {
        let list = self.structs[*self.places.get(&of).ok_or(Unfit::Invalid)?].fields;
        super::part(self.tys, list.start, list.len as usize).ok_or(Unfit::Invalid)
    }

    /// The struct that a value of this type has in it, or is.
    fn inside(&self, mut ty: Ty) -> Option<Instance> {
        loop {
            match self.types.kind(ty) {
                TypeKind::Array { elem, .. } => ty = elem,
                TypeKind::Struct(of) => return Some(of),
                _ => return None,
            }
        }
    }

    fn key(&self, of: Instance) -> Fit<Key> {
        let given = self.types.args(of.args);
        if given.is_empty() != of.args.is_none() {
            return Err(Unfit::Invalid);
        }
        if can_be_given(self.types, given).ok_or(Unfit::Given)? {
            return Err(Unfit::Open);
        }
        if !given.iter().all(|&ty| is_storable(self.types, ty)) {
            return Err(Unfit::NotStorable);
        }
        let mut m = Merge::default();
        let args = m.bring_all(self, given)?;
        Ok(Key { def: of.def, types: m.types, extents: m.extents, structs: m.structs, tys: m.tys, args })
    }
}

/// Tables that types are added to, each once.
#[derive(Default)]
struct Merge {
    types: Types,
    /// Of each type that `types` made.
    extents: Vec<Extent>,
    structs: Vec<Struct>,
    tys: Vec<Ty>,
    seen_types: Seen<TypeData>,
    seen_args: Seen<Box<[Ty]>>,
    seen_structs: Seen<Instance>,
    /// Structs that a type names and that may not be in the table yet: in the source, and here.
    named: VecDeque<(Instance, Instance)>,
}

impl Merge {
    fn add(&mut self, data: TypeData) -> Fit<Ty> {
        let made = self.types.made();
        if let Some(i) = self.seen_types.find(data, made.len(), |i| made[i]) {
            return Ok(Ty::made(i));
        }
        let extent = extent(&self.types, &self.extents, data.kind).ok_or(Unfit::Invalid)?;
        if extent.depth > super::MAX_TYPE_DEPTH {
            return Err(Unfit::Type);
        }
        let ty = self.types.add(data, None);
        if ty == Ty::ERROR {
            return Err(Unfit::Invalid);
        }
        self.extents.push(extent);
        Ok(ty)
    }

    fn extent_of(&self, tys: &[Ty]) -> Option<Extent> {
        tys.iter()
            .map(|ty| ty.made_index().map_or(Some(Extent::LEAF), |i| self.extents.get(i).copied()))
            .try_fold(Extent::default(), |all, one| Some(all.beside(one?)))
    }

    fn args(&mut self, args: &[Ty]) -> Args {
        let lists = self.types.arg_lists();
        let found = if args.is_empty() { None } else { self.seen_args.find_as(args, lists.len(), |i| &lists[i]) };
        self.types.add_args_at(args, found)
    }

    fn list(&mut self, tys: impl IntoIterator<Item = Ty>) -> List {
        let start = self.tys.len();
        self.tys.extend(tys);
        if start == self.tys.len() { List::default() } else { List { start: index(start), len: index(self.tys.len() - start) } }
    }

    /// Whether two lists have the same types.
    fn same(&self, a: List, b: List) -> bool {
        let of = |l: List| super::part(&self.tys, l.start, l.len as usize);
        of(a) == of(b)
    }

    fn place(&mut self, of: Instance) -> Option<usize> {
        let structs = &self.structs;
        self.seen_structs.find(of, structs.len(), |i| structs[i].of)
    }

    fn has(&mut self, of: Instance) -> bool {
        self.place(of).is_some()
    }

    /// Types of a source that have no parameter in them, with the structs in them. What this makes follows from the types
    /// alone: not from their numbers in the source, nor from what else that has.
    fn bring_all(&mut self, from: &Source<'_>, all: &[Ty]) -> Fit<Vec<Ty>> {
        let out = all.iter().map(|&ty| self.bring(from, ty)).collect::<Fit<Vec<Ty>>>()?;
        while let Some((of, own)) = self.named.pop_front() {
            self.bring_struct(from, of, own)?;
        }
        Ok(out)
    }

    fn bring(&mut self, from: &Source<'_>, ty: Ty) -> Fit<Ty> {
        if ty.made_index().is_none() {
            return Ok(ty);
        }
        let TypeData { kind, marks } = from.types.get(ty);
        let kind = match kind {
            TypeKind::Array { elem, len } => TypeKind::Array { elem: self.bring(from, elem)?, len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: self.bring(from, elem)? },
            TypeKind::Ref { space, mutable, to } => TypeKind::Ref { space, mutable, to: self.bring(from, to)? },
            TypeKind::Struct(of) => {
                let own = self.bring_instance(from, of)?;
                self.named.push_back((of, own));
                TypeKind::Struct(own)
            }
            TypeKind::Param(_) => return Err(Unfit::Open),
            kind => kind,
        };
        self.add(TypeData { kind, marks })
    }

    fn bring_instance(&mut self, from: &Source<'_>, of: Instance) -> Fit<Instance> {
        if of.args.is_none() {
            return Ok(of);
        }
        let args = from.types.args(of.args).iter().map(|&ty| self.bring(from, ty)).collect::<Fit<Vec<Ty>>>()?;
        Ok(Instance { args: self.args(&args), ..of })
    }

    /// A struct's entry, after those of the structs it holds. Not by recursion: structs may be in each other as deep as a
    /// program is long. A valid source has none that holds itself.
    fn bring_struct(&mut self, from: &Source<'_>, of: Instance, own: Instance) -> Fit {
        if self.has(own) {
            return Ok(());
        }
        let mut open = vec![(from.fields(of)?, own, Vec::new())];
        while let Some((fields, own, done)) = open.last_mut() {
            let Some(&field) = fields.get(done.len()) else {
                let (own, done) = (*own, std::mem::take(done));
                let fields = self.list(done);
                self.structs.push(Struct { of: own, fields });
                open.pop();
                continue;
            };
            if let Some(inner) = from.inside(field) {
                let held = self.bring_instance(from, inner)?;
                if !self.has(held) {
                    if open.len() > from.structs.len() {
                        return Err(Unfit::Invalid);
                    }
                    open.push((from.fields(inner)?, held, Vec::new()));
                    continue;
                }
            }
            done.push(self.bring(from, field)?);
        }
        Ok(())
    }
}

/// The function that `generic` is with the types of `key`, whose definition it has to be. Only the tables change, and
/// the numbers by which operations name what is in them. The same two make the same body, wherever the key was read.
///
/// `generic` has to be valid; then so is what this makes, but for the limits on size ([`super::Invalid::is_limit`]).
pub fn fill(generic: &Body, key: &Key) -> Result<Body, Unfit> {
    fill_or_say(generic, key, &mut None)
}

/// The same. `callee` is the one that can't be given what it would be, if that is why there is no body.
fn fill_or_say(generic: &Body, key: &Key, callee: &mut Option<usize>) -> Fit<Body> {
    if generic.type_params as usize != key.args.len() {
        return Err(Unfit::Count);
    }
    let (mut m, params) = given(generic, key)?;

    // A type is made of those before it.
    let made = generic.types.made();
    let mut tys: Vec<Ty> = Vec::with_capacity(made.len());
    let to = |tys: &[Ty], ty: Ty| ty.made_index().map_or(Some(ty), |i| tys.get(i).copied()).ok_or(Unfit::Invalid);
    let mut list = Vec::new();
    let mut instance = |m: &mut Merge, tys: &[Ty], of: Instance| {
        if of.args.is_none() {
            return Ok(of);
        }
        list.clear();
        for &ty in generic.types.args(of.args) {
            list.push(to(tys, ty)?);
        }
        if !m.extent_of(&list).ok_or(Unfit::Invalid)?.can_be_given() {
            return Err(Unfit::Given);
        }
        Ok(Instance { args: m.args(&list), ..of })
    };
    for &TypeData { kind, marks } in made {
        let kind = match kind {
            TypeKind::Param(n) => {
                tys.push(*params.get(n as usize).ok_or(Unfit::Invalid)?);
                continue;
            }
            TypeKind::Array { elem, len } => TypeKind::Array { elem: to(&tys, elem)?, len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: to(&tys, elem)? },
            TypeKind::Ref { space, mutable, to: of } => TypeKind::Ref { space, mutable, to: to(&tys, of)? },
            TypeKind::Struct(of) => TypeKind::Struct(instance(&mut m, &tys, of)?),
            kind => kind,
        };
        let ty = m.add(TypeData { kind, marks })?;
        tys.push(ty);
    }

    // Two that differ only in a parameter may be one now. The first stays, so the order is still that of their first use.
    let types = |of: List| generic.ty_list(of).ok_or(Unfit::Invalid);
    let map = |m: &mut Merge, of: List| Ok(m.list(types(of)?.iter().map(|&ty| to(&tys, ty)).collect::<Fit<Vec<Ty>>>()?));
    for s in &generic.structs {
        let of = instance(&mut m, &tys, s.of)?;
        let known = m.place(of).map(|i| m.structs[i].fields);
        let start = m.tys.len();
        let fields = map(&mut m, s.fields)?;
        match known {
            None => m.structs.push(Struct { of, fields }),
            // What the key says of it has to be the same.
            Some(known) if m.same(known, fields) => m.tys.truncate(start),
            Some(_) => return Err(Unfit::Invalid),
        }
    }
    let mut callees: Vec<Callee> = Vec::with_capacity(generic.callees.len());
    let mut seen: Seen<Called> = Seen::default();
    let mut places = Vec::with_capacity(generic.callees.len());
    for (i, c) in generic.callees.iter().enumerate() {
        let Called::Fn(of) = c.of;
        let of = Called::Fn(instance(&mut m, &tys, of).inspect_err(|_| *callee = Some(i))?);
        let found = seen.find(of, callees.len(), |i| callees[i].of);
        places.push(CalleeId(index(found.unwrap_or(callees.len()))));
        let start = m.tys.len();
        let (params, ret, exits) = (map(&mut m, c.params)?, to(&tys, c.ret)?, map(&mut m, c.exits)?);
        match found.map(|i| callees[i]) {
            None => callees.push(Callee { of, params, ret, exits }),
            Some(known) if m.same(known.params, params) && known.ret == ret && m.same(known.exits, exits) => m.tys.truncate(start),
            Some(_) => return Err(Unfit::Invalid),
        }
    }

    let ret = to(&tys, generic.ret)?;
    let exits = map(&mut m, generic.exits)?;
    let locals = generic.locals.iter().map(|l| Ok(Local { ty: to(&tys, l.ty)?, ..*l })).collect::<Fit<_>>()?;
    let consts = generic.consts.iter().map(|c| Ok(Const { ty: to(&tys, c.ty)?, ..*c })).collect::<Fit<_>>()?;
    let mut insts = Vec::with_capacity(generic.insts.len());
    for &Inst { op, node } in &generic.insts {
        insts.push(Inst { op: renumbered(op, |ty| to(&tys, ty), &places)?, node });
    }
    let body = Body {
        types: m.types,
        structs: m.structs,
        callees,
        tys: m.tys,
        type_params: 0,
        params: generic.params,
        ret,
        exits,
        locals,
        insts,
        places: generic.places.clone(),
        steps: generic.steps.clone(),
        args: generic.args.clone(),
        consts,
        strings: generic.strings.clone(),
    };
    #[cfg(debug_assertions)]
    if let Err(e) = super::validate(&body) {
        assert!(e.is_limit() || super::validate(generic).is_err(), "filling in makes wrong MIR: {e}");
    }
    Ok(body)
}

/// Tables with the types that a function is given, but for those it never uses, and where each is.
fn given(generic: &Body, key: &Key) -> Fit<(Merge, Vec<Ty>)> {
    let mut used = vec![false; key.args.len()];
    for t in generic.types.made() {
        if let TypeKind::Param(n) = t.kind {
            *used.get_mut(n as usize).ok_or(Unfit::Invalid)? = true;
        }
    }
    let mut m = Merge::default();
    if used.iter().all(|&u| u) {
        m.types.clone_from(&key.types);
        m.extents.clone_from(&key.extents);
        m.structs.clone_from(&key.structs);
        m.tys.clone_from(&key.tys);
        return Ok((m, key.args.clone()));
    }
    let wanted: Vec<Ty> = key.args.iter().zip(&used).filter(|&(_, &u)| u).map(|(&ty, _)| ty).collect();
    let mut brought = m.bring_all(&Source::over(&key.types, &key.structs, &key.tys), &wanted)?.into_iter();
    // Nothing names the others.
    let params = used.iter().map(|&u| if u { brought.next().unwrap_or(Ty::ERROR) } else { Ty::ERROR }).collect();
    Ok((m, params))
}

/// An operation with other numbers for its type and its callee. Each is named here, so that a new one can't be forgotten.
fn renumbered(op: Op, to: impl Fn(Ty) -> Fit<Ty>, callees: &[CalleeId]) -> Fit<Op> {
    let at = |c: CalleeId| callees.get(c.index()).copied().ok_or(Unfit::Invalid);
    Ok(match op {
        Op::Load { ty, from } => Op::Load { ty: to(ty)?, from },
        Op::Ref { ty, place } => Op::Ref { ty: to(ty)?, place },
        Op::Coerce { ty, value } => Op::Coerce { ty: to(ty)?, value },
        Op::Binary { op, overflow, ty, left, right } => Op::Binary { op, overflow, ty: to(ty)?, left, right },
        Op::Compare { op, ty, left, right } => Op::Compare { op, ty: to(ty)?, left, right },
        Op::Neg { overflow, ty, of } => Op::Neg { overflow, ty: to(ty)?, of },
        Op::Not { ty, of } => Op::Not { ty: to(ty)?, of },
        Op::Convert { fit, ty, of } => Op::Convert { fit, ty: to(ty)?, of },
        Op::CallBuiltin { which, ty, args } => Op::CallBuiltin { which, ty: to(ty)?, args },
        Op::Call { callee, args } => Op::Call { callee: at(callee)?, args },
        Op::CallInto { callee, args, to } => Op::CallInto { callee: at(callee)?, args, to },
        Op::Live(_)
        | Op::Dead(_)
        | Op::Set { .. }
        | Op::Store { .. }
        | Op::Copy { .. }
        | Op::Make { .. }
        | Op::Fill { .. }
        | Op::Len { .. }
        | Op::Bounds { .. }
        | Op::Discard { .. }
        | Op::If { .. }
        | Op::Else { .. }
        | Op::Loop { .. }
        | Op::OnExit { .. }
        | Op::End { .. }
        | Op::Break { .. }
        | Op::Continue { .. }
        | Op::Return { .. }
        | Op::Exit { .. }
        | Op::BreakUnless { .. } => op,
    })
}

/// How much [`Instances::of`] makes before it gives up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub instances: usize,
    /// The entries of all tables, operations included, of what is read and made: 16 to 24 bytes each, and time in
    /// proportion.
    pub entries: usize,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds { instances: 1 << 16, entries: 1 << 24 }
    }
}

/// An instance that was made.
#[derive(Clone, Debug)]
pub struct Made {
    pub key: Arc<Key>,
    pub name: String,
    pub body: Body,
}

/// A call that names an instance: the function it is in, as it is written, and the node. That is the first one if it is no
/// call but a type of the function that is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub def: DefId,
    pub name: String,
    pub node: NodeId,
}

/// The instances of a program can't all be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endless {
    pub why: Unfit,
    /// The calls that lead to the one that is refused, which is the last. Of more than [`super::MAX_CALLS`], only the first
    /// and the last ones.
    pub calls: Vec<Site>,
    /// How many calls are left out in the middle of those.
    pub left_out: usize,
}

impl fmt::Display for Endless {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.why)?;
        for (i, call) in self.calls.iter().enumerate() {
            if self.left_out > 0 && i == super::MAX_CALLS / 2 {
                write!(f, ", {} calls left out", self.left_out)?;
            }
            write!(f, "{} {}", if i == 0 { ", called in" } else { ", then in" }, call.name)?;
        }
        Ok(())
    }
}

impl std::error::Error for Endless {}

/// Every instance that a program's functions name, and those that these name, each made once.
#[derive(Clone, Debug, Default)]
pub struct Instances {
    /// In the order of their names.
    made: Vec<Made>,
    places: HashMap<Arc<Key>, usize>,
    /// Those of functions that have no body.
    missing: Vec<Arc<Key>>,
}

/// Who names an instance.
#[derive(Clone, Copy)]
enum From {
    Root(DefId),
    /// By its place in [`Search::found`].
    Made(usize),
}

struct Search<'c> {
    bounds: Bounds,
    name: &'c dyn Fn(DefId) -> String,
    found: Vec<(Arc<Key>, Option<Body>, From, NodeId)>,
    places: HashMap<Arc<Key>, usize>,
    entries: usize,
}

impl Instances {
    /// Those that the functions `roots` need, of which those with type parameters of their own need none by themselves.
    /// `name` has to give each definition another name. The order of `roots` changes nothing.
    pub fn of(code: &dyn Code, roots: &[DefId], bounds: Bounds, name: &dyn Fn(DefId) -> String) -> Result<Instances, Endless> {
        let mut roots = roots.to_vec();
        // Which mistake is found first depends on it.
        roots.sort_unstable();
        roots.dedup();
        Instances::in_order(code, &roots, bounds, name)
    }

    pub(super) fn in_order(code: &dyn Code, roots: &[DefId], bounds: Bounds, name: &dyn Fn(DefId) -> String) -> Result<Instances, Endless> {
        let mut s = Search { bounds, name, found: Vec::new(), places: HashMap::new(), entries: 0 };
        for &root in roots {
            if let Some(body) = code.body(root).filter(|b| b.type_params == 0) {
                s.scan(body, From::Root(root))?;
            }
        }
        let mut at = 0;
        while let Some((key, _, from, node)) = s.found.get(at) {
            let (key, from, node) = (Arc::clone(key), *from, *node);
            if let Some(generic) = code.body(key.def) {
                let more = entries(generic) + key.entries();
                s.pay(more).map_err(|why| s.endless(why, from, node))?;
                let mut callee = None;
                let body = fill_or_say(generic, &key, &mut callee).map_err(|why| {
                    let node = callee.and_then(|i| first_calls(generic).get(i).copied());
                    s.endless(why, From::Made(at), node.unwrap_or(NodeId(0)))
                })?;
                s.scan(&body, From::Made(at))?;
                s.found[at].1 = Some(body);
            }
            at += 1;
        }
        let mut out = Instances::default();
        for (key, body, ..) in s.found {
            match body {
                Some(body) => out.made.push(Made { name: key.name(name), key, body }),
                None => out.missing.push(key),
            }
        }
        // Marks aren't in a name.
        let marks = |m: &Made| m.key.types.made().iter().map(|t| t.marks.bits()).collect::<Vec<_>>();
        out.made.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| marks(a).cmp(&marks(b))));
        out.missing.sort_by_cached_key(|key| key.name(name));
        out.places = out.made.iter().enumerate().map(|(i, m)| (Arc::clone(&m.key), i)).collect();
        Ok(out)
    }

    pub fn made(&self) -> &[Made] {
        &self.made
    }

    /// Instances that something calls, of functions that have no body.
    pub fn missing(&self) -> &[Arc<Key>] {
        &self.missing
    }

    pub fn get(&self, key: &Key) -> Option<&Made> {
        self.places.get(key).map(|&i| &self.made[i])
    }
}

/// How much there is in a body.
fn entries(b: &Body) -> usize {
    let tables = b.types.made().len() + b.structs.len() + b.callees.len() + b.tys.len();
    tables + b.locals.len() + b.insts.len() + b.places.len() + b.steps.len() + b.args.len() + b.consts.len() + b.strings.len()
}

/// The node of the first call of each callee, which are in that order.
fn first_calls(body: &Body) -> Vec<NodeId> {
    let mut nodes = Vec::with_capacity(body.callees.len());
    for i in &body.insts {
        if let Op::Call { callee, .. } | Op::CallInto { callee, .. } = i.op
            && callee.index() == nodes.len()
        {
            nodes.push(i.node);
        }
    }
    nodes
}

impl Search<'_> {
    fn pay(&mut self, entries: usize) -> Fit {
        self.entries = self.entries.saturating_add(entries);
        if self.entries > self.bounds.entries { Err(Unfit::Entries) } else { Ok(()) }
    }

    /// Finds the instances that a body calls.
    fn scan(&mut self, body: &Body, from: From) -> Result<(), Endless> {
        // What is read from, and where each callee is called first.
        let mut read = None;
        for (i, c) in body.callees.iter().enumerate() {
            let Called::Fn(of) = c.of;
            if of.args.is_none() {
                continue;
            }
            let (source, nodes) = read.get_or_insert_with(|| (Source::new(body), first_calls(body)));
            let node = nodes.get(i).copied().unwrap_or(NodeId(0));
            let key = source.key(of).and_then(|key| self.pay(key.entries()).map(|()| key));
            let key = key.map_err(|why| self.endless(why, from, node))?;
            if self.places.contains_key(&key) {
                continue;
            }
            if self.found.len() == self.bounds.instances {
                return Err(self.endless(Unfit::Instances, from, node));
            }
            let key = Arc::new(key);
            self.places.insert(Arc::clone(&key), self.found.len());
            self.found.push((key, None, from, node));
        }
        Ok(())
    }

    fn endless(&self, why: Unfit, mut from: From, mut node: NodeId) -> Endless {
        let mut last = VecDeque::new();
        loop {
            last.push_front((from, node));
            let From::Made(i) = from else { break };
            (from, node) = (self.found[i].2, self.found[i].3);
        }
        let left_out = last.len().saturating_sub(super::MAX_CALLS);
        if left_out > 0 {
            last.drain(super::MAX_CALLS / 2..super::MAX_CALLS / 2 + left_out);
        }
        let site = |(from, node)| match from {
            From::Root(def) => Site { def, name: (self.name)(def), node },
            From::Made(i) => Site { def: self.found[i].0.def, name: self.found[i].0.name(self.name), node },
        };
        Endless { why, calls: last.into_iter().map(site).collect(), left_out }
    }
}

/// A program with its instances, for the interpreter.
#[derive(Clone, Copy)]
pub struct Filled<'c> {
    pub code: &'c dyn Code,
    pub instances: &'c Instances,
}

impl Code for Filled<'_> {
    fn body(&self, def: DefId) -> Option<&Body> {
        self.code.body(def)
    }

    fn instance(&self, key: &Key) -> Option<&Body> {
        self.instances.get(key).map(|m| &m.body)
    }
}

#[cfg(test)]
mod tests;
