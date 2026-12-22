//! From an expansion to ordinary rok: a text that parses to the tree the macros made, in which every name
//! means what it meant where it was written.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::expand::{Error, Place, Run, Sites, Step};
use super::flat::{Mark, Origin, Syntax, index, is_block_like};
use crate::fmt;
use crate::syntax::{Kind, NodeId, Tree, parse};

/// Items with their macros expanded.
#[derive(Debug)]
pub struct Expanded {
    /// The items as a file of their own.
    pub text: String,
    /// Of `text`. It has no diagnostics.
    pub tree: Tree,
    /// The calls that are still there, because they couldn't be expanded.
    pub errors: Vec<Error>,
    tokens: Vec<Origin>,
    nodes: Vec<Origin>,
    sites: Sites,
}

impl Expanded {
    fn origin(&self, node: NodeId) -> Origin {
        self.nodes.get(node.0 as usize).copied().unwrap_or_default()
    }

    /// Where a node was written: in the program, or in a macro's template.
    pub fn node_place(&self, node: NodeId) -> Place {
        self.sites.place(self.origin(node))
    }

    /// Where a token was written.
    pub fn token_place(&self, token: usize) -> Place {
        self.sites.place(self.tokens.get(token).copied().unwrap_or_default())
    }

    /// The calls that led to a node, from the one whose template wrote it to one in the program. Empty for what
    /// the program wrote itself.
    pub fn node_trace(&self, node: NodeId) -> Vec<Step> {
        self.sites.trace(self.origin(node))
    }

    /// The same, laid out by `rok fmt`, to be read. The nodes have the same ids; commas come and go.
    pub fn formatted(self) -> Result<Expanded, fmt::Error> {
        let text = fmt::format_tree(&self.tree, &self.text)?;
        let tree = parse(&text).map_err(|_| fmt::Error::TooLarge)?;
        let old = self.tree.tokens();
        let mut from = 0;
        let mut last = Origin::default();
        let tokens = (0..tree.tokens().len())
            .map(|t| {
                let comma = tree.tokens().kind(t) == Kind::Comma;
                if !comma && old.kind(from) == Kind::Comma {
                    // Left out in this layout.
                    from = from.saturating_add(1);
                }
                // One that is new has the place of what it comes after.
                if comma == (old.kind(from) == Kind::Comma) {
                    last = self.tokens.get(from).copied().unwrap_or_default();
                    from = from.saturating_add(1);
                }
                last
            })
            .collect();
        Ok(Expanded { text, tree, tokens, ..self })
    }
}

pub(super) fn finish(run: &Run, s: &Syntax) -> Result<Expanded, Error> {
    let (Out { text, tokens, nodes }, tree) = written(run, s)?;
    let nodes = nodes.iter().map(|n| n.origin).collect();
    Ok(Expanded { text, tree, errors: Vec::new(), tokens, nodes, sites: run.sites.clone() })
}

/// What is wrong with an expansion, if [`finish`] refuses it.
pub(super) fn fault(run: &Run, s: &Syntax) -> Option<Error> {
    written(run, s).err()
}

fn written(run: &Run, s: &Syntax) -> Result<(Out, Tree), Error> {
    let mut names = HashMap::new();
    let mut items: Vec<u32> = s.children_rev(s.root()).collect();
    items.reverse();
    for item in items {
        rename(run, s, item, &mut names)?;
    }
    let mut w = Writer { run, s, names: &names, out: Out::default() };
    w.write()?;
    let out = w.out;
    let Out { text, tokens, nodes } = &out;
    let whole = s.node(s.root()).origin;
    let tree = parse(text).map_err(|e| run.error(whole, e.to_string()))?;
    if let Some(d) = tree.diagnostics().first() {
        let at = (0..tree.tokens().len()).find(|&t| tree.tokens().span(t) == d.span);
        let at = at.and_then(|t| tokens.get(t).copied()).unwrap_or(whole);
        return Err(run.error(at, format!("this expands to something that isn't rok: {}", d.message)));
    }
    let same = tree.len() == nodes.len()
        && tree.tokens().len() == tokens.len()
        && nodes.iter().enumerate().all(|(i, n)| {
            let id = NodeId(index(i));
            tree.kind(id) == n.kind && tree.token_range(id) == (n.start as usize, n.end as usize)
        });
    if !same {
        return Err(run.error(whole, "a fault in the macro engine: the expansion reads back as another tree".to_string()));
    }
    Ok((out, tree))
}

// Names.

/// How the names of an item are used.
#[derive(Default)]
struct Uses<'a> {
    seen: HashMap<&'a str, Seen>,
    /// The tokens that are local variables.
    locals: Vec<(u32, (&'a str, Mark))>,
}

#[derive(Default)]
struct Seen {
    marks: Writers,
    params: Writers,
    /// Uses of the name for something that isn't a local variable.
    outer: Writers,
}

fn uses<'a>(run: &Run<'a>, s: &Syntax, item: u32) -> Uses<'a> {
    let base = s.node(item).first;
    let mut opens = vec![0u32; item.saturating_sub(base).saturating_add(1) as usize];
    for i in base..=item {
        if matches!(s.node(i).kind, Kind::Block | Kind::Fn) {
            let first = &mut opens[s.node(i).first.saturating_sub(base) as usize];
            *first = first.saturating_add(1);
        }
    }
    // In postorder a `let` comes after its value and before the statements that see it, and a block after all
    // that is in it.
    let mut scopes: Vec<usize> = Vec::new();
    let mut declared: Vec<(&str, Mark)> = Vec::new();
    let mut visible: HashMap<(&str, Mark), u32> = HashMap::new();
    let mut uses = Uses::default();
    for i in base..=item {
        scopes.extend((0..opens[i.saturating_sub(base) as usize]).map(|_| declared.len()));
        let n = s.node(i);
        let after_mut = |t: u32| if s.token(t).kind == Kind::MutKw { t.saturating_add(1) } else { t };
        let (token, is_new) = match n.kind {
            Kind::Block | Kind::Fn => {
                for name in declared.drain(scopes.pop().unwrap_or(0)..) {
                    if let Some(count) = visible.get_mut(&name) {
                        *count = count.saturating_sub(1);
                    }
                }
                continue;
            }
            Kind::NameExpr => (n.start, false),
            Kind::FieldInit if n.end == n.start.saturating_add(1) => (n.start, false),
            Kind::LetStmt => (after_mut(n.start.saturating_add(1)), true),
            Kind::Param => (after_mut(n.start), true),
            _ => continue,
        };
        let name = (run.text(s.token(token)), s.token(token).origin.mark);
        if name.0 == "_" {
            // `let _ = …` makes no variable.
            continue;
        }
        if is_new {
            declared.push(name);
            let count = visible.entry(name).or_default();
            *count = count.saturating_add(1);
        }
        let local = visible.get(&name).is_some_and(|&c| c > 0);
        let entry = uses.seen.entry(name.0).or_default();
        entry.marks.add(name.1, token);
        if n.kind == Kind::Param {
            entry.params.add(name.1, token);
        }
        if local {
            uses.locals.push((token, name));
        } else {
            entry.outer.add(name.1, token);
        }
    }
    uses
}

/// Finds the local variables of an item that would be taken for another of the same name, and gives them new
/// names, in `names` by their tokens.
///
/// A variable is its text and its mark. If a text is used with one mark only, nothing can clash. Otherwise the
/// variables a template declared are renamed, and the program's own only if a template uses the name for
/// something outside, such as a function: that name has to stay.
///
/// A parameter is never renamed: calls may name it. If it hides something outside from someone else's name, there is
/// no way to write what that name means, which is an error.
fn rename(run: &Run, s: &Syntax, item: u32, names: &mut HashMap<u32, Rc<str>>) -> Result<(), Error> {
    let Uses { seen, locals } = uses(run, s, item);
    for i in s.children_rev(item).filter(|&c| s.node(c).kind == Kind::ParamList).flat_map(|list| s.children_rev(list)) {
        let Some(entry) = param_name(s, i).and_then(|t| seen.get(run.text(s.token(t)))) else { continue };
        let Some((mark, _)) = entry.params.first else { continue };
        if let Some((_, other)) = entry.params.second {
            let token = s.token(other);
            return Err(run.error(token.origin, format!("this makes two parameters named `{}`", run.text(token))));
        }
        if let Some(outer) = entry.outer.other_than(mark) {
            let token = s.token(outer);
            let name = run.text(token);
            let why = format!("`{name}` here is something outside the function, whose parameter `{name}` hides it: rename the parameter");
            return Err(run.error(token.origin, why));
        }
    }
    let clashes = |(text, mark): &(&str, Mark)| {
        seen.get(text).is_some_and(|e| {
            let stays = match e.params.first {
                Some((param, _)) => *mark == param,
                None => *mark == Mark::SOURCE && e.outer.other_than(Mark::SOURCE).is_none(),
            };
            e.marks.second.is_some() && !stays
        })
    };
    if !locals.iter().any(|(_, name)| clashes(name)) {
        return Ok(());
    }
    let root = s.node(item);
    let idents = s.tokens[root.start as usize..root.end as usize].iter().filter(|t| t.kind == Kind::Ident);
    let used: HashSet<&str> = idents.map(|t| run.text(t)).collect();
    let mut fresh: HashMap<(&str, Mark), Rc<str>> = HashMap::new();
    let mut next: HashMap<&str, u32> = HashMap::new();
    for (token, name) in locals.iter().filter(|(_, name)| clashes(name)) {
        let new = fresh.entry(*name).or_insert_with(|| {
            let n = next.entry(name.0).or_default();
            loop {
                *n = n.saturating_add(1);
                let new = format!("{}_{n}", name.0);
                if !used.contains(new.as_str()) {
                    return new.into();
                }
            }
        });
        names.insert(*token, new.clone());
    }
    Ok(())
}

/// Who uses a name in one way: the first two of them, each with a token. More make no difference.
#[derive(Clone, Copy, Default)]
struct Writers {
    first: Option<(Mark, u32)>,
    second: Option<(Mark, u32)>,
}

impl Writers {
    fn add(&mut self, mark: Mark, token: u32) {
        match self.first {
            None => self.first = Some((mark, token)),
            Some((first, _)) if first != mark && self.second.is_none() => self.second = Some((mark, token)),
            _ => {}
        }
    }

    /// The token of someone who isn't `mark`.
    fn other_than(&self, mark: Mark) -> Option<u32> {
        [self.first, self.second].into_iter().flatten().find(|(m, _)| *m != mark).map(|(_, token)| token)
    }
}

/// The token of a parameter's name.
fn param_name(s: &Syntax, param: u32) -> Option<u32> {
    let n = s.node(param);
    (n.start..n.end).find(|&t| s.token(t).kind == Kind::Ident)
}

// Text and tree.

/// What an expression has around it, which decides whether it needs parentheses there. It says what the
/// parser will do, rule by rule: `finish` checks that it did.
#[derive(Clone, Copy, Debug, Default)]
struct Around {
    /// An operator that binds less tightly than this ends the expression.
    min: u8,
    /// The operator, or the `(`, `[` or `.`, after it.
    next: Option<Kind>,
    /// In an `if`'s or a `while`'s condition, where `Name {` isn't a struct literal.
    condition: bool,
    start: Start,
    /// It is the value of a `return` or `break`, which in a condition can't start with `{`.
    returned: bool,
}

/// Whether the expression begins a statement, where an `if` or a block is one by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Start {
    #[default]
    No,
    /// It is all of the statement but for a `;`.
    Whole,
    /// More of the statement comes after it.
    Part,
}

const PREFIX: u8 = 21;

/// The binding powers of `syntax::parser`, which doesn't share them yet.
fn infix(kind: Kind) -> Option<(u8, u8)> {
    Some(match kind {
        Kind::Eq
        | Kind::PlusEq
        | Kind::MinusEq
        | Kind::StarEq
        | Kind::SlashEq
        | Kind::PercentEq
        | Kind::AmpEq
        | Kind::PipeEq
        | Kind::CaretEq
        | Kind::ShlEq
        | Kind::ShrEq => (2, 1),
        Kind::PipePipe => (3, 4),
        Kind::AmpAmp => (5, 6),
        Kind::EqEq | Kind::Neq | Kind::Lt | Kind::Le | Kind::Gt | Kind::Ge => (7, 8),
        Kind::Pipe => (9, 10),
        Kind::Caret => (11, 12),
        Kind::Amp => (13, 14),
        Kind::Shl | Kind::Shr => (15, 16),
        Kind::Plus | Kind::Minus => (17, 18),
        Kind::Star | Kind::Slash | Kind::Percent => (19, 20),
        _ => return None,
    })
}

#[derive(Debug)]
struct OutNode {
    kind: Kind,
    start: u32,
    end: u32,
    origin: Origin,
}

#[derive(Default)]
struct Out {
    text: String,
    tokens: Vec<Origin>,
    nodes: Vec<OutNode>,
}

impl Out {
    fn token(&mut self, kind: Kind, text: &str, origin: Origin) {
        // One item a line; `rok fmt` does the rest.
        let gap = if matches!(kind, Kind::FnKw | Kind::StructKw) { '\n' } else { ' ' };
        if !self.tokens.is_empty() && kind != Kind::Eof {
            self.text.push(gap);
        }
        self.text.push_str(text);
        self.tokens.push(origin);
    }

    fn at(&self) -> u32 {
        index(self.tokens.len())
    }

    fn node(&mut self, kind: Kind, start: u32, origin: Origin) {
        let end = self.at();
        self.nodes.push(OutNode { kind, start, end, origin });
    }
}

struct Frame {
    node: u32,
    /// The next of the node's tokens to write.
    token: u32,
    /// Where its children begin on the stack of children.
    children: usize,
    around: Around,
    /// Where it starts in the output, and where its parentheses do.
    start: u32,
    parens: Option<u32>,
    /// It is the last statement of its block.
    last: bool,
    /// Who wrote the loop it is in.
    in_loop: Option<Mark>,
}

struct Writer<'a, 'r> {
    run: &'a Run<'r>,
    s: &'a Syntax,
    names: &'a HashMap<u32, Rc<str>>,
    out: Out,
}

impl Writer<'_, '_> {
    /// Walks the tree without recursion: a chain of operators is as deep as it is long.
    fn write(&mut self) -> Result<(), Error> {
        let root = self.s.root();
        let mut children: Vec<u32> = Vec::new();
        let mut stack = vec![self.enter(root, Around::default(), false, &mut children)];
        while let Some(top) = stack.last_mut() {
            if children.len() > top.children
                && let Some(child) = children.pop()
            {
                let c = self.s.node(child);
                self.tokens(self.s.node(top.node).kind, top.token, c.start);
                top.token = c.end;
                let around = self.around(top, child);
                let in_block = self.s.node(top.node).kind == Kind::Block;
                let last = children.len() == top.children;
                let in_loop = match self.s.node(top.node) {
                    n if matches!(n.kind, Kind::WhileExpr | Kind::LoopExpr) => Some(n.origin.mark),
                    _ => top.in_loop,
                };
                if matches!(c.kind, Kind::BreakExpr | Kind::ContinueExpr) && in_loop.is_some_and(|l| l != c.origin.mark) {
                    let word = self.run.text(self.s.token(c.start));
                    let why = format!(
                        "this `{word}` is in a loop that someone else wrote: a macro's template and its call can't leave each other's loops"
                    );
                    return Err(self.run.error(c.origin, why));
                }
                let mut frame = self.enter(child, around, in_block && last, &mut children);
                frame.in_loop = in_loop;
                stack.push(frame);
            } else if let Some(frame) = stack.pop() {
                self.exit(&frame);
            }
        }
        Ok(())
    }

    fn enter(&mut self, node: u32, around: Around, last: bool, children: &mut Vec<u32>) -> Frame {
        let n = self.s.node(node);
        let parens = self.needs_parens(node, around).then(|| {
            let at = self.out.at();
            self.out.token(Kind::LParen, "(", n.origin);
            at
        });
        let around = if parens.is_some() { Around::default() } else { around };
        let below = children.len();
        children.extend(self.s.children_rev(node));
        Frame { node, token: n.start, children: below, around, start: self.out.at(), parens, last, in_loop: None }
    }

    fn exit(&mut self, frame: &Frame) {
        let n = self.s.node(frame.node);
        self.tokens(n.kind, frame.token, n.end);
        match n.kind {
            // `S { x }` with `x` renamed is `S { x: x_1 }`.
            Kind::FieldInit if n.end == n.start.saturating_add(1) => {
                if let Some(name) = self.names.get(&n.start) {
                    let origin = self.s.token(n.start).origin;
                    self.out.token(Kind::Colon, ":", origin);
                    let start = self.out.at();
                    self.out.token(Kind::Ident, name, origin);
                    self.out.node(Kind::NameExpr, start, origin);
                }
            }
            // An `if` that was followed by a statement and now isn't becomes its block's value. If it has none,
            // that is the same.
            Kind::ExprStmt if frame.last && self.has_no_value(frame.node) => return,
            Kind::ExprStmt if frame.last && self.s.token(n.end.saturating_sub(1)).kind != Kind::Semi => {
                self.out.token(Kind::Semi, ";", n.origin);
            }
            Kind::File => self.out.token(Kind::Eof, "", n.origin),
            _ => {}
        }
        self.out.node(n.kind, frame.start, n.origin);
        if let Some(start) = frame.parens {
            self.out.token(Kind::RParen, ")", n.origin);
            self.out.node(Kind::ParenExpr, start, n.origin);
        }
    }

    /// A `while`, or an `if` without `else`, as a statement without a `;`.
    fn has_no_value(&self, statement: u32) -> bool {
        self.s.children_rev(statement).next().is_some_and(|c| {
            let whole = self.s.node(c).end == self.s.node(statement).end;
            whole && (self.s.node(c).kind == Kind::WhileExpr || self.s.node(c).kind == Kind::IfExpr && self.s.children_rev(c).count() == 2)
        })
    }

    /// Writes tokens of a node of kind `of`.
    fn tokens(&mut self, of: Kind, from: u32, to: u32) {
        for t in from..to {
            let token = self.s.token(t);
            // In `S { x }` the name is the field's too, which stays.
            let new = self.names.get(&t).filter(|_| of != Kind::FieldInit);
            self.out.token(token.kind, new.map_or_else(|| self.run.text(token), |name| &**name), token.origin);
        }
    }

    /// What is around a child, from its parent and what is around that.
    fn around(&self, parent: &Frame, child: u32) -> Around {
        let (p, c) = (self.s.node(parent.node), self.s.node(child));
        let outer = Around { returned: false, ..parent.around };
        // The token after the child, if it is the parent's.
        let next = (c.end < p.end).then(|| self.s.token(c.end).kind);
        let part = if outer.start == Start::No { Start::No } else { Start::Part };
        match p.kind {
            Kind::BinExpr if c.start == p.start => Around { next, start: part, ..outer },
            Kind::BinExpr => {
                let right = infix(self.s.token(c.start.saturating_sub(1)).kind).map_or(0, |(_, right)| right);
                Around { min: right, start: Start::No, ..outer }
            }
            Kind::PrefixExpr | Kind::RefExpr => Around { min: PREFIX, start: Start::No, ..outer },
            Kind::CallExpr | Kind::IndexExpr | Kind::FieldExpr if c.start == p.start => {
                Around { min: 0, next: next.or(Some(Kind::LParen)), start: part, ..outer }
            }
            Kind::BreakExpr | Kind::ReturnExpr => Around { min: 0, start: Start::No, returned: true, ..outer },
            Kind::IfExpr | Kind::WhileExpr => {
                // The condition comes right after the keyword.
                Around { condition: c.start == p.start.saturating_add(1), ..Around::default() }
            }
            Kind::ExprStmt | Kind::Block => Around { start: Start::Whole, ..Around::default() },
            _ => Around::default(),
        }
    }

    /// Whether the parser would read the expression as another one without parentheses.
    fn needs_parens(&self, node: u32, around: Around) -> bool {
        let n = self.s.node(node);
        let postfix = matches!(around.next, Some(Kind::LParen | Kind::LBracket | Kind::Dot));
        if around.returned && around.condition && self.s.token(n.start).kind == Kind::LBrace {
            return true;
        }
        match n.kind {
            Kind::BinExpr => {
                let op = self.s.children_rev(node).last().map(|left| self.s.token(self.s.node(left).end).kind);
                let Some((left, right)) = op.and_then(infix) else { return false };
                left < around.min || postfix || around.next.and_then(infix).is_some_and(|(next, _)| next >= right)
            }
            Kind::PrefixExpr | Kind::RefExpr => postfix,
            // What follows would be taken for the value, or for more of it.
            Kind::ReturnExpr | Kind::BreakExpr if n.end > n.start.saturating_add(1) => around.next.is_some(),
            Kind::ReturnExpr | Kind::BreakExpr => {
                matches!(around.next, Some(Kind::Minus | Kind::Star | Kind::Amp | Kind::AmpAmp | Kind::LParen | Kind::LBracket))
            }
            Kind::StructExpr => around.condition,
            kind => is_block_like(kind) && around.start == Start::Part,
        }
    }
}
