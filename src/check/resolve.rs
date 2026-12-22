//! Name resolution: what each name in a definition means. One pass over the nodes, children first: a `let`
//! comes after its value, so a name is found only once its `let` is behind it, and a block after its
//! statements, so what they named ends there.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use super::ast::{Ast, NO_NAME};
use super::body::Builtin;
use super::code::{Code, Diagnostic, Part, Place};
use super::signature::unknown_type;
use super::types::{builtin_type, index};
use super::{Env, names};
use crate::query::{DefId, Namespace};
use crate::syntax::{Kind, NodeId, Span};

/// What a name means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Res {
    /// Nothing, and that was reported.
    Error,
    /// The variable with this number, as in [`Body::locals`](super::Body::locals).
    Local(u32),
    Def(DefId),
    Builtin(Builtin),
}

/// What the names in a body mean, and whether another definition has this one's name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// By node, ascending. The names of built-in types are left out.
    pub refs: Vec<(NodeId, Res)>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Resolved {
    pub(super) fn get(&self, node: NodeId) -> Option<Res> {
        self.refs.binary_search_by_key(&node, |r| r.0).ok().map(|i| self.refs[i].1)
    }
}

/// A name in scope: the variable whose `node` has it.
struct Binding {
    hash: u32,
    node: NodeId,
    /// The name, in the definition's text.
    at: Span,
    local: u32,
    /// The one before it in scope with this hash, once there is a table of them.
    before: Option<u32>,
}

/// Above this many variables in scope, a table finds them. Nearly every body has fewer, and is searched.
const MANY: usize = 64;

/// So many unknown names of a definition say which variable is close to them. Each looks at all in scope.
const NEAR: usize = 50;

/// What a name looked for in the workspace means, `node` being the first that has it.
struct Seen {
    hash: u32,
    ns: Namespace,
    node: NodeId,
    res: Res,
}

/// Room that a thread uses again for each body it resolves.
#[derive(Default)]
struct Room {
    scope: Vec<Binding>,
    /// The newest variable in scope with each hash, once there were [`MANY`].
    newest: HashMap<u32, u32, BuildHasherDefault<names::NameHasher>>,
    seen: Vec<Seen>,
    refs: Vec<(NodeId, Res)>,
}

thread_local! {
    static ROOM: Cell<Room> = Cell::default();
}

struct Resolver<'e, 'a, E> {
    ast: Ast<'a>,
    env: &'e mut E,
    room: Room,
    /// How many variables there were so far.
    locals: u32,
    body: NodeId,
    /// Every `let` of the body by its name, once an unknown name asked.
    lets: Option<HashMap<&'a str, Vec<NodeId>>>,
    wrong: Vec<Diagnostic>,
}

pub(crate) fn resolve<'a>(ast: Ast<'a>, env: &mut impl Env<'a>, def: DefId) -> Resolved {
    let mut room = ROOM.take();
    room.scope.clear();
    room.newest.clear();
    room.seen.clear();
    room.refs.clear();
    let mut r = Resolver { ast, env, room, locals: 0, body: NodeId(0), lets: None, wrong: Vec::new() };
    r.own_name(def);
    if ast.item().is_some_and(|i| ast.kind(i) == Kind::Fn) {
        for p in ast.members(Kind::ParamList, Kind::Param) {
            let name = ast.name(p);
            if name == Some(NO_NAME) {
                r.no_name(p, "a parameter needs a name, and `_` isn't one");
                r.locals += 1;
            } else if let Some(first) = name.and_then(|n| r.variable(n, names::hash(n))) {
                // The name stays the first's.
                let d =
                    Diagnostic::new(Code::NamedTwice, Place::name(p), format!("two parameters are named `{}`", name.unwrap_or_default()));
                r.wrong.push(d.with(None, Place::name(first.node), "the first is here"));
                r.locals += 1;
            } else {
                r.bind(p);
            }
        }
        if let Some(body) = ast.part(Kind::Block) {
            r.body = body;
            // The header's nodes come before the body's first.
            let header = ast.part(Kind::RetType).or_else(|| ast.part(Kind::ParamList)).map_or(0, |n| n.0 + 1);
            (header..body.0).for_each(|n| r.node(NodeId(n)));
        }
    }
    let out = Resolved { refs: r.room.refs.as_slice().into(), diagnostics: r.wrong };
    ROOM.set(r.room);
    out
}

impl<'a, E: Env<'a>> Resolver<'_, 'a, E> {
    /// The first definition of a name has it, by path and then by order in the file; the others are errors.
    fn own_name(&mut self, def: DefId) {
        let Some(item) = self.ast.item() else { return };
        let Some(name) = self.ast.name(item) else { return };
        let is_fn = self.ast.kind(item) == Kind::Fn;
        let what = if is_fn { "function" } else { "struct" };
        let error = |message| Diagnostic::new(Code::DefinedTwice, Place::ITEM, message);
        if name == NO_NAME {
            self.wrong.push(Diagnostic::new(Code::NoName, Place::ITEM, format!("a {what} needs a name, and `_` isn't one")));
        } else if if is_fn { Builtin::named(name).is_some() } else { builtin_type(name).is_some() } {
            self.wrong.push(error(format!("`{name}` is built in: give this {what} another name")));
        } else if let Some(first) = self.env.first_named_as(def).filter(|&first| first != def) {
            let d = error(format!("a {what} named `{name}` is defined already"));
            self.wrong.push(d.with(Some(first), Place::ITEM, "the first is here"));
        }
    }

    #[cold]
    fn no_name(&mut self, node: NodeId, message: &str) {
        self.wrong.push(Diagnostic::new(Code::NoName, Place::name(node), message.into()));
    }

    fn bind(&mut self, node: NodeId) {
        let name = self.ast.name(node);
        if name == Some(NO_NAME) {
            // A variable that can't be found.
            if self.ast.is_mut(node) {
                self.no_name(node, "`_` keeps no value, so it can't be `mut`: write `let _`");
            }
        } else if let Some(name) = name {
            let at = self.ast.span(Place::name(node));
            self.room.scope.push(Binding { hash: names::hash(name), node, at, local: self.locals, before: None });
            // The table has those from before too when it is made, and then each as it comes.
            let n = self.room.scope.len();
            let from = if !self.room.newest.is_empty() {
                n - 1
            } else if n > MANY {
                0
            } else {
                n
            };
            for i in from..n {
                let b = &mut self.room.scope[i];
                b.before = self.room.newest.insert(b.hash, index(i));
            }
        }
        self.locals += 1;
    }

    /// The variable of this name: the newest, for a `let` hides the ones before it.
    fn variable(&self, name: &str, hash: u32) -> Option<&Binding> {
        let Room { scope, newest, .. } = &self.room;
        let is = |b: &&Binding| b.hash == hash && self.ast.text_at(b.at) == name;
        if newest.is_empty() {
            return scope.iter().rev().find(is);
        }
        let at = |i: u32| &scope[i as usize];
        std::iter::successors(newest.get(&hash).map(|&i| at(i)), |b| b.before.map(at)).find(is)
    }

    fn node(&mut self, node: NodeId) {
        match self.ast.kind(node) {
            Kind::NameExpr => self.value(node),
            // `x` alone, for `x: x`.
            Kind::FieldInit => {
                let (start, end) = self.ast.tree.token_range(node);
                if end == start + 1 {
                    self.value(node);
                }
            }
            Kind::StructExpr => self.type_name(node),
            Kind::NameType if self.ast.name(node).is_some_and(|n| builtin_type(n).is_none()) => self.type_name(node),
            Kind::LetStmt => self.bind(node),
            Kind::Block => {
                let start = self.ast.first_token(node);
                while self.room.scope.last().is_some_and(|b| self.ast.first_token(b.node) > start) {
                    let Some(b) = self.room.scope.pop() else { break };
                    if !self.room.newest.is_empty() {
                        match b.before {
                            Some(i) => self.room.newest.insert(b.hash, i),
                            None => self.room.newest.remove(&b.hash),
                        };
                    }
                }
            }
            _ => {}
        }
    }

    fn value(&mut self, node: NodeId) {
        let Some(name) = self.ast.name(node) else { return };
        if name == NO_NAME {
            let assigned = self.ast.token(self.ast.tree.token_range(node).1) == Kind::Eq;
            let message = if assigned {
                "`_` isn't a variable: to ignore a value, write `let _ = …`"
            } else {
                "`_` isn't a name, so there is nothing to read from it"
            };
            self.no_name(node, message);
            self.room.refs.push((node, Res::Error));
            return;
        }
        let hash = names::hash(name);
        let res = self.variable(name, hash).map(|b| Res::Local(b.local));
        let res = if let Some(res) = res { res } else { self.global(Namespace::Value, node, name, hash) };
        self.room.refs.push((node, res));
    }

    fn type_name(&mut self, node: NodeId) {
        let Some(name) = self.ast.name(node) else { return };
        let res = self.global(Namespace::Type, node, name, names::hash(name));
        self.room.refs.push((node, res));
    }

    /// A definition of any file, or a built-in. One that is nowhere is an error the first time only.
    fn global(&mut self, ns: Namespace, node: NodeId, name: &'a str, hash: u32) -> Res {
        if let Some(seen) = self.room.seen.iter().find(|s| s.hash == hash && s.ns == ns && self.ast.name(s.node) == Some(name)) {
            return seen.res;
        }
        let res = match if name == NO_NAME { None } else { self.env.lookup(ns, name) } {
            Some(def) => Res::Def(def),
            None => Builtin::named(name).filter(|_| ns == Namespace::Value).map_or(Res::Error, Res::Builtin),
        };
        if res == Res::Error {
            let wrong = if ns == Namespace::Type { unknown_type(node, name) } else { self.unknown(node, name) };
            self.wrong.push(wrong);
        }
        self.room.seen.push(Seen { hash, ns, node, res });
        res
    }

    fn unknown(&mut self, node: NodeId, name: &'a str) -> Diagnostic {
        let at = Place::name(node);
        if let Some(later) = self.later(node, name) {
            let d = Diagnostic::new(Code::UsedBeforeLet, at, format!("`{name}` is used before its `let`"));
            return d.with(None, Place::name(later), "it is defined here");
        }
        let called = self.ast.token(self.ast.tree.token_range(node).1) == Kind::LParen;
        if let Some(def) = self.env.lookup(Namespace::Type, name) {
            let d = Diagnostic::new(Code::UnknownName, at, format!("`{name}` is a struct, not a value: write `{name} {{ … }}`"));
            return d.with(Some(def), Place::ITEM, "defined here");
        }
        let what = if called { "function" } else { "name" };
        let near = if self.wrong.len() < NEAR { self.room.scope.as_slice() } else { &[] };
        let near = names::closest(name, near.iter().map(|b| self.ast.text_at(b.at)));
        Diagnostic::new(Code::UnknownName, at, format!("unknown {what} `{name}`")).unknown(Namespace::Value, name, near)
    }

    /// The `let` of this name that comes after `node` in a block around it: the name is right, the order isn't.
    fn later(&mut self, node: NodeId, name: &str) -> Option<NodeId> {
        let ast = self.ast;
        let (use_start, _) = ast.tree.token_range(node);
        let body = self.body.0;
        let lets = self.lets.get_or_insert_with(|| {
            let mut lets: HashMap<&str, Vec<NodeId>> = HashMap::new();
            for n in (0..body).map(NodeId).filter(|&n| ast.kind(n) == Kind::LetStmt) {
                lets.entry(ast.name(n).unwrap_or_default()).or_default().push(n);
            }
            lets
        });
        let lets = lets.get(name).into_iter().flatten().copied().filter(|&n| n > node);
        let block_of = |l: NodeId| {
            let start = ast.first_token(l);
            (l.0 + 1..=body).map(NodeId).find(|&b| ast.kind(b) == Kind::Block && ast.first_token(b) < start)
        };
        lets.filter(|&l| block_of(l).is_some_and(|b| ast.first_token(b) < use_start)).min_by_key(|&l| ast.first_token(l))
    }
}

/// Leaves out what a syntax error may have caused. A statement that has one says nothing else, and neither
/// does the header; an end without a value may be an end that was cut off; and a name isn't unknown if
/// a `let` or parameter lost its own. What is left is as wrong as in a definition without syntax errors.
pub(super) fn without_consequences(ast: Ast<'_>, diagnostics: &mut Vec<Diagnostic>) {
    let tokens = ast.tree.tokens();
    let bad: Vec<usize> = ast
        .tree
        .diagnostics()
        .iter()
        .map(|d| (0..tokens.len()).rev().find(|&t| tokens.span(t).start <= d.span.start).unwrap_or(0))
        .collect();
    let nodes = || (0..index(ast.tree.len())).map(NodeId);
    let binds = |n: &NodeId| matches!(ast.kind(*n), Kind::LetStmt | Kind::Param);
    let unnamed = nodes().filter(binds).any(|n| ast.name(n).is_none());
    // The innermost statement around some tokens, as a range of tokens: a child of a block, or what isn't in one.
    let blocks: Vec<NodeId> = nodes().filter(|&n| ast.kind(n) == Kind::Block).collect();
    let within = |outer: NodeId, (start, end): (usize, usize)| {
        let (s, e) = ast.tree.token_range(outer);
        s <= start && end <= e
    };
    let statement = |at: (usize, usize)| {
        let around = blocks.iter().filter(|&&b| within(b, at));
        around
            .flat_map(|&b| ast.tree.children_rev(b))
            .filter(|&s| within(s, at))
            .map(|s| ast.tree.token_range(s))
            .min_by_key(|(s, e)| e - s)
    };
    diagnostics.retain(|d| {
        if d.at.part == Part::Item {
            return true;
        }
        // What reads a variable may be in what couldn't be parsed.
        let ends = matches!(d.code, Code::NoValue | Code::UnusedVariable) || (unnamed && matches!(d.code, Code::UnknownName));
        // One more token: what is missing is reported at the token after it.
        !ends && statement(ast.tokens(d.at)).is_some_and(|(s, e)| !bad.iter().any(|&t| s <= t && t <= e))
    });
}
