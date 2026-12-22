//! `rok fmt`: the lossless tree printed in one layout, with no options. The rules are in docs/fmt.md.
//!
//! The nodes mark the tokens that start a line. The printer then goes from one line start to the next. Most
//! lines are right as they are: the gap before each token is what a table says for the two kinds around it, so
//! it holds no comment either, and the line is copied. Another line that fits is printed token by token with
//! the spaces of that table. A line that is too wide, or has a comment or a block inside an expression, goes the long
//! way: the nodes of its item give the groups (lists, operator chains, …) and the places each may break,
//! and a stack of open groups decides, outermost first, which are broken. Nothing recurses.

// Offsets, widths and columns come from the text: checked math only.
#![deny(clippy::arithmetic_side_effects)]

mod comments;
mod exprs;
mod items;
mod lines;
mod patterns;
mod print;
#[cfg(test)]
mod props;
mod spacing;
#[cfg(test)]
mod tests;

use std::fmt;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::thread;

use crate::syntax::{self, Diagnostic, Kind, NodeId, Span, TooLarge, Tree};
use items::is_item;
use print::columns;

/// The widest a line may be, in characters, before it is broken where it can be.
pub const WIDTH: usize = 100;

/// The least text worth a thread, as for the parser.
const MIN_PIECE: usize = 32 * 1024;

/// Why a text was not formatted. It is then left as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The text doesn't parse: a file with errors is never changed.
    Syntax {
        /// Those the tree keeps, at least one.
        errors: Vec<Diagnostic>,
        /// How many more there were.
        omitted: usize,
    },
    /// The text is 4 GiB or more.
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax { errors, omitted } => write!(f, "{} syntax error(s): not formatted", errors.len().saturating_add(*omitted)),
            Error::TooLarge => TooLarge.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Formats a whole file.
pub fn format(text: &str) -> Result<String, Error> {
    format_on(text, NonZeroUsize::MIN)
}

/// Formats a file already parsed; `text` must be the text `tree` was parsed from.
pub fn format_tree(tree: &Tree, text: &str) -> Result<String, Error> {
    format_tree_on(tree, text, NonZeroUsize::MIN)
}

/// Parses and formats a whole file as [`format()`] does, on up to `threads` threads, the caller's included.
/// The result is the same for any number.
pub fn format_on(text: &str, threads: NonZeroUsize) -> Result<String, Error> {
    let tree = syntax::parse_on(text, threads).map_err(|TooLarge| Error::TooLarge)?;
    format_tree_on(&tree, text, threads)
}

/// Formats a file already parsed as [`format_tree`] does, on up to `threads` threads, the caller's
/// included. The result is the same for any number; a file too small to gain uses fewer.
pub fn format_tree_on(tree: &Tree, text: &str, threads: NonZeroUsize) -> Result<String, Error> {
    format_pieces(tree, text, threads.get().min(text.len() / MIN_PIECE))
}

/// Formats the items in at most `pieces` runs of about the same length, each on a thread of its own. How an
/// item is printed depends on nothing before it, but that something is: the comments between two items
/// go with the second.
fn format_pieces(tree: &Tree, text: &str, pieces: usize) -> Result<String, Error> {
    if !tree.diagnostics().is_empty() {
        return Err(Error::Syntax { errors: tree.diagnostics().to_vec(), omitted: tree.omitted() });
    }
    let root = tree.root().0;
    // The first node of each piece but the first: the one after an item, whose nodes end with itself.
    let mut cuts = Vec::new();
    for i in 1..pieces {
        let ideal = (root as usize).checked_div(pieces).unwrap_or(0).saturating_mul(i);
        let from = u32::try_from(ideal).unwrap_or(root).max(cuts.last().copied().unwrap_or(0));
        let item = (from..root).find(|&n| is_item(tree.kind(NodeId(n))));
        if let Some(cut) = item.map(|n| n.saturating_add(1)).filter(|&cut| cut < root) {
            cuts.push(cut);
        }
    }
    let capacity = |len: usize| len.saturating_add(len / 8);
    let Some(&first) = cuts.first() else {
        return Ok(Layout::new(tree, text, 0..root).print(capacity(text.len())));
    };
    let ends = cuts.iter().copied().skip(1).chain([root]);
    let piece = |from, to| {
        let layout = Layout::new(tree, text, from..to);
        let len = layout.bytes.len();
        layout.print(capacity(len))
    };
    Ok(thread::scope(|scope| {
        let others: Vec<_> = cuts
            .iter()
            .copied()
            .zip(ends)
            // Refused a thread, this one formats the piece when it gets there.
            .map(|(from, to)| (from, to, thread::Builder::new().spawn_scoped(scope, move || piece(from, to)).ok()))
            .collect();
        let mut out = Layout::new(tree, text, 0..first).print(capacity(text.len()));
        for (from, to, thread) in others {
            out.push_str(&match thread {
                Some(thread) => thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                None => piece(from, to),
            });
        }
        out
    }))
}

// What the printer must know about a token, from the nodes.
/// The token starts a line: a statement, a field, an item, `Eof` and the `}` of a block that isn't empty.
const LINE: u16 = 1;
/// The token starts an item: a line, with one blank line before it.
const ITEM: u16 = 1 << 1;
/// `{` of a block, of a struct's fields and the like: one level deeper after it.
const PUSH: u16 = 1 << 2;
/// The `}` of one: back one level.
const POP: u16 = 1 << 3;
/// A list's trailing comma: dropped when the list is on one line.
const TRAILING: u16 = 1 << 4;
/// A prefix operator: no space after it.
const PREFIX: u16 = 1 << 5;
/// `(` of a call, of parameters or of a case's parts, `[` of an index: no space before it.
const ATTACHED: u16 = 1 << 6;
/// The `}` of a struct's fields or an enum's cases without a trailing comma: one is added.
const NEEDS_COMMA: u16 = 1 << 7;
/// The first token of a list or an expression with a block on lines of its own in it: it can't be on one
/// line, however short.
const FORCE: u16 = 1 << 8;

// Where a line may break inside a statement, by the token after the break. Only the long way knows them.
/// An element of a list, or what is in the block of an `if` used as a value.
const ELEM: u8 = 1;
/// The closing token of a list or of such a block.
const CLOSE: u8 = 2;
/// The same, of a list that gets a comma when it is broken.
const CLOSE_COMMA: u8 = 3;
/// A binary operator.
const OP: u8 = 4;
/// `.` in a chain of two or more.
const DOT: u8 = 5;
/// `.` alone, or the length in `[x; n]`: broken only if what is up to the next break doesn't fit.
const WEAK: u8 = 6;
/// The value after `=`, an assignment operator, a field's `:` or an arm's `->`.
const RHS: u8 = 7;
const BREAK: u8 = 0b111;
/// `{` of an `if` used as a value.
const OPEN: u8 = 1 << 3;
/// Beside `WEAK`: the `if` of an arm of a `when`, which goes on a line of its own unless all of it fits.
const GUARD: u8 = 1 << 4;

/// The widest name in a list that is filled, as rustfmt's `short_array_element_width_threshold`.
const SHORT_NAME: usize = 10;
/// The widest literal in one: every 64-bit integer in decimal with `_` every three digits and its `-`, or in
/// hexadecimal with `_` every two or more. With a suffix such as `u64` the longest are wider.
const SHORT_LITERAL: usize = 26;

/// Some of the items, one after the other: all of them, or a thread's.
struct Layout<'a> {
    tree: &'a Tree,
    text: &'a str,
    /// The items' tokens, and `Eof` after the last item of the file.
    tokens: Range<usize>,
    /// What is printed of the text: from the end of the item before to that of the last of these, or all.
    bytes: Range<usize>,
    /// What to know about each of `tokens`.
    lay: Vec<u16>,
    items: Vec<NodeId>,
}

/// Whether a node of this kind says anything about the layout, in [`Layout::mark_nodes`]: most don't.
#[inline]
fn matters(k: Kind) -> bool {
    matches!(
        k,
        Kind::Block
            | Kind::FieldList
            | Kind::CaseList
            | Kind::ArmList
            | Kind::Enum
            | Kind::PartList
            | Kind::PatList
            | Kind::LiteralPat
            | Kind::ParamList
            | Kind::ArgList
            | Kind::ArrayExpr
            | Kind::StructExpr
            | Kind::IndexExpr
            | Kind::Fn
            | Kind::Struct
            | Kind::PrefixExpr
            | Kind::RefExpr
            | Kind::RefType
            | Kind::BinExpr
            | Kind::FieldExpr
            | Kind::ArrayRepeatExpr
            | Kind::ArrayType
            | Kind::IfExpr
    )
}

impl<'a> Layout<'a> {
    /// The layout of the items these nodes are; they end where the first of the root's children after them
    /// begins, or before the root.
    fn new(tree: &'a Tree, text: &'a str, nodes: Range<u32>) -> Self {
        let ts = tree.tokens();
        // An item ends with its last node, and the next one starts at the token after.
        let ends = |node: u32| node.checked_sub(1).map_or(0, |last| tree.token_range(NodeId(last)).1);
        let whole = nodes.end >= tree.root().0;
        let tokens = ends(nodes.start)..if whole { ts.len() } else { ends(nodes.end) };
        let byte = |t: usize| t.checked_sub(1).map_or(0, |last| ts.span(last).end as usize);
        let bytes = byte(tokens.start)..byte(tokens.end);
        let lay = vec![0; tokens.len()];
        let mut layout = Layout { tree, text, tokens, bytes, lay, items: Vec::new() };
        layout.mark_nodes(nodes);
        if whole {
            layout.mark(ts.len().saturating_sub(1), LINE);
        }
        layout
    }

    #[inline]
    fn mark(&mut self, t: usize, flags: u16) {
        if let Some(l) = self.lay.get_mut(t.wrapping_sub(self.tokens.start)) {
            *l |= flags;
        }
    }

    fn kind(&self, t: usize) -> Kind {
        self.tree.tokens().kind(t)
    }

    fn flags(&self, t: usize) -> u16 {
        self.lay.get(t.wrapping_sub(self.tokens.start)).copied().unwrap_or(LINE)
    }

    /// The columns token `t` takes.
    fn token_len(&self, t: usize) -> usize {
        let s = self.tree.tokens().span(t);
        columns(self.text, s.start as usize, s.end as usize)
    }

    /// Lines, levels and the lists' commas, from the nodes.
    fn mark_nodes(&mut self, nodes: Range<u32>) {
        let tree = self.tree;
        // The `}` of each block on lines of its own so far, for the nodes it is in: they come after it.
        let mut blocks: Vec<usize> = Vec::new();
        // The last of them, or 0, which is no `}`.
        let mut last_block = 0usize;
        for id in nodes.map(NodeId) {
            let kind = tree.kind(id);
            if !matters(kind) {
                continue;
            }
            let (start, end) = tree.token_range(id);
            if matches!(kind, Kind::BinExpr | Kind::FieldExpr | Kind::ArrayRepeatExpr | Kind::ArrayType) {
                if last_block > start {
                    self.mark(start, FORCE);
                }
                continue;
            }
            if end <= start {
                continue;
            }
            let last = end.saturating_sub(1);
            let has_block = last_block > start;
            match kind {
                Kind::ArmList | Kind::Block | Kind::CaseList | Kind::FieldList => {
                    if self.mark_block(id, start, last) {
                        blocks.push(last);
                        last_block = last;
                    }
                }
                _ if is_item(kind) => {
                    self.items.push(id);
                    self.mark(start, LINE | ITEM);
                }
                Kind::ParamList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr | Kind::PartList | Kind::PatList => {
                    let open = if kind == Kind::StructExpr { start.saturating_add(1) } else { start };
                    let attached =
                        if matches!(kind, Kind::ParamList | Kind::ArgList | Kind::PartList | Kind::PatList) { ATTACHED } else { 0 };
                    self.mark(open, attached | if has_block { FORCE } else { 0 });
                    if self.kind(last.saturating_sub(1)) == Kind::Comma {
                        self.mark(last.saturating_sub(1), TRAILING);
                    }
                }
                Kind::IndexExpr => {
                    if let Some(base) = tree.children_rev(id).last() {
                        self.mark(tree.token_range(base).1, ATTACHED);
                    }
                }
                Kind::PrefixExpr | Kind::RefExpr | Kind::RefType => self.mark(start, PREFIX),
                Kind::LiteralPat if self.kind(start) == Kind::Minus => self.mark(start, PREFIX),
                Kind::IfExpr if tree.children_rev(id).next().is_some_and(|c| tree.kind(c) == Kind::IfExpr) => {
                    // An `else if` is never on one line, so what its last `if` had taken back is again.
                    if let Some(c) = tree.children_rev(id).next()
                        && self.branches(c).is_some_and(|b| b.iter().any(|&b| self.flags(tree.token_range(b).0) & PUSH == 0))
                    {
                        self.set_branches(c, true);
                        blocks.push(last);
                        last_block = last;
                    }
                }
                Kind::IfExpr if has_block && self.is_short_if(id, start, &blocks) => {
                    self.set_branches(id, false);
                    blocks.truncate(blocks.len().saturating_sub(2));
                    last_block = blocks.last().copied().unwrap_or(0);
                }
                _ => {}
            }
        }
    }
}
