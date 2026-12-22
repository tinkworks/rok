//! The syntax tree: a flat array of nodes in postorder over the token array. See docs/syntax.md.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::code::{Code, Problem};
use super::{Diagnostic, Kind, Span, Tokens};

/// A node's index in its tree. Postorder: children come before their parent, and the root is last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// One node: its kind, the tokens it covers and the first node of its subtree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Node {
    pub(super) kind: Kind,
    /// First token, inclusive.
    pub(super) start: u32,
    /// Last token, exclusive.
    pub(super) end: u32,
    /// The node's subtree is `first..=self`.
    pub(super) first: u32,
}

/// The most diagnostics about code that a tree keeps, and as many about comments, so that a file that isn't rok at all can't fill the memory with them.
/// How many are shown is for whoever shows them, and is less.
pub const MAX_DIAGNOSTICS: usize = 10_000;

/// A parsed text: its tokens, its nodes and what was wrong with it.
///
/// The tree holds no text, so it can be kept and compared without the text it came from; the methods
/// that give text back take it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree {
    pub(super) tokens: Tokens,
    pub(super) nodes: Vec<Node>,
    pub(super) diagnostics: Vec<Diagnostic>,
    /// How many more there were.
    pub(super) omitted: usize,
    /// Whether a node [is unchecked](Kind::is_unchecked).
    pub(super) unchecked: bool,
}

/// A step of a walk over the tree in source order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Enter(NodeId),
    Token(usize),
    Exit(NodeId),
}

impl Tree {
    /// The `File` node, which covers every token.
    pub fn root(&self) -> NodeId {
        NodeId(u32::try_from(self.nodes.len().saturating_sub(1)).unwrap_or(0))
    }

    /// The number of nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Never true: there is always the root.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// The lexer's and the parser's errors, without those that [`Tree::errors`] adds, in the order of where they start: the first
    /// [`MAX_DIAGNOSTICS`], and [`Tree::omitted`] counts the rest. Empty only if there was none.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// How many errors there were after those in [`Tree::diagnostics`].
    pub fn omitted(&self) -> usize {
        self.omitted
    }

    /// Whether something in it isn't built yet, which may define names, or say what one means.
    pub fn has_unbuilt(&self) -> bool {
        self.unchecked || self.diagnostics.iter().any(|d| d.code == Code::NotBuilt)
    }

    /// What is wrong with the text for whoever goes on with it: [`Tree::diagnostics`], and an error for each form
    /// that is read but not checked yet. One in another has none, nor has one with a mistake in it or right behind
    /// it, for that comes first. What else isn't built in such a form is the same error, not a second one. `rok fmt`
    /// needs only the diagnostics: a form can be formatted as soon as it is read.
    pub fn errors(&self) -> Cow<'_, [Diagnostic]> {
        if !self.unchecked {
            return Cow::Borrowed(&self.diagnostics);
        }
        // The outermost ones, last first.
        let mut forms = Vec::new();
        let mut next = self.root().0;
        while let Some(n) = next.checked_sub(1) {
            let node = self.node(NodeId(n));
            // What is in an `Error` node has its error.
            let outermost = node.kind.is_unchecked() || node.kind == Kind::Error;
            if node.kind.is_unchecked() {
                forms.push(node);
            }
            next = if outermost { node.first } else { n };
        }
        let mut rest = self.diagnostics.as_slice();
        let mut out = Vec::with_capacity(rest.len().saturating_add(forms.len()));
        for form in forms.into_iter().rev() {
            let first = self.tokens.span(form.start as usize);
            let behind = self.tokens.span(form.end as usize).start;
            // What is wrong at its first word is missing before it.
            let (before, others) = rest.split_at(rest.partition_point(|d| d.span.start <= first.start));
            let (inside, after) = others.split_at(others.partition_point(|d| d.span.start <= behind));
            out.extend_from_slice(before);
            // A comment is no part of a definition, so what is wrong with one says nothing of its code.
            if inside.iter().all(|d| d.code == Code::NotBuilt || d.in_comment()) {
                out.push(Diagnostic::new(first, Problem::NotBuilt));
            }
            out.extend(inside.iter().filter(|d| d.code != Code::NotBuilt));
            rest = after;
        }
        out.extend_from_slice(rest);
        Cow::Owned(out)
    }

    /// Whether the arm `id` begins as one must: after the `{`, on a line of its own, or with `else`. The tokens of a
    /// definition say all about its tree but this.
    pub(crate) fn arm_begins(&self, text: &str, id: NodeId) -> bool {
        let t = self.node(id).start as usize;
        self.tokens.kind(t) == Kind::ElseKw
            || t.checked_sub(1).is_some_and(|p| self.tokens.kind(p) == Kind::LBrace)
            || self.tokens.breaks_line(text.as_bytes(), t)
    }

    fn node(&self, id: NodeId) -> Node {
        self.nodes.get(id.0 as usize).copied().unwrap_or(Node { kind: Kind::Error, start: 0, end: 0, first: 0 })
    }

    pub fn kind(&self, id: NodeId) -> Kind {
        self.node(id).kind
    }

    /// The tokens a node covers, `start..end`.
    pub fn token_range(&self, id: NodeId) -> (usize, usize) {
        let n = self.node(id);
        (n.start as usize, n.end as usize)
    }

    /// The bytes a node covers, from its first token to its last; trivia around it belongs to its parent.
    /// The root, which has none, covers the whole text.
    pub fn span(&self, id: NodeId) -> Span {
        if id == self.root() {
            return Span { start: 0, end: self.tokens.span(self.tokens.len().saturating_sub(1)).end };
        }
        let n = self.node(id);
        let start = self.tokens.span(n.start as usize).start;
        let end = if n.end > n.start { self.tokens.span((n.end as usize).saturating_sub(1)).end } else { start };
        Span { start, end }
    }

    /// The children of a node, last first. No allocation.
    pub fn children_rev(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let first = self.node(id).first;
        let mut next = id.0;
        std::iter::from_fn(move || {
            if next <= first {
                return None;
            }
            let child = next.saturating_sub(1);
            next = self.node(NodeId(child)).first;
            Some(NodeId(child))
        })
    }

    /// The children of a node, in source order.
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        let mut kids: Vec<NodeId> = self.children_rev(id).collect();
        kids.reverse();
        kids
    }

    /// The top-level items: the root's children.
    pub fn items(&self) -> Vec<NodeId> {
        self.children(self.root())
    }

    /// Walks the tree in source order, every token once, without recursion: a left-nested chain such
    /// as `a + b + c + …` is as deep as it is long.
    pub fn walk(&self, mut f: impl FnMut(Event)) {
        struct Frame {
            node: NodeId,
            cursor: usize,
            base: usize,
        }
        let root = self.root();
        let mut kids: Vec<NodeId> = self.children_rev(root).collect();
        let mut stack = vec![Frame { node: root, cursor: self.node(root).start as usize, base: 0 }];
        f(Event::Enter(root));
        while let Some(top) = stack.last_mut() {
            if kids.len() > top.base
                && let Some(child) = kids.pop()
            {
                let (start, end) = self.token_range(child);
                (top.cursor..start).for_each(|t| f(Event::Token(t)));
                top.cursor = end;
                f(Event::Enter(child));
                let base = kids.len();
                kids.extend(self.children_rev(child));
                stack.push(Frame { node: child, cursor: start, base });
            } else {
                let (_, end) = self.token_range(top.node);
                (top.cursor..end).for_each(|t| f(Event::Token(t)));
                f(Event::Exit(top.node));
                stack.pop();
            }
        }
    }

    /// The text again, token by token with the trivia before each, from walking the tree. `text` must be
    /// the text that was parsed.
    pub fn print(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        self.walk(|e| {
            if let Event::Token(t) = e {
                let gap = self.tokens.trivia_before(t);
                let end = self.tokens.span(t).end;
                out.push_str(text.get(gap.start as usize..end as usize).unwrap_or_default());
            }
        });
        out
    }

    /// The text of token `t`.
    pub fn token_text<'a>(&self, text: &'a str, t: usize) -> &'a str {
        let s = self.tokens.span(t);
        text.get(s.start as usize..s.end as usize).unwrap_or_default()
    }

    /// The tree as indented lines, trivia left out: for tests and for reading. Its size grows with the
    /// square of the tree's depth.
    pub fn dump(&self, text: &str) -> String {
        fn indent(out: &mut String, depth: usize) {
            out.extend(std::iter::repeat_n("  ", depth));
        }
        let mut out = String::new();
        let mut depth = 0usize;
        self.walk(|e| match e {
            Event::Enter(n) => {
                indent(&mut out, depth);
                let _ = writeln!(out, "{:?}", self.kind(n));
                depth = depth.saturating_add(1);
            }
            Event::Exit(_) => depth = depth.saturating_sub(1),
            Event::Token(t) if self.tokens.kind(t) != Kind::Eof => {
                indent(&mut out, depth);
                let _ = writeln!(out, "{:?} {:?}", self.tokens.kind(t), self.token_text(text, t));
            }
            Event::Token(_) => {}
        });
        out
    }

    /// Checks the shape every tree must have: the root covers every token, every node is a node kind,
    /// and children are in order, inside their parent and don't overlap.
    #[cfg(test)]
    pub(crate) fn check(&self) -> Result<(), String> {
        let root = self.node(self.root());
        if root.kind != Kind::File || root.start != 0 || root.end as usize != self.tokens.len() || root.first != 0 {
            return Err(format!("root {root:?} over {} tokens", self.tokens.len()));
        }
        for (i, n) in self.nodes.iter().enumerate() {
            let id = NodeId(u32::try_from(i).map_err(|e| e.to_string())?);
            if !n.kind.is_node() || n.start > n.end || n.first as usize > i {
                return Err(format!("node {i}: {n:?}"));
            }
            let mut limit = n.end;
            for c in self.children_rev(id) {
                let c = self.node(c);
                if c.end > limit || c.start < n.start {
                    return Err(format!("node {i}: child {c:?} outside {n:?} or out of order"));
                }
                limit = c.start;
            }
        }
        Ok(())
    }
}
