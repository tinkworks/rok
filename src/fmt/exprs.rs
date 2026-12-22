//! What a line may be broken into, from the nodes: groups and the places where each may break.

use super::{CLOSE, CLOSE_COMMA, DOT, ELEM, Kind, LINE, Layout, NodeId, OP, OPEN, POP, PREFIX, PUSH, RHS, SHORT_LITERAL, SHORT_NAME, WEAK};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    /// The value after `=` or an arm's `->`: on that line or the next.
    Rhs,
    List {
        fill: bool,
    },
    /// Operators of one precedence, a chain of `.`, `[x; n]` or a whole `if`: the lines after the first
    /// break are one level deeper.
    Chain,
    /// Patterns joined by `|`: as many on a line as fit, and the lines after the first one level deeper.
    Patterns,
    /// A block of an `if` used as a value; broken when the `if` is.
    Branch,
}

/// What a line that isn't printed as it is may be broken into: the tokens `start..end`.
#[derive(Clone, Copy)]
pub(super) struct Group {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) shape: Shape,
}

/// The groups of one item, outer before inner where they start at the same token, and its breaks.
#[derive(Default)]
pub(super) struct Groups {
    /// The item's tokens.
    pub(super) from: usize,
    pub(super) to: usize,
    pub(super) list: Vec<Group>,
    /// The first group not opened yet.
    pub(super) next: usize,
    pub(super) breaks: Vec<u8>,
}

impl Groups {
    pub(super) fn mark(&self, t: usize) -> u8 {
        t.checked_sub(self.from).and_then(|i| self.breaks.get(i)).copied().unwrap_or(0)
    }

    pub(super) fn set(&mut self, t: usize, b: u8) {
        if let Some(x) = t.checked_sub(self.from).and_then(|i| self.breaks.get_mut(i)) {
            *x = b;
        }
    }
}

/// How the binary operators bind, as in the parser; 0 is assignment.
pub(super) fn level(k: Kind) -> u8 {
    match k {
        Kind::PipePipe => 1,
        Kind::AmpAmp => 2,
        Kind::EqEq | Kind::Neq | Kind::Lt | Kind::Le | Kind::Gt | Kind::Ge => 3,
        Kind::Pipe => 4,
        Kind::Caret => 5,
        Kind::Amp => 6,
        Kind::Shl | Kind::Shr => 7,
        Kind::Plus | Kind::Minus => 8,
        Kind::Star | Kind::Slash | Kind::Percent => 9,
        _ => 0,
    }
}

impl Layout<'_> {
    /// The two blocks of an `if` with an `else` that isn't an `else if`, last first.
    pub(super) fn branches(&self, id: NodeId) -> Option<[NodeId; 2]> {
        let mut kids = self.tree.children_rev(id);
        let (b, a, _condition) = (kids.next()?, kids.next()?, kids.next()?);
        (self.tree.kind(a) == Kind::Block && self.tree.kind(b) == Kind::Block).then_some([b, a])
    }

    /// Whether an `if` may be on one line if it is a value: each block is one expression, not another
    /// `if`, and there is no other block in it on lines of its own.
    pub(super) fn is_short_if(&self, id: NodeId, start: usize, blocks: &[usize]) -> bool {
        let Some([b, a]) = self.branches(id) else { return false };
        let one = |b: NodeId| {
            let mut kids = self.tree.children_rev(b);
            let first = kids.next().map(|k| self.tree.kind(k));
            let statement = matches!(first, None | Some(Kind::LetStmt | Kind::ExprStmt | Kind::EmptyStmt | Kind::IfExpr));
            !statement && kids.next().is_none()
        };
        let [.., x, y] = blocks else { return false };
        let ends = |b: NodeId| self.tree.token_range(b).1.saturating_sub(1);
        let others = blocks.iter().rev().nth(2).is_some_and(|&b| b > start);
        !others && *x == ends(a) && *y == ends(b) && one(a) && one(b)
    }

    /// Puts what is in the two blocks of an `if` on lines of their own, or takes that back.
    pub(super) fn set_branches(&mut self, id: NodeId, lines: bool) {
        for b in self.branches(id).into_iter().flatten() {
            let (start, end) = self.tree.token_range(b);
            let Some(child) = self.tree.children_rev(b).last() else { continue };
            for (t, flags) in [(start, PUSH), (self.tree.token_range(child).0, LINE), (end.saturating_sub(1), POP | LINE)] {
                if let Some(l) = self.lay.get_mut(t.wrapping_sub(self.tokens.start)) {
                    *l = if lines { *l | flags } else { *l & !flags };
                }
            }
        }
    }

    /// The groups and breaks of the item `id`.
    pub(super) fn groups(&self, id: NodeId) -> Groups {
        let tree = self.tree;
        let (from, to) = tree.token_range(id);
        let mut g = Groups { from, to, list: Vec::new(), next: 0, breaks: vec![0; to.saturating_sub(from)] };
        // The item's nodes are those from its leftmost leaf to itself.
        let mut first = id;
        while let Some(c) = tree.children_rev(first).last() {
            first = c;
        }
        let lowest = first.0;
        // The chain each node is the end of so far, its operator's level (100 for `.`) and first break.
        let mut chains: Vec<Option<(usize, u8, usize)>> = vec![None; id.0.saturating_sub(lowest).saturating_add(1) as usize];
        let at = |n: NodeId| n.0.saturating_sub(lowest) as usize;
        for n in (lowest..=id.0).map(NodeId) {
            let kind = tree.kind(n);
            let (start, end) = tree.token_range(n);
            match kind {
                Kind::ParamList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr | Kind::PartList | Kind::PatList => {
                    self.list_group(n, kind, &mut g);
                }
                Kind::Arm => self.arm_groups(n, &mut g),
                Kind::OrPat => self.pattern_group(n, &mut g),
                Kind::BinExpr => {
                    let Some(left) = tree.children_rev(n).last() else { continue };
                    let op = tree.token_range(left).1;
                    let level = level(self.kind(op));
                    if level == 0 {
                        Self::value(&mut g, op.saturating_add(1), end);
                        continue;
                    }
                    g.set(op, OP);
                    let chain = chains.get(at(left)).copied().flatten().filter(|c| c.1 == level).map_or(g.list.len(), |c| c.0);
                    Self::extend(&mut g, chain, start, end);
                    if let Some(c) = chains.get_mut(at(n)) {
                        *c = Some((chain, level, op));
                    }
                }
                Kind::FieldExpr | Kind::CallExpr | Kind::IndexExpr => {
                    let Some(left) = tree.children_rev(n).last() else { continue };
                    let mut chain = chains.get(at(left)).copied().flatten().filter(|c| c.1 == 100);
                    if kind == Kind::FieldExpr {
                        let dot = tree.token_range(left).1;
                        if let Some((_, _, first)) = chain {
                            g.set(first, DOT);
                            g.set(dot, DOT);
                        } else {
                            g.set(dot, WEAK);
                            chain = Some((g.list.len(), 100, dot));
                        }
                    }
                    if let Some((c, ..)) = chain {
                        Self::extend(&mut g, c, start, end);
                    }
                    if let Some(c) = chains.get_mut(at(n)) {
                        *c = chain;
                    }
                }
                Kind::ArrayRepeatExpr | Kind::ArrayType => {
                    if let Some(length) = tree.children_rev(n).next() {
                        g.set(tree.token_range(length).0, WEAK);
                    }
                    g.list.push(Group { start, end, shape: Shape::Chain });
                }
                Kind::LetStmt | Kind::LetCond | Kind::FieldInit => {
                    if let Some(value) = tree.children_rev(n).next() {
                        let v = tree.token_range(value).0;
                        if kind == Kind::FieldInit || self.kind(v.saturating_sub(1)) == Kind::Eq {
                            Self::value(&mut g, v, tree.token_range(value).1);
                        }
                    }
                }
                Kind::IfExpr => {
                    let Some(branches) = self.branches(n) else { continue };
                    if branches.iter().any(|&b| {
                        let (s, e) = tree.token_range(b);
                        self.flags(s) & PUSH != 0 || e.saturating_sub(s) < 3
                    }) {
                        continue;
                    }
                    g.list.push(Group { start, end, shape: Shape::Chain });
                    for b in branches {
                        let (start, end) = tree.token_range(b);
                        g.set(start, OPEN);
                        // One expression: it starts after the `{`.
                        g.set(start.saturating_add(1), ELEM);
                        g.set(end.saturating_sub(1), CLOSE);
                        g.list.push(Group { start, end, shape: Shape::Branch });
                    }
                }
                _ => {}
            }
        }
        g.list.sort_by_key(|x| (x.start, std::cmp::Reverse(x.end), x.shape != Shape::Rhs));
        g
    }

    pub(super) fn value(g: &mut Groups, start: usize, end: usize) {
        g.set(start, RHS);
        g.list.push(Group { start, end, shape: Shape::Rhs });
    }

    /// Makes chain `i` end at `end`, or begins it.
    fn extend(g: &mut Groups, i: usize, start: usize, end: usize) {
        match g.list.get_mut(i) {
            Some(c) => c.end = end,
            None => g.list.push(Group { start, end, shape: Shape::Chain }),
        }
    }

    fn list_group(&self, n: NodeId, kind: Kind, g: &mut Groups) {
        let tree = self.tree;
        let (start, end) = tree.token_range(n);
        let open = if kind == Kind::StructExpr { start.saturating_add(1) } else { start };
        let close = end.saturating_sub(1);
        if close <= open.saturating_add(1) {
            return;
        }
        let mut fill = matches!(kind, Kind::ArgList | Kind::ArrayExpr | Kind::PatList);
        for c in tree.children_rev(n) {
            let (s, e) = tree.token_range(c);
            g.set(s, ELEM);
            fill = fill && self.is_short(s, e);
        }
        g.set(close, if self.kind(close.saturating_sub(1)) == Kind::Comma { CLOSE } else { CLOSE_COMMA });
        g.list.push(Group { start: open, end, shape: Shape::List { fill } });
    }

    /// Whether an element, tokens `s..e`, is a literal or a name, perhaps after prefix operators, of at
    /// most `SHORT_LITERAL` or `SHORT_NAME` columns, with no comment in it.
    fn is_short(&self, s: usize, e: usize) -> bool {
        let last = e.saturating_sub(1);
        let widest = match self.kind(last) {
            Kind::Ident => SHORT_NAME,
            Kind::Int | Kind::Float | Kind::Str | Kind::TrueKw | Kind::FalseKw | Kind::NoneKw => SHORT_LITERAL,
            _ => return false,
        };
        e.saturating_sub(s) <= widest
            && (s..last).all(|t| {
                self.flags(t) & PREFIX != 0 || (self.kind(t) == Kind::MutKw && t > s && self.flags(t.saturating_sub(1)) & PREFIX != 0)
            })
            && self.element_width(s, e) <= widest
            && !(s..last).any(|t| self.has_comment(t.saturating_add(1)))
    }

    pub(super) fn element_width(&self, s: usize, e: usize) -> usize {
        (s..e).fold(0, |w, t| w.saturating_add(self.token_len(t)).saturating_add(usize::from(t > s && self.space(t))))
    }
}
