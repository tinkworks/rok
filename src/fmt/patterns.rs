//! The arms of a `when`: where their patterns, their conditions and their values may break.

use super::exprs::{Group, Groups, Shape};
use super::{GUARD, Kind, Layout, NodeId, OP, PUSH, WEAK};

impl Layout<'_> {
    /// What is before an arm's `->`, which breaks before a pattern's `|` and before its `if`; and its value, which goes
    /// where one after an `=` would.
    pub(super) fn arm_groups(&self, arm: NodeId, g: &mut Groups) {
        let tree = self.tree;
        let (start, _) = tree.token_range(arm);
        let mut parts = tree.children_rev(arm);
        let Some(value) = parts.next() else { return };
        let (from, end) = tree.token_range(value);
        // Up to the `->`, which stays with what is before it. An `else` has nothing to break.
        g.list.push(Group { start, end: from, shape: Shape::Chain });
        // The `{` of a block stays on the line, or, after a line that is deeper, goes on its own.
        if self.flags(from) & PUSH == 0 {
            Self::value(g, from, end);
        }
        if let Some(guard) = parts.next().filter(|&p| tree.kind(p) == Kind::Guard) {
            g.set(tree.token_range(guard).0, WEAK | GUARD);
        }
    }

    /// Patterns joined by `|`, each new line beginning with one.
    pub(super) fn pattern_group(&self, id: NodeId, g: &mut Groups) {
        let (start, end) = self.tree.token_range(id);
        for p in self.tree.children_rev(id) {
            let (first, _) = self.tree.token_range(p);
            if first > start {
                g.set(first.saturating_sub(1), OP);
            }
        }
        g.list.push(Group { start, end, shape: Shape::Patterns });
    }
}
