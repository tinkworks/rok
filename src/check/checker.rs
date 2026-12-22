//! Type checking of one body. One pass over the nodes, children first, with no recursion: a chain of a
//! hundred thousand operators is no deeper than one. An expression's type comes from what it is made of;
//! only a literal waits for its place to say which integer it is (infer.rs).
//!
//! Here are the walk, what it keeps and the end of it. What each kind of node comes to is in the files of `checker/`.

mod arrays;
mod branches;
mod calls;
mod fields;
mod guess;
mod literals;
mod methods;
mod operators;
mod places;
mod report;
mod settle;
mod statements;

use std::cell::Cell;

use super::ast::Ast;
use super::body::{Body, Checked, Expr, ExprId, ExprKind, Init, List, Local, LocalId};
use super::code::{Code, Diagnostic, Part, Place};
use super::infer::Table;
use super::resolve::{Resolved, without_consequences};
use super::signature::{Param, Sig, SigKind, signature};
use super::types::{Ty, index};
use super::unread::Unread;
use super::{Env, flaw, structs};
use crate::query::{Cycle, DefId};
use crate::syntax::{Kind, NodeId};
use guess::Reasons;
use report::because;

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

    fn report(&mut self, d: Diagnostic) {
        self.wrong.push(d);
    }

    fn signature(&mut self, def: DefId) -> Result<&'a Sig, Cycle> {
        if let Some(s) = self.sigs.iter().find(|s| s.0 == def) {
            return Ok(s.1);
        }
        let sig = self.env.signature(def)?;
        self.sigs.push((def, sig));
        Ok(sig)
    }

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
            Kind::FieldInit => match self.field_init(n) {
                Some(e) => e,
                None => return Ok(()),
            },
            Kind::ArrayExpr => self.array(n),
            Kind::ArrayRepeatExpr => self.repeat(n),
            Kind::ArrayType => {
                self.forget(self.ast.kids(n).get(1));
                return Ok(());
            }
            Kind::Block => self.block(n),
            Kind::LetStmt => self.let_stmt(n),
            Kind::ExprStmt => self.expr_stmt(n),
            Kind::IfExpr => self.if_expr(n),
            Kind::WhileExpr => self.while_expr(n),
            Kind::LoopExpr => self.loop_expr(n),
            Kind::BreakExpr | Kind::ContinueExpr => self.leave(n, kind),
            Kind::ReturnExpr => self.return_expr(n),
            // Types are read with the `let` they belong to, and lists with what they are in.
            _ => return Ok(()),
        };
        self.set(n, e);
        Ok(())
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
}
