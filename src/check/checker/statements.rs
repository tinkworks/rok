//! Blocks and statements, and values that a `;` drops.

use super::{Checker, quiet};
use crate::check::Env;
use crate::check::ast::{NO_NAME, is_type};
use crate::check::body::{ExprId, ExprKind, List, Local, LocalId};
use crate::check::code::{Code, Diagnostic, Edit, Fix, Part, Place, Related, Suggestion};
use crate::check::infer::INT;
use crate::check::resolve::Res;
use crate::check::signature::Reader;
use crate::check::types::{Ty, index};
use crate::syntax::{Kind, NodeId};

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    pub(super) fn block(&mut self, n: NodeId) -> ExprId {
        let start = self.lists.len();
        let mut ends = false;
        let mut value = None;
        let mut last = true;
        for child in self.ast.tree.children_rev(n) {
            let kind = self.ast.kind(child);
            if !matches!(kind, Kind::EmptyStmt | Kind::Error) {
                let e = self.operand(n, Some(child));
                ends |= self.ends(e);
                if last && !matches!(kind, Kind::LetStmt | Kind::ExprStmt) {
                    value = Some(e);
                } else {
                    self.lists.push(e);
                }
            }
            last = false;
        }
        self.lists[start..].reverse();
        let stmts = List { start: index(start), len: index(self.lists.len() - start) };
        let ty = match value {
            Some(v) if self.sized(v) => self.ty(v),
            Some(_) => Ty::ERROR,
            None if ends => Ty::NEVER,
            None => Ty::UNIT,
        };
        self.push(n, ty, ExprKind::Block { stmts, value }, ends)
    }

    pub(super) fn let_stmt(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        let written = kids.get(0).filter(|&k| is_type(self.ast.kind(k)));
        let init = if written.is_some() { kids.get(1) } else { kids.get(0) };
        let mut init = init.map(|i| self.operand(n, Some(i)));
        let nothing = init.is_none() && self.ast.name(n) == Some(NO_NAME);
        if nothing {
            let message = "`_` isn't a name, so nothing can give it a value later: write `let _ = …`".into();
            self.report(Diagnostic::new(Code::NoName, Place::name(n), message));
        }
        let ty = if let Some(t) = written {
            let resolved = self.names;
            let mut named = |node, _: &str| if let Some(Res::Def(def)) = resolved.get(node) { Some(def) } else { None };
            let mut reader = Reader { ast: self.ast, types: &mut self.table.settled, named: &mut named, wrong: &mut self.wrong };
            let ty = reader.sized(t);
            init = init.map(|e| self.coerce(e, ty, Some((None, Place::whole(t), "expected because of this type"))));
            ty
        } else if let Some(e) = init {
            let literal = !matches!(self.expr(e).kind, ExprKind::Int { negative: true, .. } | ExprKind::Unary { .. });
            if self.ty(e) == INT && literal {
                self.guesses.push((LocalId(index(self.locals.len())), e));
            }
            if self.sized(e) { self.default(e) } else { Ty::ERROR }
        } else {
            if !nothing && self.ast.name(n).is_some() {
                let message = "nothing says what type this variable has: give it a type or a value".into();
                self.report(Diagnostic::new(Code::UnknownElement, Place::name(n), message));
            }
            Ty::ERROR
        };
        let local = LocalId(index(self.locals.len()));
        self.locals.push(Local { node: n, ty, mutable: self.ast.is_mut(n) });
        self.reads.push(0);
        let ends = init.is_some_and(|e| self.ends(e));
        self.push(n, Ty::UNIT, ExprKind::Let { local, init }, ends)
    }

    pub(super) fn expr_stmt(&mut self, n: NodeId) -> ExprId {
        let child = self.ast.kids(n).get(0);
        let e = self.operand(n, child);
        let block_like = |c| matches!(self.ast.kind(c), Kind::IfExpr | Kind::WhileExpr | Kind::LoopExpr | Kind::Block);
        let last = self.ast.token(self.ast.tree.token_range(n).1 - 1);
        if last != Kind::Semi && child.is_some_and(block_like) {
            self.coerce(e, Ty::UNIT, Some((None, Place { node: n, part: Part::End }, "a statement that ends here has to be `()`")))
        } else {
            if self.sized(e) {
                let ty = self.default(e);
                if ty != Ty::UNIT && !quiet(ty) {
                    self.unused(child.unwrap_or(n), e);
                }
            }
            e
        }
    }

    /// Reports a statement whose value nothing uses. One that control never comes out of has none.
    #[cold]
    fn unused(&mut self, node: NodeId, e: ExprId) {
        if self.ends(e) {
            return;
        }
        let what = match self.expr(e).kind {
            ExprKind::Call { def, .. } => format!("what `{}` returns", self.env.name(def)),
            ExprKind::CallBuiltin { which, .. } => format!("what `{}` returns", which.name()),
            _ => "this value".into(),
        };
        let message = format!("{what} is never used: write `let _ = …` if that is meant");
        let mut d = Diagnostic::new(Code::UnusedValue, Place::whole(node), message);
        d.suggest(Suggestion::Ignore, Fix::one("write `let _ = ` before it", Place { node, part: Part::Before }, "let _ = "));
        self.report(d);
    }

    /// The last statement of a block that ends without a value, if only its `;` keeps it from giving one of type
    /// `want`: that nothing uses it is the same mistake, and no longer reported.
    #[cold]
    fn dropped(&mut self, block: NodeId, want: Ty) -> Option<NodeId> {
        let last = self.ast.tree.children_rev(block).next().filter(|&s| self.ast.kind(s) == Kind::ExprStmt)?;
        let value = self.ast.kids(last).get(0)?;
        let i = self.wrong.iter().rposition(|d| d.code == Code::UnusedValue && d.at.node == value)?;
        let slot = self.slots[(last.0 - self.first) as usize];
        let e = ExprId::new(slot as usize);
        // A literal without a type became an `i64` for want of a place.
        if self.ty(e) != want && !(want == INT || want.is_int() && self.is_plain_number(e)) || want == INT && !self.ty(e).is_int() {
            return None;
        }
        self.wrong.remove(i);
        Some(last)
    }

    /// Adds to an error, that `e` gives nothing and should give `want`, each `;` that is why. The fix takes them out, if
    /// they are all that is wrong. Whether there was one.
    #[cold]
    pub(super) fn semicolons(&mut self, d: &mut Diagnostic, e: ExprId, want: Ty) -> bool {
        let mut todo = vec![e];
        let mut all = true;
        let mut found = Vec::new();
        while let Some(e) = todo.pop() {
            match self.expr(e).kind {
                _ if self.ty(e) == Ty::NEVER => {}
                ExprKind::Block { value: Some(v), .. } => todo.push(v),
                ExprKind::Block { value: None, .. } => match self.dropped(self.expr(e).node, want) {
                    Some(last) => found.push(Place { node: last, part: Part::End }),
                    None => all = false,
                },
                ExprKind::If { then, other: Some(other), .. } => todo.extend([other, then]),
                _ => all = all && self.ty(e) == want,
            }
        }
        for &at in &found {
            d.related.push(Related { def: None, at, message: "without this `;` the block gives the value before it".into() });
        }
        if all && !found.is_empty() {
            let edits = found.iter().map(|&at| Edit { at, with: String::new() }).collect();
            let message = if found.len() == 1 { "remove the `;`" } else { "remove each `;`" }.into();
            d.suggest(Suggestion::GiveValue, Fix { message, edits });
        }
        !found.is_empty()
    }
}
