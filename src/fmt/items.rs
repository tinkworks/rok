//! Items, and the lines of a block, a struct, an enum or a `when`.

use super::{Kind, LINE, Layout, NEEDS_COMMA, NodeId, POP, PUSH};

/// The kinds of the root's children, which are found nowhere else.
#[inline]
pub(super) fn is_item(k: Kind) -> bool {
    matches!(k, Kind::Enum | Kind::Fn | Kind::Struct)
}

impl Layout<'_> {
    /// Marks the lines of a block, a struct's fields, an enum's cases or a `when`'s arms, tokens `start..=last`. Whether there are any.
    #[inline]
    pub(super) fn mark_block(&mut self, id: NodeId, start: usize, last: usize) -> bool {
        let tree = self.tree;
        self.mark(start, PUSH);
        self.mark(last, POP);
        let mut any = false;
        for c in tree.children_rev(id) {
            self.mark(tree.token_range(c).0, LINE);
            any = true;
            // An `if` here is a statement or the block's value, not a value inside one.
            let inner = if tree.kind(c) == Kind::ExprStmt { tree.children_rev(c).next() } else { Some(c) };
            if let Some(i) = inner.filter(|&i| tree.kind(i) == Kind::IfExpr) {
                self.set_branches(i, true);
            }
        }
        if any {
            self.mark(last, LINE);
            if matches!(tree.kind(id), Kind::CaseList | Kind::FieldList) && self.kind(last.saturating_sub(1)) != Kind::Comma {
                self.mark(last, NEEDS_COMMA);
            }
        }
        any
    }
}
