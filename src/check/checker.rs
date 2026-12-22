//! Type checking of one body. One pass over the nodes, children first, with no recursion: a chain of a
//! hundred thousand operators is no deeper than one. An expression's type comes from what it is made of;
//! only a literal waits for its place to say which integer it is (infer.rs).

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use super::ast::{Ast, NO_NAME, is_type};
use super::body::{BinOp, Body, Builtin, Checked, Expr, ExprId, ExprKind, Init, List, Local, LocalId, Lossy, UnOp};
use super::code::{Code, Diagnostic, Edit, Fix, Part, Place, Related, Suggestion};
use super::infer::{ALLOC, EMPTY, INT, Table, open};
use super::resolve::{Res, Resolved, without_consequences};
use super::signature::{Param, Reader, Sig, SigKind, signature};
use super::types::{Instance, Space, Ty, TypeKind, index};
use super::unread::{Unread, assigned};
use super::{Env, flaw, literal, names, structs};
use crate::query::{Cycle, DefId};
use crate::syntax::{Kind, NodeId, unescape};

/// Checks a definition against its own signature and those of what it uses. The result has every
/// diagnostic: its signature's, its names' and its body's.
pub(crate) fn check<'a>(ast: Ast<'a>, env: &mut impl Env<'a>, def: DefId, sig: &'a Sig, names: &Resolved) -> Result<Checked, Cycle> {
    let mut wrong = names.diagnostics.clone();
    if sig.broken {
        // Its own errors aren't in it, since its users would run again when one is worded differently.
        signature(ast, env, &mut wrong);
    }
    let mut body = None;
    // Whether what it uses is right, as far as it can see: if not, that is reported there and not here.
    let mut sound = !sig.broken;
    match &sig.kind {
        SigKind::Gone => return Ok(Checked::gone()),
        SigKind::Struct { .. } => {
            structs::check(env, def, sig, &mut wrong)?;
            sound = sound && structs::sound(env, &sig.types)?;
        }
        SigKind::Fn { params, ret } => {
            entry(ast, params, *ret, &mut wrong);
            if let Some((first, block)) = ast.body() {
                let ret_node = ast.part(Kind::RetType);
                let mut c = Checker::new(ast, env, names, sig, *ret, ret_node, first, block);
                c.locals.extend(params.iter().map(|p| Local { node: p.node, ty: p.ty, mutable: ast.is_mut(p.node) }));
                c.reads.extend(params.iter().map(|p| u32::from(ast.in_contract(ast.name(p.node)))));
                for n in first..=block.0 {
                    c.node(NodeId(n))?;
                }
                let (b, uses) = c.finish(block, index(params.len()), &mut wrong);
                sound = sound && uses && structs::sound(env, &b.types)?;
                body = Some(b);
            }
        }
    }
    #[cfg(test)]
    super::tests::spoil(&mut body);
    let syntax = ast.errors().next().is_some();
    if syntax {
        without_consequences(ast, &mut wrong);
    }
    let mut broken = syntax || !sound || !wrong.is_empty();
    if !broken && let Some(d) = body.as_ref().and_then(|b| flaw::flaw(b, sig)) {
        debug_assert!(false, "{} in {}", d.message, ast.text);
        wrong.push(d);
        broken = true;
    }
    wrong.sort_by_key(|d| (ast.tokens(d.at), d.code));
    Ok(Checked { body, diagnostics: wrong, broken })
}

/// `main` is where a program starts: nobody gives it an argument, and its number is what the program exits with.
fn entry(ast: Ast<'_>, params: &[Param], ret: Ty, wrong: &mut Vec<Diagnostic>) {
    if ast.item().and_then(|i| ast.name(i)) != Some("main") {
        return;
    }
    if let Some(p) = params.first() {
        wrong.push(Diagnostic::new(Code::MainSignature, Place::whole(p.node), "`main` takes no parameters".into()));
    }
    if let Some(r) = ast.part(Kind::RetType).filter(|_| ![Ty::UNIT, Ty::I64, Ty::ERROR].contains(&ret)) {
        let message = "`main` returns nothing, or an `i64` for the program to exit with".into();
        wrong.push(Diagnostic::new(Code::MainSignature, Place::whole(r), message));
    }
}

/// Why a type is wanted: a place, in another definition if it says so, and what to say of it.
type Why = Option<(Option<DefId>, Place, &'static str)>;

fn because(d: Diagnostic, why: Why) -> Diagnostic {
    if let Some((def, at, message)) = why { d.with(def, at, message) } else { d }
}

/// What a node came to, as one number: an expression's index, a mark for a name that is only good for
/// calling, with its place in `refs`, or nothing.
const NOTHING: u32 = u32::MAX;
const CALLEE: u32 = 1 << 31;

/// Room that a thread uses again for each body it checks, so that a body allocates what it keeps and little
/// more. Nothing in it is read before it is written.
#[derive(Default)]
struct Room {
    exprs: Vec<Expr>,
    ends: Vec<bool>,
    lists: Vec<ExprId>,
    locals: Vec<Local>,
    reads: Vec<u32>,
    slots: Vec<u32>,
    leaving: Vec<ExprId>,
    unusual: Vec<ExprId>,
    todo: Vec<ExprId>,
    guesses: Vec<(LocalId, ExprId)>,
}

thread_local! {
    static ROOM: Cell<Room> = Cell::default();
}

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
struct Reasons {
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

    fn need(&mut self, e: ExprId) {
        if let By::Local(l) = self.by[e.index()] {
            let l = self.with(l);
            self.needed.insert(l);
        }
    }
}

struct Checker<'e, 'a, E> {
    ast: Ast<'a>,
    env: &'e mut E,
    names: &'e Resolved,
    /// How many of `names.refs` belong to nodes before this one.
    next_ref: usize,
    ret: Ty,
    ret_node: Option<NodeId>,
    table: Table,
    locals: Vec<Local>,
    /// Of each variable, how many of its names read it: one that is only assigned to doesn't.
    reads: Vec<u32>,
    exprs: Vec<Expr>,
    /// Of each expression, whether control never comes out of it.
    ends: Vec<bool>,
    lists: Vec<ExprId>,
    inits: Vec<Init>,
    strings: Vec<Box<str>>,
    /// By node, from `first` on.
    slots: Vec<u32>,
    first: u32,
    /// `break` and `continue` whose loop hasn't come yet.
    leaving: Vec<ExprId>,
    /// Literals that don't fit every integer type, to look at once their types are known.
    unusual: Vec<ExprId>,
    /// Signatures read so far.
    sigs: Vec<(DefId, &'a Sig)>,
    todo: Vec<ExprId>,
    /// Variables that are `i64` only because a literal says nothing, each with its first value.
    guesses: Vec<(LocalId, ExprId)>,
    reasons: Reasons,
    wrong: Vec<Diagnostic>,
    /// Nothing was wrong before the body was looked at.
    clean: bool,
}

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

fn quiet(ty: Ty) -> bool {
    ty == Ty::ERROR || ty == Ty::NEVER
}

impl<'e, 'a, E: Env<'a>> Checker<'e, 'a, E> {
    #[expect(clippy::too_many_arguments, reason = "each is one thing about the function")]
    fn new(
        ast: Ast<'a>,
        env: &'e mut E,
        names: &'e Resolved,
        sig: &Sig,
        ret: Ty,
        ret_node: Option<NodeId>,
        first: u32,
        body: NodeId,
    ) -> Self {
        let nodes = (body.0 + 1 - first) as usize;
        let mut room = ROOM.take();
        room.exprs.clear();
        room.ends.clear();
        room.lists.clear();
        room.locals.clear();
        room.reads.clear();
        room.slots.clear();
        room.slots.resize(nodes, NOTHING);
        room.leaving.clear();
        room.unusual.clear();
        room.todo.clear();
        room.guesses.clear();
        Checker {
            ast,
            env,
            names,
            next_ref: 0,
            ret,
            ret_node,
            table: Table::new(sig.types.clone()),
            locals: room.locals,
            reads: room.reads,
            exprs: room.exprs,
            ends: room.ends,
            lists: room.lists,
            inits: Vec::new(),
            strings: Vec::new(),
            slots: room.slots,
            first,
            leaving: room.leaving,
            unusual: room.unusual,
            sigs: Vec::new(),
            todo: room.todo,
            guesses: room.guesses,
            reasons: Reasons::default(),
            wrong: Vec::new(),
            clean: !sig.broken && names.diagnostics.is_empty() && ast.errors().next().is_none(),
        }
    }

    // Expressions made so far.

    fn push(&mut self, node: NodeId, ty: Ty, kind: ExprKind, ends: bool) -> ExprId {
        let id = ExprId::new(self.exprs.len());
        self.exprs.push(Expr { node, ty, kind });
        self.ends.push(ends);
        id
    }

    fn expr(&self, e: ExprId) -> Expr {
        self.exprs[e.index()]
    }

    fn ty(&self, e: ExprId) -> Ty {
        self.expr(e).ty
    }

    fn ends(&self, e: ExprId) -> bool {
        self.ends[e.index()]
    }

    fn set(&mut self, node: NodeId, e: ExprId) {
        self.slots[(node.0 - self.first) as usize] = index(e.index());
    }

    /// A child's expression. One that isn't there was a syntax error.
    fn operand(&mut self, parent: NodeId, child: Option<NodeId>) -> ExprId {
        let Some(node) = child else { return self.error(parent) };
        match self.slots[(node.0 - self.first) as usize] {
            NOTHING => self.error(node),
            slot if slot & CALLEE != 0 => {
                let name = self.ast.name(node).unwrap_or_default();
                let message = format!("`{name}` is a function, and functions aren't values yet: call it, `{name}(…)`");
                self.report(Diagnostic::new(Code::FunctionAsValue, Place::whole(node), message));
                self.error(node)
            }
            slot => ExprId::new(slot as usize),
        }
    }

    fn error(&mut self, node: NodeId) -> ExprId {
        self.push(node, Ty::ERROR, ExprKind::Error, false)
    }

    // Reports.

    fn report(&mut self, d: Diagnostic) {
        self.wrong.push(d);
    }

    fn describe(&mut self, ty: Ty) -> String {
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
    fn tail(&self, mut e: ExprId) -> ExprId {
        loop {
            e = match self.expr(e).kind {
                ExprKind::Block { value: Some(v), .. } => v,
                ExprKind::If { then, other: Some(_), .. } => then,
                _ => return e,
            };
        }
    }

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

    /// Whether something so far needs a variable to be the `i64` that its `let` made it. Making it a `u64` would only
    /// move the error there. Each expression is looked at once, whatever the number of errors.
    #[cold]
    fn needed_as_i64(&mut self, local: LocalId) -> bool {
        let mut known = std::mem::take(&mut self.reasons);
        known.by.truncate(self.exprs.len());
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
    fn guessed_wrong(&mut self, e: ExprId, at: NodeId, message: String) -> bool {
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

    fn mismatch(&mut self, e: ExprId, want: Ty, why: Why) {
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

    // Settling types.

    /// Says what the unknown in an expression's type is, there and in all that gave it that type.
    fn settle(&mut self, e: ExprId, to: Ty) {
        let mut todo = std::mem::take(&mut self.todo);
        todo.push(e);
        while let Some(e) = todo.pop() {
            let Expr { node, ty, kind } = self.expr(e);
            if !open(ty) {
                continue;
            }
            self.exprs[e.index()].ty = self.table.close(ty, to);
            match kind {
                ExprKind::Unary { op, of } => {
                    if op == UnOp::Neg && to == Ty::U64 {
                        self.negated(node);
                    }
                    todo.push(of);
                }
                ExprKind::Index { base: x, .. }
                | ExprKind::Deref(x)
                | ExprKind::Coerce(x)
                | ExprKind::Ref { to: x, .. }
                | ExprKind::Repeat { value: x } => todo.push(x),
                ExprKind::Binary { left, right, .. } => todo.extend([left, right]),
                ExprKind::Block { value, .. } => todo.extend(value),
                ExprKind::If { then, other, .. } => {
                    todo.push(then);
                    todo.extend(other);
                }
                ExprKind::Array { elems } => todo.extend(&self.lists[elems.start as usize..][..elems.len()]),
                ExprKind::Loop { breaks, .. } => {
                    let values = self.lists[breaks.start as usize..][..breaks.len()].iter();
                    todo.extend(values.filter_map(|&b| if let ExprKind::Break(v) = self.expr(b).kind { v } else { None }));
                }
                _ => {}
            }
        }
        self.todo = todo;
    }

    fn negated(&mut self, node: NodeId) {
        self.report(Diagnostic::new(Code::BadOperand, Place::whole(node), "`-` takes an `i64`, found `u64`".into()));
    }

    /// The type of an expression whose place says nothing about it.
    fn default(&mut self, e: ExprId) -> Ty {
        let ty = self.ty(e);
        if open(ty) {
            let to = if self.table.unknown(ty) == EMPTY {
                let message = "nothing says what the elements of this array are: give the `let` a type".into();
                let at = Place::whole(self.expr(self.tail(e)).node);
                self.report(Diagnostic::new(Code::UnknownElement, at, message));
                Ty::ERROR
            } else {
                Ty::I64
            };
            self.settle(e, to);
        }
        self.ty(e)
    }

    /// Leaves an expression whose place was wrong, which was reported, without a type: whether its literals
    /// would fit one is no other mistake.
    fn abandon(&mut self, e: ExprId) {
        self.settle(e, Ty::ERROR);
    }

    /// The expression as a value of type `want`, which is settled; an error if it has another.
    fn coerce(&mut self, e: ExprId, want: Ty, why: Why) -> ExprId {
        let ty = self.ty(e);
        if ty == want || quiet(ty) {
            return e;
        }
        if want == Ty::ERROR {
            self.abandon(e);
            return e;
        }
        if let Some(unknown) = self.table.fit(ty, want) {
            self.settle(e, unknown);
            return e;
        }
        if let Some(unknown) = self.table.fit_weaker(ty, want) {
            self.settle(e, unknown);
            if self.ty(e) == want {
                return e;
            }
            return self.push(self.expr(e).node, want, ExprKind::Coerce(e), self.ends(e));
        }
        let node = self.expr(self.tail(e)).node;
        let small = want == Ty::U64 && ty == Ty::I64;
        if !(small && self.guessed_wrong(self.tail(e), node, "expected `u64`, found `i64`".into())) {
            self.mismatch(e, want, why);
        }
        self.error(self.expr(e).node)
    }

    /// The one type of two expressions, if they have one. What gives no value has any.
    fn join(&mut self, a: ExprId, b: ExprId) -> Option<Ty> {
        let (ta, tb) = (self.ty(a), self.ty(b));
        if ta == tb {
            return Some(ta);
        }
        if ta == Ty::ERROR || tb == Ty::ERROR {
            return Some(Ty::ERROR);
        }
        if ta == Ty::NEVER || tb == Ty::NEVER {
            return Some(if ta == Ty::NEVER { tb } else { ta });
        }
        if let Some(unknown) = self.table.fit(ta, tb) {
            self.settle(a, unknown);
            return Some(tb);
        }
        let unknown = self.table.fit(tb, ta)?;
        self.settle(b, unknown);
        Some(ta)
    }

    fn signature(&mut self, def: DefId) -> Result<&'a Sig, Cycle> {
        if let Some(s) = self.sigs.iter().find(|s| s.0 == def) {
            return Ok(s.1);
        }
        let sig = self.env.signature(def)?;
        self.sigs.push((def, sig));
        Ok(sig)
    }

    // Nodes.

    fn node(&mut self, n: NodeId) -> Result<(), Cycle> {
        let kind = self.ast.kind(n);
        let e = match kind {
            Kind::Literal => self.literal(n),
            Kind::NameExpr => match self.name(n) {
                Some(e) => e,
                None => return Ok(()),
            },
            Kind::ParenExpr => {
                // The same expression, whatever it is in parentheses.
                if let Some(child) = self.ast.kids(n).get(0) {
                    self.slots[(n.0 - self.first) as usize] = self.slots[(child.0 - self.first) as usize];
                }
                return Ok(());
            }
            Kind::BinExpr => self.binary(n),
            Kind::PrefixExpr => self.prefix(n),
            Kind::RefExpr => self.reference(n),
            Kind::CallExpr => self.call(n)?,
            Kind::IndexExpr => self.index(n),
            Kind::FieldExpr => self.field(n)?,
            Kind::StructExpr => self.struct_literal(n)?,
            Kind::FieldInit => {
                // The value, or `x` alone.
                let child = self.ast.kids(n).get(0);
                if child.is_none() && self.ast.tree.token_range(n).1 == self.ast.first_token(n) + 1 {
                    match self.name(n) {
                        Some(e) => e,
                        None => return Ok(()),
                    }
                } else {
                    self.operand(n, child)
                }
            }
            Kind::ArrayExpr => self.array(n),
            Kind::ArrayRepeatExpr => self.repeat(n),
            Kind::ArrayType => {
                self.forget(self.ast.kids(n).get(1));
                return Ok(());
            }
            Kind::Block => self.block(n),
            Kind::LetStmt => self.let_stmt(n),
            Kind::ExprStmt => {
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
            Kind::IfExpr => self.if_expr(n),
            Kind::WhileExpr => self.while_expr(n),
            Kind::LoopExpr => self.loop_expr(n),
            Kind::BreakExpr | Kind::ContinueExpr => {
                let value = self.ast.kids(n).get(0).map(|c| self.operand(n, Some(c)));
                let kind = if kind == Kind::BreakExpr { ExprKind::Break(value) } else { ExprKind::Continue };
                let e = self.push(n, Ty::NEVER, kind, true);
                self.leaving.push(e);
                e
            }
            Kind::ReturnExpr => self.return_expr(n),
            // Types are read with the `let` they belong to, and lists with what they are in.
            _ => return Ok(()),
        };
        self.set(n, e);
        Ok(())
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

    /// The array's length is no expression that runs: drops what was made for it.
    fn forget(&mut self, length: Option<NodeId>) {
        let Some(length) = length else { return };
        let (start, end) = self.ast.tree.token_range(length);
        let inside = |node: NodeId| (start..end).contains(&self.ast.first_token(node));
        let keep = self.exprs.iter().rposition(|e| !inside(e.node)).map_or(0, |i| i + 1);
        self.exprs.truncate(keep);
        self.ends.truncate(keep);
        self.reasons.by.truncate(keep);
        self.leaving.retain(|e| e.index() < keep);
        self.unusual.retain(|e| e.index() < keep);
        self.wrong.retain(|d| !inside(d.at.node));
    }

    fn literal(&mut self, n: NodeId) -> ExprId {
        let t = self.ast.first_token(n);
        let text = self.ast.token_text(t);
        let bad = |c: &mut Self, code, message: String| {
            c.report(Diagnostic::new(code, Place::whole(n), message));
            c.error(n)
        };
        match self.ast.token(t) {
            Kind::TrueKw => self.push(n, Ty::BOOL, ExprKind::Bool(true), false),
            Kind::FalseKw => self.push(n, Ty::BOOL, ExprKind::Bool(false), false),
            Kind::Str => {
                let i = index(self.strings.len());
                self.strings.push(unescape(text).into());
                self.push(n, Ty::STR, ExprKind::Str(i), false)
            }
            Kind::Int => match literal::parse(text) {
                Ok((value, ty)) => {
                    let e = self.push(n, ty.unwrap_or(INT), ExprKind::Int { value, negative: false }, false);
                    if i64::try_from(value).is_err() {
                        self.unusual.push(e);
                    }
                    e
                }
                Err(literal::Bad::TooLarge) => bad(self, Code::LiteralOutOfRange, format!("`{text}` doesn't fit in 64 bits")),
                Err(literal::Bad::Suffix) => {
                    bad(self, Code::BadLiteral, format!("`{text}` isn't a number: only `i64` or `u64` can follow the digits"))
                }
                Err(literal::Bad::Digits) => bad(self, Code::BadLiteral, format!("`{text}` isn't a number in the base its prefix names")),
            },
            _ => bad(self, Code::BadLiteral, format!("`{text}`: there are no floating-point numbers yet")),
        }
    }

    /// The variable a name means. `None`, with a mark in its slot, for a function: it can only be called.
    fn name(&mut self, n: NodeId) -> Option<ExprId> {
        let refs = &self.names.refs;
        while refs.get(self.next_ref).is_some_and(|r| r.0 < n) {
            self.next_ref += 1;
        }
        match refs.get(self.next_ref).filter(|r| r.0 == n).map_or(Res::Error, |r| r.1) {
            Res::Error => Some(self.error(n)),
            Res::Local(i) => {
                let ty = self.locals.get(i as usize).map_or(Ty::ERROR, |l| l.ty);
                if let Some(n) = self.reads.get_mut(i as usize) {
                    *n += 1;
                }
                Some(self.push(n, ty, ExprKind::Local(LocalId(i)), false))
            }
            Res::Def(_) | Res::Builtin(_) => {
                self.slots[(n.0 - self.first) as usize] = CALLEE | index(self.next_ref);
                None
            }
        }
    }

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

    fn binary(&mut self, n: NodeId) -> ExprId {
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

    fn is_place(&self, mut e: ExprId) -> bool {
        loop {
            e = match self.expr(e).kind {
                ExprKind::Local(_) | ExprKind::Deref(_) | ExprKind::Error => return true,
                ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
                _ => return false,
            };
        }
    }

    fn wrote(&mut self, to: ExprId) {
        if let Some(l) = assigned(|e| self.expr(e).kind, to) {
            self.reads[l.0 as usize] -= 1;
        }
    }

    fn assignable(&mut self, to: ExprId) -> bool {
        let ok = self.is_place(to);
        if !ok {
            let message = "this is a value, not a variable or a part of one: it can't be assigned to".into();
            self.abandon(to);
            self.report(Diagnostic::new(Code::NotAssignable, Place::whole(self.expr(to).node), message));
        }
        ok
    }

    fn assign(&mut self, n: NodeId, to: ExprId, value: ExprId, ends: bool) -> ExprId {
        if !self.assignable(to) {
            self.abandon(value);
            return self.push(n, Ty::UNIT, ExprKind::Error, ends);
        }
        self.wrote(to);
        if open(self.ty(to)) && !matches!(self.table.kind(self.ty(to)), TypeKind::Slice { .. }) {
            // A part of a value that was just made: what is assigned says what it is, as an operator's other
            // operand would.
            let ty = self.default(value);
            if ty == Ty::ERROR {
                self.abandon(to);
            }
            if let Some(unknown) = self.table.fit(self.ty(to), ty) {
                self.settle(to, unknown);
            }
            self.default(to);
        }
        let want = self.ty(to);
        let value = if want == Ty::NEVER {
            // Of `let x = return;`, so nothing gets here.
            if self.sized(value) {
                self.default(value);
            }
            value
        } else if matches!(self.table.kind(want), TypeKind::Slice { .. }) {
            let message = "a slice can't be assigned as a whole: assign to its elements";
            self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(self.expr(to).node), message.into()));
            self.abandon(value);
            value
        } else if want == Ty::I64
            && self.ty(value) == Ty::U64
            && self.guessed_wrong(to, self.expr(value).node, "expected `i64`, found `u64`".into())
        {
            value
        } else {
            self.coerce(value, want, Some((None, Place::whole(self.expr(to).node), "it is assigned to this")))
        };
        self.push(n, Ty::UNIT, ExprKind::Assign { to, value }, ends)
    }

    fn prefix(&mut self, n: NodeId) -> ExprId {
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

    fn reference(&mut self, n: NodeId) -> ExprId {
        let to = self.operand(n, self.ast.kids(n).get(0));
        let (ty, ends) = (self.ty(to), self.ends(to));
        let start = self.ast.first_token(n);
        if ty == Ty::ERROR {
            return self.error(n);
        }
        let wrong = match self.table.kind(ty) {
            TypeKind::Ref { .. } => Some("a reference can't point to a reference: leave out the `&`"),
            _ if self.ast.token(start) == Kind::AmpAmp => Some("a reference can't point to a reference: write one `&`"),
            TypeKind::Never => Some("this never gives a value that a reference could point to"),
            TypeKind::Unit | TypeKind::Str => Some("a reference points to a number, a `bool`, a struct, an array or a slice"),
            _ => None,
        };
        if let Some(message) = wrong {
            self.abandon(to);
            self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(n), message.into()));
            return self.error(n);
        }
        let mutable = self.ast.token(start + 1) == Kind::MutKw;
        let ty = self.table.intern(TypeKind::Ref { space: Space::Host, mutable, to: ty });
        self.push(n, ty, ExprKind::Ref { mutable, to }, ends)
    }

    /// What a reference points to, or the value itself: `.` and `[]` read through one.
    fn through(&mut self, e: ExprId) -> ExprId {
        match self.table.kind(self.ty(e)) {
            TypeKind::Ref { to, .. } => self.push(self.expr(e).node, to, ExprKind::Deref(e), self.ends(e)),
            _ => e,
        }
    }

    fn index(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        let (base, index) = (self.operand(n, kids.get(0)), self.operand(n, kids.get(1)));
        let ends = self.ends(base) || self.ends(index);
        self.any_integer(index, "an index");
        let base = self.through(base);
        let ty = self.ty(base);
        match self.table.kind(ty) {
            TypeKind::Array { elem, .. } | TypeKind::Slice { elem } => self.push(n, elem, ExprKind::Index { base, index }, ends),
            _ if ty == Ty::ERROR => self.error(n),
            _ => {
                let message = format!("only arrays and slices can be indexed, found {}", self.describe(ty));
                self.abandon(base);
                self.report(Diagnostic::new(Code::NotIndexable, Place::whole(self.expr(base).node), message));
                self.error(n)
            }
        }
    }

    /// Indexes and lengths are of either integer type.
    fn any_integer(&mut self, e: ExprId, what: &str) {
        let ty = self.default(e);
        if !quiet(ty) && !ty.is_int() {
            let message = format!("{what} is an integer, found {}", self.describe(ty));
            self.report(Diagnostic::new(Code::Mismatch, Place::whole(self.expr(self.tail(e)).node), message));
        }
    }

    fn field(&mut self, n: NodeId) -> Result<ExprId, Cycle> {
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

    fn struct_literal(&mut self, n: NodeId) -> Result<ExprId, Cycle> {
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

    /// The expressions of a node's children in order, as a list; and whether one of them never ends.
    fn list(&mut self, n: NodeId) -> (List, bool) {
        let start = self.lists.len();
        let mut ends = false;
        let ast = self.ast;
        for child in ast.tree.children_rev(n).filter(|&c| ast.kind(c) != Kind::Error) {
            let e = self.operand(n, Some(child));
            ends |= self.ends(e);
            self.lists.push(e);
        }
        self.lists[start..].reverse();
        (List { start: index(start), len: index(self.lists.len() - start) }, ends)
    }

    fn call(&mut self, n: NodeId) -> Result<ExprId, Cycle> {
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

    /// `x.name(…)`. The methods there are: the length of an array or a slice, and a copy of simple data.
    #[inline(never)]
    fn method(&mut self, n: NodeId, callee: NodeId, args: List, ends: bool, at: Place) -> Result<ExprId, Cycle> {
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

    fn arg(&mut self, args: List, i: usize, want: Ty, why: Why) {
        let at = args.start as usize + i;
        self.lists[at] = self.coerce(self.lists[at], want, why);
    }

    fn drop_args(&mut self, args: List) {
        for i in 0..args.len() {
            self.abandon(self.lists[args.start as usize + i]);
        }
    }

    /// Whether a call has as many arguments as the function takes; an error if not.
    fn count(&mut self, args: List, want: usize, at: Place, name: &str, def: Option<DefId>) -> bool {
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
            Builtin::ToI64 | Builtin::ToU64 | Builtin::Len | Builtin::Copy => unreachable!("not called by its name alone"),
        }
    }

    /// What `i64(…)` or `u64(…)` converts to `to`. A literal is of that type at once, so one that doesn't fit is
    /// an error here and not when it runs; anything else has its own type first.
    fn converted(&mut self, of: ExprId, to: Ty) {
        if let Expr { ty: INT, kind: ExprKind::Int { .. }, .. } = self.expr(of) {
            self.settle(of, to);
        }
        self.any_integer(of, "what is converted");
    }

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

    fn array(&mut self, n: NodeId) -> ExprId {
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

    fn repeat(&mut self, n: NodeId) -> ExprId {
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

    /// Whether a value of this expression's type can be kept: a slice has no size.
    fn sized(&mut self, e: ExprId) -> bool {
        let ok = !matches!(self.table.kind(self.ty(e)), TypeKind::Slice { .. });
        if !ok {
            let message = "a slice has no size of its own, so it can't be a value: put `&` or `&mut` before it".into();
            self.abandon(e);
            self.report(Diagnostic::new(Code::TypeNotHere, Place::whole(self.expr(self.tail(e)).node), message));
        }
        ok
    }

    fn block(&mut self, n: NodeId) -> ExprId {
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

    fn let_stmt(&mut self, n: NodeId) -> ExprId {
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

    fn if_expr(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        if kids.len() < 2 {
            return self.error(n);
        }
        let cond = self.operand(n, kids.get(0));
        let cond = self.coerce(cond, Ty::BOOL, None);
        let then = self.operand(n, kids.get(1));
        let Some(other) = kids.get(2) else {
            let ok = quiet(self.ty(then)) || self.ty(then) == Ty::UNIT;
            let then =
                self.coerce(then, Ty::UNIT, Some((None, Place { node: n, part: Part::End }, "without an `else`, an `if` gives no value")));
            // One that gives a value is wrong for that, and not also for giving none.
            let ty = if ok { Ty::UNIT } else { Ty::ERROR };
            return self.push(n, ty, ExprKind::If { cond, then, other: None }, self.ends(cond));
        };
        let other = self.operand(n, Some(other));
        let ty = self.join(then, other).unwrap_or_else(|| {
            let want = self.ty(then);
            if want == Ty::UNIT {
                // A `;` too many in the first is the first's mistake.
                let (found, want) = (Place::whole(self.expr(self.tail(then)).node), self.ty(other));
                let message = format!("expected {}, found `()`", self.describe(want));
                let mut d = Diagnostic::new(Code::Mismatch, found, message);
                if self.semicolons(&mut d, then, want) {
                    let at = Place::whole(self.expr(self.tail(other)).node);
                    self.report(d.with(None, at, "both blocks of an `if` must have one type"));
                    self.abandon(other);
                    return Ty::ERROR;
                }
            }
            let first = Place::whole(self.expr(self.tail(then)).node);
            self.mismatch(other, want, Some((None, first, "both blocks of an `if` must have one type")));
            self.abandon(then);
            self.abandon(other);
            Ty::ERROR
        });
        let ends = self.ends(cond) || (self.ends(then) && self.ends(other));
        self.push(n, ty, ExprKind::If { cond, then, other: Some(other) }, ends)
    }

    /// The `break`s and `continue`s since a loop's first token, which are that loop's.
    fn leaving(&mut self, n: NodeId) -> Vec<ExprId> {
        let start = self.ast.first_token(n);
        let from = self.leaving.iter().rposition(|&e| self.ast.first_token(self.expr(e).node) < start).map_or(0, |i| i + 1);
        self.leaving.split_off(from)
    }

    fn loop_body(&mut self, n: NodeId, body: Option<NodeId>) -> ExprId {
        let body = self.operand(n, body);
        self.coerce(body, Ty::UNIT, Some((None, Place { node: n, part: Part::End }, "a loop's body gives no value")))
    }

    fn while_expr(&mut self, n: NodeId) -> ExprId {
        let kids = self.ast.kids(n);
        let cond = self.operand(n, kids.get(0));
        let cond = self.coerce(cond, Ty::BOOL, None);
        let body = self.loop_body(n, kids.get(1));
        let start = kids.get(1).map_or(0, |b| self.ast.first_token(b));
        let mut ends = self.ends(cond);
        for e in self.leaving(n) {
            let Expr { node, kind, .. } = self.expr(e);
            if self.ast.first_token(node) < start {
                // Which loop it would leave, this one or the one around it, isn't plain.
                let what = if matches!(kind, ExprKind::Continue) { "continue" } else { "break" };
                let message = format!("`{what}` in the condition of a `while`: use `loop`, with an `if` that leaves it");
                self.report(Diagnostic::new(Code::OutsideLoop, Place::whole(node), message));
                // Nor is anything after it wrong for want of a value.
                ends = true;
            } else if let ExprKind::Break(Some(value)) = self.expr(e).kind {
                self.abandon(value);
                let message = "a `while` gives no value, so its `break` can't have one: use `loop`".into();
                self.report(Diagnostic::new(Code::BreakValue, Place::whole(self.expr(value).node), message));
            }
        }
        self.push(n, Ty::UNIT, ExprKind::While { cond, body }, ends)
    }

    fn loop_expr(&mut self, n: NodeId) -> ExprId {
        let body = self.loop_body(n, self.ast.kids(n).get(0));
        let start = self.lists.len();
        // The first `break` with a type says what the others give.
        let mut ty = Ty::NEVER;
        let mut first: Option<ExprId> = None;
        for e in self.leaving(n) {
            let ExprKind::Break(value) = self.expr(e).kind else { continue };
            self.lists.push(e);
            let this = value.map_or(Ty::UNIT, |v| if self.sized(v) { self.ty(v) } else { Ty::ERROR });
            let value_of = |c: &Self, e: ExprId| if let ExprKind::Break(v) = c.expr(e).kind { v } else { None };
            let joined = match (first.and_then(|f| value_of(self, f)), value) {
                _ if ty == Ty::NEVER || quiet(this) => Some(if quiet(this) && ty != Ty::NEVER { ty } else { this }),
                (Some(a), Some(b)) => self.join(a, b),
                _ => (ty == this).then_some(ty),
            };
            if first.is_none() || quiet(ty) {
                first = Some(e);
            }
            let Some(joined) = joined else {
                let why = first.map(|f| (None, Place::whole(self.expr(f).node), "every `break` of a loop gives one type"));
                if let Some(v) = value {
                    self.mismatch(v, ty, why);
                    self.abandon(v);
                } else {
                    let message = format!("expected {}, found `break` without a value", self.describe(ty));
                    self.report(because(Diagnostic::new(Code::Mismatch, Place::whole(self.expr(e).node), message), why));
                }
                continue;
            };
            if let Some(unknown) = self.table.fit(ty, joined).filter(|_| open(ty)) {
                for i in start..self.lists.len() {
                    if let Some(v) = value_of(self, self.lists[i]).filter(|&v| self.ty(v) == ty) {
                        self.settle(v, unknown);
                    }
                }
            }
            ty = joined;
        }
        let breaks = List { start: index(start), len: index(self.lists.len() - start) };
        self.push(n, ty, ExprKind::Loop { body, breaks }, ty == Ty::NEVER)
    }

    /// What asks for the type that the function returns.
    #[expect(clippy::unnecessary_wraps, reason = "what a coercion takes")]
    fn returns(&self) -> Why {
        Some(self.ret_node.map_or((None, Place::ITEM, "this function returns nothing"), |r| {
            (None, Place::whole(r), "expected because of this return type")
        }))
    }

    fn return_expr(&mut self, n: NodeId) -> ExprId {
        let value = self.ast.kids(n).get(0).map(|c| {
            let e = self.operand(n, Some(c));
            self.coerce(e, self.ret, self.returns())
        });
        if value.is_none() && self.ret != Ty::UNIT && self.ret != Ty::ERROR {
            let message = format!("expected {}, found `return` without a value", self.describe(self.ret));
            self.report(because(Diagnostic::new(Code::Mismatch, Place::whole(n), message), self.returns()));
        }
        self.push(n, Ty::NEVER, ExprKind::Return(value), true)
    }

    // The end.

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

    /// Whether an expression is made of literals that say nothing of their type.
    fn is_plain_number(&self, e: ExprId) -> bool {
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

    /// Adds to an error, that `e` gives nothing and should give `want`, each `;` that is why. The fix takes them out, if
    /// they are all that is wrong. Whether there was one.
    #[cold]
    fn semicolons(&mut self, d: &mut Diagnostic, e: ExprId, want: Ty) -> bool {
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

    /// The body, and whether the signatures it used are right.
    fn finish(mut self, block: NodeId, params: u32, wrong: &mut Vec<Diagnostic>) -> (Body, bool) {
        let root = self.operand(block, Some(block));
        let no_value = matches!(self.expr(root).kind, ExprKind::Block { value: None, .. }) && self.ty(root) == Ty::UNIT;
        let root = if no_value && self.ret != Ty::UNIT && self.ret != Ty::ERROR {
            let message = format!("the body ends without a value: expected {}", self.describe(self.ret));
            let mut d = because(Diagnostic::new(Code::NoValue, Place { node: block, part: Part::End }, message), self.returns());
            self.semicolons(&mut d, root, self.ret);
            self.report(d);
            root
        } else {
            self.coerce(root, self.ret, self.returns())
        };
        for i in 0..self.leaving.len() {
            let e = self.leaving[i];
            let what = if matches!(self.expr(e).kind, ExprKind::Continue) { "continue" } else { "break" };
            self.report(Diagnostic::new(Code::OutsideLoop, Place::whole(self.expr(e).node), format!("`{what}` outside a loop")));
        }
        for i in 0..self.unusual.len() {
            self.in_range(self.unusual[i]);
        }
        let sound = !self.sigs.iter().any(|s| s.1.broken);
        if !sound || !self.clean || !self.wrong.is_empty() {
            // Something that gave up may have left a type unsettled.
            for i in 0..self.exprs.len() {
                let ty = self.exprs[i].ty;
                self.exprs[i].ty = self.table.close(ty, Ty::ERROR);
            }
        }
        // An array's length made no expression, nor should anything wrong in it say more than that.
        let lengths: Vec<_> = self.wrong.iter().filter(|d| d.code == Code::ArrayLength).map(|d| self.ast.tokens(d.at)).collect();
        if !lengths.is_empty() {
            wrong.retain(|d| !lengths.iter().any(|&(start, end)| (start..end).contains(&self.ast.tokens(d.at).0)));
        }
        wrong.append(&mut self.wrong);
        let body = Body {
            types: self.table.settled,
            locals: self.locals.as_slice().into(),
            params,
            exprs: self.exprs.as_slice().into(),
            lists: self.lists.as_slice().into(),
            inits: self.inits,
            strings: self.strings,
            root,
        };
        if self.reads.contains(&0) {
            let from = wrong.len();
            let env = &*self.env;
            let def_name = |def| env.name(def);
            let (ast, names, ret) = (self.ast, self.names, self.ret);
            Unread { ast, body: &body, reads: &self.reads, names, ret, no_value, def_name: &def_name }.report(wrong);
            // Those of an array's length, again.
            let new = wrong.split_off(from);
            wrong.extend(new.into_iter().filter(|d| !lengths.iter().any(|&(s, e)| (s..e).contains(&ast.tokens(d.at).0))));
        }
        let Checker { exprs, ends, lists, locals, reads, slots, leaving, unusual, todo, guesses, .. } = self;
        ROOM.set(Room { exprs, ends, lists, locals, reads, slots, leaving, unusual, todo, guesses });
        (body, sound)
    }

    fn in_range(&mut self, e: ExprId) {
        let Expr { node, ty, kind: ExprKind::Int { value, negative } } = self.expr(e) else { return };
        let (fits, range) = match ty {
            Ty::U64 => (!negative || value == 0, "0 to 18446744073709551615"),
            Ty::I64 => (value <= i64::MIN.unsigned_abs() - u64::from(!negative), "-9223372036854775808 to 9223372036854775807"),
            _ => return,
        };
        if !fits {
            let message =
                format!("`{}{value}` doesn't fit {}, which goes from {range}", if negative { "-" } else { "" }, self.describe(ty));
            self.report(Diagnostic::new(Code::LiteralOutOfRange, Place::whole(node), message));
        }
    }
}
