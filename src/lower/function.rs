//! One function's typed body to MIR, by recursion from its block: a region opens before what is in it is made.
//! It is as deep as the parser lets expressions nest; chains of operators and of `else if` are loops.
//!
//! Three stacks follow what is being made: `live`, the locals begun and not ended, which end where the block
//! or statement they belong to does; `args`, operands that wait for their operation; and `path`, the steps of
//! places that do.

use std::cell::Cell;

use super::Refused;
use super::scan::{NAMED, scan};
use super::storage::extended;
use super::uses::Sigs;
use crate::borrow;
use crate::check::{self, BinOp, Body, Expr, ExprId, ExprKind, List, Ty, TypeKind, UnOp};
use crate::mir::{self, Arg, Builder, CmpOp, Defs as _, Fit, Label, LocalId, Overflow, Proj};
use crate::query::DefId;
use crate::syntax::NodeId;

/// Room that a thread uses again for each body.
#[derive(Default)]
struct Room {
    b: Builder,
    /// By expression, and by variable: see scan.rs.
    writes: Vec<u8>,
    changed: Vec<u8>,
    /// By variable, its local, once it has begun.
    homes: Vec<LocalId>,
    /// By local, what may write to it: nothing, if lowering made it.
    changes: Vec<u8>,
    live: Vec<LocalId>,
    args: Vec<Arg>,
    path: Vec<Proj>,
    chain: Vec<ExprId>,
    loops: Vec<Turn>,
    /// Variables that may have no value here, in order. Empty but after a `let` without one.
    unset: Vec<LocalId>,
    /// Values that live as long as the variable whose `let` is being made, in order, and their locals.
    extended: Vec<ExprId>,
    kept: Vec<(ExprId, LocalId)>,
    /// Where in `kept` those of the innermost `let` start.
    kept_from: usize,
    /// Of each type that fits in no register and was asked about, whether it is copied.
    copied: Vec<(Ty, bool)>,
}

thread_local! {
    static ROOM: Cell<Option<Box<Room>>> = const { Cell::new(None) };
}

/// Of a variable that needs no local, because its type has one value or none.
const NO_HOME: LocalId = LocalId(u32::MAX);

/// Where an expression's value goes.
#[derive(Clone, Copy)]
enum Want {
    /// Nowhere: it is a statement, or gives nothing.
    Nothing,
    /// To the whole of a local. `fresh`: which nothing reads before the expression is done.
    Into { to: LocalId, fresh: bool },
    /// Out of the function.
    Return,
}

/// A loop that is being made.
struct Turn {
    label: Label,
    /// Where its `break`s' values go.
    want: Want,
    /// What may be unset where it is left.
    unset: Vec<LocalId>,
}

/// A place: a local, and its steps in `path` from `from` to the end or to the next place's.
#[derive(Clone, Copy)]
struct Place {
    local: LocalId,
    from: usize,
    /// It is behind a `&`.
    shared: bool,
}

struct Lower<'t> {
    body: &'t Body,
    sigs: &'t Sigs<'t>,
    ret: Ty,
    /// The first reason why the result can't be used. What is made after it is thrown away.
    refused: Option<Refused>,
    r: Box<Room>,
}

pub(super) fn lower(body: &Body, def: DefId, sigs: &Sigs<'_>) -> Result<mir::Body, Refused> {
    let mut r = ROOM.take().unwrap_or_default();
    scan(body, &mut r.writes, &mut r.changed);
    r.copied.clear();
    r.homes.clear();
    r.homes.resize(body.locals.len(), NO_HOME);
    r.changes.clear();
    r.live.clear();
    r.unset.clear();
    r.kept.clear();
    r.kept_from = 0;
    let mut it = Lower { body, sigs, ret: sigs.ret(def), refused: None, r };
    it.function(def);
    let Lower { refused, mut r, .. } = it;
    if let Some(why) = refused {
        return Err(why);
    }
    let made = r.b.try_finish().map_err(|_| Refused::TooLarge);
    ROOM.set(Some(r));
    made
}

fn compare_op(op: BinOp) -> Option<CmpOp> {
    Some(match op {
        BinOp::Eq => CmpOp::Eq,
        BinOp::Ne => CmpOp::Ne,
        BinOp::Lt => CmpOp::Lt,
        BinOp::Le => CmpOp::Le,
        BinOp::Gt => CmpOp::Gt,
        BinOp::Ge => CmpOp::Ge,
        _ => return None,
    })
}

fn arithmetic_op(op: BinOp) -> mir::BinOp {
    match op {
        BinOp::Add => mir::BinOp::Add,
        BinOp::Sub => mir::BinOp::Sub,
        BinOp::Mul => mir::BinOp::Mul,
        BinOp::Div => mir::BinOp::Div,
        BinOp::Rem => mir::BinOp::Rem,
        BinOp::BitAnd => mir::BinOp::And,
        BinOp::BitOr => mir::BinOp::Or,
        BinOp::BitXor => mir::BinOp::Xor,
        BinOp::Shl => mir::BinOp::Shl,
        BinOp::Shr => mir::BinOp::Shr,
        _ => unreachable!("comparisons and the operators that skip an operand are made elsewhere"),
    }
}

impl Lower<'_> {
    fn function(&mut self, def: DefId) {
        let body = self.body;
        for (i, p) in body.locals[..body.params as usize].iter().enumerate() {
            let ty = self.ty(p.ty);
            self.r.homes[i] = self.r.b.param(ty, p.node);
            self.r.changes.push(self.r.changed[i]);
        }
        if self.ret == Ty::UNIT {
            // The builder returns at the end.
            return self.run(body.root, Want::Nothing);
        }
        if let Some(from) = self.sigs.types(def) {
            let ty = self.r.b.ty(from, self.ret, self.sigs);
            self.r.b.returns(ty);
        }
        self.run(body.root, Want::Return);
    }

    /// Something that borrow checking should have refused.
    fn mistake(&mut self, node: NodeId, what: &str) {
        // What is never reached isn't made, and nothing in it can go wrong.
        if self.r.b.reachable() {
            debug_assert!(false, "borrow checking let this through: {what}, at {node:?}");
            self.refused.get_or_insert(Refused::Mistake(node));
        }
    }

    fn at(&mut self, node: NodeId) {
        self.r.b.at(node);
    }

    // Types and locals.

    /// The MIR's type for one of the body's.
    fn ty(&mut self, ty: Ty) -> Ty {
        self.r.b.ty(&self.body.types, ty, self.sigs)
    }

    /// Whether a type fits in no register, so that a value of it is always in a local.
    fn is_whole(&self, ty: Ty) -> bool {
        matches!(self.body.types.kind(ty), TypeKind::Struct(_) | TypeKind::Array { .. })
    }

    /// Whether an expression of this type gives nothing to keep.
    fn is_nothing(ty: Ty) -> bool {
        ty == Ty::UNIT || ty == Ty::NEVER
    }

    /// Begins a local that lives until the statement or block it is in ends.
    fn begin(&mut self, ty: Ty, changes: u8) -> LocalId {
        let l = self.r.b.local(ty);
        if self.r.b.reachable() {
            self.r.changes.push(changes);
            self.r.live.push(l);
        }
        l
    }

    /// Ends the locals but for the first `keep`.
    fn end(&mut self, keep: usize) {
        while self.r.live.len() > keep
            && let Some(l) = self.r.live.pop()
        {
            self.r.b.dead(l);
            // Variables end the last first, and nothing asks about one that has.
            while self.r.unset.last().is_some_and(|&u| u >= l) {
                self.r.unset.pop();
            }
        }
    }

    /// Whether a value of this type is copied when a variable is used, and not moved out of it: as borrow checking says.
    fn is_copied(&mut self, ty: Ty) -> bool {
        if !self.is_whole(ty) {
            return true;
        }
        if let Some(known) = self.r.copied.iter().find(|c| c.0 == ty) {
            return known.1;
        }
        let mut sigs = self.sigs;
        let copied = borrow::copied(&self.body.types, ty, &mut sigs).expect("nothing is asked that could be a cycle");
        self.r.copied.push((ty, copied));
        copied
    }

    /// A local that lowering made for one use, as its operand.
    fn made_whole(&self, l: LocalId) -> Arg {
        if self.r.b.is_value(self.r.b.arg_ty(Arg::Copy(l))) { Arg::Copy(l) } else { Arg::Move(l) }
    }

    /// A variable's local, which has a value.
    fn home(&mut self, l: check::LocalId, node: NodeId) -> LocalId {
        let home = self.r.homes[l.0 as usize];
        if self.r.unset.binary_search(&home).is_ok() {
            self.mistake(node, "a variable is read that may have no value");
        }
        home
    }

    /// An operand that is used after something that does `later`: a variable that it may write to is copied first.
    fn hold(&mut self, arg: Arg, later: u8) -> Arg {
        let (Arg::Copy(l) | Arg::Move(l)) = arg else { return arg };
        if later == 0 || !self.r.b.reachable() || self.r.changes[l.index()] & later == 0 {
            return arg;
        }
        let ty = self.r.b.arg_ty(arg);
        if self.r.b.is_value(ty) {
            return self.r.b.load(l, &[]);
        }
        let copy = self.begin(ty, 0);
        self.r.b.set(copy, arg);
        self.made_whole(copy)
    }

    /// Ends the locals after `keep`, one of which may be this operand. It fits in registers.
    fn settle(&mut self, arg: Arg, keep: usize) -> Arg {
        let Some(&first) = self.r.live.get(keep) else { return arg };
        let arg = match arg {
            Arg::Copy(l) if l >= first && self.r.b.reachable() => self.r.b.load(l, &[]),
            _ => arg,
        };
        self.end(keep);
        arg
    }

    // Statements and control flow.

    /// Runs an expression and brings its value where it is wanted.
    fn run(&mut self, e: ExprId, want: Want) {
        let Expr { node, kind, .. } = self.body.expr(e);
        match kind {
            ExprKind::Block { stmts, value } => {
                let keep = self.r.live.len();
                self.statements(stmts);
                if let Some(value) = value {
                    self.run(value, want);
                }
                self.end(keep);
            }
            ExprKind::If { .. } => self.branches(e, want),
            ExprKind::While { cond, body } => self.turns(node, Some(cond), body, Want::Nothing),
            ExprKind::Loop { body, .. } => self.turns(node, None, body, want),
            ExprKind::Let { local, init } => self.let_(node, local, init),
            ExprKind::Assign { to, value } => self.assign(node, to, value),
            ExprKind::AssignOp { op, to, value } => self.assign_op(node, op, to, value),
            ExprKind::Break(value) => {
                let Some((label, want)) = self.r.loops.last().map(|t| (t.label, t.want)) else { return };
                if let Some(value) = value {
                    self.run(value, want);
                }
                self.leaves_turn();
                self.at(node);
                self.r.b.break_(label);
            }
            ExprKind::Continue => {
                if let Some(label) = self.r.loops.last().map(|t| t.label) {
                    self.at(node);
                    self.r.b.continue_(label);
                }
            }
            ExprKind::Return(value) => {
                let nothing = self.ret == Ty::UNIT;
                if let Some(value) = value {
                    self.run(value, if nothing { Want::Nothing } else { Want::Return });
                }
                if nothing {
                    self.at(node);
                    self.r.b.ret(None);
                }
            }
            _ => match want {
                Want::Nothing => self.discard(e, kind),
                Want::Into { to, fresh } => self.into(e, to, fresh),
                Want::Return => {
                    let value = self.operand(e);
                    self.at(node);
                    self.r.b.ret(Some(value));
                }
            },
        }
    }

    fn statements(&mut self, stmts: List) {
        let body = self.body;
        for &s in body.list(stmts) {
            // Where a `let`'s own temporaries end, its variable goes on.
            let keep = self.r.live.len();
            self.run(s, Want::Nothing);
            if !matches!(body.expr(s).kind, ExprKind::Let { .. }) {
                self.end(keep);
            }
        }
    }

    /// Runs an expression whose value nobody wants.
    fn discard(&mut self, e: ExprId, kind: ExprKind) {
        match kind {
            ExprKind::Int { .. } | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Local(_) => {}
            _ => {
                let value = self.operand(e);
                self.r.b.discard(value);
            }
        }
    }

    fn let_(&mut self, node: NodeId, local: check::LocalId, init: Option<ExprId>) {
        let ty = self.body.locals[local.0 as usize].ty;
        let changes = self.r.changed[local.0 as usize];
        let around = std::mem::replace(&mut self.r.kept_from, self.r.kept.len());
        if let Some(init) = init {
            self.keep(init);
        }
        // What a `let _` is given is computed, and kept nowhere.
        let home = if Self::is_nothing(ty) || changes & NAMED == 0 {
            let keep = self.r.live.len();
            if let Some(init) = init {
                self.run(init, Want::Nothing);
            }
            self.end(keep);
            NO_HOME
        } else if let Some(init) = init.filter(|&i| !self.is_made_in_place(i)) {
            // Begun after its value is there, so that a call in it isn't one that the variable lives through.
            let keep = self.r.live.len();
            let value = self.operand(init);
            let value = self.settle(value, keep);
            self.at(node);
            let ty = self.ty(ty);
            let home = self.begin(ty, changes);
            self.r.b.set(home, value);
            home
        } else {
            self.at(node);
            let ty = self.ty(ty);
            let home = self.begin(ty, changes);
            if let Some(init) = init {
                let keep = self.r.live.len();
                self.run(init, Want::Into { to: home, fresh: true });
                self.end(keep);
            } else if self.r.b.reachable() {
                self.r.unset.push(home);
            }
            home
        };
        self.r.kept.truncate(self.r.kept_from);
        self.r.kept_from = around;
        self.r.homes[local.0 as usize] = home;
    }

    /// Begins the locals of what a `let` borrows and keeps: before the variable, since they end after it, and
    /// outside any branch that gives them their value.
    fn keep(&mut self, init: ExprId) {
        let mut values = std::mem::take(&mut self.r.extended);
        extended(self.body, init, &mut values);
        for e in values.drain(..) {
            let Expr { node, ty, .. } = self.body.expr(e);
            self.at(node);
            let ty = self.ty(ty);
            let l = self.begin(ty, 0);
            self.r.kept.push((e, l));
        }
        self.r.extended = values;
    }

    /// The local of a value that is in no place, for a reference to it or a part of it.
    fn temporary(&mut self, e: ExprId, ty: Ty) -> LocalId {
        let kept = &self.r.kept[self.r.kept_from..];
        let Ok(i) = kept.binary_search_by_key(&e, |k| k.0) else { return self.made(e, ty) };
        let to = kept[i].1;
        self.run(e, Want::Into { to, fresh: true });
        to
    }

    /// Whether an expression's value is made in the local it goes to.
    fn is_made_in_place(&self, e: ExprId) -> bool {
        let Expr { ty, kind, .. } = self.body.expr(e);
        matches!(kind, ExprKind::If { .. } | ExprKind::Loop { .. } | ExprKind::Binary { op: BinOp::And | BinOp::Or, .. })
            || self.is_whole(ty)
    }

    fn assign(&mut self, node: NodeId, to: ExprId, value: ExprId) {
        let Expr { ty, kind, .. } = self.body.expr(to);
        if let ExprKind::Local(l) = kind {
            if Self::is_nothing(ty) {
                return self.run(value, Want::Nothing);
            }
            let home = self.r.homes[l.0 as usize];
            self.run(value, Want::Into { to: home, fresh: false });
            return self.r.unset.retain(|&u| u != home);
        }
        let mut p = self.place(to);
        self.writes_to(p, to);
        self.hold_place(&mut p, self.r.writes[value.index()]);
        let from = self.body.expr(value);
        if self.is_whole(from.ty) && matches!(from.kind, ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_)) {
            let q = self.place(value);
            self.at(node);
            let r = &mut *self.r;
            r.b.copy(p.local, &r.path[p.from..q.from], q.local, &r.path[q.from..]);
        } else {
            let value = self.operand(value);
            self.at(node);
            let r = &mut *self.r;
            r.b.store(p.local, &r.path[p.from..], value);
        }
        self.r.path.truncate(p.from);
    }

    /// `to op= value` is `to = to op value` with `to` found once: what it holds is read before `value` runs.
    fn assign_op(&mut self, node: NodeId, op: BinOp, to: ExprId, value: ExprId) {
        let later = self.r.writes[value.index()];
        let op = arithmetic_op(op);
        if let ExprKind::Local(_) = self.body.expr(to).kind {
            let old = self.operand(to);
            let old = self.hold(old, later);
            let value = self.operand(value);
            self.at(node);
            let new = self.r.b.binary(op, Overflow::Stops, old, value);
            if let ExprKind::Local(l) = self.body.expr(to).kind {
                self.r.b.set(self.r.homes[l.0 as usize], new);
            }
            return;
        }
        let mut p = self.place(to);
        self.writes_to(p, to);
        self.hold_place(&mut p, later);
        // Its indexes are used twice.
        for i in p.from..self.r.path.len() {
            if let Proj::Index(index @ Arg::Value(_)) = self.r.path[i] {
                let twice = self.begin(Ty::U64, 0);
                self.r.b.set(twice, index);
                self.r.path[i] = Proj::Index(Arg::Copy(twice));
            }
        }
        self.at(node);
        let old = self.r.b.load(p.local, &self.r.path[p.from..]);
        let value = self.operand(value);
        self.at(node);
        let new = self.r.b.binary(op, Overflow::Stops, old, value);
        self.r.b.store(p.local, &self.r.path[p.from..], new);
        self.r.path.truncate(p.from);
    }

    /// A condition, whose temporaries end before what it decides begins.
    fn condition(&mut self, e: ExprId) -> Arg {
        let keep = self.r.live.len();
        let value = self.operand(e);
        self.settle(value, keep)
    }

    /// An `if` with every `else if` after it.
    fn branches(&mut self, mut e: ExprId, want: Want) {
        let mut open = 0;
        let mut unset = Vec::new();
        while let Expr { node, kind: ExprKind::If { cond, then, other }, .. } = self.body.expr(e) {
            let cond = self.condition(cond);
            self.at(node);
            self.r.b.begin_if(cond);
            open += 1;
            let before = self.r.unset.clone();
            self.run(then, want);
            self.meet(&mut unset);
            self.r.unset = before;
            let Some(other) = other else {
                // The way past it.
                add(&mut unset, &self.r.unset);
                break;
            };
            self.r.b.begin_else();
            e = other;
            if !matches!(self.body.expr(other).kind, ExprKind::If { .. }) {
                self.run(other, want);
                self.meet(&mut unset);
            }
        }
        (0..open).for_each(|_| self.r.b.end());
        self.r.unset = unset;
    }

    /// Adds what may be unset here to what may be where this way meets others, if it does.
    fn meet(&self, at: &mut Vec<LocalId>) {
        if self.r.b.reachable() {
            add(at, &self.r.unset);
        }
    }

    /// Notes that the innermost loop is left here.
    fn leaves_turn(&mut self) {
        let r = &mut *self.r;
        if r.b.reachable()
            && let Some(turn) = r.loops.last_mut()
        {
            add(&mut turn.unset, &r.unset);
        }
    }

    /// A loop. One in a place that returns has `break`s that return.
    fn turns(&mut self, node: NodeId, cond: Option<ExprId>, body: ExprId, want: Want) {
        self.at(node);
        let label = self.r.b.begin_loop();
        let begun = self.r.changes.len();
        self.r.loops.push(Turn { label, want, unset: Vec::new() });
        if let Some(cond) = cond {
            let cond = self.condition(cond);
            self.leaves_turn();
            self.at(node);
            self.r.b.break_unless(cond, label);
        }
        self.run(body, Want::Nothing);
        self.r.b.end();
        if let Some(turn) = self.r.loops.pop() {
            self.r.unset = turn.unset;
            // It may have been left from a block whose variables have ended.
            self.r.unset.retain(|u| u.index() < begun);
        }
    }

    // Values.

    /// An expression's value as an operand of the next operation, or of one after others that write to nothing it
    /// is made of: see [`Lower::hold`]. [`Arg::Unreachable`] if it gives none.
    fn operand(&mut self, e: ExprId) -> Arg {
        let Expr { node, ty, kind } = self.body.expr(e);
        match kind {
            ExprKind::Int { value, negative } => Arg::Bits(ty, if negative { value.wrapping_neg() } else { value }),
            ExprKind::Bool(x) => Arg::bool(x),
            ExprKind::Str(i) => self.r.b.text(self.body.string(i)),
            ExprKind::Local(_) if Self::is_nothing(ty) => Arg::Unreachable,
            ExprKind::Local(l) => {
                let home = self.home(l, node);
                if self.is_copied(ty) { Arg::Copy(home) } else { Arg::Move(home) }
            }
            ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_) => self.read(e, ty),
            ExprKind::Ref { mutable, to } => {
                let p = self.place(to);
                if mutable {
                    self.writes_to(p, to);
                }
                self.at(node);
                let value = self.r.b.reference(mutable, p.local, &self.r.path[p.from..]);
                self.r.path.truncate(p.from);
                value
            }
            ExprKind::Coerce(of) => {
                let value = self.operand(of);
                self.at(node);
                let ty = self.ty(ty);
                self.r.b.coerce(value, ty)
            }
            ExprKind::Unary { op, of } => {
                let value = self.operand(of);
                self.at(node);
                match op {
                    UnOp::Neg => self.r.b.neg(Overflow::Stops, value),
                    UnOp::Not => self.r.b.not(value),
                }
            }
            ExprKind::Convert { how: check::Lossy::Stop, of } => {
                let value = self.operand(of);
                if self.body.expr(of).ty == ty {
                    return value;
                }
                self.at(node);
                self.r.b.convert(Fit::Stops, value, ty)
            }
            ExprKind::Binary { .. } => self.binary(e, None),
            ExprKind::Call { def, args } => self.call(node, ty, def, args, None),
            ExprKind::CallBuiltin { which, args } => self.builtin(node, ty, which, args),
            // Its value is there before its variables end.
            ExprKind::Block { stmts, value: Some(value) } if !self.is_whole(ty) && !Self::is_nothing(ty) => {
                let keep = self.r.live.len();
                self.statements(stmts);
                let value = self.operand(value);
                self.settle(value, keep)
            }
            ExprKind::Struct { .. }
            | ExprKind::Array { .. }
            | ExprKind::Repeat { .. }
            | ExprKind::Block { .. }
            | ExprKind::If { .. }
            | ExprKind::Loop { .. }
                if !Self::is_nothing(ty) =>
            {
                let made = self.made(e, ty);
                self.made_whole(made)
            }
            ExprKind::Error => Arg::Unreachable,
            _ => {
                self.run(e, Want::Nothing);
                Arg::Unreachable
            }
        }
    }

    /// A new local with an expression's value.
    fn made(&mut self, e: ExprId, ty: Ty) -> LocalId {
        self.at(self.body.expr(e).node);
        let ty = self.ty(ty);
        let to = self.begin(ty, 0);
        self.run(e, Want::Into { to, fresh: true });
        to
    }

    /// Brings the value of an expression that is no control flow to a local.
    fn into(&mut self, e: ExprId, to: LocalId, fresh: bool) {
        let Expr { node, ty, kind } = self.body.expr(e);
        let first = self.r.args.len();
        match kind {
            ExprKind::Struct { inits } => {
                // Made in the order written, used in the order of the fields.
                let inits = self.body.inits(inits);
                let later = inits.iter().fold(0, |x, i| x | self.r.writes[i.value.index()]);
                self.r.args.resize(first + inits.len(), Arg::Unreachable);
                for (i, init) in inits.iter().enumerate() {
                    let value = self.operand(init.value);
                    let value = if i + 1 < inits.len() { self.hold(value, later) } else { value };
                    self.r.args[first + init.field as usize] = value;
                }
                self.at(node);
                self.r.b.make(to, &self.r.args[first..]);
                self.r.args.truncate(first);
            }
            ExprKind::Array { elems } => {
                self.args(elems);
                self.at(node);
                self.r.b.make(to, &self.r.args[first..]);
                self.r.args.truncate(first);
            }
            ExprKind::Repeat { value } => {
                let value = self.operand(value);
                self.at(node);
                self.r.b.fill(to, value);
            }
            ExprKind::Call { def, args } if self.is_whole(ty) => {
                self.call(node, ty, def, args, Some(to));
            }
            ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_) if self.is_whole(ty) => self.copy_out(e, to),
            _ => {
                let value = if let ExprKind::Binary { .. } = kind { self.binary(e, fresh.then_some(to)) } else { self.operand(e) };
                if value != Arg::Copy(to) && value != Arg::Move(to) {
                    self.at(node);
                    self.r.b.set(to, value);
                }
            }
        }
    }

    /// Operators of one chain, `a + b - c`, from the first on. `to` is a local that `&&` and `||` may use for what
    /// they give; without one they begin their own.
    fn binary(&mut self, e: ExprId, mut to: Option<LocalId>) -> Arg {
        let first = self.r.chain.len();
        let mut at = e;
        while let ExprKind::Binary { left, .. } = self.body.expr(at).kind {
            self.r.chain.push(at);
            at = left;
        }
        let mut value = self.operand(at);
        while self.r.chain.len() > first
            && let Some(at) = self.r.chain.pop()
            && let Expr { node, kind: ExprKind::Binary { op, right, .. }, .. } = self.body.expr(at)
        {
            if matches!(op, BinOp::And | BinOp::Or) {
                value = self.decide(node, op, value, right, &mut to);
                continue;
            }
            let left = self.hold(value, self.r.writes[right.index()]);
            let right = self.operand(right);
            self.at(node);
            value = match compare_op(op) {
                Some(op) => self.r.b.compare(op, left, right),
                None => self.r.b.binary(arithmetic_op(op), Overflow::Stops, left, right),
            };
        }
        value
    }

    /// `left && right`: `to` is `left`, and `right` if that is true.
    fn decide(&mut self, node: NodeId, op: BinOp, left: Arg, right: ExprId, to: &mut Option<LocalId>) -> Arg {
        self.at(node);
        let to = match *to {
            Some(to) => to,
            None => *to.insert(self.begin(Ty::BOOL, 0)),
        };
        if left != Arg::Copy(to) {
            self.r.b.set(to, left);
        }
        let cond = if op == BinOp::And { Arg::Copy(to) } else { self.r.b.not(Arg::Copy(to)) };
        self.r.b.begin_if(cond);
        // What `right` gives a value may still have none after it.
        let before = self.r.unset.clone();
        let keep = self.r.live.len();
        self.run(right, Want::Into { to, fresh: true });
        self.end(keep);
        self.r.unset = before;
        self.r.b.end();
        Arg::Copy(to)
    }

    /// Puts a list's values on `args`, in order.
    fn args(&mut self, list: List) {
        let list = self.body.list(list);
        let later = list.iter().fold(0, |x, e| x | self.r.writes[e.index()]);
        for (i, &e) in list.iter().enumerate() {
            let value = self.operand(e);
            let value = if i + 1 < list.len() { self.hold(value, later) } else { value };
            self.r.args.push(value);
        }
    }

    /// Calls a function. A result that fits in no register goes to `to`, or to a new local.
    fn call(&mut self, node: NodeId, ty: Ty, def: DefId, args: List, to: Option<LocalId>) -> Arg {
        let first = self.r.args.len();
        self.args(args);
        self.at(node);
        let value = if self.is_whole(ty) {
            let to = to.unwrap_or_else(|| {
                let ty = self.ty(ty);
                self.begin(ty, 0)
            });
            self.r.b.call_into(to, def, self.sigs, &self.r.args[first..]);
            self.made_whole(to)
        } else {
            self.r.b.call(def, self.sigs, &self.r.args[first..]).unwrap_or(Arg::Unreachable)
        };
        self.r.args.truncate(first);
        value
    }

    fn builtin(&mut self, node: NodeId, ty: Ty, which: check::Builtin, args: List) -> Arg {
        let &[arg] = self.body.list(args) else { return Arg::Unreachable };
        match which {
            check::Builtin::Len => return self.length(node, arg),
            check::Builtin::Copy => return self.copy_of(node, ty, arg),
            _ => {}
        }
        let arg = self.operand(arg);
        self.at(node);
        match which {
            check::Builtin::Print => self.r.b.print(arg),
            check::Builtin::PrintI64 => self.r.b.print_i64(arg),
            check::Builtin::Debug => self.r.b.debug(arg),
            check::Builtin::AllocArray => {
                let ty = self.ty(ty);
                return self.r.b.alloc_array(arg, ty);
            }
            check::Builtin::ToI64 | check::Builtin::ToU64 | check::Builtin::Len | check::Builtin::Copy => {
                unreachable!("a conversion is no call, and the others are made above")
            }
        }
        Arg::Unreachable
    }

    /// The length of what a reference to a slice refers to, as an `i64`, which every length fits.
    fn length(&mut self, node: NodeId, of: ExprId) -> Arg {
        // Of an array in a variable it is known, and the variable needs no address for it.
        if let ExprKind::Coerce(array) = self.body.expr(of).kind
            && let ExprKind::Ref { to, .. } = self.body.expr(array).kind
            && let Expr { ty, kind: ExprKind::Local(l), .. } = self.body.expr(to)
            && let TypeKind::Array { len, .. } = self.body.types.kind(ty)
        {
            self.home(l, node);
            return Arg::Bits(Ty::I64, len);
        }
        let of = self.operand(of);
        self.at(node);
        let len = self.r.b.len(of);
        self.r.b.convert(Fit::Stops, len, Ty::I64)
    }

    /// What a reference refers to, copied: nothing is moved out of there, whatever its type.
    fn copy_of(&mut self, node: NodeId, ty: Ty, of: ExprId) -> Arg {
        let mut at = of;
        while let ExprKind::Coerce(x) = self.body.expr(at).kind {
            at = x;
        }
        if let ExprKind::Ref { to, .. } = self.body.expr(at).kind {
            return match self.body.expr(to).kind {
                ExprKind::Local(l) => Arg::Copy(self.home(l, node)),
                ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_) => self.read(to, ty),
                // It is in no place, so it is a copy already.
                _ => self.operand(to),
            };
        }
        let from = self.r.path.len();
        let p = self.behind(node, at);
        self.at(node);
        let value = if self.is_whole(ty) {
            let ty = self.ty(ty);
            let to = self.begin(ty, 0);
            self.r.b.copy(to, &[], p.local, &self.r.path[from..]);
            self.made_whole(to)
        } else {
            self.r.b.load(p.local, &self.r.path[from..])
        };
        self.r.path.truncate(from);
        value
    }

    // Places.

    /// Finds a place, from the left to the right: each index runs and is checked before what comes after it. A chain of
    /// fields and indexes may be longer than expressions nest, so it is a loop.
    fn place(&mut self, e: ExprId) -> Place {
        let first = self.r.chain.len();
        let mut at = e;
        while let ExprKind::Field { base, .. } | ExprKind::Index { base, .. } = self.body.expr(at).kind {
            self.r.chain.push(at);
            at = base;
        }
        let mut p = self.start(at);
        while self.r.chain.len() > first
            && let Some(at) = self.r.chain.pop()
        {
            let Expr { node, kind, .. } = self.body.expr(at);
            let step = match kind {
                ExprKind::Field { index, .. } => Proj::Field(index),
                ExprKind::Index { base, index } => Proj::Index(self.index(&mut p, node, self.body.expr(base).ty, index)),
                _ => unreachable!("only these are on the chain"),
            };
            self.r.path.push(step);
        }
        p
    }

    /// An index of something of type `of` at `p`, that is in bounds.
    fn index(&mut self, p: &mut Place, node: NodeId, of: Ty, index: ExprId) -> Arg {
        let len = match self.body.types.kind(of) {
            TypeKind::Array { len, .. } => Some(len),
            _ => None,
        };
        if let ExprKind::Int { value, negative: false } = self.body.expr(index).kind
            && len.is_some_and(|n| value < n)
        {
            return Arg::u64(value);
        }
        self.hold_place(p, self.r.writes[index.index()]);
        let index = self.operand(index);
        self.at(node);
        // A slice is always behind a reference, which has its length.
        let len = match len {
            Some(n) => Arg::u64(n),
            None => self.r.b.len(Arg::Copy(p.local)),
        };
        self.r.b.bounds(index, len)
    }

    /// What a place starts at: a variable, what a reference refers to, or a value that is in no place.
    fn start(&mut self, e: ExprId) -> Place {
        let Expr { node, ty, kind } = self.body.expr(e);
        let from = self.r.path.len();
        match kind {
            ExprKind::Local(l) => Place { local: self.home(l, node), from, shared: false },
            ExprKind::Deref(of) => self.behind(node, of),
            _ => Place { local: self.temporary(e, ty), from, shared: false },
        }
    }

    /// What a reference refers to.
    fn behind(&mut self, node: NodeId, of: ExprId) -> Place {
        let from = self.r.path.len();
        let reference = self.body.expr(of).ty;
        let shared = matches!(self.body.types.kind(reference), TypeKind::Ref { mutable: false, .. });
        let local = match self.operand(of) {
            Arg::Copy(l) => l,
            value => {
                self.at(node);
                let ty = self.r.b.arg_ty(value);
                let l = self.begin(ty, 0);
                self.r.b.set(l, value);
                l
            }
        };
        self.r.path.push(Proj::Deref);
        Place { local, from, shared }
    }

    /// Keeps a place what it is through something that does `later`: the reference it starts at may be written to.
    fn hold_place(&mut self, p: &mut Place, later: u8) {
        if self.r.path.get(p.from) == Some(&Proj::Deref) && self.r.b.reachable() && self.r.changes[p.local.index()] & later != 0 {
            let ty = self.r.b.arg_ty(Arg::Copy(p.local));
            let copy = self.begin(ty, 0);
            self.r.b.set(copy, Arg::Copy(p.local));
            p.local = copy;
        }
    }

    fn writes_to(&mut self, p: Place, e: ExprId) {
        if p.shared {
            self.mistake(self.body.expr(e).node, "something behind a `&` is written to");
        }
    }

    /// The value in a place.
    fn read(&mut self, e: ExprId, ty: Ty) -> Arg {
        if self.is_whole(ty) {
            self.at(self.body.expr(e).node);
            let ty = self.ty(ty);
            let to = self.begin(ty, 0);
            self.copy_out(e, to);
            return self.made_whole(to);
        }
        let p = self.place(e);
        self.at(self.body.expr(e).node);
        let value = self.r.b.load(p.local, &self.r.path[p.from..]);
        self.r.path.truncate(p.from);
        value
    }

    /// Copies what is in a part of a local or behind a reference to a whole local.
    fn copy_out(&mut self, e: ExprId, to: LocalId) {
        let p = self.place(e);
        self.at(self.body.expr(e).node);
        self.r.b.copy(to, &[], p.local, &self.r.path[p.from..]);
        self.r.path.truncate(p.from);
    }
}

/// Adds what isn't there yet. Both are in order.
fn add(to: &mut Vec<LocalId>, more: &[LocalId]) {
    if to.is_empty() {
        to.extend_from_slice(more);
    } else if to != more && more.iter().any(|l| to.binary_search(l).is_err()) {
        to.extend_from_slice(more);
        to.sort_unstable();
        to.dedup();
    }
}
