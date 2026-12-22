//! Operators: what each takes, and the type of what it gives.

use super::{Checker, quiet};
use crate::check::Env;
use crate::check::body::{BinOp, Expr, ExprId, ExprKind, UnOp};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::{ALLOC, EMPTY, INT};
use crate::check::types::{Ty, TypeKind};
use crate::syntax::{Kind, NodeId};

/// The operator a token writes, and whether it assigns too.
fn binary_op(kind: Kind) -> Option<(BinOp, bool)> {
    Some(match kind {
        Kind::Plus => (BinOp::Add, false),
        Kind::Minus => (BinOp::Sub, false),
        Kind::Star => (BinOp::Mul, false),
        Kind::Slash => (BinOp::Div, false),
        Kind::Percent => (BinOp::Rem, false),
        Kind::Amp => (BinOp::BitAnd, false),
        Kind::Pipe => (BinOp::BitOr, false),
        Kind::Caret => (BinOp::BitXor, false),
        Kind::Shl => (BinOp::Shl, false),
        Kind::Shr => (BinOp::Shr, false),
        Kind::EqEq => (BinOp::Eq, false),
        Kind::Neq => (BinOp::Ne, false),
        Kind::Lt => (BinOp::Lt, false),
        Kind::Le => (BinOp::Le, false),
        Kind::Gt => (BinOp::Gt, false),
        Kind::Ge => (BinOp::Ge, false),
        Kind::AmpAmp => (BinOp::And, false),
        Kind::PipePipe => (BinOp::Or, false),
        Kind::PlusEq => (BinOp::Add, true),
        Kind::MinusEq => (BinOp::Sub, true),
        Kind::StarEq => (BinOp::Mul, true),
        Kind::SlashEq => (BinOp::Div, true),
        Kind::PercentEq => (BinOp::Rem, true),
        Kind::AmpEq => (BinOp::BitAnd, true),
        Kind::PipeEq => (BinOp::BitOr, true),
        Kind::CaretEq => (BinOp::BitXor, true),
        Kind::ShlEq => (BinOp::Shl, true),
        Kind::ShrEq => (BinOp::Shr, true),
        _ => return None,
    })
}

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    /// Whether an operator takes this operand; an error if not. `what` names those it takes.
    fn takes(&mut self, op: &str, e: ExprId, bools: bool) -> bool {
        // An element of a new array has whatever type is wanted, and an operator wants none in particular.
        let ty = if matches!(self.ty(e), ALLOC | EMPTY) { self.default(e) } else { self.ty(e) };
        let ok = |ty: Ty| ty.is_int() || ty == INT || (bools && ty == Ty::BOOL);
        if quiet(ty) || ok(ty) {
            return true;
        }
        let what = if bools { "integers or `bool`s" } else { "integers" };
        let hint = match self.table.kind(ty) {
            TypeKind::Ref { to, .. } if ok(to) => ": put `*` before it to read the value",
            _ => "",
        };
        let message = format!("`{op}` takes {what}, found {}{hint}", self.describe(ty));
        self.report(Diagnostic::new(Code::BadOperand, Place::whole(self.expr(self.tail(e)).node), message));
        false
    }

    /// The type of an operator's two operands, or an error if it doesn't take them.
    fn operands(&mut self, n: NodeId, op: BinOp, l: ExprId, r: ExprId) -> Ty {
        let text = self.ast.kids(n).get(0).map_or("", |l| self.ast.token_text(self.ast.operator(l)));
        let bools = matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Eq | BinOp::Ne);
        // Both, so that each is reported.
        if !(self.takes(text, l, bools) & self.takes(text, r, bools)) {
            return Ty::ERROR;
        }
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            self.default(r);
            return if self.ty(r) == Ty::ERROR { Ty::ERROR } else { self.ty(l) };
        }
        if let Some(ty) = self.join(l, r) {
            return ty;
        }
        let want = self.ty(l);
        let message = |a, b| format!("both sides of `{text}` must have one type, found `{a}` and `{b}`");
        let guessed = match (want, self.ty(r)) {
            (Ty::I64, Ty::U64) => self.guessed_wrong(l, n, message("i64", "u64")),
            (Ty::U64, Ty::I64) => self.guessed_wrong(r, n, message("u64", "i64")),
            _ => false,
        };
        if !guessed {
            self.mismatch(r, want, Some((None, Place::whole(self.expr(l).node), "both sides must have one type")));
        }
        Ty::ERROR
    }

    pub(super) fn binary(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        let (l, r) = (self.operand(n, kids.get(0)), self.operand(n, kids.get(1)));
        let ends = self.ends(l) || self.ends(r);
        let t = kids.get(0).map_or(0, |l| self.ast.operator(l));
        let Some((op, assigns)) = binary_op(self.ast.token(t)) else {
            return if self.ast.token(t) == Kind::Eq { self.assign(n, l, r, ends) } else { self.error(n) };
        };
        if matches!(op, BinOp::And | BinOp::Or) {
            let [left, right] = [l, r].map(|e| self.coerce(e, Ty::BOOL, None));
            return self.push(n, Ty::BOOL, ExprKind::Binary { op, left, right }, self.ends(l));
        }
        if assigns {
            if !self.assignable(l) {
                self.abandon(r);
                return self.push(n, Ty::UNIT, ExprKind::Error, ends);
            }
            self.wrote(l);
            self.operands(n, op, l, r);
            // Nothing outside says what is assigned.
            self.default(l);
            self.default(r);
            return self.push(n, Ty::UNIT, ExprKind::AssignOp { op, to: l, value: r }, ends);
        }
        let ty = self.operands(n, op, l, r);
        let kind = ExprKind::Binary { op, left: l, right: r };
        if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            // Nothing outside says what is compared.
            for e in [l, r] {
                if ty == Ty::ERROR {
                    self.abandon(e);
                } else {
                    self.default(e);
                }
            }
            return self.push(n, Ty::BOOL, kind, ends);
        }
        self.push(n, ty, kind, ends)
    }

    pub(super) fn prefix(&mut self, n: NodeId) -> ExprId {
        let of = self.operand(n, self.ast.kids(n).get(0));
        let (ty, ends) = (self.ty(of), self.ends(of));
        match self.ast.token(self.ast.first_token(n)) {
            Kind::Minus => {
                if let ExprKind::Int { value, negative: false } = self.expr(of).kind
                    && ty != Ty::U64
                {
                    // A negative literal, so that the least `i64` can be written.
                    self.exprs[of.index()] = Expr { node: n, ty, kind: ExprKind::Int { value, negative: true } };
                    // One that is larger is there already.
                    if i64::try_from(value).is_ok() {
                        self.unusual.push(of);
                    }
                    return of;
                }
                if ty == Ty::U64 {
                    self.negated(n);
                    return self.error(n);
                }
                if !self.takes("-", of, false) {
                    return self.error(n);
                }
                // Which may be settled only now.
                self.push(n, self.ty(of), ExprKind::Unary { op: UnOp::Neg, of }, ends)
            }
            Kind::Bang => {
                if !self.takes("!", of, true) {
                    return self.error(n);
                }
                self.push(n, self.ty(of), ExprKind::Unary { op: UnOp::Not, of }, ends)
            }
            _ => match self.table.kind(ty) {
                TypeKind::Ref { to, .. } => self.push(n, to, ExprKind::Deref(of), ends),
                _ if ty == Ty::ERROR => self.error(n),
                _ => {
                    let message = format!("`*` takes a reference, found {}", self.describe(ty));
                    self.abandon(of);
                    self.report(Diagnostic::new(Code::NotAReference, Place::whole(self.expr(of).node), message));
                    self.error(n)
                }
            },
        }
    }
}
