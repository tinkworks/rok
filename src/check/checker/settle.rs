//! What an unsettled type becomes (infer.rs), and whether an expression fits its place.

use super::report::Why;
use super::{Checker, quiet};
use crate::check::Env;
use crate::check::body::{Expr, ExprId, ExprKind, UnOp};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::{EMPTY, open};
use crate::check::types::{Ty, TypeKind};
use crate::syntax::NodeId;

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    /// Says what the unknown in an expression's type is, there and in all that gave it that type.
    pub(super) fn settle(&mut self, e: ExprId, to: Ty) {
        let mut todo = std::mem::take(&mut self.todo);
        todo.push(e);
        while let Some(e) = todo.pop() {
            let Expr { node, ty, kind } = self.expr(e);
            if !open(ty) {
                continue;
            }
            self.exprs[e.index()].ty = self.table.close(ty, to);
            match kind {
                ExprKind::Unary { op, of } => {
                    if op == UnOp::Neg && to == Ty::U64 {
                        self.negated(node);
                    }
                    todo.push(of);
                }
                ExprKind::Index { base: x, .. }
                | ExprKind::Deref(x)
                | ExprKind::Coerce(x)
                | ExprKind::Ref { to: x, .. }
                | ExprKind::Repeat { value: x } => todo.push(x),
                ExprKind::Binary { left, right, .. } => todo.extend([left, right]),
                ExprKind::Block { value, .. } => todo.extend(value),
                ExprKind::If { then, other, .. } => {
                    todo.push(then);
                    todo.extend(other);
                }
                ExprKind::Array { elems } => todo.extend(&self.lists[elems.start as usize..][..elems.len()]),
                ExprKind::Loop { breaks, .. } => {
                    let values = self.lists[breaks.start as usize..][..breaks.len()].iter();
                    todo.extend(values.filter_map(|&b| if let ExprKind::Break(v) = self.expr(b).kind { v } else { None }));
                }
                _ => {}
            }
        }
        self.todo = todo;
    }

    pub(super) fn negated(&mut self, node: NodeId) {
        self.report(Diagnostic::new(Code::BadOperand, Place::whole(node), "`-` takes an `i64`, found `u64`".into()));
    }

    /// The type of an expression whose place says nothing about it.
    pub(super) fn default(&mut self, e: ExprId) -> Ty {
        let ty = self.ty(e);
        if open(ty) {
            let to = if self.table.unknown(ty) == EMPTY {
                let message = "nothing says what the elements of this array are: give the `let` a type".into();
                let at = Place::whole(self.expr(self.tail(e)).node);
                self.report(Diagnostic::new(Code::UnknownElement, at, message));
                Ty::ERROR
            } else {
                Ty::I64
            };
            self.settle(e, to);
        }
        self.ty(e)
    }

    /// Leaves an expression whose place was wrong, which was reported, without a type: whether its literals
    /// would fit one is no other mistake.
    pub(super) fn abandon(&mut self, e: ExprId) {
        self.settle(e, Ty::ERROR);
    }

    /// The expression as a value of type `want`, which is settled; an error if it has another.
    pub(super) fn coerce(&mut self, e: ExprId, want: Ty, why: Why) -> ExprId {
        let ty = self.ty(e);
        if ty == want || quiet(ty) {
            return e;
        }
        if want == Ty::ERROR {
            self.abandon(e);
            return e;
        }
        if let Some(unknown) = self.table.fit(ty, want) {
            self.settle(e, unknown);
            return e;
        }
        if let Some(unknown) = self.table.fit_weaker(ty, want) {
            self.settle(e, unknown);
            if self.ty(e) == want {
                return e;
            }
            return self.push(self.expr(e).node, want, ExprKind::Coerce(e), self.ends(e));
        }
        let node = self.expr(self.tail(e)).node;
        let small = want == Ty::U64 && ty == Ty::I64;
        if !(small && self.guessed_wrong(self.tail(e), node, "expected `u64`, found `i64`".into())) {
            self.mismatch(e, want, why);
        }
        self.error(self.expr(e).node)
    }

    /// The one type of two expressions, if they have one. What gives no value has any.
    pub(super) fn join(&mut self, a: ExprId, b: ExprId) -> Option<Ty> {
        let (ta, tb) = (self.ty(a), self.ty(b));
        if ta == tb {
            return Some(ta);
        }
        if ta == Ty::ERROR || tb == Ty::ERROR {
            return Some(Ty::ERROR);
        }
        if ta == Ty::NEVER || tb == Ty::NEVER {
            return Some(if ta == Ty::NEVER { tb } else { ta });
        }
        if let Some(unknown) = self.table.fit(ta, tb) {
            self.settle(a, unknown);
            return Some(tb);
        }
        let unknown = self.table.fit(tb, ta)?;
        self.settle(b, unknown);
        Some(ta)
    }

    /// Whether a value of this expression's type can be kept: a slice has no size.
    pub(super) fn sized(&mut self, e: ExprId) -> bool {
        let ok = !matches!(self.table.kind(self.ty(e)), TypeKind::Slice { .. });
        if !ok {
            let message = "a slice has no size of its own, so it can't be a value: put `&` or `&mut` before it".into();
            self.abandon(e);
            self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(self.expr(self.tail(e)).node), message));
        }
        ok
    }

    /// Indexes and lengths are of either integer type.
    pub(super) fn any_integer(&mut self, e: ExprId, what: &str) {
        let ty = self.default(e);
        if !quiet(ty) && !ty.is_int() {
            let message = format!("{what} is an integer, found {}", self.describe(ty));
            self.report(Diagnostic::new(Code::Mismatch, Place::whole(self.expr(self.tail(e)).node), message));
        }
    }
}
