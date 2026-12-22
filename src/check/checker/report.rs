//! What the reports share: how a type is described, and why another was wanted.

use super::Checker;
use crate::check::Env;
use crate::check::body::{ExprId, ExprKind};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::INT;
use crate::check::types::{Space, Ty, TypeKind};
use crate::query::DefId;

/// Why a type is wanted: a place, in another definition if it says so, and what to say of it.
pub(super) type Why = Option<(Option<DefId>, Place, &'static str)>;

pub(super) fn because(d: Diagnostic, why: Why) -> Diagnostic {
    if let Some((def, at, message)) = why { d.with(def, at, message) } else { d }
}

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    pub(super) fn describe(&mut self, ty: Ty) -> String {
        match ty {
            INT => return "an integer".into(),
            Ty::NEVER => return "something that never gives a value".into(),
            Ty::STR => return "a string literal".into(),
            _ => {}
        }
        let ty = self.table.close(ty, Ty::I64);
        let env = &*self.env;
        format!("`{}`", self.table.settled.show(ty, &|def| env.name(def)))
    }

    /// The expression that gives another its value, so that an error points at it and not at a whole block.
    pub(super) fn tail(&self, mut e: ExprId) -> ExprId {
        loop {
            e = match self.expr(e).kind {
                ExprKind::Block { value: Some(v), .. } => v,
                ExprKind::If { then, other: Some(_), .. } => then,
                _ => return e,
            };
        }
    }

    pub(super) fn mismatch(&mut self, e: ExprId, want: Ty, why: Why) {
        let found = self.ty(e);
        let message = format!("expected {}, found {}{}", self.describe(want), self.describe(found), self.hint(e, want));
        let mut d = because(Diagnostic::new(Code::Mismatch, Place::whole(self.expr(self.tail(e)).node), message), why);
        if found == Ty::UNIT {
            self.semicolons(&mut d, e, want);
        }
        self.report(d);
    }

    /// What would make a value fit, where that is one step.
    fn hint(&mut self, e: ExprId, want: Ty) -> String {
        let found = self.ty(e);
        let reference = |mutable, to| TypeKind::Ref { space: Space::Host, mutable, to };
        let block = matches!(self.expr(e).kind, ExprKind::Block { .. } | ExprKind::If { .. } | ExprKind::Loop { .. });
        match (self.table.kind(found), self.table.kind(want)) {
            (_, TypeKind::Unit) if block => ": to ignore it, write `let _ = …;`".into(),
            _ if found.is_int() && want.is_int() => format!(": `{}(…)` converts it", if want == Ty::I64 { "i64" } else { "u64" }),
            (TypeKind::Ref { to, .. }, _) if to == want => ": put `*` before it to read the value".into(),
            (_, TypeKind::Ref { mutable, .. }) => {
                let referred = self.table.intern(reference(mutable, found));
                let fits = self.table.fit(referred, want).or_else(|| self.table.fit_weaker(referred, want)).is_some();
                if fits { format!(": put `{}` before it", if mutable { "&mut " } else { "&" }) } else { String::new() }
            }
            _ => String::new(),
        }
    }
}
