//! Calls of methods, `x.name(…)`.

use super::Checker;
use crate::check::Env;
use crate::check::body::{Builtin, ExprId, ExprKind, List};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::types::{Instance, Space, Ty, TypeKind, index};
use crate::query::Cycle;
use crate::syntax::NodeId;

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    /// `x.name(…)`. The methods there are: the length of an array or a slice, and a copy of simple data.
    #[inline(never)]
    pub(super) fn method(&mut self, n: NodeId, callee: NodeId, args: List, ends: bool, at: Place) -> Result<ExprId, Cycle> {
        let base = self.operand(n, Some(callee));
        let ends = ends || self.ends(base);
        let ty = self.default(base);
        let name = self.ast.name(callee).unwrap_or_default();
        let to = if let TypeKind::Ref { to, .. } = self.table.kind(ty) { to } else { ty };
        let kind = self.table.kind(to);
        if ty == Ty::ERROR || name.is_empty() {
            self.drop_args(args);
            return Ok(self.push(n, Ty::ERROR, ExprKind::Error, ends));
        }
        let (which, of, result) = match (name, kind) {
            ("len", TypeKind::Array { elem, .. } | TypeKind::Slice { elem }) => {
                (Builtin::Len, self.table.intern(TypeKind::Slice { elem }), Ty::I64)
            }
            ("copy", _) if kind.storable() => (Builtin::Copy, to, to),
            _ => {
                self.drop_args(args);
                let d = self.no_method(callee, name, to, kind)?;
                self.report(d);
                return Ok(self.push(n, Ty::ERROR, ExprKind::Error, ends));
            }
        };
        if !self.count(args, 0, at, name, None) {
            return Ok(self.push(n, result, ExprKind::Error, ends));
        }
        let reference = |to| TypeKind::Ref { space: Space::Host, mutable: false, to };
        let whole = if to == ty {
            let ty = self.table.intern(reference(ty));
            self.push(self.expr(base).node, ty, ExprKind::Ref { mutable: false, to: base }, ends)
        } else {
            base
        };
        let want = self.table.intern(reference(of));
        let of = self.coerce(whole, want, None);
        let args = List { start: index(self.lists.len()), len: 1 };
        self.lists.push(of);
        Ok(self.push(n, result, ExprKind::CallBuiltin { which, args }, ends))
    }

    /// What is wrong with calling `name` on a value of type `ty`.
    #[cold]
    fn no_method(&mut self, callee: NodeId, name: &str, ty: Ty, kind: TypeKind) -> Result<Diagnostic, Cycle> {
        let shown = self.describe(ty);
        let at = Place::name(callee);
        if name == Builtin::Copy.name() {
            let why = match kind {
                TypeKind::Slice { .. } => {
                    "it has no size of its own, so there is no place for the copy: copy its elements into an array or an `alloc_array`"
                }
                TypeKind::Str => "it is part of the program, and can be used any number of times as it is",
                TypeKind::Unit => "there is no value in it",
                _ => "only numbers, `bool`s, structs and arrays can",
            };
            return Ok(Diagnostic::new(Code::NotCopyable, at, format!("{shown} can't be copied: {why}")));
        }
        if let TypeKind::Struct(Instance { def, .. }) = kind
            && self.signature(def)?.fields().iter().any(|f| *f.name == *name)
        {
            let message = format!("`{name}` is a field of {shown}, not a function: leave out the `()` to read it");
            return Ok(Diagnostic::new(Code::NotAFunction, Place::whole(callee), message));
        }
        let has = match kind {
            TypeKind::Array { .. } => "it has `len()` and `copy()`",
            TypeKind::Slice { .. } => "the only one is `len()`",
            _ if kind.storable() => "the only one is `copy()`",
            _ => "it has none",
        };
        Ok(Diagnostic::new(Code::UnknownMethod, at, format!("{shown} has no method `{name}`: {has}")))
    }
}
