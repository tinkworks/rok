//! What borrow checking says to the user: where the reference was made, where it is still needed, and what to
//! write instead.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};

use super::state::{How, Lost, Root};
use super::{COPIED_BYTES, Env, Found, Moves, moves};
use crate::check::{
    Ast, BinOp, Body, Builtin, Code, Diagnostic, Edit, ExprId, ExprKind, Fix, Local, LocalId, Part, Place, Suggestion, Ty, TypeKind,
};
use crate::query::Cycle;
use crate::syntax::{Kind, Tokens, lex};

struct Words<'r, 'a> {
    body: &'r Body,
    ast: Ast<'a>,
    // A function can have thousands of errors, so what is looked up in all of it is made once, for the first that asks.
    tree: OnceCell<Tree>,
    text: OnceCell<Option<Text<'a>>>,
    /// Of each call that had an error.
    calls: RefCell<HashMap<ExprId, Order>>,
    /// How many expressions, tokens and bytes were looked at or copied.
    steps: Cell<usize>,
}

/// How many of those there may be before no more fixes are offered: each copies the argument that it moves, and an argument can
/// have as many errors as it has statements. An error without its fix still says what to do.
const MOST_STEPS: usize = 1 << 22;

/// What each expression of a body is in.
struct Tree {
    parents: Vec<Option<ExprId>>,
    /// The innermost expression around it that works it out after a place: an assignment that it is the value of, or an indexing that it
    /// is the index of, or part of one of these.
    waits: Vec<Option<ExprId>>,
    /// Whether it, or something in it, does more than read.
    acts: Vec<bool>,
}

impl Tree {
    fn new(body: &Body) -> Tree {
        let n = body.exprs().len();
        let mut tree = Tree { parents: vec![None; n], waits: vec![None; n], acts: Vec::with_capacity(n) };
        let mut todo = vec![body.root];
        while let Some(e) = todo.pop() {
            let kind = body.expr(e).kind;
            let after = match kind {
                ExprKind::Assign { value, .. } | ExprKind::AssignOp { value, .. } => Some(value),
                ExprKind::Index { index, .. } => Some(index),
                _ => None,
            };
            body.parts(kind, |p| {
                tree.parents[p.index()] = Some(e);
                tree.waits[p.index()] = if after == Some(p) { Some(e) } else { tree.waits[e.index()] };
                todo.push(p);
            });
        }
        // An expression comes after all that is in it.
        for e in body.exprs() {
            let mut acts = match e.kind {
                ExprKind::Call { .. }
                | ExprKind::Assign { .. }
                | ExprKind::AssignOp { .. }
                | ExprKind::Break(_)
                | ExprKind::Continue
                | ExprKind::Return(_) => true,
                ExprKind::CallBuiltin { which, .. } => !matches!(which, Builtin::Len | Builtin::Copy),
                _ => false,
            };
            body.parts(e.kind, |p| acts |= tree.acts[p.index()]);
            tree.acts.push(acts);
        }
        tree
    }
}

/// What working out an argument of a call before the others may change.
#[derive(Clone, Copy)]
struct Order {
    /// The first argument that can't wait for a later one, and the first that does more than read.
    must: usize,
    acts: usize,
    /// The statement before which an argument could be worked out as well: see [`Words::statement`].
    statement: Option<ExprId>,
}

/// The function's block as it is written.
struct Text<'a> {
    tokens: Tokens,
    /// What its names say. What its comments and strings say is no name.
    used: HashSet<&'a str>,
}

/// Why a value is moved.
struct Why {
    reason: String,
    copy: Option<Fix>,
}

/// The diagnostics, in the order of the text. The tree is read only if there is one.
pub(super) fn diagnostics<'a>(body: &Body, env: &mut impl Env<'a>, found: &[Found]) -> Result<Vec<Diagnostic>, Cycle> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let Some(ast) = env.ast()? else { return Ok(Vec::new()) };
    let words = Words { body, ast, tree: OnceCell::new(), text: OnceCell::new(), calls: RefCell::default(), steps: Cell::new(0) };
    let mut out = Vec::with_capacity(found.len());
    for f in found {
        out.push(match *f {
            Found::UsedAfterMove { local, at, moved } => {
                let why = words.why(moved, env)?;
                words.used_after_move(local, at, moved, &why)
            }
            Found::CantMove { at, repeated } => {
                let why = words.why(at, env)?;
                words.cant_move(at, repeated, &why)
            }
            Found::Lost { lost, at, early: true, .. } => {
                let mut d = words.diagnostic(f);
                if let Some(fix) = words.on_two_lines(lost.at, at, env) {
                    d.suggest(Suggestion::WorkOutFirst, fix);
                }
                d
            }
            _ => words.diagnostic(f),
        });
    }
    out.sort_by_key(|d| (ast.span(d.at).start, d.code));
    #[cfg(test)]
    STEPS.set(words.steps.get());
    Ok(out)
}

#[cfg(test)]
thread_local! {
    /// The steps that it took to word the errors of the last function that had some.
    pub(super) static STEPS: Cell<usize> = const { Cell::new(0) };
}

impl<'a> Words<'_, 'a> {
    fn step(&self, n: usize) {
        self.steps.set(self.steps.get().saturating_add(n));
    }

    fn tree(&self) -> &Tree {
        self.tree.get_or_init(|| {
            self.step(self.body.exprs().len());
            Tree::new(self.body)
        })
    }

    fn text_of_all(&self) -> Option<&Text<'a>> {
        let text = self.text.get_or_init(|| {
            let source = self.ast.source(self.at(self.body.root));
            let tokens = lex(source).ok()?;
            self.step(tokens.len());
            let named = (0..tokens.len()).filter(|&t| tokens.kind(t) == Kind::Ident).map(|t| tokens.span(t));
            let used = named
                .filter_map(|s| source.get(s.start as usize..s.end as usize))
                .chain((0..self.body.locals.len()).filter_map(|i| self.ast.name(self.body.locals[i].node)))
                .collect();
            Some(Text { tokens, used })
        });
        text.as_ref()
    }

    fn at(&self, e: ExprId) -> Place {
        Place::whole(self.body.expr(e).node)
    }

    fn defined(&self, local: LocalId) -> Place {
        Place::name(self.body.locals[local.0 as usize].node)
    }

    fn name(&self, local: LocalId) -> &str {
        self.ast.name(self.body.locals[local.0 as usize].node).unwrap_or_default()
    }

    /// Whether `inner` is written in `outer`, or is it.
    fn within(&self, inner: ExprId, outer: ExprId) -> bool {
        let (inner, outer) = (self.ast.span(self.at(inner)), self.ast.span(self.at(outer)));
        outer.start <= inner.start && inner.end <= outer.end
    }

    /// What is said of a second place. One that comes before the first is needed again: once the value that goes into it, or the index
    /// of it, was worked out, or else the next time round a loop.
    fn later(&self, first: ExprId, then: ExprId, say: &str) -> String {
        if then >= first {
            return format!("{say} here");
        }
        // The innermost expression with the first in what it works out after a place, and the second in that place.
        let (mut around, mut when) = (self.tree().waits[first.index()], None);
        while let (Some(e), None) = (around, when) {
            self.step(1);
            when = match self.body.expr(e).kind {
                ExprKind::Assign { to, .. } | ExprKind::AssignOp { to, .. } if self.within(then, to) => {
                    Some("once the new value is worked out")
                }
                ExprKind::Index { base, .. } if self.within(then, base) => Some("once the index is worked out"),
                _ => None,
            };
            around = self.tree().waits[e.index()];
        }
        format!("{say} here, {}", when.unwrap_or("the next time round the loop"))
    }

    /// Whether both are written in the arguments of this call.
    fn are_in_one_call(&self, a: ExprId, b: ExprId, call: ExprId) -> bool {
        let (ExprKind::Call { args, .. } | ExprKind::CallBuiltin { args, .. }) = self.body.expr(call).kind else { return false };
        [a, b].iter().all(|&e| self.argument(self.body.list(args), e).is_some())
    }

    /// Which of a call's arguments an expression is written in.
    fn argument(&self, args: &[ExprId], e: ExprId) -> Option<usize> {
        // They are in the order that they are written in, though not always in that of their numbers.
        let end = self.ast.span(self.at(e)).end;
        let i = args.partition_point(|&a| self.ast.span(self.at(a)).end < end);
        args.get(i).filter(|&&a| self.within(e, a)).map(|_| i)
    }

    /// Looked up once for each call, however many of its arguments have errors.
    fn order(&self, call: ExprId, args: &[ExprId]) -> Order {
        if let Some(&order) = self.calls.borrow().get(&call) {
            return order;
        }
        self.step(args.len());
        let first = |is: &dyn Fn(ExprId) -> bool| args.iter().position(|&a| is(a)).unwrap_or(args.len());
        let (must, acts) = (first(&|a| !self.can_wait(a)), first(&|a| self.tree().acts[a.index()]));
        // Calls in calls each look at those around them.
        let statement = if self.steps.get() > MOST_STEPS { None } else { self.statement(call) };
        let order = Order { must, acts, statement };
        self.calls.borrow_mut().insert(call, order);
        order
    }

    /// The fix for a call one of whose arguments changes, at `change`, what an earlier one lends to be changed: that argument is worked
    /// out before the statement, into a variable. None if something that would then run after it may see the difference, or if it
    /// runs only sometimes or again and again.
    fn on_two_lines<'e>(&self, change: ExprId, call: ExprId, env: &impl Env<'e>) -> Option<Fix> {
        let ExprKind::Call { args, .. } = self.body.expr(call).kind else { return None };
        if self.steps.get() > MOST_STEPS {
            return None;
        }
        let args = self.body.list(args);
        let i = self.argument(args, change)?;
        let arg = *args.get(i)?;
        let Order { must, statement, .. } = self.order(call, args);
        let ty = self.body.expr(arg).ty;
        if ty == Ty::NEVER || matches!(self.body.types.kind(ty), TypeKind::Ref { .. }) || i > must {
            return None;
        }
        let statement = statement?;
        // It may be in parentheses, which the body doesn't say.
        let all = self.at(self.body.root);
        let start = (self.ast.span(self.at(statement)).start - self.ast.span(all).start) as usize;
        let tokens = &self.text_of_all()?.tokens;
        let (mut from, mut to) = (0, tokens.len());
        while from < to {
            let t = usize::midpoint(from, to);
            if (tokens.span(t).start as usize) < start { from = t + 1 } else { to = t }
        }
        if !matches!(tokens.kind(from.checked_sub(1)?), Kind::LBrace | Kind::RBrace | Kind::Semi) {
            return None;
        }
        let ahead = self.ast.source(all).get(..start)?;
        let before = ahead.trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
        let indent = &ahead[before.len()..];
        self.step(indent.len());
        let indent = if before.ends_with('\n') { format!("\n{indent}") } else { " ".into() };
        let name = self.new_name()?;
        // A number in it may be a `u64` only because the function wants one.
        let shown =
            if ty == Ty::I64 || ty == Ty::BOOL { String::new() } else { format!(": {}", self.body.types.show(ty, &|d| env.name(d))) };
        let value = self.ast.source(self.at(arg));
        self.step(value.len());
        let first = format!("let {name}{shown} = {value};");
        let message = if value.contains('\n') || value.len() > 60 {
            format!("work the argument out on a line before, `let {name}{shown} = …;`, and pass `{name}`")
        } else {
            format!("write two lines: `{first}`, and then pass `{name}` to the call")
        };
        let edits = vec![
            Edit { at: Place { part: Part::Before, ..self.at(statement) }, with: first + &indent },
            Edit { at: self.at(arg), with: name },
        ];
        Some(Fix { message, edits })
    }

    /// The statement or the last value of a block that a call is in, if nothing that runs before the call in it would notice that
    /// something else ran first.
    fn statement(&self, call: ExprId) -> Option<ExprId> {
        let parents = &self.tree().parents;
        let all_wait = |parts: &mut dyn Iterator<Item = ExprId>, at| {
            parts.take_while(|&p| p != at).all(|p| {
                self.step(1);
                self.can_wait(p)
            })
        };
        let mut at = call;
        loop {
            self.step(1);
            let around = parents[at.index()]?;
            let right = match self.body.expr(around).kind {
                ExprKind::Block { .. } => return Some(at),
                ExprKind::Binary { op, left, .. } => at == left || !matches!(op, BinOp::And | BinOp::Or) && self.can_wait(left),
                ExprKind::Assign { to, .. } => at == to || self.is_fixed(to),
                ExprKind::AssignOp { to, .. } => at == to,
                ExprKind::Index { base, .. } => at == base || self.is_fixed(base),
                ExprKind::If { cond, .. } => at == cond,
                ExprKind::While { .. } | ExprKind::Loop { .. } => false,
                ExprKind::Call { args, .. } | ExprKind::Array { elems: args } => all_wait(&mut self.body.list(args).iter().copied(), at),
                ExprKind::Struct { inits } => all_wait(&mut self.body.inits(inits).iter().map(|i| i.value), at),
                _ => true,
            };
            if !right {
                return None;
            }
            at = around;
        }
    }

    /// Whether an expression gives the same, and does nothing, if anything else runs first: a constant, a variable that isn't `mut`, or a
    /// reference to what is always the same place.
    fn can_wait(&self, mut e: ExprId) -> bool {
        while let ExprKind::Coerce(of) = self.body.expr(e).kind {
            e = of;
        }
        match self.body.expr(e).kind {
            ExprKind::Int { .. } | ExprKind::Bool(_) | ExprKind::Str(_) => true,
            ExprKind::Local(l) => !self.body.locals[l.0 as usize].mutable,
            ExprKind::Ref { to, .. } => self.is_fixed(to),
            _ => false,
        }
    }

    /// Whether a place is the same whatever runs first: a field of a variable, or behind one that isn't `mut`. An index might stop the program.
    fn is_fixed(&self, mut place: ExprId) -> bool {
        while let ExprKind::Field { base, .. } = self.body.expr(place).kind {
            place = base;
        }
        match self.body.expr(place).kind {
            ExprKind::Local(_) => true,
            ExprKind::Deref(of) => matches!(self.body.expr(of).kind, ExprKind::Local(l) if !self.body.locals[l.0 as usize].mutable),
            _ => false,
        }
    }

    /// A name that nothing in the function has.
    fn new_name(&self) -> Option<String> {
        let used = &self.text_of_all()?.used;
        let mut name = String::from("value");
        let mut n = 1;
        while used.contains(name.as_str()) {
            self.step(1);
            n += 1;
            name = format!("value{n}");
        }
        Some(name)
    }

    /// What to write instead of a call that needs the reference made at `made` and the one that `lost` tells of, if one call does.
    fn in_one_call(&self, lost: Lost, made: ExprId, call: ExprId) -> Option<String> {
        let (ExprKind::Call { args, .. } | ExprKind::CallBuiltin { args, .. }) = self.body.expr(call).kind else { return None };
        let mutable = match lost.how {
            How::Borrowed { mutable } => mutable,
            How::Updated | How::Changed => true,
            _ => return None,
        };
        let args = self.body.list(args);
        let i = self.argument(args, lost.at)?;
        self.argument(args, made)?;
        let arg = args[i];
        let Order { must, acts, statement } = self.order(call, args);
        // Before the others it may be another value, or change what they are.
        let may_go_first = i <= must || i < acts;
        // A statement before may run before something else that this one does.
        let (before, around) =
            if statement.is_some() { ("before the call", "") } else { ("right before the call", ", in a block around both") };
        Some(if !matches!(self.body.types.kind(self.body.expr(arg).ty), TypeKind::Ref { .. }) {
            if may_go_first {
                format!("work {} out {before}, into a variable{around}", self.text(arg))
            } else if matches!(self.body.expr(made).kind, ExprKind::Local(l) if self.body.locals[l.0 as usize].mutable) {
                // The variable may be given another reference before this.
                "one call can't do both: do this in a statement of its own".into()
            } else {
                "one call can't do both in this order: right before it, work its values and indexes out into variables, in the order that \
                 they have here, and only then make the reference"
                    .into()
            }
        } else if self.is_element(lost.at) && self.is_element(made) {
            "two indexes may be equal, so one call can't be given both: pass it the array and the indexes".into()
        } else if mutable {
            "one call can't be given both: pass it one reference to the whole".into()
        } else if may_go_first {
            format!("one call can't be given both: copy what it reads into a variable {before}{around}, and lend that")
        } else {
            "one call can't be given both: work the values before this out into variables, in the same order, then copy what this reads \
             into another, and lend that"
                .into()
        })
    }

    /// A place as it is written, without the `&` before it; what is long isn't repeated.
    fn text(&self, e: ExprId) -> String {
        let e = if let ExprKind::Ref { to, .. } = self.body.expr(e).kind { to } else { e };
        let text = self.ast.source(self.at(e));
        if text.len() > 40 || text.contains('\n') { "this".into() } else { format!("`{text}`") }
    }

    /// Why the value of an expression is moved, and how to copy it if that can be done.
    fn why<'e>(&self, e: ExprId, env: &mut impl Env<'e>) -> Result<Why, Cycle> {
        let ty = self.body.expr(e).ty;
        let why = moves(&self.body.types, ty, env)?;
        let name = self.body.types.show(ty, &|def| env.name(def));
        Ok(match why {
            Some(Moves::Large(bytes)) => {
                let place = self.ast.source(self.at(e));
                let place = if let ExprKind::Deref(_) = self.body.expr(e).kind { format!("({place})") } else { place.into() };
                let bytes = bytes.map_or_else(|| "more than 2^64".into(), |b| b.to_string());
                let reason = format!("`{name}` takes {bytes} bytes, and only up to {COPIED_BYTES} are copied without asking");
                Why { reason, copy: Some(Fix::one(format!("write `{place}.copy()`"), self.at(e), format!("{place}.copy()"))) }
            }
            _ => Why { reason: format!("`{name}` owns memory, so it is never copied without asking"), copy: None },
        })
    }

    fn used_after_move(&self, local: LocalId, at: ExprId, moved: ExprId, why: &Why) -> Diagnostic {
        let name = self.name(local);
        let copy = if why.copy.is_some() { format!(", or copy it there with `{name}.copy()`") } else { String::new() };
        let message = format!("`{name}` was moved, so it holds nothing here: {}. Lend it there with `&{name}`{copy}", why.reason);
        let loops = if moved >= at { ", the last time round the loop" } else { "" };
        let mut d =
            Diagnostic::new(Code::UsedAfterMove, self.at(at), message).with(None, self.at(moved), format!("it is moved here{loops}"));
        if let Some(copy) = &why.copy {
            d.suggest(Suggestion::Copy, copy.clone());
        }
        d
    }

    fn cant_move(&self, at: ExprId, repeated: bool, why: &Why) -> Diagnostic {
        let message = if repeated {
            format!("`[x; n]` makes copies: {}. Write out the elements", why.reason)
        } else {
            let copy = if why.copy.is_some() { ", or copy it with `.copy()`" } else { "" };
            format!("this can't be moved out of the place it is in: {}. Lend it with `&`{copy}", why.reason)
        };
        let mut d = Diagnostic::new(Code::CantMove, self.at(at), message);
        if let Some(copy) = &why.copy {
            d.suggest(Suggestion::Copy, copy.clone());
        }
        d
    }

    fn diagnostic(&self, found: &Found) -> Diagnostic {
        match *found {
            Found::NotMut { local, at, borrowed } => {
                let name = self.name(local);
                let what = if borrowed { "borrowed as `&mut`" } else { "changed" };
                let message = format!("`{name}` isn't `mut`, so it can't be {what}: write `mut {name}` where it is defined");
                let mut d = Diagnostic::new(Code::NotMut, self.at(at), message).with(None, self.defined(local), "it is defined here");
                let message = format!("write `mut {name}`");
                let Local { node, ty, .. } = self.body.locals[local.0 as usize];
                if local.0 < self.body.params || matches!(self.body.types.kind(ty), TypeKind::Ref { mutable: true, .. }) {
                    d.suggest(Suggestion::UnsureMut, Fix::one(message, Place { node, part: Part::Before }, "mut "));
                } else {
                    d.suggest(Suggestion::Mut, Fix::one(message, self.defined(local), format!("mut {name}")));
                }
                d
            }
            Found::BehindShared { local, at } => {
                let message = "this is behind a `&` reference, so it can't be changed: that takes a `&mut`";
                let d = Diagnostic::new(Code::BehindShared, self.at(at), message.into());
                match local {
                    Some(l) => d.with(None, self.defined(l), "this is the `&` reference"),
                    None => d,
                }
            }
            Found::NotGiven { local, at, ever } => {
                let name = self.name(local);
                let message = if ever {
                    format!("`{name}` may have no value here: give it one on every way that leads here")
                } else {
                    format!("`{name}` has no value yet: give it one before this")
                };
                Diagnostic::new(Code::NotGiven, self.at(at), message).with(None, self.defined(local), "it is defined here without one")
            }
            Found::UsedAfterMove { .. } | Found::CantMove { .. } => unreachable!("these ask why the value is moved"),
            Found::TooMany => {
                let message = "too many references are in use at once here to check them: split the function";
                Diagnostic::new(Code::TooManyBorrows, Place::ITEM, message.into())
            }
            Found::Rebound { local, at } => {
                let name = self.name(local);
                let message = format!("`{name}` is given another reference while this is using the one it had: do that before");
                Diagnostic::new(Code::StillBorrowed, self.at(at), message)
            }
            Found::ReturnsOwn { made, root } => Diagnostic::new(Code::ReturnsOwn, self.at(made), self.returns_own(root)),
            Found::Lost { mut lost, mut made, at, root, mut mutable, elements, .. } => {
                // Of two arguments, the later one is where the mistake is, though it is the call that makes the earlier one exclude it.
                if let How::Borrowed { mutable: excludes } = &mut lost.how
                    && made > lost.at
                    && self.are_in_one_call(lost.at, made, at)
                {
                    std::mem::swap(&mut lost.at, &mut made);
                    std::mem::swap(excludes, &mut mutable);
                }
                self.lost(lost, made, at, root, mutable, elements)
            }
        }
    }

    fn returns_own(&self, root: Root) -> String {
        match root {
            Root::Local(l) => {
                let name = self.name(LocalId(l));
                format!("`{name}` ends with the function, so no reference to it can be returned: return its value")
            }
            Root::Heap(_) => "a function can only return a reference that comes from one of its parameters: \
                              make the array in the caller and pass it as a `&mut`"
                .into(),
            _ => "this value ends with the function, so no reference to it can be returned: return the value".into(),
        }
    }

    fn lost(&self, lost: Lost, made: ExprId, at: ExprId, root: Root, mutable: bool, elements: bool) -> Diagnostic {
        let what = self.text(lost.at);
        let kind = if mutable { "`&mut` reference" } else { "reference" };
        let (done, instead) = match lost.how {
            How::Scope => {
                let Root::Local(l) = root else {
                    let message = "this value ends with the block that its `let` is in, and the reference to it is needed after that: \
                                   put it in a variable before the block";
                    return self.outlived(made, at, message.into());
                };
                let name = self.name(LocalId(l));
                let message = format!(
                    "`{name}` ends with its block, and this reference to it is needed after that: define `{name}` before the block"
                );
                return self.outlived(made, at, message);
            }
            How::Statement => {
                let message = "this value ends with its statement, and the reference to it is needed after that: \
                               put it in a variable first, `let v = …;`, and use `&v`";
                return self.outlived(made, at, message.into());
            }
            How::Read => ("read", "read it into a variable before the reference is made"),
            How::Measured => ("read", "take its length before the reference is made"),
            How::Borrowed { .. } if elements && self.is_element(lost.at) => {
                ("borrowed", "two indexes may be equal, so use one element's reference up before the next is made, or keep its index")
            }
            How::Borrowed { mutable } => (
                if mutable { "borrowed as `&mut`" } else { "borrowed" },
                if self.is_element(made) {
                    "make this borrow after the last use of the other, or keep the element's index and not a reference to it"
                } else {
                    "make this borrow after the last use of the other"
                },
            ),
            How::Moved => ("moved", "move it after the last use of the reference"),
            How::Updated | How::Changed if mutable => ("changed", "change it through the reference, or after its last use"),
            How::Updated | How::Changed => ("changed", "change it after the last use of the reference"),
        };
        let instead = self.in_one_call(lost, made, at).unwrap_or_else(|| instead.into());
        let message = format!("{what} is {done} while a {kind} to it is still needed: {instead}");
        Diagnostic::new(Code::StillBorrowed, self.at(lost.at), message).with(None, self.at(made), "the reference is made here").with(
            None,
            self.at(at),
            self.later(lost.at, at, "it is still needed"),
        )
    }

    fn outlived(&self, made: ExprId, at: ExprId, message: String) -> Diagnostic {
        Diagnostic::new(Code::Outlived, self.at(made), message).with(None, self.at(at), self.later(made, at, "the reference is used"))
    }

    /// Whether an expression refers to an element or a part of one.
    fn is_element(&self, e: ExprId) -> bool {
        let ExprKind::Ref { to: mut at, .. } = self.body.expr(e).kind else { return false };
        while let ExprKind::Field { base, .. } = self.body.expr(at).kind {
            at = base;
        }
        matches!(self.body.expr(at).kind, ExprKind::Index { .. })
    }
}
