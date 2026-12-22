//! Generated MIR for the tests: valid programs that end, with every operation in them somewhere. Some have type
//! parameters, and come with the program that says the same without them.

use std::collections::HashMap;

use super::{Arg, BinOp, Builder, CmpOp, Defs, Fit, Instance, Label, LocalId, Overflow, Program, Proj, index, is_value};
use crate::check::{Scalar, ScalarKind, Space, Ty, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::NodeId;
use crate::testgen::Rng;

/// What the program defines: structs first, then functions, each of which calls only those before it.
#[derive(Default)]
struct World {
    types: Types,
    items: Vec<Item>,
}

struct Item {
    type_params: usize,
    parts: Vec<Ty>,
    ret: Ty,
    exits: Vec<Ty>,
}

impl Defs for World {
    fn types(&self, _: DefId) -> Option<&Types> {
        Some(&self.types)
    }

    fn part(&self, def: DefId, i: usize) -> Option<Ty> {
        self.items[def.0 as usize].parts.get(i).copied()
    }

    fn ret(&self, def: DefId) -> Ty {
        self.items[def.0 as usize].ret
    }

    fn exit(&self, def: DefId, i: usize) -> Option<Ty> {
        self.items[def.0 as usize].exits.get(i).copied()
    }
}

impl World {
    /// A type with these for its type parameters.
    fn fill(&mut self, ty: Ty, given: &[Ty]) -> Ty {
        let kind = match self.types.kind(ty) {
            TypeKind::Param(n) => return given[n as usize],
            TypeKind::Array { elem, len } => TypeKind::Array { elem: self.fill(elem, given), len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: self.fill(elem, given) },
            TypeKind::Ref { space, mutable, to } => TypeKind::Ref { space, mutable, to: self.fill(to, given) },
            TypeKind::Struct(of) => TypeKind::Struct(self.fill_instance(of, given)),
            _ => return ty,
        };
        self.types.add_kind(kind)
    }

    fn fill_instance(&mut self, of: Instance, given: &[Ty]) -> Instance {
        let args: Vec<Ty> = self.types.args(of.args).to_vec().into_iter().map(|ty| self.fill(ty, given)).collect();
        Instance { args: self.types.add_args(&args), ..of }
    }

    /// The parts, the result and the exits of a definition that is given types.
    fn instance(&mut self, of: Instance) -> (Vec<Ty>, Ty, Vec<Ty>) {
        let given = self.types.args(of.args).to_vec();
        let Item { parts, ret, exits, .. } = &self.items[of.def.0 as usize];
        let (parts, ret, exits) = (parts.clone(), *ret, exits.clone());
        let parts = parts.into_iter().map(|ty| self.fill(ty, &given)).collect();
        (parts, self.fill(ret, &given), exits.into_iter().map(|ty| self.fill(ty, &given)).collect())
    }

    /// A type as the text form has it.
    fn written(&self, ty: Ty, names: &[String]) -> String {
        match self.types.kind(ty) {
            TypeKind::Scalar(Scalar { kind: ScalarKind::Bool, .. }) => "bool".into(),
            TypeKind::Scalar(s) => {
                let lanes = if s.lanes == 1 { String::new() } else { format!("x{}", s.lanes) };
                format!("{}{}{lanes}", if s.kind == ScalarKind::Signed { 'i' } else { 'u' }, s.bits)
            }
            TypeKind::Array { elem, len } => format!("[{}; {len}]", self.written(elem, names)),
            TypeKind::Struct(of) => self.written_instance(of, names),
            kind => panic!("{kind:?} is given to a definition"),
        }
    }

    fn written_instance(&self, of: Instance, names: &[String]) -> String {
        let args: Vec<String> = self.types.args(of.args).iter().map(|&ty| self.written(ty, names)).collect();
        let name = &names[of.def.0 as usize];
        if args.is_empty() { name.clone() } else { format!("{name}<{}>", args.join(", ")) }
    }
}

/// The program without type parameters: a definition for each instance.
#[derive(Default)]
struct Twin {
    world: World,
    names: Vec<String>,
    /// The definition for each instance, whose types are of the other world, as all below.
    places: HashMap<Instance, DefId>,
    /// Functions that have no body yet.
    todo: Vec<(Instance, DefId)>,
    /// What the function that is made is given.
    given: Vec<Ty>,
}

impl Twin {
    fn ty(&mut self, world: &mut World, names: &[String], ty: Ty) -> Ty {
        if ty.made_index().is_none() {
            return ty;
        }
        let kind = match world.types.kind(ty) {
            TypeKind::Param(n) => return self.ty(world, names, self.given[n as usize]),
            TypeKind::Array { elem, len } => TypeKind::Array { elem: self.ty(world, names, elem), len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: self.ty(world, names, elem) },
            TypeKind::Ref { space, mutable, to } => TypeKind::Ref { space, mutable, to: self.ty(world, names, to) },
            TypeKind::Struct(of) => {
                let of = world.fill_instance(of, &self.given);
                TypeKind::Struct(self.def(world, names, of).into())
            }
            kind @ TypeKind::Scalar(_) => kind,
            _ => return ty,
        };
        self.world.types.add_kind(kind)
    }

    fn def(&mut self, world: &mut World, names: &[String], of: Instance) -> DefId {
        if let Some(&def) = self.places.get(&of) {
            return def;
        }
        let def = DefId(index(self.names.len()));
        self.places.insert(of, def);
        self.names.push(world.written_instance(of, names));
        self.world.items.push(Item { type_params: 0, parts: Vec::new(), ret: Ty::UNIT, exits: Vec::new() });
        let (parts, ret, exits) = world.instance(of);
        let parts = parts.into_iter().map(|ty| self.ty(world, names, ty)).collect();
        let exits = exits.into_iter().map(|ty| self.ty(world, names, ty)).collect();
        if ret != Ty::ERROR {
            self.todo.push((of, def));
        }
        self.world.items[def.0 as usize] = Item { type_params: 0, parts, ret: self.ty(world, names, ret), exits };
        def
    }
}

/// Types are the world's; the builder is asked for its own when an operation needs one.
#[derive(Clone, Copy)]
struct Var {
    local: LocalId,
    ty: Ty,
    holds: bool,
    /// The region it began in.
    region: usize,
    /// A loop's counter isn't written to, so that the loop ends.
    fixed: bool,
}

struct Gen<'r> {
    rng: &'r mut Rng,
    world: World,
    names: Vec<String>,
    /// Whether definitions have type parameters.
    generic: bool,
    /// How many the one has that is made.
    type_params: usize,
    /// Where the bodies go that are made, if not into the program with type parameters.
    twin: Option<Twin>,
    b: Builder,
    vars: Vec<Var>,
    /// The regions around, by number.
    regions: Vec<usize>,
    numbered: usize,
    loops: Vec<Label>,
    calls: usize,
    /// How many of the functions can be called.
    callable: usize,
    nodes: u32,
}

/// How deep an expression goes.
const DEEP: usize = 3;

pub(super) fn program(seed: u64) -> Program {
    let mut rng = Rng(seed);
    let mut g = Gen::new(&mut rng, false);
    let (bodies, _) = g.program();
    Program { names: g.names, bodies }
}

/// A program with type parameters, and the same without: made by the same steps, but with each type and each definition
/// that is given types written out.
pub(super) fn generic(seed: u64) -> (Program, Program) {
    let mut rng = Rng(seed);
    let mut g = Gen::new(&mut rng, true);
    let (bodies, begins) = g.program();
    let main = bodies[bodies.len() - 1].0;

    let mut twin = Twin::default();
    twin.def(&mut g.world, &g.names, main.into());
    let structs = g.structs();
    let mut own = Vec::new();
    while let Some((of, def)) = twin.todo.pop() {
        twin.given = g.world.types.args(of.args).to_vec();
        g.twin = Some(twin);
        let i = of.def.0 as usize;
        // The same choices again.
        (g.rng.0, g.nodes, g.numbered) = begins[i - structs];
        own.push((def, g.function(i, structs)));
        twin = g.twin.take().unwrap();
    }
    own.sort_unstable_by_key(|b| b.0);
    (Program { names: g.names, bodies }, Program { names: twin.names, bodies: own })
}

/// What the choices in a function follow from.
type Begin = (u64, u32, usize);

impl<'r> Gen<'r> {
    fn new(rng: &'r mut Rng, generic: bool) -> Self {
        Gen {
            rng,
            world: World::default(),
            names: Vec::new(),
            generic,
            type_params: 0,
            twin: None,
            b: Builder::new(),
            vars: Vec::new(),
            regions: vec![0],
            numbered: 0,
            loops: Vec::new(),
            calls: 0,
            callable: 0,
            nodes: 0,
        }
    }

    /// How many type parameters the next definition has.
    fn next_type_params(&mut self) -> usize {
        self.type_params = if self.generic { self.rng.below(3) } else { 0 };
        self.type_params
    }

    /// Every body, and how each began.
    fn program(&mut self) -> (Vec<(DefId, super::Body)>, Vec<Begin>) {
        let g = self;
        let structs = g.rng.below(4);
        for i in 0..structs {
            let type_params = g.next_type_params();
            let parts = (0..g.rng.below(5)).map(|_| g.storable(0)).collect();
            g.world.items.push(Item { type_params, parts, ret: Ty::ERROR, exits: Vec::new() });
            g.names.push(format!("S{i}"));
        }
        let fns = 1 + g.rng.below(4);
        for i in 0..fns {
            let type_params = g.next_type_params();
            // One of each type parameter first: there is no other way to come by one.
            let mut parts: Vec<Ty> = (0..type_params).map(|n| g.world.types.add_kind(TypeKind::Param(index(n)))).collect();
            parts.extend((0..g.rng.below(4)).map(|_| g.any()).collect::<Vec<_>>());
            let ret = match g.rng.below(4) {
                0 => Ty::UNIT,
                1 => g.storable(0),
                _ => g.int(),
            };
            // One that carries nothing, and one that does.
            let exits = if g.rng.chance(30) { vec![Ty::UNIT, g.storable(0)] } else { Vec::new() };
            g.world.items.push(Item { type_params, parts, ret, exits });
            g.names.push(format!("f{i}"));
        }
        g.world.items.push(Item { type_params: 0, parts: Vec::new(), ret: Ty::UNIT, exits: Vec::new() });
        g.names.push("main".into());
        let (mut bodies, mut begins) = (Vec::new(), Vec::new());
        for def in structs..g.world.items.len() {
            begins.push((g.rng.0, g.nodes, g.numbered));
            bodies.push((DefId(index(def)), g.function(def, structs)));
        }
        (bodies, begins)
    }
}

impl Gen<'_> {
    // Types.

    fn int(&mut self) -> Ty {
        let scalar = |kind, bits, lanes| TypeKind::Scalar(Scalar { kind, bits, lanes });
        match self.rng.below(8) {
            0..=2 => Ty::I64,
            3 | 4 => Ty::U64,
            5 => self.world.types.add_kind(scalar(ScalarKind::Signed, 32, 1)),
            6 => self.world.types.add_kind(scalar(ScalarKind::Unsigned, 8, 1)),
            _ => self.world.types.add_kind(scalar(ScalarKind::Signed, 32, 4)),
        }
    }

    fn storable(&mut self, depth: usize) -> Ty {
        let structs = self.structs();
        if self.type_params > 0 && self.rng.chance(40) {
            let n = index(self.rng.below(self.type_params));
            return self.world.types.add_kind(TypeKind::Param(n));
        }
        match self.rng.below(7) {
            0 => Ty::BOOL,
            1 if depth < 2 => {
                let elem = self.storable(depth + 1);
                let len = self.rng.below(4) as u64;
                self.world.types.add_kind(TypeKind::Array { elem, len })
            }
            2 | 3 if structs > 0 && (depth < 3 || !self.generic) => {
                let def = self.rng.below(structs);
                let of = self.given(def, depth);
                self.world.types.add_kind(TypeKind::Struct(of))
            }
            _ => self.int(),
        }
    }

    fn structs(&self) -> usize {
        self.world.items.iter().take_while(|i| i.ret == Ty::ERROR).count()
    }

    /// A definition with a type for each of its type parameters.
    fn given(&mut self, def: usize, depth: usize) -> Instance {
        let given: Vec<Ty> = (0..self.world.items[def].type_params).map(|_| self.storable(depth + 1)).collect();
        Instance { def: DefId(index(def)), args: self.world.types.add_args(&given) }
    }

    fn any(&mut self) -> Ty {
        let ty = self.storable(0);
        match self.rng.below(8) {
            0 => Ty::STR,
            1 | 2 => {
                let to = if self.rng.chance(50) { self.world.types.add_kind(TypeKind::Slice { elem: ty }) } else { ty };
                let mutable = self.rng.chance(50);
                self.world.types.add_kind(TypeKind::Ref { space: Space::Host, mutable, to })
            }
            _ => ty,
        }
    }

    fn ty(&mut self, ty: Ty) -> Ty {
        match &mut self.twin {
            Some(t) => {
                let ty = t.ty(&mut self.world, &self.names, ty);
                self.b.ty(&t.world.types, ty, &t.world)
            }
            None => self.b.ty(&self.world.types, ty, &self.world),
        }
    }

    fn kind(&self, ty: Ty) -> TypeKind {
        self.world.types.kind(ty)
    }

    // Functions.

    fn function(&mut self, def: usize, structs: usize) -> super::Body {
        let Item { type_params, parts, ret, exits } = &self.world.items[def];
        let (type_params, parts, ret, exits) = (*type_params, parts.clone(), *ret, exits.clone());
        self.callable = def;
        self.type_params = type_params;
        if self.twin.is_none() {
            self.b.type_params(index(type_params));
        }
        self.vars.clear();
        self.calls = 0;
        for (i, ty) in parts.into_iter().enumerate() {
            let own = self.ty(ty);
            let local = self.b.param(own, NodeId(self.nodes));
            // The one of each type parameter stays.
            self.vars.push(Var { local, ty, holds: true, region: 0, fixed: i < type_params });
        }
        let own = self.ty(ret);
        self.b.returns(own);
        let exits: Vec<Ty> = exits.into_iter().map(|ty| self.ty(ty)).collect();
        self.b.exits(&exits);
        if def + 1 == self.world.items.len() {
            // Every struct is used somewhere, so that the text names it, and each function is called.
            for i in 0..structs {
                let of = self.given(i, 0);
                let ty = self.world.types.add_kind(TypeKind::Struct(of));
                self.var(ty);
            }
            for f in structs..def {
                self.call_statement(f);
            }
        }
        let n = 1 + self.rng.below(6);
        self.statements(n, 0);
        if self.b.reachable() {
            self.leave(ret);
        }
        self.b.finish()
    }

    /// Returns, whatever the function returns.
    fn leave(&mut self, ret: Ty) {
        if ret == Ty::UNIT {
            self.b.ret(None);
        } else {
            let v = self.operand(ret, 0);
            self.b.ret(Some(v));
        }
    }

    fn statements(&mut self, n: usize, depth: usize) {
        for _ in 0..n {
            if !self.b.reachable() {
                break;
            }
            self.nodes += 1;
            self.b.at(NodeId(self.nodes));
            self.statement(depth);
        }
    }

    /// A region: its locals end with it.
    fn block(&mut self, n: usize, depth: usize) {
        self.numbered += 1;
        self.regions.push(self.numbered);
        let first = self.vars.len();
        self.statements(n, depth);
        self.end_vars(first);
        self.regions.pop();
    }

    fn end_vars(&mut self, first: usize) {
        for v in self.vars.drain(first..).rev() {
            self.b.dead(v.local);
        }
    }

    fn statement(&mut self, depth: usize) {
        match self.rng.below(16) {
            0 | 1 => {
                let ty = self.storable(0);
                self.var(ty);
            }
            2 | 3 => self.write(),
            4 => {
                let v = self.operand(Ty::I64, 0);
                self.b.print_i64(v);
            }
            5 => {
                let v = self.operand(Ty::STR, 0);
                self.b.print(v);
            }
            6 | 7 if depth < 3 => self.branch(depth),
            8 | 9 if self.loops.len() < 2 && depth < 3 => self.count(depth),
            10 | 11 if self.loops.is_empty() && self.calls < 2 => {
                let first = self.structs();
                if self.callable > first {
                    let f = first + self.rng.below(self.callable - first);
                    self.call_statement(f);
                }
            }
            12 => self.move_var(),
            13 => {
                let ty = self.int();
                let v = self.binary(ty, 0);
                self.b.discard(v);
            }
            14 => {
                let elem = self.storable(0);
                let to = self.world.types.add_kind(TypeKind::Slice { elem });
                let ty = self.world.types.add_kind(TypeKind::Ref { space: Space::Host, mutable: true, to });
                self.var(ty);
            }
            _ => self.whole_copy(),
        }
    }

    fn branch(&mut self, depth: usize) {
        let cond = self.operand(Ty::BOOL, 1);
        self.b.begin_if(cond);
        let n = 1 + self.rng.below(3);
        self.block(n, depth + 1);
        if self.rng.chance(40) {
            self.jump();
        }
        if self.rng.chance(50) {
            self.b.begin_else();
            self.block(1, depth + 1);
            if self.rng.chance(20) {
                self.jump();
            }
        }
        self.b.end();
    }

    /// Leaves the region: what comes next in it isn't made.
    fn jump(&mut self) {
        let first = self.vars.len();
        let loops = self.loops.len();
        let exits = self.world.items[self.callable].exits.clone();
        match self.rng.below(4) {
            0 | 1 if loops > 0 => {
                let l = self.loops[self.rng.below(loops)];
                self.b.break_(l);
            }
            2 if loops > 0 => {
                let l = self.loops[self.rng.below(loops)];
                self.b.continue_(l);
            }
            3 if !exits.is_empty() => {
                let i = self.rng.below(exits.len());
                let value = (exits[i] != Ty::UNIT).then(|| self.operand(exits[i], 0));
                self.b.exit(1 + u16::try_from(i).unwrap(), value);
            }
            _ => self.leave(self.world.items[self.callable].ret),
        }
        // What began for the value it leaves with ended with the region.
        self.vars.truncate(first);
        // Dead code: none of it may show.
        if self.rng.chance(50) {
            self.b.begin_loop();
            let ty = self.storable(0);
            let own = self.ty(ty);
            let l = self.b.local(own);
            let v = self.b.load(l, &[]);
            self.b.print_i64(v);
            self.b.begin_if(v);
            self.b.begin_else();
            self.b.end();
            self.b.dead(l);
            self.b.end();
        }
    }

    /// A loop of a few turns.
    fn count(&mut self, depth: usize) {
        let first = self.vars.len();
        let turns = self.rng.below(4) as u64;
        let c = self.b.local(Ty::U64);
        self.b.set(c, Arg::u64(0));
        self.vars.push(Var { local: c, ty: Ty::U64, holds: true, region: *self.regions.last().unwrap(), fixed: true });
        let label = self.b.begin_loop();
        self.loops.push(label);
        let more = self.b.compare(CmpOp::Lt, Arg::Copy(c), Arg::u64(turns));
        self.b.break_unless(more, label);
        let next = self.b.binary(BinOp::Add, Overflow::Wraps, Arg::Copy(c), Arg::u64(1));
        self.b.set(c, next);
        let n = 1 + self.rng.below(3);
        self.block(n, depth + 1);
        self.loops.pop();
        self.b.end();
        self.end_vars(first);
    }

    /// A function of the world as the builder's, with what it is given.
    fn callee(&mut self, of: Instance) -> Instance {
        if let Some(t) = &mut self.twin {
            let of = self.world.fill_instance(of, &t.given);
            return t.def(&mut self.world, &self.names, of).into();
        }
        let given: Vec<Ty> = self.world.types.args(of.args).to_vec().into_iter().map(|ty| self.ty(ty)).collect();
        self.b.instance(of.def, &given)
    }

    /// Calls a function, and does something with its result.
    fn call_statement(&mut self, f: usize) {
        self.calls += 1;
        let of = self.given(f, 0);
        let (parts, ret, exits) = self.world.instance(of);
        // What is made for one argument mustn't come after the value of another begins.
        let args: Vec<Arg> = parts.iter().map(|&p| self.operand(p, 1)).collect();
        let handle = |g: &mut Self| {
            for (e, &ty) in (1..).zip(&exits) {
                let first = g.vars.len();
                let own = g.ty(ty);
                if let Some(local) = g.b.begin_on_exit(e, own) {
                    // In no region that `move_var` moves from.
                    g.vars.push(Var { local, ty, holds: true, region: usize::MAX, fixed: false });
                }
                g.block(1, 3);
                if g.b.reachable() {
                    g.jump();
                }
                g.vars.truncate(first);
                g.b.end();
            }
        };
        if ret == Ty::UNIT || is_value(&self.world.types, ret) {
            let own = self.callee(of);
            let v = self.b.call(own, self.twin.as_ref().map_or(&self.world, |t| &t.world), &args);
            handle(self);
            match v {
                Some(v) if ret == Ty::I64 => self.b.print_i64(v),
                Some(v) => self.b.discard(v),
                None => {}
            }
        } else {
            let ty = self.ty(ret);
            let to = self.b.local(ty);
            let own = self.callee(of);
            self.b.call_into(to, own, self.twin.as_ref().map_or(&self.world, |t| &t.world), &args);
            handle(self);
            self.vars.push(Var { local: to, ty: ret, holds: true, region: *self.regions.last().unwrap(), fixed: false });
        }
    }

    /// `y = move x`, of what began in this region, so that no other way leads past it.
    fn move_var(&mut self) {
        let here = *self.regions.last().unwrap();
        let from: Vec<usize> =
            (0..self.vars.len()).filter(|&i| self.vars[i].holds && self.vars[i].region == here && !self.vars[i].fixed).collect();
        if from.is_empty() {
            return;
        }
        let i = from[self.rng.below(from.len())];
        let Var { local, ty, .. } = self.vars[i];
        let own = self.ty(ty);
        let to = self.b.local(own);
        self.b.set(to, Arg::Move(local));
        self.vars[i].holds = false;
        self.vars.push(Var { local: to, ty, holds: true, region: here, fixed: false });
        if self.rng.chance(50) {
            self.b.set(local, Arg::Copy(to));
            self.vars[i].holds = true;
        }
    }

    /// Writes to a whole variable or to a place in one.
    fn write(&mut self) {
        let ty = self.storable(0);
        if self.rng.chance(50)
            && let Some((local, plan)) = self.plan(ty, true, 1)
        {
            // The value first: a variable it needs begins before the place's index is made.
            let v = self.operand(ty, 1);
            let path = self.path(&plan, local);
            self.b.store(local, &path, v);
            return;
        }
        // A reference only to a variable that ends with what it is to.
        let here = *self.regions.last().unwrap();
        let fits = |v: &Var| v.region == here || !matches!(self.kind(v.ty), TypeKind::Ref { .. });
        let to: Vec<Var> =
            self.vars.iter().copied().filter(|v| v.holds && !v.fixed && is_value(&self.world.types, v.ty) && fits(v)).collect();
        if !to.is_empty() {
            let to = to[self.rng.below(to.len())];
            let v = self.operand(to.ty, 0);
            self.b.set(to.local, v);
        }
    }

    /// From place to place.
    fn whole_copy(&mut self) {
        let ty = self.storable(0);
        if is_value(&self.world.types, ty) {
            return;
        }
        if let (Some((to, p)), Some((from, q))) = (self.plan(ty, true, 1), self.plan(ty, false, 0)) {
            let (p, q) = (self.path(&p, to), self.path(&q, from));
            self.b.copy(to, &p, from, &q);
        }
    }

    // Values.

    /// A new variable that holds something.
    fn var(&mut self, ty: Ty) -> LocalId {
        // What it is made of, first: the locals are ended in the reverse of their order, whatever they hold.
        let kind = self.kind(ty);
        let from = match kind {
            TypeKind::Struct(of) => {
                let (parts, ..) = self.world.instance(of);
                Err(parts.into_iter().map(|p| self.operand(p, 1)).collect::<Vec<_>>())
            }
            TypeKind::Array { elem, len } if len > 0 && self.rng.chance(50) => Err((0..len).map(|_| self.operand(elem, 1)).collect()),
            TypeKind::Array { elem, .. } => Ok(self.operand(elem, 1)),
            _ => Ok(self.operand(ty, 0)),
        };
        let own = self.ty(ty);
        let local = self.b.local(own);
        match (from, kind) {
            (Err(parts), _) => self.b.make(local, &parts),
            (Ok(v), TypeKind::Array { .. }) => self.b.fill(local, v),
            (Ok(v), _) => self.b.set(local, v),
        }
        self.vars.push(Var { local, ty, holds: true, region: *self.regions.last().unwrap(), fixed: false });
        local
    }

    /// An operand of any type, whose value is used in this region.
    fn operand(&mut self, ty: Ty, depth: usize) -> Arg {
        let vars: Vec<LocalId> = self.vars.iter().filter(|v| v.holds && v.ty == ty).map(|v| v.local).collect();
        if !vars.is_empty() && self.rng.chance(50) {
            return Arg::Copy(vars[self.rng.below(vars.len())]);
        }
        match self.kind(ty) {
            TypeKind::Scalar(s) => {
                if depth < DEEP
                    && self.rng.chance(30)
                    && let Some((from, plan)) = self.plan(ty, false, 0)
                {
                    let path = self.path(&plan, from);
                    return self.b.load(from, &path);
                }
                if s.kind == ScalarKind::Bool { self.boolean(depth) } else { self.number(ty, depth) }
            }
            TypeKind::Str => {
                let text = self.rng.pick(&["", "a", "Hello, world!", "\"quoted\"\n\\", "é \u{1F600}\0"]).to_owned();
                self.b.text(&text)
            }
            TypeKind::Ref { mutable, to, .. } => self.reference(ty, mutable, to),
            _ => Arg::Copy(self.var(ty)),
        }
    }

    fn reference(&mut self, ty: Ty, mutable: bool, to: Ty) -> Arg {
        if let TypeKind::Slice { elem } = self.kind(to) {
            if mutable && self.rng.chance(50) {
                let own = self.ty(ty);
                let len = Arg::Bits(Ty::I64, self.rng.below(4) as u64);
                return self.b.alloc_array(len, own);
            }
            let len = 1 + self.rng.below(3) as u64;
            let array = self.world.types.add_kind(TypeKind::Array { elem, len });
            let of = self.var(array);
            let r = self.b.reference(mutable, of, &[]);
            let own = self.ty(ty);
            return self.b.coerce(r, own);
        }
        let of = self.var(to);
        let r = self.b.reference(mutable, of, &[]);
        if !mutable && self.rng.chance(30) {
            self.b.discard(r);
            let r = self.b.reference(true, of, &[]);
            let own = self.ty(ty);
            return self.b.coerce(r, own);
        }
        r
    }

    fn boolean(&mut self, depth: usize) -> Arg {
        if depth >= DEEP || self.rng.chance(20) {
            return Arg::bool(self.rng.chance(50));
        }
        match self.rng.below(4) {
            0 => {
                let of = self.operand(Ty::BOOL, depth + 1);
                self.b.not(of)
            }
            1 => {
                let (l, r) = (self.operand(Ty::BOOL, depth + 1), self.operand(Ty::BOOL, depth + 1));
                self.b.binary(BinOp::Xor, Overflow::Stops, l, r)
            }
            _ => {
                let ty = [Ty::I64, Ty::U64][self.rng.below(2)];
                let (l, r) = (self.operand(ty, depth + 1), self.operand(ty, depth + 1));
                let op = CmpOp::ALL[self.rng.below(CmpOp::ALL.len())];
                self.b.compare(op, l, r)
            }
        }
    }

    fn constant(&mut self, ty: Ty) -> Arg {
        let bits = match self.rng.below(5) {
            0 => self.rng.next(),
            1 => self.rng.next() >> 1 | 1 << 63,
            _ => self.rng.below(10) as u64,
        };
        let own = self.ty(ty);
        let c = Arg::Bits(own, bits);
        // A type of the table's own is used at once, so that the table is in the order of the text.
        if own.made_index().is_some() { self.b.not(c) } else { c }
    }

    fn number(&mut self, ty: Ty, depth: usize) -> Arg {
        if depth >= DEEP || self.rng.chance(20) {
            return self.constant(ty);
        }
        match self.rng.below(6) {
            0 if ty == Ty::U64 => {
                let elem = self.storable(1);
                let to = self.world.types.add_kind(TypeKind::Slice { elem });
                let slice = self.world.types.add_kind(TypeKind::Ref { space: Space::Host, mutable: false, to });
                let of = self.operand(slice, depth + 1);
                self.b.len(of)
            }
            1 if ty == Ty::I64 || ty == Ty::U64 => {
                let from = if ty == Ty::I64 { Ty::U64 } else { Ty::I64 };
                let of = self.operand(from, depth + 1);
                let fit = if self.rng.chance(10) { Fit::Stops } else { [Fit::Wraps, Fit::Clamps][self.rng.below(2)] };
                self.b.convert(fit, of, ty)
            }
            2 => {
                let of = self.operand(ty, depth + 1);
                let overflow = self.overflow();
                self.b.neg(overflow, of)
            }
            _ => self.binary(ty, depth),
        }
    }

    /// Mostly wrapping, or few programs would come far.
    fn overflow(&mut self) -> Overflow {
        if self.rng.chance(4) { Overflow::Stops } else { Overflow::Wraps }
    }

    fn binary(&mut self, ty: Ty, depth: usize) -> Arg {
        let op = BinOp::ALL[self.rng.below(BinOp::ALL.len())];
        let overflow = self.overflow();
        let left = self.operand(ty, depth + 1);
        let mut right = self.operand(ty, depth + 1);
        if matches!(op, BinOp::Div | BinOp::Rem) && self.rng.chance(80) {
            // Not zero.
            let own = self.ty(ty);
            right = self.b.binary(BinOp::Or, Overflow::Wraps, right, Arg::Bits(own, 1));
        }
        self.b.binary(op, overflow, left, right)
    }

    // Places.

    /// A way from some variable to a part of this type.
    fn plan(&mut self, want: Ty, write: bool, least: usize) -> Option<(LocalId, Vec<Hop>)> {
        for _ in 0..8 {
            if self.vars.is_empty() {
                return None;
            }
            let v = self.vars[self.rng.below(self.vars.len())];
            if !v.holds || v.fixed {
                continue;
            }
            let (mut ty, mut hops) = (v.ty, Vec::new());
            while ty != want || hops.len() < least {
                let (to, hop) = match self.kind(ty) {
                    TypeKind::Struct(of) => {
                        let (parts, ..) = self.world.instance(of);
                        if parts.is_empty() {
                            break;
                        }
                        let i = self.rng.below(parts.len());
                        (parts[i], Hop::Field(index(i)))
                    }
                    TypeKind::Array { elem, len } if len > 0 => (elem, Hop::Index(Some(len))),
                    TypeKind::Slice { elem } => (elem, Hop::Index(None)),
                    TypeKind::Ref { mutable, to, .. } if mutable || !write => (to, Hop::Deref),
                    _ => break,
                };
                ty = to;
                hops.push(hop);
            }
            if ty == want && hops.len() >= least {
                return Some((v.local, hops));
            }
        }
        None
    }

    /// The steps of a plan, with an index made and checked for each one.
    fn path(&mut self, plan: &[Hop], from: LocalId) -> Vec<Proj> {
        plan.iter()
            .map(|hop| match *hop {
                Hop::Field(i) => Proj::Field(i),
                Hop::Deref => Proj::Deref,
                Hop::Index(Some(len)) if self.rng.chance(50) => Proj::Index(Arg::u64(self.rng.next() % len)),
                Hop::Index(len) => {
                    // A number: nothing that begins a local, which would end after the place is used.
                    let i = if len.is_some() || self.rng.chance(30) { self.constant(Ty::U64) } else { Arg::u64(0) };
                    let len = len.map_or_else(|| self.b.len(Arg::Copy(from)), Arg::u64);
                    let i = if let Arg::Bits(..) = len { self.b.binary(BinOp::Rem, Overflow::Wraps, i, len) } else { i };
                    Proj::Index(self.b.bounds(i, len))
                }
            })
            .collect()
    }
}

enum Hop {
    Deref,
    Field(u32),
    /// Of an array of this length, or of a slice.
    Index(Option<u64>),
}
