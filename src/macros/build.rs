//! A template filled in. The result says which pieces of the call go where and not where the call is, so it is
//! the same for every call of the same text, and can be kept.

use super::define::{HoleKind, Makes, Rule, Side};
use super::flat::{Elem, Mark, Node, Origin, Syntax, Token, has_commas, index, is_stmt};
use super::matching::Bound;
use crate::syntax::{Kind, Span};

/// In a recipe, what the template wrote. Anything else is `Mark::SOURCE`, and its span's start is the index of
/// a token or node of the call.
const TEMPLATE: Mark = Mark(1);

/// One application of a macro, before it is put in its place.
#[derive(Clone, Debug)]
pub struct Recipe {
    pub(super) rule: u32,
    syntax: Syntax,
}

/// The expansion would have more tokens than it may.
#[derive(Debug)]
pub(super) struct TooBig;

struct Builder<'a> {
    template: &'a Side,
    call: &'a Syntax,
    /// The call's first token and node: a recipe counts from them.
    base: (u32, u32),
    bound: &'a Bound,
    /// The current element of each repetition around, outermost first.
    at: Vec<u32>,
    limit: usize,
    out: Syntax,
}

/// The `i`th token or node of the call.
fn from_call(i: u32) -> Origin {
    Origin { mark: Mark::SOURCE, span: Span { start: i, end: i } }
}

fn from_template(origin: Origin) -> Origin {
    Origin { mark: TEMPLATE, span: origin.span }
}

/// Fills in the template of rule `rule.1`, of at most `limit` tokens, for the node `call.1` of `call.0`.
pub(super) fn build(rule: (&Rule, u32), makes: Makes, call: (&Syntax, u32), bound: &Bound, limit: usize) -> Result<Recipe, TooBig> {
    let ((Rule { template, .. }, rule), (call, node)) = (rule, call);
    let base = (call.node(node).start, call.node(node).first);
    let out = Syntax { tokens: Vec::with_capacity(template.syntax.tokens.len()), nodes: Vec::with_capacity(template.syntax.nodes.len()) };
    let mut b = Builder { template, call, base, bound, at: Vec::new(), limit, out };
    let root = template.syntax.root();
    b.node(root)?;
    let mut syntax = b.out;
    if makes == Makes::Stmts {
        // Only what is between the braces.
        syntax.nodes.pop();
        syntax.tokens.pop();
        syntax.tokens.remove(0);
        for n in &mut syntax.nodes {
            n.start = n.start.saturating_sub(1);
            n.end = n.end.saturating_sub(1);
        }
    }
    Ok(Recipe { rule, syntax })
}

impl Builder<'_> {
    fn check(&self) -> Result<(), TooBig> {
        if self.out.tokens.len() > self.limit { Err(TooBig) } else { Ok(()) }
    }

    /// What a hole holds here.
    fn held(&self, hole: u32) -> Option<Elem> {
        let all = self.bound.holes.get(hole as usize)?;
        // Holes of an outer repetition were filled once for each of its elements.
        let depth = self.template.depths.get(hole as usize)?;
        let at = depth.checked_sub(1).map_or(0, |d| self.at.get(d).copied().unwrap_or(0));
        all.get(at as usize).copied()
    }

    fn token(&mut self, t: u32) {
        let held = self.template.names[t as usize].and_then(|h| self.held(h));
        let token = *self.template.syntax.token(t);
        self.out.tokens.push(match held {
            Some(Elem::Token(c)) => Token { kind: self.call.token(c).kind, origin: from_call(c.saturating_sub(self.base.0)) },
            _ => Token { kind: token.kind, origin: from_template(token.origin) },
        });
    }

    /// Copies a node of `from` whole. `of_token` and `of_node` say where a token and a node are from.
    fn copy(&mut self, from: &Syntax, node: u32, of_token: impl Fn(u32, Origin) -> Origin, of_node: impl Fn(u32, Origin) -> Origin) {
        let n = *from.node(node);
        let (token, first) = (index(self.out.tokens.len()), index(self.out.nodes.len()));
        self.out.tokens.extend((n.start..n.end).map(|t| {
            let of = from.token(t);
            Token { kind: of.kind, origin: of_token(t, of.origin) }
        }));
        self.out.nodes.extend((n.first..=node).map(|i| {
            let of = from.node(i);
            Node {
                kind: of.kind,
                origin: of_node(i, of.origin),
                start: of.start.saturating_sub(n.start).saturating_add(token),
                end: of.end.saturating_sub(n.start).saturating_add(token),
                first: of.first.saturating_sub(n.first).saturating_add(first),
            }
        }));
    }

    fn node(&mut self, node: u32) -> Result<(), TooBig> {
        self.check()?;
        let side = self.template;
        let plan = side.plan(node);
        if let Some((hole, takes)) = plan.hole {
            if let Some(Elem::Node(c)) = self.held(hole) {
                let (token, node) = self.base;
                let (start, first) = (index(self.out.tokens.len()), index(self.out.nodes.len()));
                self.copy(self.call, c, |t, _| from_call(t.saturating_sub(token)), |i, _| from_call(i.saturating_sub(node)));
                // An `if` that ended its block, and so was the block's value to the parser, is a statement here.
                if takes == HoleKind::Stmt && !is_stmt(self.call.node(c).kind) {
                    let origin = from_call(c.saturating_sub(node));
                    self.out.nodes.push(Node { kind: Kind::ExprStmt, origin, start, end: index(self.out.tokens.len()), first });
                }
            }
            return self.check();
        }
        if plan.plain {
            self.copy(&side.syntax, node, |_, o| from_template(o), |_, o| from_template(o));
            return Ok(());
        }
        let n = side.syntax.node(node);
        let (start, first) = (index(self.out.tokens.len()), index(self.out.nodes.len()));
        let commas = has_commas(n.kind);
        let mut elements = 0u32;
        for &elem in side.elems_of(plan) {
            let child = match elem {
                Elem::Token(t) => {
                    self.token(t);
                    continue;
                }
                Elem::Node(child) => child,
            };
            let (instances, repeats) = match side.plan(child).group {
                Some((group, depth)) => (self.instances(group, depth), true),
                None => (0..1, false),
            };
            for i in instances {
                if commas && elements > 0 {
                    let origin = from_template(side.syntax.node(child).origin);
                    self.out.tokens.push(Token { kind: Kind::Comma, origin });
                }
                elements = elements.saturating_add(1);
                if repeats {
                    self.at.push(i);
                }
                self.node(child)?;
                if repeats {
                    self.at.pop();
                }
            }
        }
        self.out.nodes.push(Node { kind: n.kind, origin: from_template(n.origin), start, end: index(self.out.tokens.len()), first });
        Ok(())
    }

    /// The elements of a repetition that are in the current element of the one around it.
    fn instances(&self, group: u32, depth: usize) -> std::ops::Range<u32> {
        let group = group as usize;
        let outer = depth.checked_sub(1).map_or(0, |d| self.at.get(d).copied().unwrap_or(0)) as usize;
        let starts = &self.bound.starts[group];
        let start = starts.get(outer).copied().unwrap_or(0);
        start..starts.get(outer.saturating_add(1)).copied().unwrap_or(self.bound.counts[group])
    }
}

impl Recipe {
    /// The recipe with the pieces of `call`, whose first token and node are `token` and `node`, and with the
    /// template's marked `mark`.
    pub(super) fn fill(&self, call: &Syntax, token: u32, node: u32, mark: Mark) -> Syntax {
        let mut out = self.syntax.clone();
        for t in &mut out.tokens {
            if t.origin.mark == TEMPLATE {
                t.origin.mark = mark;
            } else {
                *t = *call.token(t.origin.span.start.saturating_add(token));
            }
        }
        for n in &mut out.nodes {
            if n.origin.mark == TEMPLATE {
                n.origin.mark = mark;
            } else {
                n.origin = call.node(n.origin.span.start.saturating_add(node)).origin;
            }
        }
        out
    }
}
