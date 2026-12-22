//! A macro from two pieces of ordinary rok, a pattern and a template, in which some names are declared to be
//! holes. It stands in for the grammar of docs/macros.md, which isn't built yet. Everything that can be wrong
//! with a macro by itself is found here, once, so that a call can only fail to fit.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::flat::{Elem, Node, Syntax, has_commas, index, is_block_like, is_stmt};
use crate::syntax::{Kind, Span, parse};

/// How deep a pattern or a template may nest: matching and building recurse on them, never on a call.
const MAX_NESTING: u32 = 256;

/// What a hole takes and stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HoleKind {
    /// Written as a name where an expression goes.
    Expr,
    /// Written as a name where a type goes.
    Type,
    /// Any name: of an item, a field, a parameter, a variable, a type.
    Name,
    /// Written `hole;` in a block.
    Stmt,
    /// Written `struct hole {}` between items.
    Item,
}

impl HoleKind {
    pub(super) fn describe(self) -> &'static str {
        match self {
            HoleKind::Expr => "an expression",
            HoleKind::Type => "a type",
            HoleKind::Name => "a name",
            HoleKind::Stmt => "a statement",
            HoleKind::Item => "an item",
        }
    }
}

/// A name in a pattern and its template that stands for a piece of the call.
#[derive(Clone, Copy, Debug)]
pub struct Hole<'a> {
    pub name: &'a str,
    pub kind: HoleKind,
}

/// Written right before an element of a list (arguments, parameters, fields, statements, items), it makes the
/// element stand for any number of such elements, none included. In a template, there is one for each that the
/// holes in it took.
pub const EACH: &str = "/*each*/";

/// One way to call a macro and what it then becomes.
#[derive(Clone, Copy, Debug)]
pub struct RuleText<'a> {
    pub holes: &'a [Hole<'a>],
    /// A call, `name(…)`, or, for a macro that makes items, the items it is given.
    pub pattern: &'a str,
    pub template: &'a str,
}

/// What a macro's templates are, and so where it can be called.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Makes {
    /// One expression, wherever a call can be.
    Expr,
    /// Statements, in place of a statement that is only the call.
    Stmts,
    /// Items, from items.
    Items,
}

/// What is wrong with a macro itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefineError {
    pub rule: usize,
    pub in_template: bool,
    /// In the pattern or the template.
    pub span: Span,
    pub message: String,
}

impl fmt::Display for DefineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let part = if self.in_template { "template" } else { "pattern" };
        write!(f, "rule {}, {part}, byte {}: {}", self.rule, self.span.start, self.message)
    }
}

impl std::error::Error for DefineError {}

#[derive(Clone, Debug)]
pub struct Macro {
    pub(super) name: Arc<str>,
    pub(super) makes: Makes,
    pub(super) rules: Vec<Rule>,
    /// Of everything the macro was made from.
    pub(super) hash: [u8; 32],
}

#[derive(Clone, Debug)]
pub(super) struct Rule {
    pub(super) holes: usize,
    pub(super) groups: usize,
    pub(super) pattern: Side,
    pub(super) template: Side,
}

/// A pattern or a template, with what to do at each node.
#[derive(Clone, Debug, Default)]
pub(super) struct Side {
    pub(super) text: String,
    pub(super) syntax: Syntax,
    pub(super) plans: Vec<Plan>,
    pub(super) elems: Vec<Elem>,
    /// For each token, the hole it is, if it is a name.
    pub(super) names: Vec<Option<u32>>,
    /// For each hole, in how many repetitions it is.
    pub(super) depths: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Plan {
    /// The whole node is a hole.
    pub(super) hole: Option<(u32, HoleKind)>,
    /// The node stands for any number of elements: which repetition of the pattern it is, and its depth.
    pub(super) group: Option<(u32, usize)>,
    /// What the node is made of, in `Side::elems`.
    pub(super) elems: (u32, u32),
    /// Which of those repeats. In a pattern at most one does.
    pub(super) repeated: Option<u32>,
    /// Nothing in it is a hole.
    pub(super) plain: bool,
}

impl Side {
    pub(super) fn plan(&self, node: u32) -> &Plan {
        &self.plans[node as usize]
    }

    pub(super) fn elems_of(&self, plan: &Plan) -> &[Elem] {
        &self.elems[plan.elems.0 as usize..plan.elems.1 as usize]
    }

    pub(super) fn slice(&self, span: Span) -> &str {
        self.text.get(span.start as usize..span.end as usize).unwrap_or_default()
    }
}

type Failure = (Span, String);

fn fail<T>(span: Span, message: impl Into<String>) -> Result<T, Failure> {
    Err((span, message.into()))
}

impl Macro {
    pub fn new(name: &str, makes: Makes, rules: &[RuleText]) -> Result<Macro, DefineError> {
        let mut made = Vec::new();
        for (i, rule) in rules.iter().enumerate() {
            let error = |in_template| move |(span, message)| DefineError { rule: i, in_template, span, message };
            let mut holes = Holes::new(rule.holes).map_err(error(false))?;
            let pattern_makes = if makes == Makes::Items { Makes::Items } else { Makes::Expr };
            let pattern = side(rule.pattern, pattern_makes, &mut holes, false).map_err(error(false))?;
            if makes != Makes::Items {
                let is_call = callee(&pattern.syntax, pattern.syntax.root()).map(|t| pattern.slice(pattern.syntax.token(t).origin.span));
                if is_call != Some(name) {
                    let span = Span { start: 0, end: index(rule.pattern.len()) };
                    return Err(error(false)((span, format!("the pattern has to be a call, `{name}(…)`"))));
                }
            }
            holes.all_used().map_err(error(false))?;
            let template = side(rule.template, makes, &mut holes, true).map_err(error(true))?;
            made.push(Rule { holes: rule.holes.len(), groups: holes.groups, pattern, template });
        }
        Ok(Macro { name: name.into(), makes, rules: made, hash: hash(name, makes, rules) })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Every text goes in with its length, so no two macros give the same bytes.
fn hash(name: &str, makes: Makes, rules: &[RuleText]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    let mut text = |s: &str| {
        h.update(&index(s.len()).to_le_bytes());
        h.update(s.as_bytes());
    };
    text(name);
    text(&format!("{makes:?} {}", rules.len()));
    for rule in rules {
        text(rule.pattern);
        text(rule.template);
        text(&rule.holes.len().to_string());
        for hole in rule.holes {
            text(hole.name);
            text(&format!("{:?}", hole.kind));
        }
    }
    *h.finalize().as_bytes()
}

/// If `node` is a call of a plain name, the name's token.
pub(super) fn callee(s: &Syntax, node: u32) -> Option<u32> {
    let call = s.node(node);
    if call.kind != Kind::CallExpr {
        return None;
    }
    // The argument list is the node before the call. If it starts right after one token, that is the callee.
    let args = s.node(node.checked_sub(1)?);
    let name = s.node(call.first);
    (args.start == call.start.saturating_add(1) && name.kind == Kind::NameExpr).then_some(call.start)
}

/// The holes of a rule while its two sides are read.
struct Holes<'a> {
    list: &'a [Hole<'a>],
    by_name: HashMap<&'a str, u32>,
    /// For each hole the pattern has: the repetitions it is in, outermost first.
    paths: Vec<Option<Vec<u32>>>,
    groups: usize,
}

impl<'a> Holes<'a> {
    fn new(holes: &'a [Hole<'a>]) -> Result<Self, Failure> {
        let mut by_name = HashMap::new();
        for (i, hole) in holes.iter().enumerate() {
            if by_name.insert(hole.name, index(i)).is_some() {
                return fail(Span::default(), format!("two holes are named `{}`", hole.name));
            }
        }
        Ok(Holes { list: holes, by_name, paths: vec![None; holes.len()], groups: 0 })
    }

    fn all_used(&self) -> Result<(), Failure> {
        match self.paths.iter().position(Option::is_none) {
            Some(i) => fail(Span::default(), format!("the pattern doesn't have the hole `{}`", self.list[i].name)),
            None => Ok(()),
        }
    }
}

struct Planner<'h, 'a> {
    side: Side,
    holes: &'h mut Holes<'a>,
    in_template: bool,
    /// The repetitions around the current node.
    path: Vec<u32>,
    /// How many elements were marked as repeated.
    each: usize,
}

fn side(text: &str, makes: Makes, holes: &mut Holes, in_template: bool) -> Result<Side, Failure> {
    let (text, syntax) = read(text, makes)?;
    let mut depth = vec![0u32; syntax.nodes.len()];
    for i in (0..index(syntax.nodes.len())).rev() {
        let below = depth[i as usize].saturating_add(1);
        if below > MAX_NESTING {
            return fail(syntax.node(i).origin.span, format!("a macro may nest {MAX_NESTING} levels deep"));
        }
        for c in syntax.children_rev(i) {
            depth[c as usize] = below;
        }
    }
    let side = Side {
        text,
        plans: vec![Plan::default(); syntax.nodes.len()],
        elems: Vec::new(),
        names: vec![None; syntax.tokens.len()],
        depths: Vec::new(),
        syntax,
    };
    let root = side.syntax.root();
    let mut p = Planner { side, holes, in_template, path: Vec::new(), each: 0 };
    p.node(root)?;
    if p.side.text.matches(EACH).count() != p.each {
        let at = index(p.side.text.find(EACH).unwrap_or(0));
        let span = Span { start: at, end: at.saturating_add(index(EACH.len())) };
        return fail(span, format!("every `{EACH}` goes right before an element of a list"));
    }
    p.side.depths = p.holes.paths.iter().map(|path| path.as_ref().map_or(0, Vec::len)).collect();
    if in_template && makes == Makes::Items {
        p.item_names_come_from_the_call(root)?;
    }
    Ok(p.side)
}

/// Parses a side by itself: an expression as a `let`'s value, statements as a function's body.
fn read(text: &str, makes: Makes) -> Result<(String, Syntax), Failure> {
    let (before, after) = match makes {
        Makes::Expr => ("fn f() { let x = ", "\n; }"),
        Makes::Stmts => ("fn f() {", "\n}"),
        Makes::Items => ("", ""),
    };
    let shift = index(before.len());
    let whole = Span { start: 0, end: index(text.len()) };
    let Ok(tree) = parse(&format!("{before}{text}{after}")) else { return fail(whole, "too large") };
    if let Some(d) = tree.diagnostics().first() {
        let clamp = |at: u32| at.saturating_sub(shift).min(whole.end);
        return fail(Span { start: clamp(d.span.start), end: clamp(d.span.end) }, d.message);
    }
    let items = tree.items();
    if makes == Makes::Items {
        return Ok((text.to_string(), Syntax::of_items(&tree, &items)));
    }
    // A text such as `} fn g() {` would leave the function it was put in.
    let block = items.first().and_then(|&f| tree.children_rev(f).next()).filter(|_| items.len() == 1);
    let Some(block) = block else { return fail(whole, "more than one piece of syntax") };
    let statements = tree.children(block);
    if makes == Makes::Expr {
        let value = statements.first().filter(|&&s| statements.len() == 1 && tree.kind(s) == Kind::LetStmt);
        let Some(value) = value.and_then(|&s| tree.children_rev(s).next()) else {
            return fail(whole, "expected one expression");
        };
        return Ok((text.to_string(), Syntax::of(&tree, &[value], shift)));
    }
    match statements.last().map(|&s| tree.kind(s)) {
        // `if c { … }` at the end of a block is its value; a template means the statement. It is one if another
        // comes after it, which is then taken out again.
        Some(k) if is_block_like(k) => {
            let (_, mut s) = read(&format!("{text}\nlet x;"), makes)?;
            let (block, close) = (s.nodes.pop(), s.tokens.pop());
            s.nodes.pop();
            s.tokens.truncate(s.tokens.len().saturating_sub(3));
            s.tokens.extend(close);
            s.nodes.extend(block.map(|b| Node { end: index(s.tokens.len()), ..b }));
            Ok((text.to_string(), s))
        }
        Some(k) if !is_stmt(k) => fail(whole, "the last statement needs a `;`"),
        _ => Ok((text.to_string(), Syntax::of(&tree, &[block], shift))),
    }
}

impl Planner<'_, '_> {
    fn span(&self, node: u32) -> Span {
        self.side.syntax.node(node).origin.span
    }

    /// The hole named by a token.
    fn hole_at(&self, token: u32) -> Option<u32> {
        let t = self.side.syntax.token(token);
        if t.kind != Kind::Ident {
            return None;
        }
        self.holes.by_name.get(self.side.slice(t.origin.span)).copied()
    }

    /// The hole that a whole node is, by how each kind is written.
    fn whole(&self, node: u32) -> Option<(u32, HoleKind)> {
        let n = self.side.syntax.node(node);
        let len = n.end.saturating_sub(n.start);
        let (token, kind) = match n.kind {
            Kind::NameExpr => (n.start, HoleKind::Expr),
            Kind::NameType => (n.start, HoleKind::Type),
            Kind::ExprStmt if len == 2 => (n.start, HoleKind::Stmt),
            Kind::Struct if len == 4 => (n.start.saturating_add(1), HoleKind::Item),
            _ => return None,
        };
        let hole = self.hole_at(token)?;
        (self.holes.list[hole as usize].kind == kind).then_some((hole, kind))
    }

    /// Whether an element of a list has `EACH` before it.
    fn repeats(&self, node: u32) -> bool {
        let start = self.side.syntax.node(node).start;
        let before = start.checked_sub(1).map_or(0, |t| self.side.syntax.token(t).origin.span.end);
        self.side.slice(Span { start: before, end: self.span(node).start }).contains(EACH)
    }

    fn node(&mut self, node: u32) -> Result<(), Failure> {
        if let Some((hole, kind)) = self.whole(node) {
            self.side.plans[node as usize].hole = Some((hole, kind));
            return self.take(hole, self.span(node));
        }
        let mut elems = Vec::new();
        self.side.syntax.elems(node, &mut elems);
        let from = index(self.side.elems.len());
        self.side.elems.extend_from_slice(&elems);
        let mut plan = Plan { elems: (from, index(self.side.elems.len())), plain: true, ..Plan::default() };
        let kind = self.side.syntax.node(node).kind;
        for (i, &elem) in elems.iter().enumerate() {
            match elem {
                Elem::Token(t) => {
                    let Some(hole) = self.hole_at(t) else { continue };
                    let span = self.side.syntax.token(t).origin.span;
                    let Hole { name, kind, .. } = self.holes.list[hole as usize];
                    if kind != HoleKind::Name {
                        return fail(span, format!("`{name}` is {}, which can't stand here", kind.describe()));
                    }
                    self.side.names[t as usize] = Some(hole);
                    self.take(hole, span)?;
                    plan.plain = false;
                }
                Elem::Node(child) => {
                    let child_kind = self.side.syntax.node(child).kind;
                    let in_list = has_commas(kind) || kind == Kind::File || (kind == Kind::Block && is_stmt(child_kind));
                    if !in_list || !self.repeats(child) {
                        self.node(child)?;
                    } else {
                        self.each = self.each.saturating_add(1);
                        let group = self.group(child)?;
                        if plan.repeated.replace(index(i)).is_some() && !self.in_template {
                            return fail(self.span(child), "a list can have one repeated element: where would the first end?");
                        }
                        self.path.push(group);
                        self.node(child)?;
                        self.path.pop();
                        self.side.plans[child as usize].group = Some((group, self.path.len()));
                    }
                    let below = self.side.plan(child);
                    plan.plain &= below.plain && below.group.is_none();
                }
            }
        }
        self.side.plans[node as usize] = plan;
        Ok(())
    }

    /// Which repetition a repeated element is: a new one in a pattern, and in a template the pattern's that the
    /// holes in the element are in.
    fn group(&mut self, node: u32) -> Result<u32, Failure> {
        if !self.in_template {
            let new = index(self.holes.groups);
            self.holes.groups = self.holes.groups.saturating_add(1);
            return Ok(new);
        }
        let mut found: Option<(u32, u32)> = None;
        let n = self.side.syntax.node(node);
        for hole in (n.start..n.end).filter_map(|t| self.hole_at(t)) {
            let path = self.holes.paths[hole as usize].as_deref().unwrap_or_default();
            // One of an outer repetition is the same for every element here.
            let Some(&group) = path.get(self.path.len()) else { continue };
            match found {
                Some((other, g)) if g != group => {
                    let (a, b) = (self.holes.list[other as usize].name, self.holes.list[hole as usize].name);
                    return fail(self.span(node), format!("`{a}` and `{b}` repeat separately in the pattern, so not together here"));
                }
                _ => found = Some((hole, group)),
            }
        }
        found.map_or_else(|| fail(self.span(node), "no hole in this repeats, so how often is it?"), |(_, g)| Ok(g))
    }

    /// Notes a use of a hole, inside the repetitions of `path`.
    fn take(&mut self, hole: u32, span: Span) -> Result<(), Failure> {
        let name = self.holes.list[hole as usize].name;
        let path = &mut self.holes.paths[hole as usize];
        if !self.in_template {
            if path.replace(self.path.clone()).is_some() {
                return fail(span, format!("`{name}` is twice in the pattern"));
            }
        } else if path.as_ref().is_some_and(|p| !self.path.starts_with(p)) {
            return fail(span, format!("`{name}` repeats, so it has to be in an element with `{EACH}` for its repetition"));
        }
        Ok(())
    }

    /// An item is seen by other code, so its name is one the caller wrote: which names a call defines is then
    /// known from the call alone.
    fn item_names_come_from_the_call(&self, root: u32) -> Result<(), Failure> {
        let items: Vec<u32> = self.side.syntax.children_rev(root).collect();
        for &item in items.iter().rev() {
            let name = self.side.syntax.node(item).start.saturating_add(1);
            if self.side.plan(item).hole.is_none() && self.side.names[name as usize].is_none() {
                let span = self.side.syntax.token(name).origin.span;
                return fail(span, "an item's name has to come from the call");
            }
        }
        Ok(())
    }
}
