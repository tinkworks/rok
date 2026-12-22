//! Names, and what is read, referred to or assigned to through one.

use super::{CALLEE, Checker};
use crate::check::Env;
use crate::check::body::{ExprId, ExprKind, LocalId};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::open;
use crate::check::resolve::Res;
use crate::check::types::{Space, Ty, TypeKind, index};
use crate::check::unread::assigned;
use crate::syntax::{Kind, NodeId};

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    /// The variable a name means. `None`, with a mark in its slot, for a function: it can only be called.
    pub(super) fn name(&mut self, n: NodeId) -> Option<ExprId> {
        let refs = &self.names.refs;
        while refs.get(self.next_ref).is_some_and(|r| r.0 < n) {
            self.next_ref += 1;
        }
        match refs.get(self.next_ref).filter(|r| r.0 == n).map_or(Res::Error, |r| r.1) {
            Res::Error => Some(self.error(n)),
            Res::Local(i) => {
                let ty = self.locals.get(i as usize).map_or(Ty::ERROR, |l| l.ty);
                if let Some(n) = self.reads.get_mut(i as usize) {
                    *n += 1;
                }
                Some(self.push(n, ty, ExprKind::Local(LocalId(i)), false))
            }
            Res::Def(_) | Res::Builtin(_) => {
                self.slots[(n.0 - self.first) as usize] = CALLEE | index(self.next_ref);
                None
            }
        }
    }

    pub(super) fn reference(&mut self, n: NodeId) -> ExprId {
        let to = self.operand(n, self.ast.kids(n).get(0));
        let (ty, ends) = (self.ty(to), self.ends(to));
        let start = self.ast.first_token(n);
        if ty == Ty::ERROR {
            return self.error(n);
        }
        let wrong = match self.table.kind(ty) {
            TypeKind::Ref { .. } => Some("a reference can't point to a reference: leave out the `&`"),
            _ if self.ast.token(start) == Kind::AmpAmp => Some("a reference can't point to a reference: write one `&`"),
            TypeKind::Never => Some("this never gives a value that a reference could point to"),
            TypeKind::Unit | TypeKind::Str => Some("a reference points to a number, a `bool`, a struct, an array or a slice"),
            _ => None,
        };
        if let Some(message) = wrong {
            self.abandon(to);
            self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(n), message.into()));
            return self.error(n);
        }
        let mutable = self.ast.token(start + 1) == Kind::MutKw;
        let ty = self.table.intern(TypeKind::Ref { space: Space::Host, mutable, to: ty });
        self.push(n, ty, ExprKind::Ref { mutable, to }, ends)
    }

    /// What a reference points to, or the value itself: `.` and `[]` read through one.
    pub(super) fn through(&mut self, e: ExprId) -> ExprId {
        match self.table.kind(self.ty(e)) {
            TypeKind::Ref { to, .. } => self.push(self.expr(e).node, to, ExprKind::Deref(e), self.ends(e)),
            _ => e,
        }
    }

    pub(super) fn index(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        let (base, index) = (self.operand(n, kids.get(0)), self.operand(n, kids.get(1)));
        let ends = self.ends(base) || self.ends(index);
        self.any_integer(index, "an index");
        let base = self.through(base);
        let ty = self.ty(base);
        match self.table.kind(ty) {
            TypeKind::Array { elem, .. } | TypeKind::Slice { elem } => self.push(n, elem, ExprKind::Index { base, index }, ends),
            _ if ty == Ty::ERROR => self.error(n),
            _ => {
                let message = format!("only arrays and slices can be indexed, found {}", self.describe(ty));
                self.abandon(base);
                self.report(Diagnostic::new(Code::NotIndexable, Place::whole(self.expr(base).node), message));
                self.error(n)
            }
        }
    }

    fn is_place(&self, mut e: ExprId) -> bool {
        loop {
            e = match self.expr(e).kind {
                ExprKind::Local(_) | ExprKind::Deref(_) | ExprKind::Error => return true,
                ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
                _ => return false,
            };
        }
    }

    pub(super) fn wrote(&mut self, to: ExprId) {
        if let Some(l) = assigned(|e| self.expr(e).kind, to) {
            self.reads[l.0 as usize] -= 1;
        }
    }

    pub(super) fn assignable(&mut self, to: ExprId) -> bool {
        let ok = self.is_place(to);
        if !ok {
            let message = "this is a value, not a variable or a part of one: it can't be assigned to".into();
            self.abandon(to);
            self.report(Diagnostic::new(Code::NotAssignable, Place::whole(self.expr(to).node), message));
        }
        ok
    }

    pub(super) fn assign(&mut self, n: NodeId, to: ExprId, value: ExprId, ends: bool) -> ExprId {
        if !self.assignable(to) {
            self.abandon(value);
            return self.push(n, Ty::UNIT, ExprKind::Error, ends);
        }
        self.wrote(to);
        if open(self.ty(to)) && !matches!(self.table.kind(self.ty(to)), TypeKind::Slice { .. }) {
            // A part of a value that was just made: what is assigned says what it is, as an operator's other
            // operand would.
            let ty = self.default(value);
            if ty == Ty::ERROR {
                self.abandon(to);
            }
            if let Some(unknown) = self.table.fit(self.ty(to), ty) {
                self.settle(to, unknown);
            }
            self.default(to);
        }
        let want = self.ty(to);
        let value = if want == Ty::NEVER {
            // Of `let x = return;`, so nothing gets here.
            if self.sized(value) {
                self.default(value);
            }
            value
        } else if matches!(self.table.kind(want), TypeKind::Slice { .. }) {
            let message = "a slice can't be assigned as a whole: assign to its elements";
            self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(self.expr(to).node), message.into()));
            self.abandon(value);
            value
        } else if want == Ty::I64
            && self.ty(value) == Ty::U64
            && self.guessed_wrong(to, self.expr(value).node, "expected `i64`, found `u64`".into())
        {
            value
        } else {
            self.coerce(value, want, Some((None, Place::whole(self.expr(to).node), "it is assigned to this")))
        };
        self.push(n, Ty::UNIT, ExprKind::Assign { to, value }, ends)
    }
}
