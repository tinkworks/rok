//! Array literals, `[a, b]` and `[a; n]`.

use super::{Checker, quiet};
use crate::check::body::{ExprId, ExprKind};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::{EMPTY, open};
use crate::check::types::{Ty, TypeKind};
use crate::check::{Env, literal};
use crate::syntax::NodeId;

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    /// Whether an element can have this type; an error if not.
    fn element(&mut self, e: ExprId) -> bool {
        let ty = self.ty(e);
        if quiet(ty) || self.table.kind(ty).storable() {
            return true;
        }
        let message = format!("an array can't hold {}: its elements are numbers, `bool`s, structs and arrays", self.describe(ty));
        self.abandon(e);
        self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(self.expr(self.tail(e)).node), message));
        false
    }

    pub(super) fn array(&mut self, n: NodeId) -> ExprId {
        let (elems, ends) = self.list(n);
        let at = |c: &Self, i: usize| c.lists[elems.start as usize + i];
        let mut ty = if elems.is_empty() { EMPTY } else { self.ty(at(self, 0)) };
        // The first element that has a type of its own: the ones before it take it.
        let mut from = 0;
        for i in 0..elems.len() {
            let e = at(self, i);
            if !self.element(e) {
                ty = Ty::ERROR;
            }
            if ty == Ty::ERROR {
                self.abandon(e);
                continue;
            }
            let was = ty;
            let Some(joined) = self.join(at(self, from), e) else {
                let want = self.ty(at(self, from));
                self.mismatch(
                    e,
                    want,
                    Some((None, Place::whole(self.expr(at(self, from)).node), "every element has the type of this one")),
                );
                ty = Ty::ERROR;
                continue;
            };
            if ty == Ty::NEVER {
                from = i;
            }
            ty = joined;
            if let Some(unknown) = self.table.fit(was, ty).filter(|_| open(was)) {
                // But for the one that was joined, which may have an unknown of its own by now.
                for j in 0..i {
                    let e = at(self, j);
                    if self.ty(e) == was {
                        self.settle(e, unknown);
                    }
                }
            }
        }
        // None that gives a value says as little as none at all.
        let ty = if ty == Ty::NEVER { EMPTY } else { ty };
        let ty = if ty == Ty::ERROR { ty } else { self.table.intern(TypeKind::Array { elem: ty, len: elems.len() as u64 }) };
        self.push(n, ty, ExprKind::Array { elems }, ends)
    }

    pub(super) fn repeat(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        self.forget(kids.get(1));
        let value = self.operand(n, kids.get(0));
        let ends = self.ends(value);
        let ok = self.element(value);
        let len = kids.get(1).and_then(|l| {
            let len = literal::length(self.ast, l);
            if len.is_none() {
                self.report(Diagnostic::new(Code::ArrayLength, Place::whole(l), literal::LENGTH.into()));
            }
            len
        });
        let elem = if self.ty(value) == Ty::NEVER { EMPTY } else { self.ty(value) };
        let (Some(len), true, false) = (len, ok, elem == Ty::ERROR) else {
            self.abandon(value);
            return self.push(n, Ty::ERROR, ExprKind::Error, ends);
        };
        let ty = self.table.intern(TypeKind::Array { elem, len });
        self.push(n, ty, ExprKind::Repeat { value }, ends)
    }

    /// The array's length is no expression that runs: drops what was made for it.
    pub(super) fn forget(&mut self, length: Option<NodeId>) {
        let Some(length) = length else { return };
        let (start, end) = self.ast.tree.token_range(length);
        let inside = |node: NodeId| (start..end).contains(&self.ast.first_token(node));
        let keep = self.exprs.iter().rposition(|e| !inside(e.node)).map_or(0, |i| i + 1);
        self.exprs.truncate(keep);
        self.ends.truncate(keep);
        self.reasons.truncate(keep);
        self.leaving.retain(|e| e.index() < keep);
        self.unusual.retain(|e| e.index() < keep);
        self.wrong.retain(|d| !inside(d.at.node));
    }
}
