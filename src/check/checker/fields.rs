//! Struct literals, and reading a field.

use super::Checker;
use crate::check::ast::NO_NAME;
use crate::check::body::{ExprId, ExprKind, Init, List};
use crate::check::code::{Code, Diagnostic, Fix, Place, Suggestion};
use crate::check::resolve::Res;
use crate::check::signature::Sig;
use crate::check::types::{Instance, Ty, TypeKind, index};
use crate::check::{Env, names};
use crate::query::{Cycle, DefId};
use crate::syntax::{Kind, NodeId};

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    pub(super) fn field(&mut self, n: NodeId) -> Result<ExprId, Cycle> {
        let base = self.operand(n, self.ast.kids(n).get(0));
        if self.ast.token(self.ast.tree.token_range(n).1) == Kind::LParen {
            // What a method is called on: `method` goes on from here.
            return Ok(base);
        }
        let base = self.through(base);
        let (ty, ends) = (self.ty(base), self.ends(base));
        let Some(name) = self.ast.name(n).filter(|_| ty != Ty::ERROR) else { return Ok(self.error(n)) };
        if let TypeKind::Struct(Instance { def, .. }) = self.table.kind(ty) {
            let sig = self.signature(def)?;
            if let Some(i) = sig.fields().iter().position(|f| *f.name == *name) {
                let ty = self.table.settled.import(&sig.types, sig.fields()[i].ty);
                return Ok(self.push(n, ty, ExprKind::Field { base, index: index(i) }, ends));
            }
            self.unknown_field(n, name, def, sig);
        } else {
            let mut d = Diagnostic::new(Code::UnknownField, Place::name(n), format!("{} has no field `{name}`", self.describe(ty)));
            let kind = self.table.kind(ty);
            let has = match name {
                "len" => matches!(kind, TypeKind::Array { .. } | TypeKind::Slice { .. }),
                "copy" => kind.storable(),
                _ => false,
            };
            if has {
                let write = format!("write `{name}()`");
                d.message.push_str(": ");
                d.message.push_str(&write);
                d.suggest(Suggestion::CallIt, Fix::one(write, Place::name(n), format!("{name}()")));
            }
            self.abandon(base);
            self.report(d);
        }
        Ok(self.error(n))
    }

    fn unknown_field(&mut self, n: NodeId, name: &str, def: DefId, sig: &Sig) {
        let near = names::closest(name, sig.fields().iter().map(|f| &*f.name)).map_or_default(|f| format!(": did you mean `{f}`?"));
        let message = format!("`{}` has no field `{name}`{near}", self.env.name(def));
        self.report(Diagnostic::new(Code::UnknownField, Place::name(n), message).with(Some(def), Place::ITEM, "defined here"));
    }

    pub(super) fn struct_literal(&mut self, n: NodeId) -> Result<ExprId, Cycle> {
        let sig = if let Some(Res::Def(def)) = self.names.get(n) { Some((def, self.signature(def)?)) } else { None };
        let start = self.inits.len();
        let mut ends = false;
        let mut given = vec![None; sig.map_or(0, |s| s.1.fields().len())];
        let mut whole = true;
        for init in self.ast.tree.children(n) {
            if self.ast.kind(init) != Kind::FieldInit {
                continue;
            }
            let value = self.operand(n, Some(init));
            ends |= self.ends(value);
            let known = self.ast.name(init).zip(sig);
            let Some((name, (def, sig))) = known else {
                self.abandon(value);
                continue;
            };
            let Some(i) = sig.fields().iter().position(|f| *f.name == *name) else {
                self.abandon(value);
                self.unknown_field(init, name, def, sig);
                whole = false;
                continue;
            };
            let field = &sig.fields()[i];
            let ty = self.table.settled.import(&sig.types, field.ty);
            let value = self.coerce(value, ty, Some((Some(def), Place::name(field.node), "the field is defined here")));
            if let Some(first) = given[i].replace(init) {
                let d = Diagnostic::new(Code::NamedTwice, Place::name(init), format!("the field `{name}` is given twice"));
                self.report(d.with(None, Place::name(first), "the first is here"));
                continue;
            }
            self.inits.push(Init { field: index(i), value });
        }
        let Some((def, sig)) = sig else { return Ok(self.error(n)) };
        // Of two fields with one name, only the first can be given.
        let first = |i: usize, name: &str| sig.fields().iter().position(|f| *f.name == *name) == Some(i);
        let fields = sig.fields().iter().zip(&given).enumerate();
        let missing: Vec<_> = fields
            .filter(|(i, (f, g))| g.is_none() && !f.name.is_empty() && &*f.name != NO_NAME && first(*i, &f.name))
            .map(|(_, (f, _))| format!("`{}`", f.name))
            .collect();
        // One that was misspelt is missing too: that was reported.
        if whole && !missing.is_empty() {
            let fields = if missing.len() == 1 { "the field" } else { "the fields" };
            let message = format!("`{}` needs {fields} {}", self.env.name(def), missing.join(", "));
            self.report(Diagnostic::new(Code::MissingField, Place::name(n), message).with(Some(def), Place::ITEM, "defined here"));
        }
        let ty = self.table.intern(TypeKind::Struct(def.into()));
        let inits = List { start: index(start), len: index(self.inits.len() - start) };
        Ok(self.push(n, ty, ExprKind::Struct { inits }, ends))
    }

    /// A field's value, or `x` alone. `None`, as from `name`, for the name of a function.
    pub(super) fn field_init(&mut self, n: NodeId) -> Option<ExprId> {
        let child = self.ast.kids(n).get(0);
        if child.is_none() && self.ast.tree.token_range(n).1 == self.ast.first_token(n) + 1 {
            self.name(n)
        } else {
            Some(self.operand(n, child))
        }
    }
}
