//! Calls replaced by what they stand for, outermost first, until there are none.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::build::{Recipe, build};
use super::define::{Macro, Makes, callee};
use super::finish::{Expanded, finish};
use super::flat::{Mark, Origin, Syntax, Token, index};
use super::matching::{Matcher, Miss, describe, expected};
use crate::syntax::{Kind, NodeId, Span, Tree};

/// How many expansions deep a call may be that a template wrote.
pub const MAX_DEPTH: u32 = 128;

/// How many tokens expanding one call of the program may write, those replaced again later included. It
/// bounds the time, the memory and the size of the result.
pub const MAX_WORK: usize = 1 << 20;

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
    /// are no calls. A call that
    /// can't be expanded stays as it is, with an error in [`Expanded::errors`].
    pub fn expand(&self, tree: &Tree, text: &str, items: &[NodeId], cache: Option<&mut Cache>) -> Result<Option<Expanded>, Error> {
        let mut run = Run::new(self, text, cache);
        let Some((syntax, errors)) = run.replaced(tree, items)? else { return Ok(None) };
        finish(&run, &syntax, errors).map(Some)
    }

    /// Only the first half of [`Macros::expand`], for the benchmark: how many tokens the items have with their
    /// calls replaced, before names and parentheses are looked at and a text is made.
    #[doc(hidden)]
    pub fn replace(&self, tree: &Tree, text: &str, items: &[NodeId], cache: Option<&mut Cache>) -> Result<usize, Error> {
        let replaced = Run::new(self, text, cache).replaced(tree, items)?;
        Ok(replaced.map_or(0, |(s, _)| s.tokens.len()))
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
                let out = run.whole(&syntax, Call { node: root, replaces: root, called })?;
                finish(&run, &out, Vec::new())
            }
            Some(_) => Err(run.error(origin, format!("`{name}` doesn't make items"))),
            None => Err(run.error(origin, format!("there is no macro `{name}`"))),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Call {
    node: u32,
    /// The node that what it makes goes in place of: the call, or the statement that is only the call.
    replaces: u32,
    called: u32,
}

pub(super) struct Run<'a> {
    macros: &'a Macros,
    source: &'a str,
    pub(super) sites: Sites,
    cache: Option<&'a mut Cache>,
    /// How many tokens the current call of the program may still write.
    work: usize,
}

impl<'a> Run<'a> {
    fn new(macros: &'a Macros, source: &'a str, cache: Option<&'a mut Cache>) -> Self {
        Run { macros, source, sites: Sites::default(), cache, work: 0 }
    }

    /// The items, if they parsed without an error: a pattern says nothing about a tree with holes in it.
    fn items(&self, tree: &Tree, items: &[NodeId]) -> Result<Syntax, Error> {
        let (Some(&first), Some(&last)) = (items.first(), items.last()) else {
            return Err(self.error(Origin::default(), "no items to expand".to_string()));
        };
        let from = tree.span(first).start;
        // Something missing at an item's end is reported at the token after it.
        let to = tree.tokens().span(tree.token_range(last).1).start;
        match tree.diagnostics().iter().find(|d| d.span.start >= from && d.span.start <= to) {
            Some(d) => Err(self.error(Origin { mark: Mark::SOURCE, span: d.span }, d.message.to_string())),
            None => Ok(Syntax::of_items(tree, items)),
        }
    }

    /// Some items with their calls replaced, and why some weren't. `None` if there is no call.
    fn replaced(&mut self, tree: &Tree, items: &[NodeId]) -> Result<Option<(Syntax, Vec<Error>)>, Error> {
        let syntax = self.items(tree, items)?;
        let calls = self.calls(&syntax);
        if calls.is_empty() {
            return Ok(None);
        }
        let mut parts = Vec::with_capacity(calls.len());
        let mut errors = Vec::new();
        for call in calls {
            match self.whole(&syntax, call) {
                Ok(part) => parts.push((call.replaces, part)),
                Err(e) => errors.push(e),
            }
        }
        Ok(Some((syntax.splice(&parts), errors)))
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
                    found.push(Call { node: call, replaces: node, called });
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

    /// What a call of the program becomes in the end.
    fn whole(&mut self, s: &Syntax, call: Call) -> Result<Syntax, Error> {
        self.work = MAX_WORK;
        let mut out = self.once(s, call)?;
        loop {
            let calls = self.calls(&out);
            if calls.is_empty() {
                return Ok(out);
            }
            let first = out.node(calls[0].node).origin;
            let mut parts = Vec::with_capacity(calls.len());
            for call in calls {
                parts.push((call.replaces, self.once(&out, call)?));
            }
            out = out.splice(&parts);
            self.spend(out.tokens.len(), first)?;
        }
    }

    fn spend(&mut self, tokens: usize, call: Origin) -> Result<(), Error> {
        // One more, so that expanding to nothing isn't free.
        match self.work.checked_sub(tokens.saturating_add(1)) {
            Some(left) => {
                self.work = left;
                Ok(())
            }
            None => Err(self.error(call, format!("this expands to more than {MAX_WORK} tokens"))),
        }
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
        let depth = self.sites.get(node.origin.mark).map_or(0, |s| s.depth).saturating_add(1);
        if depth > MAX_DEPTH {
            return Err(self.error(at, format!("`{}` still expands to more calls after {MAX_DEPTH} expansions", called.name)));
        }
        let key = self.cache.is_some().then(|| self.key(called, s, call.node));
        let kept = key.and_then(|k| self.cache.as_ref()?.recipes.get(&k).cloned());
        let hit = kept.is_some();
        let recipe = match kept {
            Some(recipe) => recipe,
            None => Arc::new(self.recipe(called, s, call.node, at)?),
        };
        if let (Some(key), Some(cache)) = (key, self.cache.as_mut()) {
            if hit {
                cache.hits = cache.hits.saturating_add(1);
            } else {
                cache.misses = cache.misses.saturating_add(1);
                cache.recipes.insert(key, recipe.clone());
            }
        }
        self.spend(recipe.len(), at)?;
        self.sites.0.push(Site { name: called.name.clone(), called: call.called, rule: recipe.rule, call: node.origin, depth });
        Ok(recipe.fill(s, node.start, node.first, Mark(index(self.sites.0.len()))))
    }

    /// Fits the call to the first rule that takes it. If none does, the error is where the rule that got
    /// furthest stopped.
    fn recipe(&self, called: &Macro, s: &Syntax, node: u32, at: Origin) -> Result<Recipe, Error> {
        let mut furthest: Option<Miss> = None;
        let mut wanted: Vec<String> = Vec::new();
        for (i, rule) in called.rules.iter().enumerate() {
            let mut m = Matcher::new(rule, s, |t| self.text(s.token(t)));
            let Err(miss) = m.node(rule.pattern.syntax.root(), node) else {
                return build((rule, index(i)), called.makes, (s, node), &m.bound, self.work)
                    .map_err(|_| self.error(at, format!("this expands to more than {MAX_WORK} tokens")));
            };
            if furthest.is_none_or(|f| miss.progress > f.progress) {
                furthest = Some(miss);
                wanted.clear();
            }
            if furthest.is_some_and(|f| miss.progress == f.progress) {
                let want = miss.expected.map_or_else(|| "nothing more".to_string(), |e| expected(&rule.pattern, e));
                if !wanted.contains(&want) {
                    wanted.push(want);
                }
            }
        }
        let Some(miss) = furthest else { return Err(self.error(at, format!("`{}` has no rules", called.name))) };
        Err(self.misfit(called, s, miss, &wanted.join(" or ")))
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
            if matches!(t.kind, Kind::Ident | Kind::Int | Kind::Float | Kind::Str) {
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
