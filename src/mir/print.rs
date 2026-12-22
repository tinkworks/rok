//! The text form of MIR, which `parse` reads. docs/mir.md shows it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use super::{ArgsId, Body, Called, Callee, Inst, InstId, Instance, List, Op, Operand, PlaceId, Step, Use};
use crate::check::{ScalarKind, Ty, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::NodeId;

/// Functions as text, with the structs they use and the functions they call. `name` has to give each definition
/// another name, and none that is a type's: `str`, `bool`, `i`, `u` or `T` and a number.
///
/// A struct that is given types is written once for each list of them, and so is a function that is called with some and
/// isn't among these: a body doesn't say what they are with others.
///
/// Everything is in the order of the definitions' numbers, so what `parse` numbers again stays in order.
pub fn print(bodies: &[(DefId, &Body)], name: &dyn Fn(DefId) -> String) -> String {
    let mut items: BTreeMap<(DefId, String), String> = BTreeMap::new();
    for &(def, body) in bodies {
        items.insert((def, String::new()), function(name(def), body, name));
    }
    let whole: BTreeSet<DefId> = bodies.iter().map(|b| b.0).collect();
    for &(_, body) in bodies {
        for s in &body.structs {
            let own = instance(body, s.of, name);
            items.entry((s.of.def, own)).or_insert_with_key(|(_, own)| {
                let fields = list(body, body.ty_list(s.fields).unwrap_or_default(), name);
                format!("struct {own} {{{fields}}}\n")
            });
        }
        for c in &body.callees {
            let Called::Fn(of) = c.of;
            if !whole.contains(&of.def) {
                items.entry((of.def, called(body, c, name))).or_insert_with(|| declaration(body, c, name));
            }
        }
    }
    items.into_values().collect::<Vec<_>>().join("\n")
}

fn list(body: &Body, tys: &[Ty], name: &dyn Fn(DefId) -> String) -> String {
    tys.iter().map(|&t| type_name(&body.types, t, name)).collect::<Vec<_>>().join(", ")
}

/// A function that is only called.
fn declaration(body: &Body, c: &Callee, name: &dyn Fn(DefId) -> String) -> String {
    let params = list(body, body.ty_list(c.params).unwrap_or_default(), name);
    format!("fn {}({params}){};\n", called(body, c, name), result(body, c.ret, c.exits, name))
}

fn called(body: &Body, c: &Callee, name: &dyn Fn(DefId) -> String) -> String {
    let Called::Fn(of) = c.of;
    instance(body, of, name)
}

/// A definition as it is used.
fn instance(body: &Body, of: Instance, name: &dyn Fn(DefId) -> String) -> String {
    instance_name(&body.types, of, name)
}

fn result(body: &Body, ret: Ty, exits: List, name: &dyn Fn(DefId) -> String) -> String {
    let mut out = String::new();
    if ret != Ty::UNIT {
        out = format!(" -> {}", type_name(&body.types, ret, name));
    }
    let exits = body.ty_list(exits).unwrap_or_default();
    if exits.iter().any(|&t| t != Ty::UNIT) {
        let carried = |&t: &Ty| if t == Ty::UNIT { "_".into() } else { type_name(&body.types, t, name) };
        out.push_str(&format!(" exits ({})", exits.iter().map(carried).collect::<Vec<_>>().join(", ")));
    } else if !exits.is_empty() {
        out.push_str(&format!(" exits {}", exits.len()));
    }
    out
}

/// A type as the text form writes it. Its marks aren't shown, since nothing sets one.
pub(super) fn type_name(types: &Types, ty: Ty, name: &dyn Fn(DefId) -> String) -> String {
    match types.kind(ty) {
        TypeKind::Error => "?".into(),
        TypeKind::Never => "!".into(),
        TypeKind::Unit => "()".into(),
        TypeKind::Str => "str".into(),
        TypeKind::Scalar(s) => {
            let lanes = if s.lanes == 1 { String::new() } else { format!("x{}", s.lanes) };
            match s.kind {
                ScalarKind::Bool => format!("bool{lanes}"),
                ScalarKind::Signed => format!("i{}{lanes}", s.bits),
                ScalarKind::Unsigned => format!("u{}{lanes}", s.bits),
            }
        }
        TypeKind::Struct(of) => instance_name(types, of, name),
        TypeKind::Param(n) => format!("T{n}"),
        TypeKind::Array { elem, len } => format!("[{}; {len}]", type_name(types, elem, name)),
        TypeKind::Slice { elem } => format!("[{}]", type_name(types, elem, name)),
        TypeKind::Ref { mutable, to, .. } => format!("&{}{}", if mutable { "mut " } else { "" }, type_name(types, to, name)),
    }
}

pub(super) fn instance_name(types: &Types, of: Instance, name: &dyn Fn(DefId) -> String) -> String {
    let args = types.args(of.args);
    if args.is_empty() {
        return name(of.def);
    }
    format!("{}<{}>", name(of.def), args.iter().map(|&t| type_name(types, t, name)).collect::<Vec<_>>().join(", "))
}

fn function(own: String, body: &Body, name: &dyn Fn(DefId) -> String) -> String {
    let mut p = Printer { body, name, out: String::new(), values: vec![0; body.insts.len()], loops: vec![0; body.insts.len()], depth: 1 };
    let (mut values, mut loops) = (0, 0);
    for (i, inst) in body.insts.iter().enumerate() {
        let id = InstId(super::index(i));
        if body.value_ty(id).is_some() {
            p.values[i] = values;
            values += 1;
        }
        if matches!(inst.op, Op::Loop { .. }) {
            p.loops[i] = loops;
            loops += 1;
        }
    }
    let params: Vec<_> = body.locals.iter().take(body.params as usize).enumerate().collect();
    let params: Vec<_> = params.iter().map(|(i, l)| format!("_{i}: {}{}", type_name(&body.types, l.ty, name), node(l.node))).collect();
    let given: Vec<_> = (0..body.type_params).map(|n| format!("T{n}")).collect();
    let given = if given.is_empty() { String::new() } else { format!("<{}>", given.join(", ")) };
    p.out = format!("fn {own}{given}({}){} {{\n", params.join(", "), result(body, body.ret, body.exits, name));
    for (i, &inst) in body.insts.iter().enumerate() {
        p.inst(InstId(super::index(i)), inst);
    }
    p.out.push_str("}\n");
    p.out
}

/// The node something comes from. The first is left out: what is written by hand has none.
fn node(n: NodeId) -> String {
    if n.0 == 0 { String::new() } else { format!(" @{}", n.0) }
}

struct Printer<'b> {
    body: &'b Body,
    name: &'b dyn Fn(DefId) -> String,
    out: String,
    /// The number each value and each loop is shown by.
    values: Vec<u32>,
    loops: Vec<u32>,
    depth: usize,
}

impl Printer<'_> {
    fn ty(&self, ty: Ty) -> String {
        type_name(&self.body.types, ty, self.name)
    }

    fn operand(&self, o: Operand) -> String {
        match o.get() {
            Use::Value(v) => format!("%{}", self.values.get(v.index()).copied().unwrap_or(u32::MAX)),
            Use::Copy(l) => format!("_{}", l.0),
            Use::Move(l) => format!("move _{}", l.0),
            Use::Const(c) => self.constant(c.index()),
        }
    }

    fn constant(&self, i: usize) -> String {
        let Some(c) = self.body.consts.get(i) else { return "?".into() };
        match self.body.types.kind(c.ty) {
            TypeKind::Scalar(s) if s.kind == ScalarKind::Bool => (c.bits != 0).to_string(),
            TypeKind::Scalar(s) => {
                let int = super::number::Int { signed: s.kind == ScalarKind::Signed, bits: s.bits.clamp(1, 64) };
                format!("{}{}", int.read(c.bits), self.ty(c.ty))
            }
            _ => {
                let text = usize::try_from(c.bits).ok().and_then(|i| self.body.strings.get(i)).map_or("", |s| s);
                quoted(text)
            }
        }
    }

    fn operands(&self, args: &[Operand]) -> String {
        args.iter().map(|&a| self.operand(a)).collect::<Vec<_>>().join(", ")
    }

    fn args(&self, first: ArgsId, len: usize) -> String {
        self.operands(self.body.args(first, len).unwrap_or_default())
    }

    fn place(&self, id: PlaceId) -> String {
        let Some(&p) = self.body.places.get(id.index()) else { return "?".into() };
        let mut out = format!("_{}", p.local.0);
        for s in self.body.steps(p).unwrap_or_default() {
            match s {
                Step::Deref => out.push_str(".*"),
                Step::Field(i) => out.push_str(&format!(".{i}")),
                Step::Index(i) => out.push_str(&format!("[{}]", self.operand(*i))),
            }
        }
        out
    }

    fn label(&self, of: InstId) -> String {
        format!("'{}", self.loops.get(of.index()).copied().unwrap_or(u32::MAX))
    }

    fn call(&self, callee: super::CalleeId, args: ArgsId) -> String {
        let Some(c) = self.body.callees.get(callee.index()) else { return "?".into() };
        format!("call {}({})", called(self.body, c, self.name), self.args(args, c.params.len as usize))
    }

    fn inst(&mut self, id: InstId, Inst { op, node: from }: Inst) {
        if matches!(op, Op::Else { .. } | Op::End { .. }) {
            self.depth = self.depth.saturating_sub(1).max(1);
        }
        let text = self.op(id, op);
        let _ = writeln!(self.out, "{:1$}{text}{2}", "", self.depth * 2, node(from));
        if matches!(op, Op::If { .. } | Op::Else { .. } | Op::Loop { .. } | Op::OnExit { .. }) {
            self.depth += 1;
        }
    }

    fn op(&self, id: InstId, op: Op) -> String {
        let o = |x: Operand| self.operand(x);
        let text = match op {
            Op::Live(l) => format!("live _{}: {}", l.0, self.body.local_ty(l).map_or("?".into(), |t| self.ty(t))),
            Op::Dead(l) => format!("dead _{}", l.0),
            Op::Set { to, value } => format!("_{} = {}", to.0, o(value)),
            Op::Load { from, .. } => format!("load {}", self.place(from)),
            Op::Store { to, value } => format!("{} = {}", self.place(to), o(value)),
            Op::Copy { to, from } => format!("{} = copy {}", self.place(to), self.place(from)),
            Op::Make { to, parts } => {
                let len = match self.body.local_ty(to).map(|t| self.body.types.kind(t)) {
                    Some(TypeKind::Struct(_)) => self.body.local_ty(to).and_then(|t| self.body.fields(t)).map_or(0, <[Ty]>::len),
                    Some(TypeKind::Array { len, .. }) => usize::try_from(len).unwrap_or(0),
                    _ => 0,
                };
                format!("_{} = make({})", to.0, self.args(parts, len))
            }
            Op::Fill { to, value } => format!("_{} = fill {}", to.0, o(value)),
            Op::Ref { ty, place } => {
                let mutable = matches!(self.body.types.kind(ty), TypeKind::Ref { mutable: true, .. });
                format!("ref {}{}", if mutable { "mut " } else { "" }, self.place(place))
            }
            Op::Coerce { ty, value } => format!("coerce {} to {}", o(value), self.ty(ty)),
            Op::Len { of } => format!("len {}", o(of)),
            Op::Bounds { index, len } => format!("bounds {}, {}", o(index), o(len)),
            Op::Binary { op, overflow, left, right, .. } => {
                let how = if op.can_overflow() { format!("{}_", overflow.name()) } else { String::new() };
                format!("{how}{} {}, {}", op.name(), o(left), o(right))
            }
            Op::Compare { op, left, right, .. } => format!("{} {}, {}", op.name(), o(left), o(right)),
            Op::Neg { overflow, of, .. } => format!("{}_neg {}", overflow.name(), o(of)),
            Op::Not { of, .. } => format!("not {}", o(of)),
            Op::Convert { fit, ty, of } => format!("{}_convert {} to {}", fit.name(), o(of), self.ty(ty)),
            Op::Call { callee, args } => self.call(callee, args),
            Op::CallInto { callee, args, to } => format!("_{} = {}", to.0, self.call(callee, args)),
            Op::CallBuiltin { which, ty, args } => {
                let to = if ty == Ty::UNIT { String::new() } else { format!(" to {}", self.ty(ty)) };
                format!("{} {}{to}", which.name(), self.args(args, which.arity()))
            }
            Op::Discard { value } => format!("discard {}", o(value)),
            Op::If { cond, .. } => format!("if {} {{", o(cond)),
            Op::Else { .. } => "} else {".into(),
            Op::Loop { .. } => format!("loop {} {{", self.label(id)),
            Op::OnExit { exit, to: None, .. } => format!("on_exit {exit} {{"),
            Op::OnExit { exit, to: Some(l), .. } => {
                format!("on_exit {exit}, _{}: {} {{", l.0, self.body.local_ty(l).map_or("?".into(), |t| self.ty(t)))
            }
            Op::End { .. } => "}".into(),
            Op::Break { of } => format!("break {}", self.label(of)),
            Op::Continue { of } => format!("continue {}", self.label(of)),
            Op::BreakUnless { cond, of } => format!("break {} unless {}", self.label(of), o(cond)),
            Op::Return { value: Some(v) } => format!("return {}", o(v)),
            Op::Return { value: None } => "return".into(),
            Op::Exit { exit, value: Some(v) } => format!("exit {exit}, {}", o(v)),
            Op::Exit { exit, value: None } => format!("exit {exit}"),
        };
        if self.body.value_ty(id).is_some() { format!("%{} = {text}", self.values[id.index()]) } else { text }
    }
}

/// A string as rok writes one, in ASCII.
fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            ' '..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
        }
    }
    out.push('"');
    out
}
