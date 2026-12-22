//! Does a call fit a pattern, and what is in each hole. Both are trees, and a list has at most one repeated
//! element, so there is one way to fit and nothing is tried twice.

use super::define::{HoleKind, Rule, Side};
use super::flat::{Elem, Syntax, has_text, is_block_like, is_expr, is_item, is_stmt, is_type};
use crate::syntax::Kind;

/// What a call has in a rule's holes.
#[derive(Debug, Default)]
pub(super) struct Bound {
    /// For each hole what it holds, once per element of the repetition it is in.
    pub(super) holes: Vec<Vec<Elem>>,
    /// For each repetition, the first of its elements in each element of the repetition around it.
    pub(super) starts: Vec<Vec<u32>>,
    pub(super) counts: Vec<u32>,
}

/// Where a call stops fitting: at `found`, or at the end of the node if there is nothing.
#[derive(Clone, Copy, Debug)]
pub(super) struct Miss {
    pub(super) expected: Option<Elem>,
    pub(super) found: Option<Elem>,
    pub(super) node: u32,
    /// The token of the call it happened at. The rule that got furthest is the one that was meant.
    pub(super) progress: u32,
}

pub(super) struct Matcher<'a, F> {
    pub(super) pattern: &'a Side,
    pub(super) call: &'a Syntax,
    /// The text of a token of the call.
    pub(super) text: F,
    pub(super) bound: Bound,
    /// Elements of the call's nodes being compared, innermost last.
    elems: Vec<Elem>,
}

/// The piece fits the hole.
pub(super) fn accepts(hole: HoleKind, kind: Kind) -> bool {
    match hole {
        HoleKind::Expr => is_expr(kind),
        HoleKind::Type => is_type(kind),
        HoleKind::Name => kind == Kind::Ident,
        // An `if` at the end of a block is its value to the parser, and a statement to who wrote it.
        HoleKind::Stmt => is_stmt(kind) || is_block_like(kind),
        HoleKind::Item => is_item(kind),
    }
}

impl<'a, 't, F: Fn(u32) -> &'t str> Matcher<'a, F> {
    pub(super) fn new(rule: &'a Rule, call: &'a Syntax, text: F) -> Self {
        let bound = Bound { holes: vec![Vec::new(); rule.holes], starts: vec![Vec::new(); rule.groups], counts: vec![0; rule.groups] };
        Matcher { pattern: &rule.pattern, call, text, bound, elems: Vec::new() }
    }

    /// Fits the node `call` to the node `pattern`.
    pub(super) fn node(&mut self, pattern: u32, call: u32) -> Result<(), Miss> {
        let side = self.pattern;
        let plan = side.plan(pattern);
        let kind = self.call.node(call).kind;
        if let Some((hole, takes)) = plan.hole {
            if !accepts(takes, kind) {
                return Err(self.miss(Some(Elem::Node(pattern)), Some(Elem::Node(call)), call));
            }
            self.bound.holes[hole as usize].push(Elem::Node(call));
            return Ok(());
        }
        if side.syntax.node(pattern).kind != kind {
            return Err(self.miss(Some(Elem::Node(pattern)), Some(Elem::Node(call)), call));
        }
        let base = self.elems.len();
        self.call.elems(call, &mut self.elems);
        let result = self.list(side.elems_of(plan), plan.repeated, call, base);
        self.elems.truncate(base);
        result
    }

    /// Fits a node's elements, `self.elems[base..]`, to the pattern's.
    fn list(&mut self, pattern: &[Elem], repeated: Option<u32>, call: u32, base: usize) -> Result<(), Miss> {
        let len = self.elems.len().saturating_sub(base);
        let mut at = 0usize;
        for (i, &p) in pattern.iter().enumerate() {
            let (Elem::Node(element), true) = (p, repeated.is_some_and(|r| r as usize == i)) else {
                self.one(p, base.saturating_add(at), len > at, call)?;
                at = at.saturating_add(1);
                continue;
            };
            // It takes what the elements after it leave.
            let after = pattern.len().saturating_sub(i).saturating_sub(1);
            let count = len.saturating_sub(at).saturating_sub(after);
            if let Some((group, _)) = self.pattern.plan(element).group {
                let group = group as usize;
                let start = self.bound.counts[group];
                self.bound.starts[group].push(start);
                self.bound.counts[group] = start.saturating_add(super::flat::index(count));
            }
            for _ in 0..count {
                self.one(p, base.saturating_add(at), true, call)?;
                at = at.saturating_add(1);
            }
        }
        match self.elems.get(base.saturating_add(at)).copied().filter(|_| at < len) {
            Some(extra) => Err(self.miss(None, Some(extra), call)),
            None => Ok(()),
        }
    }

    fn one(&mut self, pattern: Elem, at: usize, exists: bool, call: u32) -> Result<(), Miss> {
        let found = self.elems.get(at).copied().filter(|_| exists);
        match (pattern, found) {
            (Elem::Node(p), Some(Elem::Node(c))) => return self.node(p, c),
            (Elem::Token(p), Some(Elem::Token(c))) => {
                let kind = self.call.token(c).kind;
                if let Some(hole) = self.pattern.names[p as usize] {
                    if kind == Kind::Ident {
                        self.bound.holes[hole as usize].push(Elem::Token(c));
                        return Ok(());
                    }
                } else {
                    let token = self.pattern.syntax.token(p);
                    if token.kind == kind && (!has_text(kind) || self.pattern.slice(token.origin.span) == (self.text)(c)) {
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
        Err(self.miss(Some(pattern), found, call))
    }

    #[cold]
    fn miss(&self, expected: Option<Elem>, found: Option<Elem>, node: u32) -> Miss {
        let progress = match found {
            Some(Elem::Token(t)) => t,
            Some(Elem::Node(n)) => self.call.node(n).start,
            None => self.call.node(node).end,
        };
        Miss { expected, found, node, progress }
    }
}

/// What a pattern wants at one of its elements, for a message.
pub(super) fn expected(side: &Side, elem: Elem) -> String {
    match elem {
        Elem::Token(t) if side.names[t as usize].is_some() => HoleKind::Name.describe().to_string(),
        Elem::Token(t) => format!("`{}`", side.slice(side.syntax.token(t).origin.span)),
        Elem::Node(n) => {
            let node = side.syntax.node(n);
            match side.plan(n).hole {
                Some((_, kind)) => kind.describe().to_string(),
                None if node.end == node.start.saturating_add(1) => expected(side, Elem::Token(node.start)),
                None => describe(node.kind).to_string(),
            }
        }
    }
}

pub(super) fn describe(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "items",
        Kind::Fn => "a function",
        Kind::ParamList => "parameters",
        Kind::Param => "a parameter",
        Kind::RetType => "a return type",
        Kind::Requires => "a `requires` clause",
        Kind::Ensures => "an `ensures` clause",
        Kind::Struct => "a struct",
        Kind::FieldList => "fields",
        Kind::FieldDef => "a field",
        Kind::NameType => "a type's name",
        Kind::ArrayType => "an array type",
        Kind::SliceType => "a slice type",
        Kind::RefType => "a reference type",
        Kind::Block => "a block",
        Kind::LetStmt => "a `let`",
        Kind::ExprStmt => "an expression with `;`",
        Kind::EmptyStmt => "an empty statement",
        Kind::Literal => "a literal",
        Kind::NameExpr => "a name",
        Kind::ParenExpr => "an expression in parentheses",
        Kind::ArrayExpr | Kind::ArrayRepeatExpr => "an array",
        Kind::StructExpr => "a struct literal",
        Kind::FieldInit => "a field's value",
        Kind::CallExpr => "a call",
        Kind::ArgList => "arguments",
        Kind::IndexExpr => "an index",
        Kind::FieldExpr => "a field access",
        Kind::PrefixExpr | Kind::BinExpr => "an operator",
        Kind::RefExpr => "a reference",
        Kind::IfExpr => "an `if`",
        Kind::WhileExpr => "a `while`",
        Kind::LoopExpr => "a `loop`",
        Kind::BreakExpr => "a `break`",
        Kind::ContinueExpr => "a `continue`",
        Kind::ReturnExpr => "a `return`",
        _ => "something else",
    }
}
