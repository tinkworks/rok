//! Variables and parameters that nothing reads: one error for each, with all that follows from it. What is only used
//! to give such a variable its value is unused without it, and what is only used for that too, and so on: whoever
//! takes out a line hears of all of it at once.

use std::collections::{HashMap, HashSet, VecDeque};

use super::ast::Ast;
use super::body::{Body, Builtin, ExprId, ExprKind, LocalId};
use super::code::{Code, Diagnostic, Edit, Fix, Part, Place, Related, Suggestion};
use super::flaw::first;
use super::resolve::Resolved;
use super::types::{Ty, TypeKind, index};
use crate::query::DefId;
use crate::syntax::{Kind, NodeId};

/// How many places one error lists, whatever follows from it.
const PLACES: usize = 8;

pub(super) struct Unread<'u, 'a> {
    pub(super) ast: Ast<'a>,
    pub(super) body: &'u Body,
    /// Of each variable, how many of its names read it.
    pub(super) reads: &'u [u32],
    pub(super) names: &'u Resolved,
    pub(super) ret: Ty,
    /// The body ends without the value that it returns.
    pub(super) no_value: bool,
    pub(super) def_name: &'u dyn Fn(DefId) -> &'a str,
}

/// Where a variable gets its values: its `let`, unless it is a parameter, and each assignment to it or a part of it.
#[derive(Default)]
struct Given {
    by_let: Option<usize>,
    by_assigning: Vec<usize>,
}

/// What is known of a body before any of its variables is looked at.
struct Known<'k> {
    /// By variable.
    given: Vec<Given>,
    /// The names there that begin with `_`.
    taken: HashSet<&'k str>,
    /// The tokens that the other errors start at, in order.
    errors: Vec<usize>,
}

/// What goes with one variable.
#[derive(Default)]
struct Gone {
    /// Of each variable, how many of its reads went.
    reads: HashMap<LocalId, u32>,
    /// Those reads: a statement may be inside another.
    counted: HashSet<usize>,
    vars: HashSet<LocalId>,
    /// Something goes besides the variable itself.
    others: bool,
    notes: Vec<Related>,
    /// What takes it all out; `None` if that can't be written.
    edits: Option<Vec<Edit>>,
    /// There is another error in it, so what it does isn't known.
    unclear: bool,
}

/// The variable that all or a part of is assigned to: that is no use of it. What a reference points to is another's.
pub(super) fn assigned(kind: impl Fn(ExprId) -> ExprKind, mut to: ExprId) -> Option<LocalId> {
    loop {
        to = match kind(to) {
            ExprKind::Local(l) => return Some(l),
            ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
            _ => return None,
        };
    }
}

impl<'a> Unread<'_, 'a> {
    /// Reports each, unless another error may be why. `wrong` has all the others.
    #[cold]
    pub(super) fn report(&self, wrong: &mut Vec<Diagnostic>) {
        let ast = self.ast;
        // An unknown name may be meant to be any of them. One that is called isn't.
        let called = |n: NodeId| ast.token(ast.tree.token_range(n).1) == Kind::LParen;
        let unknown = |d: &Diagnostic| matches!(d.code, Code::UnknownName | Code::UsedBeforeLet) && !called(d.at.node);
        if self.names.diagnostics.iter().any(unknown) {
            return;
        }
        let mut given: Vec<Given> = Vec::new();
        given.resize_with(self.body.locals.len(), Given::default);
        // Those whose own `let`, parameter or first value is wrong.
        let mut skip: HashSet<NodeId> = wrong.iter().map(|d| d.at.node).collect();
        for (i, e) in self.body.exprs().iter().enumerate() {
            match e.kind {
                ExprKind::Let { local, init } => {
                    given[local.0 as usize].by_let = Some(i);
                    if init.is_some_and(|v| matches!(self.body.expr(v).kind, ExprKind::Error)) {
                        skip.insert(e.node);
                    }
                }
                ExprKind::Assign { to, .. } | ExprKind::AssignOp { to, .. } => {
                    if let Some(l) = self.assigned(to) {
                        given[l.0 as usize].by_assigning.push(i);
                    }
                }
                _ => {}
            }
        }
        let own = self.body.locals.iter().map(|l| l.node).chain(self.names.refs.iter().map(|r| r.0));
        let taken: HashSet<&str> = own.filter_map(|n| ast.name(n)).filter(|n| n.starts_with('_')).collect();
        // Those of `main` have to go, which was said of the first.
        let entry = wrong.iter().any(|d| d.code == Code::MainSignature);
        let from = wrong.len();
        let mut errors: Vec<usize> = wrong.iter().map(|d| ast.tokens(d.at).0).collect();
        errors.sort_unstable();
        let known = Known { given, taken, errors };
        let mut all = Gone::default();
        for (i, l) in self.body.locals.iter().enumerate().filter(|&(i, _)| self.reads[i] == 0) {
            let Some(name) = ast.name(l.node).filter(|n| !n.starts_with('_')) else { continue };
            // A body that ends without a value may have been meant to end with this one.
            let other_error = l.ty == Ty::ERROR || (self.no_value && l.ty == self.ret && self.ret != Ty::UNIT) || skip.contains(&l.node);
            if other_error || (entry && i < self.body.params as usize) {
                continue;
            }
            let local = LocalId(index(i));
            wrong.push(self.one(local, name, &known));
            self.follow(&mut all, &known, local, false);
        }
        if wrong.len() - from > 1 {
            self.shared(&all, &mut wrong[from..]);
        }
    }

    fn assigned(&self, to: ExprId) -> Option<LocalId> {
        assigned(|e| self.body.expr(e).kind, to)
    }

    fn name(&self, local: LocalId) -> &'a str {
        self.ast.name(self.body.locals[local.0 as usize].node).unwrap_or_default()
    }

    fn one(&self, local: LocalId, name: &str, known: &Known<'_>) -> Diagnostic {
        let node = self.body.locals[local.0 as usize].node;
        let writes = &known.given[local.0 as usize].by_assigning;
        let other = format!("_{name}");
        let what = if writes.is_empty() { "is never used" } else { "is given values, but nothing reads them" };
        let message = format!("`{name}` {what}: remove it, or name it `{other}` if that is meant");
        let mut d = Diagnostic::new(Code::UnusedVariable, Place::name(node), message);
        let assigned = |&i: &usize| note(Place::whole(self.body.exprs()[i].node), "it is given a value here".into());
        d.related.extend(writes.iter().map(assigned));
        bound(&mut d.related, PLACES / 2);
        let mut gone = Gone { edits: Some(Vec::new()), ..Gone::default() };
        // Taking out a parameter would change its callers.
        if known.given[local.0 as usize].by_let.is_some() {
            self.follow(&mut gone, known, local, true);
            d.related.append(&mut gone.notes);
        } else {
            gone.edits = None;
            gone.unclear = writes.iter().any(|&i| self.is_unclear(i, known));
        }
        let fix = if gone.unclear {
            None
        } else if let Some(edits) = gone.edits {
            let message = if gone.others { format!("remove `{name}` and what only it uses") } else { format!("remove `{name}`") };
            Some(Fix { message, edits: self.outermost(edits) })
        } else if known.taken.contains(&*other) {
            // It would mean the one that is there already.
            None
        } else {
            let targets = writes.iter().filter_map(|&i| self.target(i));
            let places = std::iter::once(Place::name(node)).chain(targets.map(|e| Place::name(self.body.expr(e).node)));
            Some(Fix {
                message: format!("name it `{other}`"),
                edits: self.outermost(places.map(|at| Edit { at, with: other.clone() }).collect()),
            })
        };
        if let Some(fix) = fix {
            d.suggest(Suggestion::Unused, fix);
        }
        bound(&mut d.related, PLACES);
        d
    }

    /// The variable's own name in the assignment `i`.
    fn target(&self, i: usize) -> Option<ExprId> {
        let (ExprKind::Assign { mut to, .. } | ExprKind::AssignOp { mut to, .. }) = self.body.exprs()[i].kind else { return None };
        while let ExprKind::Field { base, .. } | ExprKind::Index { base, .. } = self.body.expr(to).kind {
            to = base;
        }
        Some(to)
    }

    /// Takes a variable out, and all that is unused then. What does more than give a value stays, with nothing
    /// reading its value; with `beyond`, what would follow if that went too is noted as well.
    fn follow(&self, gone: &mut Gone, known: &Known<'_>, root: LocalId, beyond: bool) {
        let mut todo = VecDeque::from([root]);
        gone.vars.insert(root);
        let mut kept: VecDeque<usize> = VecDeque::new();
        let mut stays = true;
        loop {
            let Some(local) = todo.pop_front() else {
                // All that stays with the fix is known now.
                let Some(i) = kept.pop_front().filter(|_| beyond) else { return };
                stays = false;
                self.reads_gone(gone, i, &mut todo, "`{}` is used only there: it is unused if that goes too");
                continue;
            };
            let Given { by_let, by_assigning } = &known.given[local.0 as usize];
            let name = self.name(local);
            gone.others |= stays && local != root;
            if by_let.is_none() && stays {
                // A parameter keeps its place.
                let other = format!("_{name}");
                if known.taken.contains(&*other) {
                    gone.edits = None;
                }
                gone.edit(Place::name(self.body.locals[local.0 as usize].node), &other);
            }
            for &i in by_let.iter().chain(by_assigning) {
                if self.is_unclear(i, known) {
                    gone.unclear = true;
                    continue;
                }
                let effect = self.effect(i, &known.given);
                if let Some(e) = effect {
                    gone.notes.push(self.left(e));
                    if stays {
                        self.keep(gone, i);
                        kept.push_back(i);
                        continue;
                    }
                } else if stays {
                    self.remove(gone, i);
                }
                self.reads_gone(gone, i, &mut todo, "`{}` is used only for that: it is unused too");
            }
        }
    }

    /// Counts what the statement `i` read as read no more, and goes on with the variables that nothing reads then.
    fn reads_gone(&self, gone: &mut Gone, i: usize, todo: &mut VecDeque<LocalId>, why: &str) {
        let inside = first(self.body, i)..i;
        // What is only assigned to there isn't read, and what has its `let` there needs no other end.
        let mut written: HashSet<usize> = self.target(i).map(ExprId::index).into_iter().collect();
        for at in inside.clone() {
            written.extend(self.target(at).map(ExprId::index));
            if let ExprKind::Let { local, .. } = self.body.exprs()[at].kind {
                gone.vars.insert(local);
            }
        }
        for at in inside {
            let ExprKind::Local(l) = self.body.exprs()[at].kind else { continue };
            if written.contains(&at) || !gone.counted.insert(at) {
                continue;
            }
            let n = gone.reads.entry(l).or_default();
            *n += 1;
            if *n == self.reads[l.0 as usize] && !self.name(l).starts_with('_') && gone.vars.insert(l) {
                let node = self.body.locals[l.0 as usize].node;
                gone.notes.push(note(Place::name(node), why.replace("{}", self.name(l))));
                todo.push_back(l);
            }
        }
    }

    /// Whether there is an error in the statement `i`. Nothing in it is taken out then: what it is meant to do isn't
    /// known, and may be in no expression.
    fn is_unclear(&self, i: usize, known: &Known<'_>) -> bool {
        let e = self.body.exprs()[i];
        let (start, end) = self.ast.tree.token_range(e.node);
        known.errors.get(known.errors.partition_point(|&t| t < start)).is_some_and(|&t| t < end)
    }

    /// The last thing in what a variable is given that does more than give a value: a call, first of all.
    fn effect(&self, i: usize, given: &[Given]) -> Option<ExprId> {
        let from = first(self.body, i);
        // An assignment to a variable from in there does nothing outside.
        let own = |l: LocalId| given[l.0 as usize].by_let.is_some_and(|at| (from..i).contains(&at));
        let does = |kind: ExprKind| match kind {
            ExprKind::Assign { to, .. } | ExprKind::AssignOp { to, .. } => !self.assigned(to).is_some_and(own),
            ExprKind::Call { .. }
            | ExprKind::While { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Return(_)
            | ExprKind::Break(_)
            | ExprKind::Continue => true,
            ExprKind::CallBuiltin { which, .. } => matches!(which, Builtin::Print | Builtin::PrintI64),
            _ => false,
        };
        let inside = || (from..i).rev().map(ExprId::new);
        let is_call = |e: &ExprId| matches!(self.body.expr(*e).kind, ExprKind::Call { .. });
        inside().find(is_call).or_else(|| inside().find(|&e| does(self.body.expr(e).kind)))
    }

    fn left(&self, e: ExprId) -> Related {
        let at = Place::whole(self.body.expr(e).node);
        note(
            at,
            if let ExprKind::Call { def, .. } = self.body.expr(e).kind {
                format!("what `{}` returns is unused too: keep the call with `let _ = …`, or remove it", (self.def_name)(def))
            } else {
                "this does more than give a value: keep it with `let _ = …`, or remove it".into()
            },
        )
    }

    /// The statement that an expression is, or the end of a block.
    fn statement(&self, i: usize) -> Option<(NodeId, bool)> {
        let mut node = self.body.exprs()[i].node;
        loop {
            let around = NodeId(node.0 + 1);
            match self.ast.kind(around) {
                Kind::ParenExpr => node = around,
                Kind::ExprStmt => return Some((around, true)),
                Kind::Block => return Some((node, false)),
                _ => return None,
            }
        }
    }

    fn remove(&self, gone: &mut Gone, i: usize) {
        let e = self.body.exprs()[i];
        let node = if matches!(e.kind, ExprKind::Let { .. }) { Some(e.node) } else { self.statement(i).map(|s| s.0) };
        match node {
            Some(node) => gone.edit(Place::whole(node), ""),
            None => gone.edits = None,
        }
    }

    /// Lets a statement give its value to nobody.
    fn keep(&self, gone: &mut Gone, i: usize) {
        let e = self.body.exprs()[i];
        match e.kind {
            ExprKind::Let { .. } => gone.edit(Place { node: e.node, part: Part::Binding }, "_"),
            ExprKind::Assign { to, value }
                if matches!(self.body.expr(to).kind, ExprKind::Local(_)) && self.ast.kind(NodeId(e.node.0 + 1)) == Kind::ExprStmt =>
            {
                // The variable said of which type the value is; a function says so itself.
                let types = &self.body.types;
                let ty = self.body.expr(to).ty;
                let plain = matches!(self.body.expr(value).kind, ExprKind::Call { .. })
                    || matches!(types.kind(ty), TypeKind::Unit | TypeKind::Str | TypeKind::Never);
                let with = if plain { "let _".into() } else { format!("let _: {}", types.show(ty, self.def_name)) };
                gone.edit(Place::whole(self.body.expr(to).node), &with);
            }
            _ => gone.edits = None,
        }
    }

    /// In the order of the text, and without the edits of what others take out.
    fn outermost(&self, mut edits: Vec<Edit>) -> Vec<Edit> {
        edits.sort_by_key(|e| {
            let (start, end) = self.ast.tokens(e.at);
            (start, std::cmp::Reverse(end))
        });
        let mut last = 0;
        edits.retain(|e| {
            let (_, end) = self.ast.tokens(e.at);
            let ok = end > last;
            last = last.max(end);
            ok
        });
        edits
    }

    /// Notes with the last error what is only used by several of these together, `all` being gone.
    fn shared(&self, all: &Gone, wrong: &mut [Diagnostic]) {
        let told: HashSet<NodeId> = wrong.iter().flat_map(|d| d.related.iter().map(|r| r.at.node).chain([d.at.node])).collect();
        let Some(last) = wrong.last_mut() else { return };
        for n in all.notes.iter().filter(|n| n.at.part == Part::Name && !told.contains(&n.at.node)) {
            let name = self.ast.name(n.at.node).unwrap_or_default();
            last.related.push(note(n.at, format!("`{name}` is used only by variables that are unused: it is unused without them")));
        }
        bound(&mut last.related, PLACES);
    }
}

impl Gone {
    fn edit(&mut self, at: Place, with: &str) {
        if let Some(edits) = &mut self.edits {
            edits.push(Edit { at, with: with.into() });
        }
    }
}

fn note(at: Place, message: String) -> Related {
    Related { def: None, at, message }
}

/// Leaves out what is too much to read. The fix has all of it.
fn bound(notes: &mut Vec<Related>, most: usize) {
    let more = notes.len().saturating_sub(most);
    if more > 0 {
        notes.truncate(most);
        if let Some(last) = notes.last_mut() {
            last.message.push_str(&format!(" (and {more} more)"));
        }
    }
}
