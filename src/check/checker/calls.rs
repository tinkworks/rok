//! Calls of functions and built-ins by name, and their arguments.

use super::report::Why;
use super::{CALLEE, Checker, NOTHING, quiet};
use crate::check::Env;
use crate::check::body::{Builtin, Expr, ExprId, ExprKind, List, Lossy};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::{ALLOC, INT};
use crate::check::resolve::Res;
use crate::check::signature::SigKind;
use crate::check::types::{Space, Ty, TypeKind};
use crate::query::{Cycle, DefId};
use crate::syntax::{Kind, NodeId};

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    pub(super) fn call(&mut self, n: NodeId) -> Result<ExprId, Cycle> {
        let kids = self.ast.kids(n);
        let (callee, arg_list) = (kids.get(0), kids.get(1));
        let slot = callee.map_or(NOTHING, |c| self.slots[(c.0 - self.first) as usize]);
        let (args, mut ends) = arg_list.map_or((List::default(), false), |a| self.list(a));
        let at = Place::whole(arg_list.unwrap_or(n));
        if let Some(callee) = callee.filter(|&c| self.ast.kind(c) == Kind::FieldExpr) {
            return self.method(n, callee, args, ends, at);
        }
        if slot & CALLEE == 0 || slot == NOTHING {
            let e = self.operand(n, callee);
            ends |= self.ends(e);
            let ty = self.ty(e);
            if ty != Ty::ERROR {
                let message = format!("only a function can be called, found {}", self.describe(ty));
                self.abandon(e);
                self.report(Diagnostic::new(Code::NotAFunction, Place::whole(self.expr(e).node), message));
            }
            self.drop_args(args);
            return Ok(self.push(n, Ty::ERROR, ExprKind::Error, ends));
        }
        let (ty, kind) = match self.names.refs[(slot & !CALLEE) as usize].1 {
            Res::Def(def) => {
                let sig = self.signature(def)?;
                let SigKind::Fn { params, ret } = &sig.kind else { return Ok(self.error(n)) };
                let ty = self.table.settled.import(&sig.types, *ret);
                if self.count(args, params.len(), at, self.env.name(def), Some(def)) {
                    for (i, p) in params.iter().enumerate() {
                        let want = self.table.settled.import(&sig.types, p.ty);
                        self.arg(args, i, want, Some((Some(def), Place::whole(p.node), "the parameter is defined here")));
                    }
                }
                (ty, ExprKind::Call { def, args })
            }
            Res::Builtin(which @ (Builtin::ToI64 | Builtin::ToU64)) => {
                let ty = if which == Builtin::ToI64 { Ty::I64 } else { Ty::U64 };
                if self.count(args, 1, at, which.name(), None) {
                    let of = self.lists[args.start as usize];
                    self.converted(of, ty);
                    (ty, ExprKind::Convert { how: Lossy::Stop, of })
                } else {
                    (ty, ExprKind::Error)
                }
            }
            Res::Builtin(which) => (self.builtin(which, args, at), ExprKind::CallBuiltin { which, args }),
            _ => (Ty::ERROR, ExprKind::Error),
        };
        Ok(self.push(n, ty, kind, ends))
    }

    fn arg(&mut self, args: List, i: usize, want: Ty, why: Why) {
        let at = args.start as usize + i;
        self.lists[at] = self.coerce(self.lists[at], want, why);
    }

    pub(super) fn drop_args(&mut self, args: List) {
        for i in 0..args.len() {
            self.abandon(self.lists[args.start as usize + i]);
        }
    }

    /// Whether a call has as many arguments as the function takes; an error if not.
    pub(super) fn count(&mut self, args: List, want: usize, at: Place, name: &str, def: Option<DefId>) -> bool {
        if args.len() == want {
            return true;
        }
        let s = if want == 1 { "" } else { "s" };
        let d = Diagnostic::new(Code::ArgumentCount, at, format!("`{name}` takes {want} argument{s}, found {}", args.len()));
        self.report(if def.is_some() { d.with(def, Place::ITEM, "defined here") } else { d });
        self.drop_args(args);
        false
    }

    fn builtin(&mut self, which: Builtin, args: List, at: Place) -> Ty {
        let one = self.count(args, 1, at, which.name(), None);
        let arg = |c: &Self| c.lists[args.start as usize];
        match which {
            Builtin::Print | Builtin::PrintI64 => {
                if one {
                    let why = if which == Builtin::Print { "`print` takes a string literal" } else { "`print_i64` takes an `i64`" };
                    self.arg(args, 0, if which == Builtin::Print { Ty::STR } else { Ty::I64 }, Some((None, at, why)));
                }
                Ty::UNIT
            }
            Builtin::AllocArray => {
                if one {
                    self.any_integer(arg(self), "an array's length");
                }
                let to = self.table.intern(TypeKind::Slice { elem: ALLOC });
                self.table.intern(TypeKind::Ref { space: Space::Host, mutable: true, to })
            }
            Builtin::Debug => {
                if one {
                    self.debugged(arg(self));
                }
                Ty::UNIT
            }
            Builtin::ToI64 | Builtin::ToU64 | Builtin::Len | Builtin::Copy => unreachable!("not called by its name alone"),
        }
    }

    /// What `debug(…)` shows: any value one day, and so far what fits in a register, or a string.
    fn debugged(&mut self, e: ExprId) {
        if !self.sized(e) {
            return;
        }
        let ty = self.default(e);
        let shows = |ty| [Ty::I64, Ty::U64, Ty::BOOL, Ty::STR].contains(&ty);
        if quiet(ty) || shows(ty) {
            return;
        }
        let hint = match self.table.kind(ty) {
            TypeKind::Ref { to, .. } if shows(to) => ": put `*` before it to read the value",
            TypeKind::Struct(_) => ": show its fields, each with a `debug` of its own",
            TypeKind::Ref { .. } | TypeKind::Array { .. } => ": show a part of it",
            _ => "",
        };
        let message = format!("`debug` can show an integer, a `bool` or a string so far, found {}{hint}", self.describe(ty));
        self.report(Diagnostic::new(Code::Mismatch, Place::whole(self.expr(self.tail(e)).node), message));
    }

    /// What `i64(…)` or `u64(…)` converts to `to`. A literal is of that type at once, so one that doesn't fit is
    /// an error here and not when it runs; anything else has its own type first.
    fn converted(&mut self, of: ExprId, to: Ty) {
        if let Expr { ty: INT, kind: ExprKind::Int { .. }, .. } = self.expr(of) {
            self.settle(of, to);
        }
        self.any_integer(of, "what is converted");
    }
}
