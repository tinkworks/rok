//! The tree macros work on: tokens and nodes in flat arrays in postorder, as in `syntax::Tree`, but each
//! with where it was written. A run of nodes with no root, such as three statements, is one too.

use crate::syntax::{Kind, NodeId, Span, Tree};

/// Who wrote a piece of syntax: 0 is the program's text, `k` the `k`th expansion, from its template. Two names
/// are the same local variable only if their marks are the same too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mark(pub u32);

impl Mark {
    pub const SOURCE: Mark = Mark(0);
}

/// Where a token or node was written: a span in the text of whoever wrote it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Origin {
    pub mark: Mark,
    pub span: Span,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token {
    pub(super) kind: Kind,
    pub(super) origin: Origin,
}

/// As `syntax`'s node: it covers the tokens `start..end`, and its subtree is `first..=itself`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Node {
    pub(super) kind: Kind,
    pub(super) origin: Origin,
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) first: u32,
}

/// What a node is made of, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Elem {
    Token(u32),
    Node(u32),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Syntax {
    pub(super) tokens: Vec<Token>,
    pub(super) nodes: Vec<Node>,
}

/// Array lengths fit: a text is under 4 GiB, and an expansion is far smaller (`MAX_WORK`).
pub(super) fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// A token whose text isn't known from its kind. A kind of literal that is new is one too.
pub(super) fn has_text(kind: Kind) -> bool {
    (Kind::Ident..Kind::BreakKw).contains(&kind)
}

/// The lists whose elements are separated by commas.
pub(super) fn has_commas(kind: Kind) -> bool {
    matches!(kind, Kind::ParamList | Kind::FieldList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr)
}

pub(super) fn is_expr(kind: Kind) -> bool {
    kind == Kind::Block || (kind >= Kind::Literal && kind <= Kind::ReturnExpr && !matches!(kind, Kind::FieldInit | Kind::ArgList))
}

pub(super) fn is_type(kind: Kind) -> bool {
    matches!(kind, Kind::NameType | Kind::ArrayType | Kind::SliceType | Kind::RefType)
}

pub(super) fn is_stmt(kind: Kind) -> bool {
    matches!(kind, Kind::LetStmt | Kind::ExprStmt | Kind::EmptyStmt)
}

pub(super) fn is_item(kind: Kind) -> bool {
    matches!(kind, Kind::Fn | Kind::Struct)
}

/// An expression that ends its statement at its `}`.
pub(super) fn is_block_like(kind: Kind) -> bool {
    matches!(kind, Kind::IfExpr | Kind::WhileExpr | Kind::LoopExpr | Kind::Block)
}

impl Syntax {
    /// Copies nodes that follow each other in `tree`, with their spans moved back by `shift`. `Eof` is left out.
    pub(super) fn of(tree: &Tree, roots: &[NodeId], shift: u32) -> Syntax {
        let (Some(&head), Some(&last)) = (roots.first(), roots.last()) else { return Syntax::default() };
        let mut low = head;
        while let Some(child) = tree.children_rev(low).last() {
            low = child;
        }
        let moved =
            |s: Span| Origin { mark: Mark::SOURCE, span: Span { start: s.start.saturating_sub(shift), end: s.end.saturating_sub(shift) } };
        let from = tree.token_range(head).0;
        let mut to = tree.token_range(last).1;
        if to > from && tree.tokens().kind(to.saturating_sub(1)) == Kind::Eof {
            to = to.saturating_sub(1);
        }
        let tokens = (from..to).map(|t| Token { kind: tree.tokens().kind(t), origin: moved(tree.tokens().span(t)) }).collect();
        let mut nodes: Vec<Node> = Vec::with_capacity((last.0.saturating_sub(low.0) as usize).saturating_add(2));
        for id in low.0..=last.0 {
            let node = NodeId(id);
            let (start, end) = tree.token_range(node);
            let own = id.saturating_sub(low.0);
            let first = tree.children_rev(node).last().map_or(own, |c| nodes[c.0.saturating_sub(low.0) as usize].first);
            let place = |t: usize| index(t.min(to).saturating_sub(from));
            nodes.push(Node { kind: tree.kind(node), origin: moved(tree.span(node)), start: place(start), end: place(end), first });
        }
        Syntax { tokens, nodes }
    }

    /// Items of a file, under a `File` node of their own.
    pub(super) fn of_items(tree: &Tree, items: &[NodeId]) -> Syntax {
        let mut s = Syntax::of(tree, items, 0);
        let span = match (items.first(), items.last()) {
            (Some(&a), Some(&b)) => Span { start: tree.span(a).start, end: tree.span(b).end },
            _ => Span::default(),
        };
        let end = index(s.tokens.len());
        s.nodes.push(Node { kind: Kind::File, origin: Origin { mark: Mark::SOURCE, span }, start: 0, end, first: 0 });
        s
    }

    pub(super) fn node(&self, i: u32) -> &Node {
        &self.nodes[i as usize]
    }

    pub(super) fn token(&self, i: u32) -> &Token {
        &self.tokens[i as usize]
    }

    pub(super) fn root(&self) -> u32 {
        index(self.nodes.len().saturating_sub(1))
    }

    /// The children of a node, last first.
    pub(super) fn children_rev(&self, node: u32) -> impl Iterator<Item = u32> + '_ {
        let first = self.node(node).first;
        let mut next = node;
        std::iter::from_fn(move || {
            let child = next.checked_sub(1).filter(|_| next > first)?;
            next = self.node(child).first;
            Some(child)
        })
    }

    /// Adds what a node is made of to `out`, in order. The commas of a list aren't part of it.
    pub(super) fn elems(&self, node: u32, out: &mut Vec<Elem>) {
        let from = out.len();
        let n = self.node(node);
        let skip = has_commas(n.kind);
        let mut end = n.end;
        let tokens = |start: u32, end: u32, out: &mut Vec<Elem>| {
            let kept = (start..end).rev().filter(|&t| !(skip && self.token(t).kind == Kind::Comma));
            out.extend(kept.map(Elem::Token));
        };
        for child in self.children_rev(node) {
            let c = self.node(child);
            tokens(c.end, end, out);
            out.push(Elem::Node(child));
            end = c.start;
        }
        tokens(n.start, end, out);
        out[from..].reverse();
    }

    /// The same syntax with some nodes, in order and none inside another, replaced each by the syntax beside it.
    pub(super) fn splice(&self, parts: &[(u32, Syntax)]) -> Syntax {
        let added = |f: fn(&Syntax) -> usize| parts.iter().map(|(_, s)| f(s)).fold(0, usize::saturating_add);
        let mut out = Syntax {
            tokens: Vec::with_capacity(self.tokens.len().saturating_add(added(|s| s.tokens.len()))),
            nodes: Vec::with_capacity(self.nodes.len().saturating_add(added(|s| s.nodes.len()))),
        };
        let mut splice = Splice::new(&out);
        for (at, part) in parts {
            splice.up_to(self, *at, &mut out);
            out.append(part);
            splice.past(self, *at, &out);
        }
        splice.rest(self, &mut out);
        out
    }

    fn append(&mut self, part: &Syntax) {
        let (token, node) = (index(self.tokens.len()), index(self.nodes.len()));
        self.tokens.extend_from_slice(&part.tokens);
        self.nodes.extend(part.nodes.iter().map(|n| Node {
            start: n.start.saturating_add(token),
            end: n.end.saturating_add(token),
            first: n.first.saturating_add(node),
            ..*n
        }));
    }
}

/// A copy of some syntax to the end of another, with nodes left out for others to be put there.
pub(super) struct Splice {
    /// At the start and after each node left out: what was at token `.0` and node `.1` is at `.2` and `.3`.
    moves: Vec<(u32, u32, u32, u32)>,
    /// The first token and node that aren't copied yet.
    token: u32,
    node: u32,
}

impl Splice {
    pub(super) fn new(out: &Syntax) -> Splice {
        Splice { moves: vec![(0, 0, index(out.tokens.len()), index(out.nodes.len()))], token: 0, node: 0 }
    }

    /// Copies what is before the node `at`. What goes in its place is then to be added to `out`.
    pub(super) fn up_to(&mut self, from: &Syntax, at: u32, out: &mut Syntax) {
        let n = *from.node(at);
        self.copy(from, n.start as usize, n.first as usize, out);
    }

    /// Goes on after the node `at`: what goes in its place is now the end of `out`.
    pub(super) fn past(&mut self, from: &Syntax, at: u32, out: &Syntax) {
        (self.token, self.node) = (from.node(at).end, at.saturating_add(1));
        self.moves.push((self.token, self.node, index(out.tokens.len()), index(out.nodes.len())));
    }

    pub(super) fn rest(mut self, from: &Syntax, out: &mut Syntax) {
        self.copy(from, from.tokens.len(), from.nodes.len(), out);
    }

    fn copy(&mut self, from: &Syntax, token: usize, node: usize, out: &mut Syntax) {
        out.tokens.extend_from_slice(&from.tokens[self.token as usize..token]);
        let Some(&last) = self.moves.last() else { return };
        for n in &from.nodes[self.node as usize..node] {
            // A node that begins before the last one left out begins where an earlier move put it.
            let at = if n.first >= last.1 { last } else { self.moves[self.moves.partition_point(|m| m.1 <= n.first).saturating_sub(1)] };
            out.nodes.push(Node {
                start: at.2.saturating_add(n.start.saturating_sub(at.0)),
                end: last.2.saturating_add(n.end.saturating_sub(last.0)),
                first: at.3.saturating_add(n.first.saturating_sub(at.1)),
                ..*n
            });
        }
    }
}
