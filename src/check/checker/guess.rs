//! Variables that are `i64` only because a literal says nothing of its type: whether a `u64` was meant.

use std::collections::{HashMap, HashSet};

use super::Checker;
use crate::check::ast::is_type;
use crate::check::body::{BinOp, Builtin, ExprId, ExprKind, LocalId, UnOp};
use crate::check::code::{Code, Diagnostic, Fix, Place, Suggestion};
use crate::check::types::Ty;
use crate::check::{Env, literal};
use crate::syntax::NodeId;

/// Why an expression is an `i64`.
#[derive(Clone, Copy, PartialEq)]
enum By {
    /// Something that stays one.
    Itself,
    Literals,
    /// A variable that is one because of a literal, and maybe others that go with it.
    Local(LocalId),
}

/// What [`Checker::needed_as_i64`] found out so far.
#[derive(Default)]
pub(super) struct Reasons {
    /// By expression.
    by: Vec<By>,
    /// Of a variable, another that has to be of the same type, up to one that stands for them all.
    joined: HashMap<LocalId, LocalId>,
    /// Those that stand for some that are needed as they are.
    needed: HashSet<LocalId>,
}

impl Reasons {
    fn with(&mut self, local: LocalId) -> LocalId {
        let mut last = local;
        while let Some(&next) = self.joined.get(&last) {
            last = next;
        }
        let mut at = local;
        while at != last
            && let Some(next) = self.joined.insert(at, last)
        {
            at = next;
        }
        last
    }

    fn join(&mut self, a: LocalId, b: LocalId) {
        let (a, b) = (self.with(a), self.with(b));
        if a != b {
            self.joined.insert(a, b);
            if self.needed.remove(&a) {
                self.needed.insert(b);
            }
        }
    }

    /// Forgets the expressions from `len` on.
    pub(super) fn truncate(&mut self, len: usize) {
        self.by.truncate(len);
    }

    fn need(&mut self, e: ExprId) {
        if let By::Local(l) = self.by[e.index()] {
            let l = self.with(l);
            self.needed.insert(l);
        }
    }
}

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    /// Of an `i64` where a `u64` is needed: the variable that is one only because its `let` gave it a plain
    /// literal, if that is the only reason `e` is.
    fn guess(&self, e: ExprId) -> Option<(LocalId, ExprId)> {
        let mut found = None;
        let mut todo = vec![e];
        while let Some(e) = todo.pop() {
            match self.expr(e).kind {
                ExprKind::Local(l) => {
                    found = Some(self.guesses[self.guessed(l)?]);
                }
                ExprKind::Int { negative: false, .. } if self.plain(e) => {}
                ExprKind::Binary { op: BinOp::Shl | BinOp::Shr, left, .. } => todo.push(left),
                ExprKind::Binary { left, right, .. } => todo.extend([right, left]),
                _ => return None,
            }
        }
        found
    }

    /// Where a variable is in `guesses`, which has them in order, unless that said that it should be a `u64`.
    fn guessed(&self, local: LocalId) -> Option<usize> {
        self.guesses.binary_search_by_key(&local, |g| g.0).ok().filter(|_| self.locals[local.0 as usize].ty == Ty::I64)
    }

    /// Whether a literal says nothing of its type.
    fn plain(&self, e: ExprId) -> bool {
        literal::parse(self.ast.token_text(self.ast.first_token(self.expr(e).node))).is_ok_and(|(_, ty)| ty.is_none())
    }

    /// Whether an expression is made of literals that say nothing of their type.
    pub(super) fn is_plain_number(&self, e: ExprId) -> bool {
        let mut todo = vec![e];
        while let Some(e) = todo.pop() {
            match self.expr(e).kind {
                ExprKind::Int { negative: false, .. } if self.plain(e) => {}
                ExprKind::Binary { op: BinOp::Shl | BinOp::Shr, left, .. } => todo.push(left),
                ExprKind::Binary { left, right, .. } if self.ty(e) != Ty::BOOL => todo.extend([left, right]),
                _ => return false,
            }
        }
        true
    }

    /// Whether something so far needs a variable to be the `i64` that its `let` made it. Making it a `u64` would only
    /// move the error there. Each expression is looked at once, whatever the number of errors.
    #[cold]
    fn needed_as_i64(&mut self, local: LocalId) -> bool {
        let mut known = std::mem::take(&mut self.reasons);
        known.truncate(self.exprs.len());
        for i in known.by.len()..self.exprs.len() {
            let e = self.exprs[i];
            let by = match e.kind {
                ExprKind::Local(l) if self.guessed(l).is_some() => By::Local(l),
                ExprKind::Int { negative: false, .. } if self.plain(ExprId::new(i)) => By::Literals,
                ExprKind::Binary { op: BinOp::Shl | BinOp::Shr, left, .. } => known.by[left.index()],
                ExprKind::Binary { left, right, .. } => {
                    let by = self.meet(&mut known, left, right);
                    if e.ty == Ty::BOOL { By::Itself } else { by }
                }
                ExprKind::AssignOp { op: BinOp::Shl | BinOp::Shr, .. } => By::Itself,
                ExprKind::Assign { to: a, value: b } | ExprKind::AssignOp { to: a, value: b, .. } => {
                    self.meet(&mut known, a, b);
                    By::Itself
                }
                ExprKind::Call { args, .. } | ExprKind::CallBuiltin { which: Builtin::PrintI64, args } => {
                    self.lists[args.start as usize..][..args.len()].iter().for_each(|&e| known.need(e));
                    By::Itself
                }
                ExprKind::Struct { inits } => {
                    self.inits[inits.start as usize..][..inits.len()].iter().for_each(|i| known.need(i.value));
                    By::Itself
                }
                ExprKind::Unary { op: UnOp::Neg, of: value } | ExprKind::Return(Some(value)) => {
                    known.need(value);
                    By::Itself
                }
                ExprKind::Let { init: Some(value), .. } => {
                    if self.ast.kids(e.node).get(0).is_some_and(|k| is_type(self.ast.kind(k))) {
                        known.need(value);
                    }
                    By::Itself
                }
                _ => By::Itself,
            };
            known.by.push(by);
        }
        let with = known.with(local);
        let needed = known.needed.contains(&with);
        self.reasons = known;
        needed
    }

    /// Two that have one type: what one needs the other does. Why their result is what it is.
    fn meet(&self, known: &mut Reasons, a: ExprId, b: ExprId) -> By {
        match (known.by[a.index()], known.by[b.index()]) {
            (By::Local(x), By::Local(y)) => {
                known.join(x, y);
                By::Local(x)
            }
            (By::Local(x), By::Literals) | (By::Literals, By::Local(x)) => By::Local(x),
            (By::Literals, By::Literals) => By::Literals,
            (x, y) => {
                for (one, other, by) in [(a, b, y), (b, a, x)] {
                    if by == By::Itself && self.ty(other) == Ty::I64 {
                        known.need(one);
                    }
                }
                By::Itself
            }
        }
    }

    /// Reports an `i64` that would be the `u64` it should be if its `let` said so, with the word that does.
    /// Whether it was one.
    pub(super) fn guessed_wrong(&mut self, e: ExprId, at: NodeId, message: String) -> bool {
        let Some((local, init)) = self.guess(e) else { return false };
        if self.needed_as_i64(local) {
            return false;
        }
        let node = self.locals[local.0 as usize].node;
        let name = self.ast.name(node).unwrap_or_default();
        let init = self.expr(init);
        let (place, with) = if let ExprKind::Int { .. } = init.kind {
            (Place::whole(init.node), format!("{}u64", self.ast.token_text(self.ast.first_token(init.node))))
        } else {
            (Place::name(node), format!("{name}: u64"))
        };
        let why = format!("`{name}` is an `i64` because nothing here says otherwise: write `{with}` to make it a `u64`");
        let mut d = Diagnostic::new(Code::Mismatch, Place::whole(at), message).with(None, Place::name(node), why);
        d.suggest(Suggestion::SayU64, Fix::one(format!("write `{with}`"), place, with));
        self.report(d);
        // From here on it is what it should be, so that this is said once.
        self.locals[local.0 as usize].ty = Ty::U64;
        true
    }
}
