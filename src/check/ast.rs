//! A definition's tree with its text, as the checker reads it: nodes, tokens and names, never an offset.

use super::code::{Part, Place};
use crate::syntax::{self, Kind, NodeId, Span, Tree};

/// What is written where a name would be, to give none. It can only follow `let`.
pub(super) const NO_NAME: &str = "_";

#[derive(Clone, Copy)]
pub(crate) struct Ast<'a> {
    pub(super) tree: &'a Tree,
    pub(super) text: &'a str,
}

/// Up to three children, in source order: no node whose children have different meanings has more.
#[derive(Clone, Copy)]
pub(super) struct Kids {
    nodes: [NodeId; 3],
    len: usize,
}

impl Kids {
    pub(super) fn get(&self, i: usize) -> Option<NodeId> {
        self.nodes.get(..self.len).and_then(|k| k.get(i)).copied()
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }
}

pub(super) fn is_type(kind: Kind) -> bool {
    matches!(kind, Kind::NameType | Kind::ArrayType | Kind::SliceType | Kind::RefType)
}

impl<'a> Ast<'a> {
    pub(crate) fn new(tree: &'a Tree, text: &'a str) -> Self {
        Ast { tree, text }
    }

    /// The syntax errors that a definition's form shows: the parser's, those in tokens, and one for a form that nothing
    /// checks yet, so that no definition with one passes for right. One in a comment
    /// is left out, as the comment is, or a result would change with something that it doesn't read. The
    /// file's parse has them all, and whoever builds refuses a file with any.
    pub(crate) fn errors(self) -> impl Iterator<Item = syntax::Diagnostic> {
        let errors = self.tree.errors();
        (0..errors.len()).filter_map(move |i| errors.get(i).copied()).filter(move |d| self.in_code(d))
    }

    /// Whether `rok fmt` would format the definition: nothing is wrong with it but, at most, a comment.
    pub(crate) fn is_formattable(self) -> bool {
        !self.tree.diagnostics().iter().any(|d| self.in_code(d))
    }

    /// Whether an error is about a token, and not about a comment before one.
    fn in_code(self, d: &syntax::Diagnostic) -> bool {
        let tokens = self.tree.tokens();
        // The first token that ends after the error starts: around it, or after the comment that it is in.
        let (mut from, mut to) = (0, tokens.len());
        while from < to {
            let at = usize::midpoint(from, to);
            if tokens.span(at).end <= d.span.start { from = at + 1 } else { to = at }
        }
        // What is missing at the end of the text is at its last token, which is empty.
        from == tokens.len() || tokens.span(from).start <= d.span.start
    }

    pub(super) fn kind(self, node: NodeId) -> Kind {
        self.tree.kind(node)
    }

    /// The last three children of a node, if there are more, as only a tree with errors has.
    pub(super) fn kids(self, node: NodeId) -> Kids {
        let mut kids = Kids { nodes: [NodeId(0); 3], len: 0 };
        for n in self.tree.children_rev(node).take(3) {
            kids.nodes[kids.len] = n;
            kids.len += 1;
        }
        kids.nodes[..kids.len].reverse();
        kids
    }

    pub(super) fn first_token(self, node: NodeId) -> usize {
        self.tree.token_range(node).0
    }

    pub(super) fn token(self, t: usize) -> Kind {
        self.tree.tokens().kind(t)
    }

    pub(super) fn token_text(self, t: usize) -> &'a str {
        self.tree.token_text(self.text, t)
    }

    /// Some of the text.
    pub(super) fn text_at(self, at: Span) -> &'a str {
        self.text.get(at.start as usize..at.end as usize).unwrap_or_default()
    }

    /// The item, the only one in a definition's text.
    pub(super) fn item(self) -> Option<NodeId> {
        self.tree.children_rev(self.tree.root()).last()
    }

    /// A child of the item: `ParamList`, `RetType`, `Block` or `FieldList`.
    pub(super) fn part(self, kind: Kind) -> Option<NodeId> {
        self.tree.children_rev(self.item()?).find(|&n| self.kind(n) == kind)
    }

    /// A function's body, and the first node of it: what is between the header and that is a contract, or tokens
    /// that the parser couldn't place, and nothing in the body depends on it (docs/contracts.md).
    pub(super) fn body(self) -> Option<(u32, NodeId)> {
        let mut parts = self.tree.children_rev(self.item()?);
        let body = parts.find(|&n| self.kind(n) == Kind::Block)?;
        Some((parts.next().map_or(0, |n| n.0 + 1), body))
    }

    /// Whether a condition of the contract has this name. A parameter that only a condition reads is used:
    /// without it, or with another name, the condition would be wrong.
    pub(super) fn in_contract(self, name: Option<&str>) -> bool {
        let clauses = self.item().into_iter().flat_map(|i| self.tree.children_rev(i));
        let mut clauses = clauses.filter(|&n| matches!(self.kind(n), Kind::Requires | Kind::Ensures));
        clauses.any(|c| {
            let (start, end) = self.tree.token_range(c);
            (start + 1..end).any(|t| self.token(t) == Kind::Ident && Some(self.token_text(t)) == name)
        })
    }

    /// The parameters or fields in the item's list of them, in order: the only nodes of that kind before it.
    pub(super) fn members(self, list: Kind, member: Kind) -> impl Iterator<Item = NodeId> {
        let end = self.part(list).map_or(0, |n| n.0);
        (0..end).map(NodeId).filter(move |&n| self.kind(n) == member)
    }

    /// The token of the name that a node defines or uses.
    fn name_token(self, node: NodeId) -> Option<usize> {
        let (start, end) = self.tree.token_range(node);
        let after_mut = |t: usize| if self.token(t) == Kind::MutKw { t + 1 } else { t };
        let t = match self.kind(node) {
            Kind::Fn | Kind::Struct => start + 1,
            Kind::Param => after_mut(start),
            Kind::LetStmt => after_mut(start + 1),
            Kind::FieldExpr => end.checked_sub(1)?,
            _ => start,
        };
        (t < end && matches!(self.token(t), Kind::Ident | Kind::Int)).then_some(t)
    }

    pub(crate) fn name(self, node: NodeId) -> Option<&'a str> {
        self.name_token(node).map(|t| self.token_text(t))
    }

    /// Whether a parameter or `let` is `mut`.
    pub(super) fn is_mut(self, node: NodeId) -> bool {
        let start = self.first_token(node);
        self.token(start) == Kind::MutKw || (self.token(start) == Kind::LetKw && self.token(start + 1) == Kind::MutKw)
    }

    /// The operator between an operator's first operand and the second.
    pub(super) fn operator(self, first: NodeId) -> usize {
        self.tree.token_range(first).1
    }

    /// The tokens a place means, `start..end`; the whole node if it has no such part.
    pub(super) fn tokens(self, place: Place) -> (usize, usize) {
        let whole = self.tree.token_range(place.node);
        let one = match place.part {
            Part::Whole => None,
            Part::Name => self.name_token(place.node),
            Part::Before => return (whole.0, whole.0),
            Part::Binding => {
                return self.name_token(place.node).map_or(whole, |t| (t - usize::from(self.is_mut(place.node)), t + 1));
            }
            Part::End => whole.1.checked_sub(1).filter(|&t| t >= whole.0),
            Part::Item => {
                let item = self.item().unwrap_or(self.tree.root());
                return self.name_token(item).map_or(self.tree.token_range(item), |t| (t, t + 1));
            }
        };
        one.map_or(whole, |t| (t, t + 1))
    }

    /// A place as it is written.
    pub(crate) fn source(self, place: Place) -> &'a str {
        self.text_at(self.span(place))
    }

    /// Where a place is in the definition's text.
    pub(crate) fn span(self, place: Place) -> Span {
        let (start, end) = self.tokens(place);
        let tokens = self.tree.tokens();
        let from = tokens.span(start).start;
        Span { start: from, end: if end > start { tokens.span(end - 1).end } else { from } }
    }
}
