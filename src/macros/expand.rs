//! Calls replaced by what they stand for, outermost first, until there are none.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::build::{Recipe, build};
use super::define::{Macro, Makes, callee};
use super::finish::{Expanded, fault, finish};
use super::flat::{Mark, Origin, Splice, Syntax, Token, has_text, index};
use super::matching::{Bound, Matcher, Miss, describe, expected};
use crate::syntax::{Kind, NodeId, Span, Tree};

/// How many expansions deep a call may be that a template wrote.
pub const MAX_DEPTH: u32 = 128;

/// How many tokens the calls of one definition may expand to, those of calls that are then expanded too included. With
/// `MAX_BYTES` it bounds the time, the memory and the size of the result.
pub const MAX_WORK: usize = 1 << 20;

/// How many bytes of text those tokens may stand for: one token can be a long string.
pub const MAX_BYTES: usize = 1 << 24;

/// How many of the things that would have fit a message names.
const MAX_WANTED: usize = 4;

/// The macros that calls may name.
#[derive(Debug, Default)]
pub struct Macros {
    list: Vec<Macro>,
    by_name: HashMap<Arc<str>, u32>,
}

/// What was expanded before, by a hash of the macro and of the call's syntax. The position of the call isn't
/// in it, nor who wrote it. In the compiler this is to be a query.
#[derive(Debug, Default)]
pub struct Cache {
    recipes: HashMap<[u8; 32], Arc<Recipe>>,
    pub hits: usize,
    pub misses: usize,
}

/// One expansion: which macro, and the call it replaced.
#[derive(Clone, Debug)]
pub(super) struct Site {
    name: Arc<str>,
    called: u32,
    rule: u32,
    call: Origin,
    depth: u32,
}

/// The expansions so far: number `k` is entry `k - 1`.
#[derive(Clone, Debug, Default)]
pub(super) struct Sites(Vec<Site>);

impl Sites {
    fn get(&self, mark: Mark) -> Option<&Site> {
        self.0.get(mark.0.checked_sub(1)? as usize)
    }

    pub(super) fn place(&self, origin: Origin) -> Place {
        let file = self.get(origin.mark).map_or(File::Source, |s| File::Template { name: s.name.clone(), rule: s.rule as usize });
        Place { file, span: origin.span }
    }

    /// The calls that led to an origin, innermost first.
    pub(super) fn trace(&self, origin: Origin) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut mark = origin.mark;
        while let Some(site) = self.get(mark) {
            steps.push(Step { name: site.name.clone(), call: self.place(site.call) });
            mark = site.call.mark;
        }
        steps
    }
}

/// A text that syntax was written in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum File {
    /// The program's.
    Source,
    /// The template of a macro's rule.
    Template { name: Arc<str>, rule: usize },
}

/// A span and the text it is in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub file: File,
    pub span: Span,
}

/// A call on the way from the program to a place in a template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub name: Arc<str>,
    pub call: Place,
}

/// Why a call wasn't expanded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    pub at: Place,
    /// If a template wrote what is at `at`: the call of its macro, and so on to one in the program.
    pub trace: Vec<Step>,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl Macros {
    /// Adds a macro, unless one has its name.
    pub fn add(&mut self, new: Macro) -> Result<(), Macro> {
        if self.by_name.contains_key(&new.name) {
            return Err(new);
        }
        self.by_name.insert(new.name.clone(), index(self.list.len()));
        self.list.push(new);
        Ok(())
    }

    /// Expands the calls in items of a file that follow each other, such as one of `tree.items()`. `None` if there
    /// are no calls. A call that can't be expanded stays as it is, with an error in [`Expanded::errors`]. So do
    /// the calls after one that went over a limit, up to the end of its item, without an error of their own.
    ///
    /// If all calls of an item can be expanded, but what it becomes can't be written (a parameter hides what a template
    /// needs, for example), then of several items that one stays as it is, and its error is among the others. Of a
    /// single item it is the result.
    pub fn expand(&self, tree: &Tree, text: &str, items: &[NodeId], cache: Option<&mut Cache>) -> Result<Option<Expanded>, Error> {
        let mut run = Run::new(self, text, cache);
        let Some(mut replaced) = run.replaced(tree, items)? else { return Ok(None) };
        let mut finished = finish(&run, &replaced.all());
        if finished.is_err() && items.len() > 1 {
            run.leave_out(tree, items, &mut replaced);
            finished = finish(&run, &replaced.all());
        }
        finished.map(|mut e| {
            e.errors = replaced.errors.into_iter().map(|e| e.1).collect();
            Some(e)
        })
    }

    /// Only the first half of [`Macros::expand`], for the benchmark: how many tokens the items have with their
    /// calls replaced, before names and parentheses are looked at and a text is made.
    #[doc(hidden)]
    pub fn replace(&self, tree: &Tree, text: &str, items: &[NodeId], cache: Option<&mut Cache>) -> Result<usize, Error> {
        let replaced = Run::new(self, text, cache).replaced(tree, items)?;
        Ok(replaced.map_or(0, |r| r.all().tokens.len()))
    }

    /// Gives items that follow each other to a macro that makes items. The result is the new ones alone.
    pub fn expand_items(
        &self,
        name: &str,
        tree: &Tree,
        text: &str,
        items: &[NodeId],
        cache: Option<&mut Cache>,
    ) -> Result<Expanded, Error> {
        let mut run = Run::new(self, text, cache);
        let syntax = run.items(tree, items)?;
        let root = syntax.root();
        let origin = syntax.node(root).origin;
        match self.by_name.get(name) {
            Some(&called) if self.list[called as usize].makes == Makes::Items => {
                let out = run.whole(&syntax, Call { node: root, replaces: root, called, outside: false })?;
                finish(&run, &out)
            }
            Some(_) => Err(run.error(origin, format!("`{name}` doesn't make items"))),
            None => Err(run.error(origin, format!("there is no macro `{name}`"))),
        }
    }
}

/// Whether an item has the `}` it ends with.
fn closed(tree: &Tree, item: NodeId) -> bool {
    tree.children_rev(item).next().is_some_and(|body| {
        let (start, end) = tree.token_range(body);
        // Not the `}` of the last thing in it.
        let inside = tree.children_rev(body).next().map_or(start.saturating_add(1), |c| tree.token_range(c).1);
        matches!(tree.kind(body), Kind::Block | Kind::FieldList)
            && inside < end
            && tree.tokens().kind(end.saturating_sub(1)) == Kind::RBrace
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Call {
    node: u32,
    /// The node that what it makes goes in place of: the call, or the statement that is only the call.
    replaces: u32,
    called: u32,
    /// It is in an item, but not in a function's body.
    outside: bool,
}

/// What a call became, while the calls in it are expanded.
struct Open {
    syntax: Syntax,
    splice: Splice,
    calls: std::vec::IntoIter<Call>,
    /// What the call that is being expanded goes in place of.
    current: Option<u32>,
}

/// Some items, and what the calls in them become.
struct Replaced {
    syntax: Syntax,
    /// Each with the node that it goes in place of, in order.
    parts: Vec<(u32, Syntax)>,
    /// Why some calls weren't expanded, each with the node that would have been replaced, in order.
    errors: Vec<(u32, Error)>,
}

impl Replaced {
    fn all(&self) -> Syntax {
        self.syntax.splice(&self.parts)
    }
}

pub(super) struct Run<'a> {
    macros: &'a Macros,
    source: &'a str,
    pub(super) sites: Sites,
    cache: Option<&'a mut Cache>,
    /// How many tokens and bytes the current item may still write.
    work: usize,
    bytes: usize,
    /// The current item went over a limit.
    spent: bool,
}

impl<'a> Run<'a> {
    fn new(macros: &'a Macros, source: &'a str, cache: Option<&'a mut Cache>) -> Self {
        Run { macros, source, sites: Sites::default(), cache, work: MAX_WORK, bytes: MAX_BYTES, spent: false }
    }

    /// The items, if they parsed without an error: a pattern says nothing about a tree with holes in it.
    fn items(&self, tree: &Tree, items: &[NodeId]) -> Result<Syntax, Error> {
        let (Some(&first), Some(&last)) = (items.first(), items.last()) else {
            return Err(self.error(Origin::default(), "no items to expand".to_string()));
        };
        let from = tree.span(first).start;
        // Something missing at an item's end is reported at the token after it. If nothing is missing, an error
        // there is about what follows.
        let after = tree.tokens().span(tree.token_range(last).1).start;
        let to = if closed(tree, last) { tree.span(last).end } else { after.saturating_add(1) };
        match tree.diagnostics().iter().find(|d| d.span.start >= from && d.span.start < to) {
            Some(d) => Err(self.error(Origin { mark: Mark::SOURCE, span: d.span }, d.message.to_string())),
            None => Ok(Syntax::of_items(tree, items)),
        }
    }

    /// Some items with their calls replaced, and why some weren't. `None` if there is no call.
    fn replaced(&mut self, tree: &Tree, items: &[NodeId]) -> Result<Option<Replaced>, Error> {
        let syntax = self.items(tree, items)?;
        let calls = self.calls(&syntax);
        if calls.is_empty() {
            return Ok(None);
        }
        let mut parts = Vec::with_capacity(calls.len());
        let mut errors = Vec::new();
        let mut items: Vec<u32> = syntax.children_rev(syntax.root()).collect();
        for call in calls {
            // Each item has its own limits: what one expands to doesn't depend on the others.
            while items.last().is_some_and(|&item| item < call.replaces) {
                items.pop();
                (self.work, self.bytes, self.spent) = (MAX_WORK, MAX_BYTES, false);
            }
            if self.spent {
                continue;
            }
            match self.whole(&syntax, call) {
                Ok(part) => parts.push((call.replaces, part)),
                Err(e) => errors.push((call.replaces, e)),
            }
        }
        Ok(Some(Replaced { syntax, parts, errors }))
    }

    /// Puts each item back as it was that can't be written with its calls replaced.
    #[cold]
    fn leave_out(&self, tree: &Tree, items: &[NodeId], all: &mut Replaced) {
        let mut nodes: Vec<u32> = all.syntax.children_rev(all.syntax.root()).collect();
        nodes.reverse();
        let mut parts = std::mem::take(&mut all.parts).into_iter().peekable();
        for (id, node) in items.iter().zip(nodes) {
            // By itself the item's nodes are the same, from 0.
            let first = all.syntax.node(node).first;
            let own: Vec<_> = std::iter::from_fn(|| parts.next_if(|p| p.0 <= node)).map(|(at, s)| (at.saturating_sub(first), s)).collect();
            if own.is_empty() {
                continue;
            }
            match fault(self, &Syntax::of_items(tree, std::slice::from_ref(id)).splice(&own)) {
                Some(e) => all.errors.push((node, e)),
                None => all.parts.extend(own.into_iter().map(|(at, s)| (at.saturating_add(first), s))),
            }
        }
        all.errors.sort_by_key(|e| e.0);
    }

    pub(super) fn text(&self, token: &Token) -> &'a str {
        let text = match token.kind {
            // One between two elements of a repetition isn't in the template.
            Kind::Comma => return ",",
            _ => match self.sites.get(token.origin.mark) {
                None => self.source,
                Some(site) => self.macros.list[site.called as usize].rules[site.rule as usize].template.text.as_str(),
            },
        };
        text.get(token.origin.span.start as usize..token.origin.span.end as usize).unwrap_or_default()
    }

    #[cold]
    pub(super) fn error(&self, at: Origin, message: String) -> Error {
        Error { message, at: self.sites.place(at), trace: self.sites.trace(at) }
    }

    /// The outermost calls of macros, in order.
    fn calls(&self, s: &Syntax) -> Vec<Call> {
        let mut found = Vec::new();
        // The nodes of the bodies of the items, if these are items. A piece of a body has no `File`.
        let items = s.nodes.last().filter(|n| n.kind == Kind::File).map(|_| s.children_rev(s.root()));
        let mut bodies =
            items.map(|items| items.filter_map(|item| s.children_rev(item).next()).filter(|&b| s.node(b).kind == Kind::Block).peekable());
        let mut end = s.nodes.len();
        while let Some(i) = end.checked_sub(1) {
            let node = index(i);
            let n = &s.nodes[i];
            // A statement comes before the call in it, so it is seen first.
            let call = match n.kind {
                Kind::CallExpr => Some(node),
                Kind::ExprStmt => node.checked_sub(1),
                _ => None,
            };
            let called = call.and_then(|c| self.called(s, c).map(|m| (c, m)));
            match called {
                Some((call, called)) if call == node || self.macros.list[called as usize].makes == Makes::Stmts => {
                    let outside = bodies.as_mut().is_some_and(|bodies| {
                        while bodies.next_if(|&body| s.node(body).first > node).is_some() {}
                        bodies.peek().is_none_or(|&body| body < node)
                    });
                    found.push(Call { node: call, replaces: node, called, outside });
                    end = n.first as usize;
                }
                _ => end = i,
            }
        }
        found.reverse();
        found
    }

    fn called(&self, s: &Syntax, call: u32) -> Option<u32> {
        let name = callee(s, call)?;
        self.macros.by_name.get(self.text(s.token(name))).copied()
    }

    /// What a call of the program becomes in the end. A call that a template or a piece has in it is expanded where
    /// it stands in the result, so what is around it isn't copied or read again.
    fn whole(&mut self, s: &Syntax, call: Call) -> Result<Syntax, Error> {
        let mut out = Syntax::default();
        // What was made and is partly written: from each, the calls in it that are left.
        let mut open: Vec<Open> = Vec::new();
        let mut made = self.once(s, call)?;
        loop {
            let calls = self.calls(&made).into_iter();
            if open.is_empty() && calls.len() == 0 {
                return Ok(made);
            }
            open.push(Open { splice: Splice::new(&out), syntax: made, calls, current: None });
            loop {
                let Some(top) = open.last_mut() else { return Ok(out) };
                if let Some(done) = top.current.take() {
                    top.splice.past(&top.syntax, done, &out);
                }
                if let Some(call) = top.calls.next() {
                    top.splice.up_to(&top.syntax, call.replaces, &mut out);
                    top.current = Some(call.replaces);
                    made = self.once(&top.syntax, call)?;
                    break;
                }
                if let Some(top) = open.pop() {
                    top.splice.rest(&top.syntax, &mut out);
                }
            }
        }
    }

    fn spend(&mut self, tokens: usize, bytes: usize, call: Origin) -> Result<(), Error> {
        // One more, so that expanding to nothing isn't free.
        let Some(work) = self.work.checked_sub(tokens.saturating_add(1)) else {
            return Err(self.over(call, format!("{MAX_WORK} tokens")));
        };
        let Some(bytes) = self.bytes.checked_sub(bytes) else { return Err(self.over(call, format!("{MAX_BYTES} bytes"))) };
        (self.work, self.bytes) = (work, bytes);
        Ok(())
    }

    #[cold]
    fn over(&mut self, call: Origin, limit: String) -> Error {
        self.spent = true;
        self.error(call, format!("with this, the macros in one definition expand to more than {limit}"))
    }

    /// Replaces a call once. What it becomes may have calls in it.
    fn once(&mut self, s: &Syntax, call: Call) -> Result<Syntax, Error> {
        let called = &self.macros.list[call.called as usize];
        let node = *s.node(call.node);
        // The macro's name; for items, all of them.
        let at = if called.makes == Makes::Items { node.origin } else { s.token(node.start).origin };
        if called.makes == Makes::Items && node.kind != Kind::File {
            return Err(self.error(at, format!("`{}` makes items, so it can't be called in a function", called.name)));
        }
        if called.makes == Makes::Stmts && call.node == call.replaces {
            return Err(self.error(at, format!("`{}` makes statements, so its call has to be a statement, with a `;`", called.name)));
        }
        if call.outside {
            let why = format!(
                "`{}` can't be called here: what is outside a function's body has to be readable without expanding it",
                called.name
            );
            return Err(self.error(at, why));
        }
        let depth = self.sites.get(node.origin.mark).map_or(0, |s| s.depth).saturating_add(1);
        if depth > MAX_DEPTH {
            return Err(self.error(at, format!("`{}` still expands to more calls after {MAX_DEPTH} expansions", called.name)));
        }
        let key = self.cache.is_some().then(|| self.key(called, s, call.node));
        let kept = key.and_then(|k| self.cache.as_ref()?.recipes.get(&k).cloned());
        let hit = kept.is_some();
        let recipe = if let Some(recipe) = kept {
            recipe
        } else {
            let (rule, bound) = self.fit(called, s, call.node, at)?;
            let built = build((&called.rules[rule as usize], rule), called.makes, (s, call.node), &bound, self.work);
            Arc::new(built.map_err(|_| self.over(at, format!("{MAX_WORK} tokens")))?)
        };
        if let (Some(key), Some(cache)) = (key, self.cache.as_mut()) {
            if hit {
                cache.hits = cache.hits.saturating_add(1);
            } else {
                cache.misses = cache.misses.saturating_add(1);
                cache.recipes.insert(key, recipe.clone());
            }
        }
        // It holds no text yet, so its size is still to be checked before there is any.
        let out = recipe.fill(s, node.start, node.first, Mark(index(self.sites.0.len()).saturating_add(1)));
        let bytes = out.tokens.iter().map(|t| t.origin.span.end.saturating_sub(t.origin.span.start) as usize);
        self.spend(out.tokens.len(), bytes.fold(0, usize::saturating_add), at)?;
        self.sites.0.push(Site { name: called.name.clone(), called: call.called, rule: recipe.rule, call: node.origin, depth });
        Ok(out)
    }

    /// Fits the call to the first rule that takes it. If none does, the error is where the rule that got
    /// furthest stopped.
    fn fit(&self, called: &Macro, s: &Syntax, node: u32, at: Origin) -> Result<(u32, Bound), Error> {
        let mut furthest: Option<Miss> = None;
        let mut wanted: Vec<String> = Vec::new();
        let mut others = false;
        for (i, rule) in called.rules.iter().enumerate() {
            let mut m = Matcher::new(rule, s, |t| self.text(s.token(t)));
            let Err(miss) = m.node(rule.pattern.syntax.root(), node) else {
                return Ok((index(i), m.bound));
            };
            if furthest.is_none_or(|f| miss.progress > f.progress) {
                furthest = Some(miss);
                wanted.clear();
                others = false;
            }
            if furthest.is_some_and(|f| miss.progress == f.progress) {
                let want = miss.expected.map_or_else(|| "nothing more".to_string(), |e| expected(&rule.pattern, e));
                if !wanted.contains(&want) {
                    if wanted.len() < MAX_WANTED { wanted.push(want) } else { others = true }
                }
            }
        }
        let Some(miss) = furthest else { return Err(self.error(at, format!("`{}` has no rules", called.name))) };
        let more = if others { ", among others," } else { "" };
        Err(self.misfit(called, s, miss, &(wanted.join(" or ") + more)))
    }

    #[cold]
    fn misfit(&self, called: &Macro, s: &Syntax, miss: Miss, wanted: &str) -> Error {
        use super::flat::Elem;
        let short = |t: u32| format!("`{}`", self.text(s.token(t)));
        let (at, found) = match miss.found {
            Some(Elem::Token(t)) => (s.token(t).origin, short(t)),
            Some(Elem::Node(n)) => {
                let node = s.node(n);
                let one = node.end == node.start.saturating_add(1);
                (node.origin, if one { short(node.start) } else { describe(node.kind).to_string() })
            }
            None => {
                let node = s.node(miss.node);
                let mut at = node.origin;
                at.span.start = at.span.end;
                (at, "the end".to_string())
            }
        };
        self.error(at, format!("`{}` expects {wanted} here, not {found}", called.name))
    }

    /// Names what expanding a call depends on: the macro, and the call's tokens and tree.
    fn key(&self, called: &Macro, s: &Syntax, node: u32) -> [u8; 32] {
        let n = *s.node(node);
        let mut bytes = Vec::with_capacity(1024);
        bytes.extend_from_slice(&called.hash);
        bytes.extend_from_slice(&n.end.saturating_sub(n.start).to_le_bytes());
        for t in &s.tokens[n.start as usize..n.end as usize] {
            bytes.push(t.kind as u8);
            if has_text(t.kind) {
                let text = self.text(t);
                bytes.extend_from_slice(&index(text.len()).to_le_bytes());
                bytes.extend_from_slice(text.as_bytes());
            }
        }
        // A tree isn't always the one its tokens would parse to: an expansion may lack parentheses.
        for of in &s.nodes[n.first as usize..=node as usize] {
            bytes.push(of.kind as u8);
            for i in [of.start.saturating_sub(n.start), of.end.saturating_sub(n.start), of.first.saturating_sub(n.first)] {
                bytes.extend_from_slice(&i.to_le_bytes());
            }
        }
        *blake3::hash(&bytes).as_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macros::{Hole, HoleKind, RuleText};
    use crate::syntax::parse;

    /// Each part of a call's key by itself: a part left out would give one call the expansion of another.
    #[test]
    fn a_key_names_every_part_of_the_call_and_not_its_place() {
        let holes = [Hole { name: "e", kind: HoleKind::Expr }];
        let make = |template| Macro::new("m", Makes::Expr, &[RuleText { holes: &holes, pattern: "m(e)", template }]).unwrap();
        let (one, other) = (make("e"), make("[e]"));
        let macros = Macros::default();
        let text = "fn f() { let x = m(a + 1); }  m(b + 1)";
        let tree = parse(text).unwrap();
        let run = Run::new(&macros, text, None);
        let s = Syntax::of_items(&tree, &tree.items()[..1]);
        let call = index(s.nodes.iter().position(|n| n.kind == Kind::CallExpr).unwrap());
        let key = run.key(&one, &s, call);
        assert_ne!(key, run.key(&other, &s, call));
        let n = *s.node(call);
        let changed = |change: &dyn Fn(&mut Syntax)| {
            let mut s = s.clone();
            change(&mut s);
            run.key(&one, &s, call)
        };
        for t in n.start as usize..n.end as usize {
            assert_ne!(key, changed(&|s| s.tokens[t].kind = Kind::Eof), "the kind of token {t}");
        }
        for i in n.first as usize..=call as usize {
            assert_ne!(key, changed(&|s| s.nodes[i].kind = Kind::Error), "the kind of node {i}");
            assert_eq!(key, changed(&|s| s.nodes[i].origin.mark = Mark(7)));
        }
        let inner = n.first as usize;
        assert_ne!(key, changed(&|s| s.nodes[inner].start += 1));
        assert_ne!(key, changed(&|s| s.nodes[inner].end += 1));
        assert_ne!(key, changed(&|s| s.nodes[inner + 1].first -= 1));
        // `a` read from where `b` is.
        let (a, b) = (index(text.find('a').unwrap()), index(text.find('b').unwrap()));
        let name = s.tokens.iter().position(|t| t.origin.span.start == a).unwrap();
        assert_ne!(key, changed(&|s| s.tokens[name].origin.span = Span { start: b, end: b + 1 }));
        // The same tokens somewhere else, by someone else.
        assert_eq!(key, changed(&|s| s.tokens[name].origin.mark = Mark::SOURCE));
    }
}
