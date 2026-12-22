//! What takes one way or another, or goes round: `if`, loops, and what leaves a loop or the function.

use super::report::{Why, because};
use super::{Checker, quiet};
use crate::check::Env;
use crate::check::body::{Expr, ExprId, ExprKind, List};
use crate::check::code::{Code, Diagnostic, Part, Place};
use crate::check::infer::open;
use crate::check::types::{Ty, index};
use crate::syntax::{Kind, NodeId};

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    pub(super) fn if_expr(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        if kids.len() < 2 {
            return self.error(n);
        }
        let cond = self.operand(n, kids.get(0));
        let cond = self.coerce(cond, Ty::BOOL, None);
        let then = self.operand(n, kids.get(1));
        let Some(other) = kids.get(2) else {
            let ok = quiet(self.ty(then)) || self.ty(then) == Ty::UNIT;
            let then =
                self.coerce(then, Ty::UNIT, Some((None, Place { node: n, part: Part::End }, "without an `else`, an `if` gives no value")));
            // One that gives a value is wrong for that, and not also for giving none.
            let ty = if ok { Ty::UNIT } else { Ty::ERROR };
            return self.push(n, ty, ExprKind::If { cond, then, other: None }, self.ends(cond));
        };
        let other = self.operand(n, Some(other));
        let ty = self.join(then, other).unwrap_or_else(|| {
            let want = self.ty(then);
            if want == Ty::UNIT {
                // A `;` too many in the first is the first's mistake.
                let (found, want) = (Place::whole(self.expr(self.tail(then)).node), self.ty(other));
                let message = format!("expected {}, found `()`", self.describe(want));
                let mut d = Diagnostic::new(Code::Mismatch, found, message);
                if self.semicolons(&mut d, then, want) {
                    let at = Place::whole(self.expr(self.tail(other)).node);
                    self.report(d.with(None, at, "both blocks of an `if` must have one type"));
                    self.abandon(other);
                    return Ty::ERROR;
                }
            }
            let first = Place::whole(self.expr(self.tail(then)).node);
            self.mismatch(other, want, Some((None, first, "both blocks of an `if` must have one type")));
            self.abandon(then);
            self.abandon(other);
            Ty::ERROR
        });
        let ends = self.ends(cond) || (self.ends(then) && self.ends(other));
        self.push(n, ty, ExprKind::If { cond, then, other: Some(other) }, ends)
    }

    /// A `break` or `continue`, which belongs to a loop that comes later.
    pub(super) fn leave(&mut self, n: NodeId, kind: Kind) -> ExprId {
        let value = self.ast.kids(n).get(0).map(|c| self.operand(n, Some(c)));
        let kind = if kind == Kind::BreakExpr { ExprKind::Break(value) } else { ExprKind::Continue };
        let e = self.push(n, Ty::NEVER, kind, true);
        self.leaving.push(e);
        e
    }

    /// The `break`s and `continue`s since a loop's first token, which are that loop's.
    fn leaving(&mut self, n: NodeId) -> Vec<ExprId> {
        let start = self.ast.first_token(n);
        let from = self.leaving.iter().rposition(|&e| self.ast.first_token(self.expr(e).node) < start).map_or(0, |i| i + 1);
        self.leaving.split_off(from)
    }

    fn loop_body(&mut self, n: NodeId, body: Option<NodeId>) -> ExprId {
        let body = self.operand(n, body);
        self.coerce(body, Ty::UNIT, Some((None, Place { node: n, part: Part::End }, "a loop's body gives no value")))
    }

    pub(super) fn while_expr(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        let cond = self.operand(n, kids.get(0));
        let cond = self.coerce(cond, Ty::BOOL, None);
        let body = self.loop_body(n, kids.get(1));
        let start = kids.get(1).map_or(0, |b| self.ast.first_token(b));
        let mut ends = self.ends(cond);
        for e in self.leaving(n) {
            let Expr { node, kind, .. } = self.expr(e);
            if self.ast.first_token(node) < start {
                // Which loop it would leave, this one or the one around it, isn't plain.
                let what = if matches!(kind, ExprKind::Continue) { "continue" } else { "break" };
                let message = format!("`{what}` in the condition of a `while`: use `loop`, with an `if` that leaves it");
                self.report(Diagnostic::new(Code::OutsideLoop, Place::whole(node), message));
                // Nor is anything after it wrong for want of a value.
                ends = true;
            } else if let ExprKind::Break(Some(value)) = self.expr(e).kind {
                self.abandon(value);
                let message = "a `while` gives no value, so its `break` can't have one: use `loop`".into();
                self.report(Diagnostic::new(Code::BreakValue, Place::whole(self.expr(value).node), message));
            }
        }
        self.push(n, Ty::UNIT, ExprKind::While { cond, body }, ends)
    }

    pub(super) fn loop_expr(&mut self, n: NodeId) -> ExprId {
        let body = self.loop_body(n, self.ast.kids(n).get(0));
        let start = self.lists.len();
        // The first `break` with a type says what the others give.
        let mut ty = Ty::NEVER;
        let mut first: Option<ExprId> = None;
        for e in self.leaving(n) {
            let ExprKind::Break(value) = self.expr(e).kind else { continue };
            self.lists.push(e);
            let this = value.map_or(Ty::UNIT, |v| if self.sized(v) { self.ty(v) } else { Ty::ERROR });
            let value_of = |c: &Self, e: ExprId| if let ExprKind::Break(v) = c.expr(e).kind { v } else { None };
            let joined = match (first.and_then(|f| value_of(self, f)), value) {
                _ if ty == Ty::NEVER || quiet(this) => Some(if quiet(this) && ty != Ty::NEVER { ty } else { this }),
                (Some(a), Some(b)) => self.join(a, b),
                _ => (ty == this).then_some(ty),
            };
            if first.is_none() || quiet(ty) {
                first = Some(e);
            }
            let Some(joined) = joined else {
                let why = first.map(|f| (None, Place::whole(self.expr(f).node), "every `break` of a loop gives one type"));
                if let Some(v) = value {
                    self.mismatch(v, ty, why);
                    self.abandon(v);
                } else {
                    let message = format!("expected {}, found `break` without a value", self.describe(ty));
                    self.report(because(Diagnostic::new(Code::Mismatch, Place::whole(self.expr(e).node), message), why));
                }
                continue;
            };
            if let Some(unknown) = self.table.fit(ty, joined).filter(|_| open(ty)) {
                for i in start..self.lists.len() {
                    if let Some(v) = value_of(self, self.lists[i]).filter(|&v| self.ty(v) == ty) {
                        self.settle(v, unknown);
                    }
                }
            }
            ty = joined;
        }
        let breaks = List { start: index(start), len: index(self.lists.len() - start) };
        self.push(n, ty, ExprKind::Loop { body, breaks }, ty == Ty::NEVER)
    }

    /// What asks for the type that the function returns.
    #[expect(clippy::unnecessary_wraps, reason = "what a coercion takes")]
    pub(super) fn returns(&self) -> Why {
        Some(self.ret_node.map_or((None, Place::ITEM, "this function returns nothing"), |r| {
            (None, Place::whole(r), "expected because of this return type")
        }))
    }

    pub(super) fn return_expr(&mut self, n: NodeId) -> ExprId {
        let value = self.ast.kids(n).get(0).map(|c| {
            let e = self.operand(n, Some(c));
            self.coerce(e, self.ret, self.returns())
        });
        if value.is_none() && self.ret != Ty::UNIT && self.ret != Ty::ERROR {
            let message = format!("expected {}, found `return` without a value", self.describe(self.ret));
            self.report(because(Diagnostic::new(Code::Mismatch, Place::whole(n), message), self.returns()));
        }
        self.push(n, Ty::NEVER, ExprKind::Return(value), true)
    }
}
