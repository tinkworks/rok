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

use std::borrow::Cow;
use std::fmt;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::OnceLock;
use std::thread;

use crate::syntax::{self, Diagnostic, Kind, NodeId, Span, TooLarge, Tree};

/// The widest a line may be, in characters, before it is broken where it can be.
pub const WIDTH: usize = 100;

const INDENT: &str = "    ";
/// A blank line and the indentation of the next: a line break and `n` levels are a part of it.
const BREAKS: &str = "\n\n                                                              ";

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
/// `{` of a block or a struct's fields: one level deeper after it.
const PUSH: u16 = 1 << 2;
/// The `}` of a block or a struct's fields: back one level.
const POP: u16 = 1 << 3;
/// A list's trailing comma: dropped when the list is on one line.
const TRAILING: u16 = 1 << 4;
/// A prefix operator: no space after it.
const PREFIX: u16 = 1 << 5;
/// `(` of a call or of parameters, `[` of an index: no space before it.
const ATTACHED: u16 = 1 << 6;
/// The `}` of a struct's fields without a trailing comma: one is added.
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
/// The value after `=`, an assignment operator or a field's `:`.
const RHS: u8 = 7;
const BREAK: u8 = 0b111;
/// `{` of an `if` used as a value.
const OPEN: u8 = 1 << 3;

/// The widest name in a list that is filled, as rustfmt's `short_array_element_width_threshold`.
const SHORT_NAME: usize = 10;
/// The widest literal in one: every 64-bit integer in decimal with `_` every three digits and its `-`, or in
/// hexadecimal with `_` every two or more. With a suffix such as `u64` the longest are wider.
const SHORT_LITERAL: usize = 26;

/// A comment. It is printed before the token it precedes; before a `,` or `;` inside a statement, a line
/// comment and those after it wait for the next token, so that a comma never starts a line.
#[derive(Clone, Copy, Debug)]
struct Comment {
    span: Span,
    /// `LineComment` or `BlockComment`.
    kind: Kind,
    /// The line breaks between it and what is before it in the text; one at least at the start of the file.
    breaks: usize,
    /// A block comment over several lines.
    multi: bool,
    /// A block comment with code after it on the line it ends on, so about that code: a label. Not with
    /// a closing bracket, a `,` or a `;` there.
    label: bool,
    /// A block comment right after `(` or `[`: no space before it.
    tight: bool,
}

impl Comment {
    fn is_line(&self) -> bool {
        self.kind == Kind::LineComment
    }

    /// On a line of its own in the text, but for what follows.
    fn own_line(&self) -> bool {
        self.breaks > 0
    }
}

/// Where the comments before a token go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The token starts a line, a statement's or a list element's: its labels start that line.
    Start,
    /// An element of a list on one line: so are its labels.
    Flat,
    /// Anywhere else.
    Inside,
}

/// Where the comments before a token leave it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    /// On the line they are on, if any.
    Same,
    /// It must start a line.
    Newline,
    /// Its labels have started its line: it goes after them.
    Label,
}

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

/// One level of the printer's stack: a block, a struct's fields or a group.
#[derive(Clone, Copy)]
struct Frame {
    /// The first token past the group; a block's frame ends at its `}` instead.
    end: usize,
    /// The level of the line the group starts on, and that of the lines in it.
    base: usize,
    indent: usize,
    /// Not on one line.
    broken: bool,
    /// A list of short elements: as many on a line as fit.
    fill: bool,
    /// The column it starts at.
    col: usize,
}

const BLOCK: usize = usize::MAX;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// The value after `=`: on that line or the next.
    Rhs,
    List {
        fill: bool,
    },
    /// Operators of one precedence, a chain of `.`, `[x; n]` or a whole `if`: the lines after the first
    /// break are one level deeper.
    Chain,
    /// A block of an `if` used as a value; broken when the `if` is.
    Branch,
}

/// What a line that isn't printed as it is may be broken into: the tokens `start..end`.
#[derive(Clone, Copy)]
struct Group {
    start: usize,
    end: usize,
    shape: Shape,
}

/// The groups of one item, outer before inner where they start at the same token, and its breaks.
#[derive(Default)]
struct Groups {
    /// The item's tokens.
    from: usize,
    to: usize,
    list: Vec<Group>,
    /// The first group not opened yet.
    next: usize,
    breaks: Vec<u8>,
}

impl Groups {
    fn mark(&self, t: usize) -> u8 {
        t.checked_sub(self.from).and_then(|i| self.breaks.get(i)).copied().unwrap_or(0)
    }

    fn set(&mut self, t: usize, b: u8) {
        if let Some(x) = t.checked_sub(self.from).and_then(|i| self.breaks.get_mut(i)) {
            *x = b;
        }
    }
}

/// The tokens from one that starts a line up to the next that does.
struct Line {
    to: usize,
    /// Where the last token ends in the text.
    end: usize,
    /// What the tokens after the first are, all together, and what the last is.
    flags: u16,
    last: u16,
    /// The space between them is as it must be, and no comma is dropped.
    neat: bool,
}

/// The printer's state between two tokens.
struct State<'a> {
    p: Printer<'a>,
    frames: Vec<Frame>,
    /// Comments not printed yet: those of the gap before this token, and before a `,` or `;` before it.
    pending: Vec<Comment>,
    /// The first item not begun yet.
    next_item: usize,
    groups: Groups,
}

impl State<'_> {
    fn top(&self) -> Frame {
        self.frames.last().copied().unwrap_or(Frame { end: BLOCK, base: 0, indent: 0, broken: true, fill: false, col: 0 })
    }

    fn push_block(&mut self) {
        let base = self.top().indent;
        self.frames.push(Frame { end: BLOCK, base, indent: base.saturating_add(1), broken: true, fill: false, col: 0 });
        self.p.after_open = true;
    }

    /// Closes the groups that end before token `t`.
    fn close(&mut self, t: usize) {
        while self.frames.last().is_some_and(|f| f.end <= t) {
            self.frames.pop();
        }
    }
}

/// How the binary operators bind, as in the parser; 0 is assignment.
fn level(k: Kind) -> u8 {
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

/// The column where a line of this level starts.
fn column(indent: usize) -> usize {
    indent.saturating_mul(INDENT.len())
}

fn word(k: Kind) -> bool {
    matches!(
        k,
        Kind::Ident
            | Kind::Int
            | Kind::Float
            | Kind::Str
            | Kind::BreakKw
            | Kind::ContinueKw
            | Kind::ElseKw
            | Kind::FalseKw
            | Kind::FnKw
            | Kind::IfKw
            | Kind::LetKw
            | Kind::LoopKw
            | Kind::MutKw
            | Kind::ReturnKw
            | Kind::StructKw
            | Kind::TrueKw
            | Kind::WhileKw
            | Kind::Char
            | Kind::FStr
            | Kind::FStrStart
            | Kind::FStrMid
            | Kind::FStrEnd
    ) || k.is_reserved()
}

/// Every kind of punctuation, and a word of each kind: the tokens of a file without errors.
const PUNCTUATION: &str = "( ) { } [ ] , ; : . -> = == != < <= > >= << >> <<= >>= + - * / % += -= *= /= %= & && &= | || |= ^ ^= ! .. ?";
const WORDS: &str = "x 1 1.5 \"\" 'a' f\"\" f\"{x}{x}\" break continue else false fn if let loop mut return struct true while \
    const dyn enum extern for impl in move none pub self Self throw throws trait type use when where with";

const SLOTS: usize = 1 << 15;

// What the spacing table says: 0 for no space, or one of these.
const ONE: u8 = 1;
/// It depends on the token after: see [`Layout::space`].
const ASK: u8 = 2;

/// `l` and `before` are what is known of the token and of the one before it.
#[inline]
fn slot(p: Kind, k: Kind, before: u16, l: u16) -> usize {
    let attached = u8::from(l & ATTACHED != 0) | u8::from(before & PREFIX != 0);
    // Kinds are below 128.
    (usize::from(attached) << 14) | (usize::from(p as u8 & 127) << 7) | usize::from(k as u8 & 127)
}

/// The space between two kinds of token on a line, by [`slot`]: computed once, since two pieces of
/// punctuation glue or not by their kinds alone.
fn spacing() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![ONE; SLOTS];
        let text = format!("{PUNCTUATION} {WORDS}");
        let Ok(tokens) = syntax::lex(&text) else { return table };
        let all: Vec<(Kind, &str)> = (0..tokens.len())
            .map(|t| {
                let s = tokens.span(t);
                (tokens.kind(t), text.get(s.start as usize..s.end as usize).unwrap_or_default())
            })
            .collect();
        for &(p, pt) in &all {
            for &(k, kt) in &all {
                for attached in [false, true] {
                    if let Some(c) = table.get_mut(slot(p, k, 0, if attached { ATTACHED } else { 0 })) {
                        *c = if (p, k) == (Kind::Int, Kind::Dot) { ASK } else { u8::from(flat_space(p, pt, k, kt, attached)) };
                    }
                }
            }
        }
        table
    })
}

/// The space between a token of kind `p` and text `pt` and the next, of kind `k` and text `kt`, on a
/// line; `attached` after a prefix operator and before a call's `(` or an index's `[`.
fn flat_space(p: Kind, pt: &str, k: Kind, kt: &str, attached: bool) -> bool {
    // Nothing between the braces of an f-string and its value, but where two braces would be the text `{`.
    if matches!(p, Kind::FStrStart | Kind::FStrMid) || matches!(k, Kind::FStrMid | Kind::FStrEnd) {
        return k == Kind::LBrace;
    }
    let none = matches!(k, Kind::Comma | Kind::Semi | Kind::Colon | Kind::Dot | Kind::RParen | Kind::RBracket | Kind::Eof)
        || matches!(p, Kind::LParen | Kind::LBracket | Kind::Dot)
        || attached
        || (k == Kind::RBrace && p == Kind::LBrace);
    if !none || k == Kind::Eof {
        return !none;
    }
    // Never glue two tokens into others: `& &x` is not `&&x`. Nor print `--x`, which reads as a
    // decrement.
    if word(p) && word(k) || (p == Kind::Minus && k == Kind::Minus) {
        return true;
    }
    if word(p) || word(k) {
        return false;
    }
    let both = format!("{pt}{kt}");
    let apart = syntax::lex(&both)
        .is_ok_and(|ts| ts.len() == 3 && ts.kind(0) == p && ts.kind(1) == k && ts.trivia_before(1).start == ts.trivia_before(1).end);
    !apart
}

/// The columns `text[from..to]` takes, which holds no line break: its characters.
#[inline]
fn columns(text: &str, from: usize, to: usize) -> usize {
    text.get(from..to).map_or(0, |s| if s.is_ascii() { s.len() } else { s.chars().count() })
}

/// Where the first byte at or past `from` that isn't ASCII is, or the end.
fn ascii_until(text: &str, from: usize) -> usize {
    let mut at = from;
    for chunk in text.as_bytes().get(from..).unwrap_or_default().chunks(256) {
        if !chunk.is_ascii() {
            return at.saturating_add(chunk.iter().position(|b| !b.is_ascii()).unwrap_or(0));
        }
        at = at.saturating_add(chunk.len());
    }
    at
}

/// The kinds of the root's children, which are found nowhere else.
#[inline]
fn is_item(k: Kind) -> bool {
    matches!(k, Kind::Fn | Kind::Struct)
}

/// Whether a node of this kind says anything about the layout, in [`Layout::mark_nodes`]: most don't.
#[inline]
fn matters(k: Kind) -> bool {
    matches!(
        k,
        Kind::Block
            | Kind::FieldList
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

/// Whether the text from byte `from` to `to` is `breaks` line breaks (one or two) and the indentation of
/// level `indent`, and nothing else.
#[inline]
fn is_break(text: &[u8], from: usize, to: usize, breaks: usize, indent: usize) -> bool {
    const PATTERN: [u128; 2] = [u128::from_le_bytes(*b"\n               "), u128::from_le_bytes(*b"\n\n              ")];
    let len = breaks.saturating_add(column(indent));
    if to.checked_sub(from) != Some(len) {
        return false;
    }
    let bits = u32::try_from(len.saturating_mul(8)).unwrap_or(u32::MAX);
    if let (Some(unused), Some(&chunk)) = (128u32.checked_sub(bits), text.get(from..).and_then(|t| t.first_chunk::<16>())) {
        let pattern = PATTERN.get(usize::from(breaks > 1)).copied().unwrap_or(0);
        return (u128::from_le_bytes(chunk) ^ pattern).checked_shl(unused) == Some(0);
    }
    let gap = text.get(from..to).unwrap_or_default();
    let (nl, sp) = gap.split_at(breaks.min(gap.len()));
    nl.iter().all(|&b| b == b'\n') && sp.iter().all(|&b| b == b' ')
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
                Kind::Block | Kind::FieldList => {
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
                        blocks.push(last);
                        last_block = last;
                        if kind == Kind::FieldList && self.kind(last.saturating_sub(1)) != Kind::Comma {
                            self.mark(last, NEEDS_COMMA);
                        }
                    }
                }
                _ if is_item(kind) => {
                    self.items.push(id);
                    self.mark(start, LINE | ITEM);
                }
                Kind::ParamList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr => {
                    let open = if kind == Kind::StructExpr { start.saturating_add(1) } else { start };
                    let attached = if matches!(kind, Kind::ParamList | Kind::ArgList) { ATTACHED } else { 0 };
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

    /// The two blocks of an `if` with an `else` that isn't an `else if`, last first.
    fn branches(&self, id: NodeId) -> Option<[NodeId; 2]> {
        let mut kids = self.tree.children_rev(id);
        let (b, a, _condition) = (kids.next()?, kids.next()?, kids.next()?);
        (self.tree.kind(a) == Kind::Block && self.tree.kind(b) == Kind::Block).then_some([b, a])
    }

    /// Whether an `if` may be on one line if it is a value: each block is one expression, not another
    /// `if`, and there is no other block in it on lines of its own.
    fn is_short_if(&self, id: NodeId, start: usize, blocks: &[usize]) -> bool {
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
    fn set_branches(&mut self, id: NodeId, lines: bool) {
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

    /// Whether the gap before token `t` has a comment.
    #[inline]
    fn has_comment(&self, t: usize) -> bool {
        let gap = self.tree.tokens().trivia_before(t);
        gap.end.saturating_sub(gap.start) >= 2
            && self.text.as_bytes().get(gap.start as usize..gap.end as usize).is_some_and(|g| g.contains(&b'/'))
    }

    /// Whether a space comes before token `t` on a line.
    #[inline]
    fn space(&self, t: usize) -> bool {
        let tokens = self.tree.tokens();
        let prev = t.saturating_sub(1);
        let (p, k) = (tokens.kind(prev), tokens.kind(t));
        if p == Kind::Int && k == Kind::Dot {
            // `t.0 .1` is not `t.0.1`.
            return tokens.kind(t.saturating_add(1)) == Kind::Int;
        }
        spacing().get(slot(p, k, self.flags(prev), self.flags(t))).is_none_or(|&s| s != 0)
    }

    /// Adds the comments in the gap before token `t` to `out`.
    fn comments_before(&self, t: usize, out: &mut Vec<Comment>) {
        let mut newlines = 0usize;
        let mut first = t == 0;
        let k = self.kind(t);
        let opened = t > 0 && matches!(self.kind(t.saturating_sub(1)), Kind::LParen | Kind::LBracket);
        let before = out.len();
        // The first comment with no line break between its end and the token.
        let mut labels = before;
        for (kind, span) in syntax::trivia(self.text, self.tree.tokens().trivia_before(t)) {
            let piece = self.text.get(span.start as usize..span.end as usize).unwrap_or_default();
            // A byte-order mark is whitespace too, so it is left out.
            if kind == Kind::Whitespace {
                newlines = newlines.saturating_add(piece.bytes().filter(|&b| b == b'\n').count());
                if newlines > 0 {
                    labels = out.len();
                }
                continue;
            }
            let multi = kind == Kind::BlockComment && piece.contains('\n');
            if multi {
                labels = out.len();
            }
            let tight = opened && out.len() == before && kind == Kind::BlockComment;
            out.push(Comment { span, kind, breaks: newlines.max(usize::from(first)), multi, label: false, tight });
            newlines = 0;
            first = false;
        }
        if !matches!(k, Kind::Comma | Kind::Semi | Kind::RParen | Kind::RBracket | Kind::RBrace | Kind::Eof) {
            for c in out.iter_mut().skip(labels) {
                c.label = true;
            }
        }
    }

    /// The groups and breaks of the item `id`.
    fn groups(&self, id: NodeId) -> Groups {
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
                Kind::ParamList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr => self.list_group(n, kind, &mut g),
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
                Kind::LetStmt | Kind::FieldInit => {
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

    fn value(g: &mut Groups, start: usize, end: usize) {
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
        let mut fill = matches!(kind, Kind::ArgList | Kind::ArrayExpr);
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
            Kind::Int | Kind::Float | Kind::Str | Kind::TrueKw | Kind::FalseKw => SHORT_LITERAL,
            _ => return false,
        };
        e.saturating_sub(s) <= widest
            && (s..last).all(|t| {
                self.flags(t) & PREFIX != 0 || (self.kind(t) == Kind::MutKw && t > s && self.flags(t.saturating_sub(1)) & PREFIX != 0)
            })
            && self.element_width(s, e) <= widest
            && !(s..last).any(|t| self.has_comment(t.saturating_add(1)))
    }

    fn element_width(&self, s: usize, e: usize) -> usize {
        (s..e).fold(0, |w, t| w.saturating_add(self.token_len(t)).saturating_add(usize::from(t > s && self.space(t))))
    }

    /// Whether a line fits: what is printed up to column `col` with token `i` at its end, then the tokens
    /// up to the next place it may break. With `end`, a group: all of it must be on the line, and what
    /// follows up to the next break after it. Without, a break that is only a last resort isn't one.
    /// `line_indent` is where the line starts. A comment at the end of the line isn't counted.
    fn fits(&self, st: &State<'_>, i: usize, col: usize, end: Option<usize>, line_indent: usize) -> bool {
        let mut width = col.saturating_add(self.token_len(i));
        // A line comment before a `,` or `;` is printed after it, and ends the line there.
        let mut deferred = false;
        let mut t = i.saturating_add(1);
        let mut found = Vec::new();
        loop {
            if width > WIDTH {
                return false;
            }
            let l = self.flags(t);
            let k = self.kind(t);
            let (mut comments, mut ends) = (0usize, std::mem::take(&mut deferred));
            // After a comment of several lines, what follows is on its last line.
            let mut last_line = false;
            let mut space = self.space(t);
            let mark = st.groups.mark(t) & BREAK;
            if self.has_comment(t) {
                found.clear();
                self.comments_before(t, &mut found);
                let hold = matches!(k, Kind::Comma | Kind::Semi);
                for c in &found {
                    if hold && c.is_line() {
                        deferred = true;
                        break;
                    }
                    // In front of an element a label is on its line, wherever it was; another comment
                    // ends the line.
                    let own = if mark == ELEM { !c.label || c.multi } else { c.own_line() && !hold };
                    if ends || c.is_line() || own {
                        ends = true;
                        break;
                    }
                    comments = comments.saturating_add(usize::from(!c.tight)).saturating_add(self.raw(c).chars().count());
                    if c.multi {
                        (ends, last_line) = (true, true);
                        break;
                    }
                }
                space |= !tight(k);
            }
            let past = end.is_none_or(|e| t >= e);
            let line_ends = l & LINE != 0 || ends;
            if line_ends && !past {
                return false;
            }
            let own_brace =
                || self.is_open(st, t) && line_indent > column(st.frames.iter().rev().find(|f| f.end > t).map_or(0, |f| f.indent));
            if past && (line_ends || (mark != 0 && (end.is_some() || mark != WEAK)) || own_brace()) {
                // The comma a broken list adds before its close, after the comments there.
                let comma = !last_line && (l & NEEDS_COMMA != 0 || mark == CLOSE_COMMA);
                return width.saturating_add(if comma { comments.saturating_add(1) } else { 0 }) <= WIDTH;
            }
            width = width.saturating_add(comments);
            // Past the group, a trailing comma is in the broken list around it, and printed.
            if past || l & TRAILING == 0 {
                width = width.saturating_add(self.token_len(t)).saturating_add(usize::from(space));
            }
            t = t.saturating_add(1);
        }
    }

    /// The `{` of a block, which goes on a line of its own after a header that was broken.
    fn is_open(&self, st: &State<'_>, t: usize) -> bool {
        self.flags(t) & PUSH != 0 || st.groups.mark(t) & OPEN != 0
    }

    fn print(&self, room: usize) -> String {
        let top = Frame { end: BLOCK, base: 0, indent: 0, broken: true, fill: false, col: 0 };
        let mut st = State {
            p: Printer::new(self.text, self.bytes.start, room),
            frames: vec![top],
            pending: Vec::new(),
            next_item: 0,
            groups: Groups::default(),
        };
        let table = spacing();
        let mut t = self.tokens.start;
        while t < self.tokens.end {
            let first = self.flags(t);
            if !self.copy_start(&mut st, t, first) {
                self.start_line(&mut st, t, first);
            }
            if self.kind(t) == Kind::Eof {
                break;
            }
            let line = self.line(table, t, first);
            let to = line.to;
            // A comma is added after a comment on the line.
            let comma = self.flags(to) & NEEDS_COMMA != 0;
            if st.top().end != BLOCK || (first | line.flags) & FORCE != 0 || (comma && self.has_comment(to)) {
                self.break_line(&mut st, t, to);
            } else if line.neat && st.p.copy_rest(line.end, usize::from(comma)) {
                // As it is in the text. A `{` that isn't the line's last token has its `}` after it.
                let blocks = (first & PUSH) | (line.flags & (PUSH | POP));
                if blocks == PUSH {
                    st.push_block();
                } else if blocks != 0 {
                    st.p.after_open = false;
                    if line.last & PUSH != 0 {
                        st.push_block();
                    }
                }
            } else if !(t.saturating_add(1)..to).any(|i| self.has_comment(i)) && self.is_narrow(t, to, st.p.col) {
                self.print_line(&mut st, t, to);
            } else {
                self.break_line(&mut st, t, to);
            }
            t = to;
        }
        st.p.finish(self.tokens.end == self.tree.tokens().len())
    }

    /// The line that token `t` starts, up to the next token that starts one, and whether the space between
    /// its tokens is right already, which leaves no room for a comment. No token takes a branch but the
    /// loop's: this is where most of the time goes.
    #[inline]
    fn line(&self, table: &[u8], t: usize, first: u16) -> Line {
        let tokens = self.tree.tokens();
        let text = self.text.as_bytes();
        let (mut pk, mut pl, mut end) = (tokens.kind(t), first, tokens.span(t).end);
        let (mut flags, mut odd) = (0u16, 0u32);
        let from = t.saturating_add(1);
        let rest = self.lay.get(from.wrapping_sub(self.tokens.start)..).unwrap_or_default();
        let mut to = from;
        for (i, &l) in (from..tokens.len()).zip(rest) {
            to = i;
            if l & LINE != 0 {
                break;
            }
            let (k, span) = (tokens.kind(i), tokens.span(i));
            let want = table.get(slot(pk, k, pl, l)).copied().unwrap_or(ASK);
            let after = text.get(end as usize).copied().unwrap_or(0);
            // The gap's length, and that it is a space if there must be one.
            odd |= (span.start.wrapping_sub(end) ^ u32::from(want)) | u32::from(want & ASK);
            odd |= u32::from((want & ONE).wrapping_neg() & (after ^ b' '));
            flags |= l;
            (pk, pl, end) = (k, l, span.end);
            to = i.wrapping_add(1);
        }
        Line { to, end: end as usize, flags, last: pl, neat: odd == 0 && flags & TRAILING == 0 }
    }

    /// Prints the tokens after `t` up to `to`, on the line of `t`: they fit there.
    fn print_line(&self, st: &mut State<'a>, t: usize, to: usize) {
        if self.flags(t) & PUSH != 0 {
            st.push_block();
        }
        for i in t.saturating_add(1)..to {
            let l = self.flags(i);
            if l & TRAILING != 0 {
                continue;
            }
            st.p.token(self.tree.tokens().span(i), self.space(i));
            if l & PUSH != 0 {
                st.push_block();
            } else if l & POP != 0 {
                st.frames.pop();
                st.p.after_open = false;
            }
        }
    }

    /// Prints token `t`, which starts a line, by copying it with what is before it in the text, if that is
    /// right already: the line break, or one line comment on a line of its own. Else prints nothing.
    #[inline]
    fn copy_start(&self, st: &mut State<'a>, t: usize, l: u16) -> bool {
        let top = st.top();
        if top.end != BLOCK || l & NEEDS_COMMA != 0 || !st.pending.is_empty() || st.p.is_empty() {
            return false;
        }
        let span = self.tree.tokens().span(t);
        let (text, start) = (self.text.as_bytes(), span.start as usize);
        let item = l & ITEM != 0;
        // A block's `}` is as deep as the line the block starts on.
        let indent = if l & POP != 0 { top.base } else { top.indent };
        let from = st.p.run.1;
        let right = is_break(text, from, start, if item { 2 } else { 1 }, indent)
            || (l & POP == 0 && {
                let blank = text.get(from.saturating_add(1)) == Some(&b'\n');
                let breaks = if blank { 2 } else { 1 };
                let at = from.saturating_add(breaks).saturating_add(column(indent));
                let end = start.saturating_sub(column(indent).saturating_add(1));
                let comment = text.get(at..end).unwrap_or_default();
                (item || !blank || !st.p.after_open)
                    && (blank || !item)
                    && comment.starts_with(b"//")
                    && !matches!(comment.last(), Some(b' ' | b'\t' | b'\r'))
                    && comment.iter().fold(0, |any, &b| any | u8::from(b == b'\n')) == 0
                    && is_break(text, from, at, breaks, indent)
                    && is_break(text, end, start, 1, indent)
            });
        if !right || t.saturating_add(1) == self.tree.tokens().len() {
            return false;
        }
        st.next_item = st.next_item.saturating_add(usize::from(item));
        if l & POP != 0 {
            st.frames.pop();
        }
        st.p.start_copied(column(indent), span);
        true
    }

    /// Whether the tokens after `t`, printed up to column `col`, fit on its line up to `to`.
    fn is_narrow(&self, t: usize, to: usize, col: usize) -> bool {
        let tokens = self.tree.tokens();
        let last = to.saturating_sub(1);
        let comma = usize::from(self.flags(to) & NEEDS_COMMA != 0);
        // At most a space for each token: enough for most lines.
        let bytes = tokens.span(last).end.saturating_sub(tokens.span(t).end) as usize;
        if col.saturating_add(bytes).saturating_add(to.saturating_sub(t)).saturating_add(comma) <= WIDTH {
            return true;
        }
        let mut w = col.saturating_add(comma);
        for i in t.saturating_add(1)..to {
            if self.flags(i) & TRAILING == 0 {
                w = w.saturating_add(self.token_len(i)).saturating_add(usize::from(self.space(i)));
            }
            if w > WIDTH {
                return false;
            }
        }
        true
    }

    /// Prints token `t`, which starts a line, and the comments before it.
    fn start_line(&self, st: &mut State<'a>, t: usize, l: u16) {
        st.close(t);
        if l & ITEM != 0 {
            st.next_item = st.next_item.saturating_add(1);
        }
        let span = self.tree.tokens().span(t);
        let mut blank_due = l & ITEM != 0;
        let mut after = After::Same;
        if self.has_comment(t) || !st.pending.is_empty() {
            self.comments_before(t, &mut st.pending);
            if l & NEEDS_COMMA != 0 {
                self.add_comma(st);
            }
            let indent = st.top().indent;
            after = self.comments(st, indent, &mut blank_due, Place::Start);
        } else if l & NEEDS_COMMA != 0 {
            st.p.push(",");
        }
        if l & POP != 0 {
            st.frames.pop();
        }
        if t.saturating_add(1) == self.tree.tokens().len() {
            return;
        }
        if after == After::Label {
            st.p.token(span, true);
            return;
        }
        let indent = st.top().indent;
        // A line break and the indentation in the text already, with no blank line: copied.
        if blank_due || !st.p.copy_line(indent, false, span) {
            let blank = blank_due || (l & POP == 0 && self.blank_before(t));
            st.p.line(indent, blank && !st.p.after_open, span);
        }
        st.p.after_open = false;
    }

    /// Prints the rest of the line that token `t` starts, up to token `to`, breaking it where it must be.
    fn break_line(&self, st: &mut State<'a>, t: usize, to: usize) {
        if st.groups.to <= t
            && let Some(&item) = self.items.get(st.next_item.saturating_sub(1))
        {
            st.groups = self.groups(item);
        }
        self.after_token(st, t);
        for i in t.saturating_add(1)..to {
            self.break_token(st, i);
        }
    }

    /// Opens the groups and the block that start at token `i`, just printed.
    fn after_token(&self, st: &mut State<'a>, i: usize) {
        let col = st.p.col.saturating_sub(self.token_len(i));
        while let Some(&g) = st.groups.list.get(st.groups.next)
            && g.start <= i
        {
            st.groups.next = st.groups.next.saturating_add(1);
            let top = st.top();
            // In a group on one line everything is on it.
            if g.start < i || !top.broken || g.shape == Shape::Rhs {
                continue;
            }
            let broken = g.shape == Shape::Branch || !self.fits(st, i, col, Some(g.end), st.p.line_indent);
            let inner = matches!(g.shape, Shape::List { .. } | Shape::Branch);
            let base = top.indent;
            let indent = if inner { base.saturating_add(1) } else { base };
            let fill = g.shape == Shape::List { fill: true };
            st.frames.push(Frame { end: g.end, base, indent, broken, fill, col });
            st.p.after_open |= broken && inner;
        }
        if self.flags(i) & PUSH != 0 {
            st.push_block();
        }
    }

    /// Whether the value that starts at token `i`, after an `=`, goes on a line of its own: when all of it
    /// fits there and not here, or its start doesn't fit here.
    fn value_moves(&self, st: &State<'_>, i: usize, end: usize) -> bool {
        let here = st.p.col.saturating_add(1);
        let there = column(st.top().indent.saturating_add(1));
        there < here
            && !self.fits(st, i, here, Some(end), st.p.line_indent)
            && (self.fits(st, i, there, Some(end), there) || !self.fits(st, i, here, None, st.p.line_indent))
    }

    /// Whether token `i` may stay on the line although its group is broken there.
    fn stays(&self, st: &State<'_>, i: usize, mark: u8, space: bool) -> bool {
        let top = st.top();
        let col = st.p.col.saturating_add(usize::from(space));
        let next = column(top.base.saturating_add(1));
        // A break would not bring it further left.
        if col <= next {
            return true;
        }
        let first = top.indent == top.base;
        let fits = || self.fits(st, i, col, None, st.p.line_indent);
        match mark {
            WEAK => fits(),
            // After a name of at most a level's width, as rustfmt: `self.x`, not `self` alone on a line.
            DOT => first && st.p.col.saturating_sub(top.col) <= INDENT.len() && fits(),
            OP => first && st.p.col <= next && fits(),
            _ => false,
        }
    }

    /// Prints token `i`, which doesn't start a statement, and the comments before it.
    fn break_token(&self, st: &mut State<'a>, i: usize) {
        st.close(i);
        let span = self.tree.tokens().span(i);
        let (l, k) = (self.flags(i), self.kind(i));
        if self.has_comment(i) {
            self.comments_before(i, &mut st.pending);
        }
        if matches!(k, Kind::Comma | Kind::Semi) {
            let line = st.pending.iter().position(Comment::is_line).unwrap_or(st.pending.len());
            for c in st.pending.drain(..line) {
                st.p.push(" ");
                st.p.push(&self.comment_text(&c));
                st.p.after_open = false;
            }
            if l & TRAILING == 0 || st.top().broken {
                st.p.token(span, false);
                st.p.after_open = false;
            }
            return;
        }
        let top = st.top();
        let mark = st.groups.mark(i) & BREAK;
        let place = match (mark, top.broken) {
            (ELEM, true) => Place::Start,
            (ELEM, false) => Place::Flat,
            _ => Place::Inside,
        };
        let mark = if top.broken { mark } else { 0 };
        let commented = !st.pending.is_empty() || self.printed_comment_before(st, i);
        if mark == CLOSE_COMMA {
            self.add_comma(st);
        }
        let space = self.space(i) || (commented && !tight(k));
        let deeper = top.indent.saturating_add(1);
        // The level of the token if it starts a line, and that of comments before it that do.
        let (indent, comments) = match mark {
            ELEM => (top.indent, top.indent),
            CLOSE | CLOSE_COMMA => (top.base, top.indent),
            OP | DOT | WEAK => (top.base.saturating_add(1), top.base.saturating_add(1)),
            RHS => (deeper, deeper),
            _ if l & POP != 0 => (top.base, top.indent),
            _ if self.is_open(st, i) || matches!(k, Kind::RParen | Kind::RBracket | Kind::ElseKw) => (top.indent, top.indent),
            // The line goes on after a comment that ended it.
            _ => (deeper, deeper),
        };
        let after = self.comments(st, comments, &mut false, place);
        let mut newline = after == After::Newline;
        match mark {
            ELEM => {
                let first = self.kind(i.saturating_sub(1)) != Kind::Comma;
                newline = after != After::Label && (!top.fill || first || commented || !self.fills(st, i));
            }
            CLOSE | CLOSE_COMMA => newline = true,
            OP | DOT | WEAK => {
                let label = after == After::Label;
                newline |= !label && !self.stays(st, i, mark, space);
                if (newline || label)
                    && let Some(f) = st.frames.last_mut()
                {
                    f.indent = indent;
                }
            }
            RHS => self.open_value(st, i, &mut newline, after == After::Label),
            _ => newline |= top.broken && self.is_open(st, i) && st.p.line_indent > column(indent),
        }
        if l & POP != 0 {
            st.frames.pop();
        }
        if newline {
            st.p.line(indent, false, span);
        } else {
            st.p.token(span, space);
        }
        st.p.after_open = false;
        self.after_token(st, i);
    }

    /// Opens the group of the value at token `i`, after deciding whether it goes on the next line; with
    /// `label`, it follows one that is there already.
    fn open_value(&self, st: &mut State<'a>, i: usize, newline: &mut bool, label: bool) {
        while let Some(&g) = st.groups.list.get(st.groups.next)
            && g.start <= i
        {
            st.groups.next = st.groups.next.saturating_add(1);
            if g.start < i {
                continue;
            }
            *newline |= !label && self.value_moves(st, i, g.end);
            let base = st.top().indent.saturating_add(usize::from(*newline || label));
            let (col, line_indent) = if *newline { (column(base), column(base)) } else { (st.p.col.saturating_add(1), st.p.line_indent) };
            let broken = !self.fits(st, i, col, Some(g.end), line_indent);
            st.frames.push(Frame { end: g.end, base, indent: base, broken, fill: false, col });
            return;
        }
    }

    /// Whether the short element at token `i`, its comma and the block comments before that fit on the line.
    fn fills(&self, st: &State<'_>, i: usize) -> bool {
        let end = (i..st.top().end).find(|&t| matches!(self.kind(t), Kind::Comma | Kind::RParen | Kind::RBracket)).unwrap_or(i);
        let mut width = st.p.col.saturating_add(2).saturating_add(self.element_width(i, end));
        if self.has_comment(end) {
            let mut found = Vec::new();
            self.comments_before(end, &mut found);
            let comma = self.kind(end) == Kind::Comma;
            for c in found.iter().take_while(|c| !c.is_line() && (comma || !c.own_line())) {
                let text = self.comment_text(c);
                width = width.saturating_add(1).saturating_add(text.lines().next().map_or(0, |l| l.chars().count()));
                if c.multi {
                    break;
                }
            }
        }
        width <= WIDTH
    }

    /// A comment before the comma, just printed or dropped, before token `i`, with nothing after it.
    fn printed_comment_before(&self, st: &State<'_>, i: usize) -> bool {
        let prev = i.saturating_sub(1);
        self.flags(prev) & TRAILING != 0 && !st.top().broken && {
            let gap = self.tree.tokens().trivia_before(prev);
            self.text.as_bytes().get(gap.start as usize..gap.end as usize).is_some_and(|g| g.contains(&b'/'))
        }
    }

    /// Adds a comma after the last element, and after block comments on its line.
    fn add_comma(&self, st: &mut State<'a>) {
        let line = st.pending.iter().position(|c| c.is_line() || c.own_line()).unwrap_or(st.pending.len());
        for c in st.pending.drain(..line) {
            st.p.push(" ");
            st.p.push(&self.comment_text(&c));
        }
        st.p.push(",");
    }

    /// Prints the pending comments, those on lines of their own at `indent`, and says where the next token
    /// goes. The labels of one that starts a line start it, and one of several lines goes above it. Elsewhere
    /// a label that starts a line has the token on that line.
    fn comments(&self, st: &mut State<'a>, indent: usize, blank_due: &mut bool, place: Place) -> After {
        let mut after = After::Same;
        for c in std::mem::take(&mut st.pending) {
            let raw = self.raw(&c);
            let text = self.comment_text(&c);
            // As written and on one line: copied from the text where it is in place already.
            let copy = text.len() == raw.len() && !c.multi && raw.is_ascii();
            let p = &mut st.p;
            // In front of code that needn't start a line, a label does only if it did in the text.
            let label = c.label && (place == Place::Start || (place == Place::Inside && (c.own_line() || after == After::Newline)));
            let starts = match place {
                Place::Flat => false,
                _ if label => after != After::Label,
                _ => c.own_line() || after == After::Newline || p.is_empty(),
            };
            if starts {
                let blank = (c.breaks > 1 || *blank_due) && !p.after_open;
                if !(copy && p.copy_line(indent, blank, c.span)) {
                    p.newline(indent, blank);
                    p.push(&text);
                }
                *blank_due = false;
                after = if label && !c.multi { After::Label } else { After::Newline };
            } else {
                if copy {
                    p.token(c.span, !c.tight);
                } else {
                    if !c.tight {
                        p.push(" ");
                    }
                    p.push(&text);
                }
                if after != After::Label {
                    after = if c.is_line() { After::Newline } else { After::Same };
                }
            }
            p.after_open = false;
        }
        after
    }

    fn raw(&self, c: &Comment) -> &'a str {
        self.text.get(c.span.start as usize..c.span.end as usize).unwrap_or_default()
    }

    fn comment_text(&self, c: &Comment) -> Cow<'a, str> {
        comment_text(self.raw(c), c.is_line())
    }

    /// A blank line in the text before token `t`, after the last comment before it.
    fn blank_before(&self, t: usize) -> bool {
        let gap = self.tree.tokens().trivia_before(t);
        let g = self.text.as_bytes().get(gap.start as usize..gap.end as usize).unwrap_or_default();
        if g.len() < 2 {
            return false;
        }
        let from = g.iter().rposition(|&b| b == b'/' || b == b'*').unwrap_or(0);
        g.get(from..).unwrap_or_default().iter().filter(|&&b| b == b'\n').nth(1).is_some()
    }
}

/// No space before this token after a comment.
fn tight(k: Kind) -> bool {
    matches!(k, Kind::RParen | Kind::RBracket | Kind::Comma | Kind::Semi)
}

/// A comment as printed: without the spaces, tabs and carriage returns at the end of a line comment, and
/// with `\n` for the CRLFs in a block comment. Nothing else of it changes.
fn comment_text(raw: &str, line: bool) -> Cow<'_, str> {
    if line {
        Cow::Borrowed(raw.trim_end_matches([' ', '\t', '\r']))
    } else if raw.contains("\r\n") {
        let mut out = String::with_capacity(raw.len());
        for l in raw.split_inclusive('\n') {
            match l.strip_suffix('\n') {
                Some(l) => {
                    out.push_str(l.trim_end_matches('\r'));
                    out.push('\n');
                }
                None => out.push_str(l),
            }
        }
        Cow::Owned(out)
    } else {
        Cow::Borrowed(raw)
    }
}

/// The output. Where it is the same as the text, as in a file already formatted, it is not copied a
/// token at a time but as a run of the text, `run.0..run.1`, copied when something else is written.
struct Printer<'a> {
    text: &'a str,
    /// Where the next character that isn't ASCII is, or the end: up to there a byte is a column.
    ascii: usize,
    out: String,
    run: (usize, usize),
    /// Something is printed: here, or before the first of these items.
    begun: bool,
    /// Characters on the current line.
    col: usize,
    /// Where the current line's first token or comment is.
    line_indent: usize,
    /// The last thing printed opened a block or a broken list: no blank line after it.
    after_open: bool,
}

impl<'a> Printer<'a> {
    /// Prints what is past byte `at`: the start of the text, or the end of an item.
    fn new(text: &'a str, at: usize, room: usize) -> Self {
        let out = String::with_capacity(room);
        Printer { text, ascii: at, out, run: (at, at), begun: at > 0, col: 0, line_indent: 0, after_open: false }
    }

    /// The columns `text[from..to]` takes. Only a token or comment that isn't ASCII itself has its characters
    /// counted: what is copied goes forward through the text, but for comments held until after a comma,
    /// and those are copied only if they are ASCII.
    #[inline]
    fn columns(&mut self, from: usize, to: usize) -> usize {
        if to <= self.ascii { to.saturating_sub(from) } else { self.count(from, to) }
    }

    #[cold]
    #[inline(never)]
    fn count(&mut self, from: usize, to: usize) -> usize {
        self.ascii = ascii_until(self.text, to);
        columns(self.text, from, to)
    }

    /// Nothing printed yet.
    fn is_empty(&self) -> bool {
        !self.begun && self.out.is_empty() && self.run.0 == self.run.1
    }

    #[inline]
    fn flush(&mut self) {
        if self.run.1 > self.run.0 {
            self.out.push_str(self.text.get(self.run.0..self.run.1).unwrap_or_default());
            self.run.0 = self.run.1;
        }
    }

    /// Prints `text[from..to]`, which holds no line break: a token, perhaps with the space before it.
    #[inline]
    fn copy(&mut self, from: usize, to: usize) {
        if self.run.1 != from {
            self.flush();
            self.run = (from, from);
        }
        self.run.1 = to;
        let columns = self.columns(from, to);
        self.col = self.col.saturating_add(columns);
    }

    /// Prints a token at `span`, with a space before it or none, copying the gap before it if it is that.
    #[inline]
    fn token(&mut self, span: Span, space: bool) {
        let (start, end) = (span.start as usize, span.end as usize);
        let prev = self.run.1;
        // Offsets are below 4 GiB, and `prev` is at most `start`, or the test fails.
        let blank = self.text.as_bytes().get(prev).copied().unwrap_or(0) == b' ';
        if start.wrapping_sub(prev) == usize::from(space) && (!space || blank) {
            self.run.1 = end;
            let columns = self.columns(prev, end);
            self.col = self.col.saturating_add(columns);
        } else {
            if space {
                self.space();
            }
            self.copy(start, end);
        }
    }

    fn push(&mut self, s: &str) {
        self.flush();
        self.out.push_str(s);
        match s.rfind('\n') {
            Some(i) => self.col = s.get(i..).map_or(0, |r| r.chars().count().saturating_sub(1)),
            None => self.col = self.col.saturating_add(s.chars().count()),
        }
    }

    #[inline]
    fn space(&mut self) {
        self.flush();
        self.out.push(' ');
        self.col = self.col.saturating_add(1);
    }

    /// Ends the line, with a blank line if asked, and indents it for the token at `span`, which it
    /// prints. Nothing before it at the start of the file.
    fn line(&mut self, indent: usize, blank: bool, span: Span) {
        if !self.copy_line(indent, blank, span) {
            self.newline(indent, blank);
            self.copy(span.start as usize, span.end as usize);
        }
    }

    /// Prints the line break, indentation and token at `span` by copying them, if the text has just
    /// those right after what was printed last.
    #[inline]
    fn copy_line(&mut self, indent: usize, blank: bool, span: Span) -> bool {
        let breaks = 1usize.saturating_add(usize::from(blank));
        if self.is_empty() || !is_break(self.text.as_bytes(), self.run.1, span.start as usize, breaks, indent) {
            return false;
        }
        self.start_copied(column(indent), span);
        true
    }

    /// Prints the token or comment at `span`, which starts a line in column `width`, with what is before it.
    #[inline]
    fn start_copied(&mut self, width: usize, span: Span) {
        let (start, end) = (span.start as usize, span.end as usize);
        self.run.1 = end;
        self.col = width.saturating_add(self.columns(start, end));
        self.line_indent = width;
        self.after_open = false;
    }

    /// Prints the text up to byte `end`, the rest of a line, if with `more` columns it isn't too wide.
    #[inline]
    fn copy_rest(&mut self, end: usize, more: usize) -> bool {
        let col = self.col.saturating_add(self.columns(self.run.1, end));
        let fits = col.saturating_add(more) <= WIDTH;
        if fits {
            (self.run.1, self.col) = (end, col);
        }
        fits
    }

    /// Ends the line, with a blank line if asked, and indents the next. Nothing at the start of the file.
    fn newline(&mut self, indent: usize, blank: bool) {
        let width = column(indent);
        let from = if self.is_empty() { 2 } else { usize::from(!blank) };
        self.flush();
        if let Some(all) = BREAKS.get(from..width.saturating_add(2)) {
            self.out.push_str(all);
        } else {
            self.out.push_str(BREAKS.get(from..2).unwrap_or_default());
            self.out.extend(std::iter::repeat_n(' ', width));
        }
        self.col = width;
        self.line_indent = width;
    }

    /// What was printed; with `end`, that is the end of the file.
    fn finish(mut self, end: bool) -> String {
        let empty = self.is_empty();
        self.flush();
        if end && !empty {
            self.out.push('\n');
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Formats `input`, checks it gives `expected` and that formatting that again changes nothing.
    fn check(input: &str, expected: &str) {
        let out = format(input).unwrap();
        assert_eq!(out, expected, "\n{out}");
        assert_eq!(format(&out).unwrap(), out, "not a fixed point");
    }

    #[test]
    fn statements_go_one_per_line_and_blocks_open_on_their_line() {
        check(
            "fn fib(n:i64)->i64{if n<2{return n;}fib(n-1)+fib(n-2)}",
            "fn fib(n: i64) -> i64 {\n    if n < 2 {\n        return n;\n    }\n    fib(n - 1) + fib(n - 2)\n}\n",
        );
        check(
            "fn f() -> i64 { if a { 1 } else if b { 2 } else { 3 } }",
            "fn f() -> i64 {\n    if a {\n        1\n    } else if b {\n        2\n    } else {\n        3\n    }\n}\n",
        );
        check(
            "fn f(xs:&[i64],out:&mut i64){let mut i=0;while i<3{*out+=xs[i];i+=1;}loop{break;};let v=loop{break 7};}",
            "fn f(xs: &[i64], out: &mut i64) {\n    let mut i = 0;\n    while i < 3 {\n        *out += xs[i];\n        i += 1;\n    }\n    \
             loop {\n        break;\n    };\n    let v = loop {\n        break 7\n    };\n}\n",
        );
    }

    #[test]
    fn items_are_one_blank_line_apart_and_fields_one_per_line() {
        check(
            "struct P{x:i64,y:[u64;4]}\n\n\n\nstruct E{}\nfn f(){}fn g(){let a=[0;8];let b=[];}",
            "struct P {\n    x: i64,\n    y: [u64; 4],\n}\n\nstruct E {}\n\nfn f() {}\n\nfn g() {\n    let a = [0; 8];\n    let b = [];\n}\n",
        );
    }

    #[test]
    fn blank_lines_collapse_to_one_and_never_open_or_close_a_block() {
        check("fn f() {\n\n    let a = 1;\n\n\n    let b = 2;\n\n}", "fn f() {\n    let a = 1;\n\n    let b = 2;\n}\n");
    }

    #[test]
    fn a_list_that_fits_is_one_line_without_a_trailing_comma() {
        check(
            "fn f() { g(1, 2,); let p = P{x:1,y:2,}; let a = [ 1,2 ]; let e = E{}; }",
            "fn f() {\n    g(1, 2);\n    let p = P { x: 1, y: 2 };\n    let a = [1, 2];\n    let e = E {};\n}\n",
        );
    }

    #[test]
    fn a_list_past_the_width_is_one_element_a_line_with_a_trailing_comma() {
        let long = |c: char| c.to_string().repeat(24);
        let (a, b, c, d) = (long('a'), long('b'), long('c'), long('d'));
        // 4 + 5 + 4 * 24 + 3 * 2 + 2 = 113 columns flat.
        check(
            &format!("fn f() {{ call({a}, {b}, {c}, {d}); }}"),
            &format!("fn f() {{\n    call(\n        {a},\n        {b},\n        {c},\n        {d},\n    );\n}}\n"),
        );
        // The outer list breaks; the inner ones fit on their lines.
        check(
            &format!("fn f() {{ call(g({a}, {b}), h({c}, {d})); }}"),
            &format!("fn f() {{\n    call(\n        g({a}, {b}),\n        h({c}, {d}),\n    );\n}}\n"),
        );
        // Exactly the width fits.
        let name = "x".repeat(WIDTH - "    f();".len());
        check(&format!("fn f() {{ f({name}); }}"), &format!("fn f() {{\n    f({name});\n}}\n"));
        let name = "x".repeat(WIDTH + 1 - "    f();".len());
        check(&format!("fn f() {{ f({name}); }}"), &format!("fn f() {{\n    f(\n        {name},\n    );\n}}\n"));
        // A list with a block in it is broken: the block takes lines.
        check(
            "fn f() { g(if a { h(); 1 } else { 2 }); }",
            "fn f() {\n    g(\n        if a {\n            h();\n            1\n        } else {\n            2\n        },\n    );\n}\n",
        );
    }

    #[test]
    fn an_expression_too_wide_breaks_before_its_operators() {
        let (a, b, c) = ("a".repeat(45), "b".repeat(45), "c".repeat(45));
        check(
            &format!("fn f() {{ let x = {a} + {b} * 2 - {c}; }}"),
            &format!("fn f() {{\n    let x = {a}\n        + {b} * 2\n        - {c};\n}}\n"),
        );
        // An inner operator breaks only if its own part doesn't fit, one level deeper.
        check(
            &format!("fn f() {{ let x = 1 + {a} * {b} * {c}; }}"),
            &format!("fn f() {{\n    let x = 1\n        + {a}\n            * {b}\n            * {c};\n}}\n"),
        );
        // The `{` after a condition of several lines is on its own.
        check(
            &format!("fn f() {{ while {a} && g({b}) && {c} {{ h(); }} }}"),
            &format!("fn f() {{\n    while {a}\n        && g({b})\n        && {c}\n    {{\n        h();\n    }}\n}}\n"),
        );
        // A value that fits on the next line goes there whole.
        check(&format!("fn f() {{ let {a} = {b} + 1; }}"), &format!("fn f() {{\n    let {a} =\n        {b} + 1;\n}}\n"));
        check(&format!("fn f() {{ {a} = g({b}, 1); }}"), &format!("fn f() {{\n    {a} =\n        g({b}, 1);\n}}\n"));
        // Exactly the width, with the `;`.
        let d = "d".repeat(WIDTH - 4 - 45 - " + ;".len());
        check(&format!("fn f() {{ {a}\n+ {d}; }}"), &format!("fn f() {{\n    {a} + {d};\n}}\n"));
        check(&format!("fn f() {{ {a} + {d}d; }}"), &format!("fn f() {{\n    {a}\n        + {d}d;\n}}\n"));
    }

    #[test]
    fn a_method_chain_too_wide_breaks_before_its_dots() {
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        check(
            &format!("fn f() {{ xy.zw.{a}(1).{b}().{c}; }}"),
            &format!("fn f() {{\n    xy.zw\n        .{a}(1)\n        .{b}()\n        .{c};\n}}\n"),
        );
        // With one `.`, the list breaks if it can.
        check(
            &format!("fn f() {{ x.g({a}, {b}, {c}); }}"),
            &format!("fn f() {{\n    x.g(\n        {a},\n        {b},\n        {c},\n    );\n}}\n"),
        );
        check(&format!("fn f() {{ {a}{b}.{c}(); }}"), &format!("fn f() {{\n    {a}{b}\n        .{c}();\n}}\n"));
    }

    #[test]
    fn a_short_if_used_as_a_value_is_one_line() {
        check(
            "fn f() -> i64 { let x = if a { 1 } else { 2 }; g(x, if a {\n1\n} else {\n2\n}); if a { 1 } else { 2 } }",
            "fn f() -> i64 {\n    let x = if a { 1 } else { 2 };\n    g(x, if a { 1 } else { 2 });\n    if a {\n        1\n    } else {\n        \
             2\n    }\n}\n",
        );
        // Not with a statement, an `else if` or an `if` inside.
        check(
            "fn f() { let x = if a { 1 } else if b { 2 } else { 3 }; }",
            "fn f() {\n    let x = if a {\n        1\n    } else if b {\n        2\n    } else {\n        3\n    };\n}\n",
        );
        let (a, b) = ("a".repeat(50), "b".repeat(50));
        check(
            &format!("fn f() {{ let x = if c {{ {a} }} else {{ {b} }}; }}"),
            &format!("fn f() {{\n    let x = if c {{\n        {a}\n    }} else {{\n        {b}\n    }};\n}}\n"),
        );
    }

    #[test]
    fn a_list_of_short_values_fills_its_lines_and_a_matrix_keeps_its_rows() {
        let row = |n: usize| vec!["1000"; n].join(", ");
        // 8 columns of indentation and 6 for each number: 15 on a line, and the last without a space.
        check(
            &format!("fn f() {{ let t = [{}]; }}", row(40)),
            &format!("fn f() {{\n    let t = [\n        {},\n        {},\n        {},\n    ];\n}}\n", row(15), row(15), row(10)),
        );
        check(
            &format!("fn f() {{ let m = [[{}], [{}], [1]]; }}", row(9), row(9)),
            &format!("fn f() {{\n    let m = [\n        [{}],\n        [{}],\n        [1],\n    ];\n}}\n", row(9), row(9)),
        );
        // A longer element, and it is one a line: past 26 columns for a literal, 10 for a name.
        for (short, long) in [
            ("-9_223_372_036_854_775_808", "123456789012345678901234567"),
            ("0xff_ff_ff_ff_ff_ff_ff_ff", "0xff_ff_ff_ff_ff_ff_ff_ffu64"),
            ("ten_column", "eleven_cols"),
        ] {
            let list = |last: &str| format(&format!("fn f() {{ let t = [{}, {last}]; }}", row(20))).unwrap();
            assert_eq!(list(short).lines().count(), 6, "{}", list(short));
            assert_eq!(list(long).lines().count(), 25, "{}", list(long));
        }
    }

    #[test]
    fn a_comment_splits_a_filled_list_into_runs() {
        let row = |n: usize| vec!["1000"; n].join(", ");
        // The rows of a table stay, however long the lines in them were.
        check(
            "fn f() { let m = [1,\n2, 3, // first\n4, 5,\n6 // second\n]; }",
            "fn f() {\n    let m = [\n        1, 2, 3, // first\n        4, 5, 6, // second\n    ];\n}\n",
        );
        check(
            &format!("fn f() {{ let m = [// head\n{}, // one\n// two\n\n// three\n1, 2 /* a */, 3, /* end */\n4]; }}", row(16)),
            &format!(
                "fn f() {{\n    let m = [ // head\n        {},\n        1000, // one\n        // two\n\n        // three\n        \
                 1, 2 /* a */, 3, /* end */\n        4,\n    ];\n}}\n",
                row(15)
            ),
        );
        // An element with a label starts a line.
        check(
            &format!("fn f() {{ let m = [/* 0 */ {}, /* 1 */ 2, 3]; }}", row(16)),
            &format!("fn f() {{\n    let m = [\n        /* 0 */ {},\n        1000, 1000,\n        /* 1 */ 2, 3,\n    ];\n}}\n", row(14)),
        );
        // A comment before the comma counts toward the line.
        check(
            &format!("fn f() {{ let m = [{}, 1 /* {} */, 2]; }}", row(14), "c".repeat(20)),
            &format!("fn f() {{\n    let m = [\n        {},\n        1 /* {} */, 2,\n    ];\n}}\n", row(14), "c".repeat(20)),
        );
    }

    #[test]
    fn a_label_goes_with_its_element() {
        // On one line, wherever the breaks were.
        for gap in [" ", "\n", "\n\n    "] {
            check(
                &format!("fn f() {{ g({gap}/* title */ a,{gap}/* bold */ true); }}"),
                "fn f() {\n    g(/* title */ a, /* bold */ true);\n}\n",
            );
        }
        let (a, b) = ("a".repeat(45), "b".repeat(45));
        for gap in [" ", "\n", "\n\n    "] {
            let blank = if gap.len() > 2 { "\n" } else { "" };
            check(
                &format!("fn f() {{ g( /* title */ {a},{gap}/* bold */ /* x */ true, {b} /* last */); }}"),
                &format!(
                    "fn f() {{\n    g(\n        /* title */ {a},\n{blank}        /* bold */ /* x */ true,\n        {b} /* last */,\n    );\n}}\n"
                ),
            );
        }
        // With nothing after it on its line, it stays with what comes before, and the list is broken.
        check(
            "fn f() { g( /* open */\na, /* a */\nb /* b */\n); }",
            "fn f() {\n    g(/* open */\n        a, /* a */\n        b /* b */,\n    );\n}\n",
        );
        // One of several lines goes above the element, and what is before it stays.
        check(
            "fn f() { g(a, /* a */ /* x\ny */ /* b */ b); }",
            "fn f() {\n    g(\n        a, /* a */\n        /* x\ny */\n        /* b */ b,\n    );\n}\n",
        );
        // Statements, fields and items too.
        check(
            "/* f */ fn f() { /* why */ let x = 1; /* y */ let y = 2; /* end */ }",
            "/* f */ fn f() {\n    /* why */ let x = 1;\n    /* y */ let y = 2; /* end */\n}\n",
        );
        check("struct P { /* x */ x: i64, /* y */\ny: i64 }", "struct P {\n    /* x */ x: i64, /* y */\n    y: i64,\n}\n");
        check("fn f() {}\n\n\n/* a\nb */ fn g() {}", "fn f() {}\n\n/* a\nb */\nfn g() {}\n");
    }

    #[test]
    fn a_label_that_starts_a_line_in_an_expression_keeps_its_code() {
        for (code, broken) in [
            ("(\n/* c */ a)", "(\n        /* c */ a)"),
            ("a[\n/* c */ 1]", "a[\n        /* c */ 1]"),
            ("[a;\n/* c */ 4]", "[a;\n        /* c */ 4]"),
            ("a\n/* c */ + b", "a\n        /* c */ + b"),
            ("a\n\n/* c */ /* d */ + b\n/* e */ - c", "a\n\n        /* c */ /* d */ + b\n        /* e */ - c"),
            ("a\n/* c */ .b", "a\n        /* c */ .b"),
            ("\n/* c */ a", "\n        /* c */ a"),
            ("-\n/* c */ a", "-\n        /* c */ a"),
            // One of several lines, and one with nothing after it on its line, stay above it.
            ("a\n/* c\nd */ /* e */ + b", "a\n        /* c\nd */\n        /* e */ + b"),
            ("a\n/* c */\n+ b", "a\n        /* c */\n        + b"),
        ] {
            let space = if broken.starts_with('\n') { "" } else { " " };
            check(&format!("fn f() {{ let x ={space}{code}; }}"), &format!("fn f() {{\n    let x ={space}{broken};\n}}\n"));
        }
        // What was after code on its line stays there.
        check("fn f() { let x = a /* c */ + b; }", "fn f() {\n    let x = a /* c */ + b;\n}\n");
        check(
            "fn f() { if a\n/* c */ { b; }\n/* d */ else { c; } }",
            "fn f() {\n    if a\n    /* c */ {\n        b;\n    }\n    /* d */ else {\n        c;\n    }\n}\n",
        );
        // The value is a level deeper than its `let`, and so is what it is broken into.
        let (a, b) = ("a".repeat(45), "b".repeat(45));
        check(
            &format!("fn f() {{ let x =\n/* c */ {a} + {b}; }}"),
            &format!("fn f() {{\n    let x =\n        /* c */ {a}\n            + {b};\n}}\n"),
        );
    }

    #[test]
    fn the_line_after_a_comment_in_an_expression_is_one_level_deeper() {
        check("fn f() { let x = a // one\n + b; }", "fn f() {\n    let x = a // one\n        + b;\n}\n");
        check("fn f() { let x = // one\n a; }", "fn f() {\n    let x = // one\n        a;\n}\n");
        check("fn f() { return // one\n a; }", "fn f() {\n    return // one\n        a;\n}\n");
        check("fn f() { if a // one\n { b; } }", "fn f() {\n    if a // one\n    {\n        b;\n    }\n}\n");
    }

    #[test]
    fn comments_keep_their_bytes() {
        check("fn f() {} // nb\u{a0}\u{3000} \t\r\n", "fn f() {} // nb\u{a0}\u{3000}\n");
        check("/* x  \r\n\t y\u{a0}\n \r */", "/* x  \n\t y\u{a0}\n \r */\n");
    }

    #[test]
    fn a_comment_before_a_close_takes_a_column_less() {
        let name = "x".repeat(WIDTH - "    g( /* c */);".len());
        check(&format!("fn f() {{ g({name} /* c */); }}"), &format!("fn f() {{\n    g({name} /* c */);\n}}\n"));
        check(&format!("fn f() {{ g({name}x /* c */); }}"), &format!("fn f() {{\n    g(\n        {name}x /* c */,\n    );\n}}\n"));
    }

    /// Found by the property tests: past a list's close, the comma of the broken list around it is
    /// printed, whether the text had it or not.
    #[test]
    fn the_comma_after_a_list_counts_toward_its_line() {
        let name = "x".repeat(WIDTH - "        []".len());
        let broken = format!("fn f() {{\n    g( // c\n        [\n            {name},\n        ],\n    );\n}}\n");
        check(&format!("fn f() {{ g( // c\n [{name}],); }}"), &broken);
        check(&format!("fn f() {{ g( // c\n [{name}]); }}"), &broken);
    }

    #[test]
    fn comments_keep_their_place() {
        check(
            "// lead\nfn f() { // after the brace\n    let a = 1; /* inline */ let b = 2;\n        // own line\n\n\n    // after a blank\n    g(a, /* c */ b);\n} // end\n// tail\n",
            "// lead\nfn f() { // after the brace\n    let a = 1;\n    /* inline */ let b = 2;\n    // own line\n\n    // after a blank\n    g(a, /* c */ b);\n} // end\n// tail\n",
        );
        // Before a comma or a semicolon a block comment stays; a line comment goes after it and breaks its list.
        check("fn f() { g(a /* c */, b) /* d */; }", "fn f() {\n    g(a /* c */, b) /* d */;\n}\n");
        check("fn f() { g(a, // c\n b); }", "fn f() {\n    g(\n        a, // c\n        b,\n    );\n}\n");
        check("fn f() { g(a // c\n); }", "fn f() {\n    g(\n        a, // c\n    );\n}\n");
        // In an empty block, and at the end of a line, trailing spaces of a line comment go.
        check("fn f() {\n// inside\n}", "fn f() {\n    // inside\n}\n");
        check("fn f() { /* c */ }", "fn f() { /* c */ }\n");
        check("fn f() {} // c   \r\n", "fn f() {} // c\n");
        check("fn f() { g(a, /* é */ b); } // ü", "fn f() {\n    g(a, /* é */ b);\n} // ü\n");
        // Before an item: one blank line before the comment, the blank after it kept.
        check("fn f() {}\n// g\nfn g() {}\n/* h */\n\nfn h() {}", "fn f() {}\n\n// g\nfn g() {}\n\n/* h */\n\nfn h() {}\n");
    }

    #[test]
    fn tokens_never_glue() {
        check(
            "fn f() { let a = & &x; let b = t.0 .1; let c = - -x; let d = &&x; }",
            "fn f() {\n    let a = & &x;\n    let b = t.0 .1;\n    let c = - -x;\n    let d = &&x;\n}\n",
        );
        // On a line that is otherwise right, and would be copied.
        check("fn f() {\n    let b = t.0  .1;\n}\n", "fn f() {\n    let b = t.0 .1;\n}\n");
    }

    #[test]
    fn spaces_after_a_comment_go_where_all_else_is_right() {
        for end in ["  ", "\t", "\r"] {
            check(&format!("fn f() {{\n    // c{end}\n    a;\n}}\n"), "fn f() {\n    // c\n    a;\n}\n");
            check(&format!("fn f() {{}}\n\n// c{end}\nfn g() {{}}\n"), "fn f() {}\n\n// c\nfn g() {}\n");
        }
    }

    #[test]
    fn a_byte_order_mark_at_the_start_is_removed() {
        check("\u{FEFF}", "");
        check("\u{FEFF}fn f() {}\n", "fn f() {}\n");
        check("\u{FEFF}\n// c\nfn f(){}", "// c\nfn f() {}\n");
        check("\u{FEFF}/* c */ fn f() {}\n", "/* c */ fn f() {}\n");
        // A text long enough to be cut for several threads.
        let long = "fn f() {}\n\n".repeat(MIN_PIECE) + "fn g() {}\n";
        for threads in [1, 2, 8] {
            let out = format_on(&format!("\u{FEFF}{long}"), NonZeroUsize::new(threads).unwrap()).unwrap();
            assert!(out == long, "on {threads} threads");
        }
        // Anywhere else it is an error.
        assert!(format("\u{FEFF}\u{FEFF}fn f() {}").is_err());
        assert!(format("fn f() {}\u{FEFF}").is_err());
    }

    #[test]
    fn empty_and_comment_only_files() {
        check("", "");
        check(" \n\n\t", "");
        check("// c", "// c\n");
        check("\n\n/* a */\n\n\n// b\n\n", "/* a */\n\n// b\n");
        check("fn f() {\r\n}\r\n", "fn f() {}\n");
    }

    #[test]
    fn a_file_with_syntax_errors_is_not_formatted() {
        for text in ["fn f( {", "fn f() { let = 1; }", "struct", "fn f() { /* open", "fn f() { é }"] {
            assert!(matches!(format(text), Err(Error::Syntax { errors, omitted: 0 }) if !errors.is_empty()), "{text:?}");
        }
    }

    #[test]
    fn the_examples_in_the_document_are_formatted() {
        let doc = include_str!("../docs/fmt.md");
        let mut examples = 0;
        for block in doc.split("```rok\n").skip(1) {
            let code = block.split("```").next().unwrap().trim_end_matches(' ');
            // In a list item the block is indented by two.
            let margin = code.len() - code.trim_start().len();
            let code = code.lines().map(|l| l.get(margin..).unwrap_or_default()).collect::<Vec<_>>().join("\n") + "\n";
            assert_eq!(format(&code).unwrap(), code);
            examples += 1;
        }
        assert_eq!(examples, 5);
    }

    #[test]
    fn the_fixture_is_formatted() {
        for text in [include_str!("../tests/fixtures/subset.rok"), include_str!("../tests/fixtures/hello.rok")] {
            assert_eq!(format(text).unwrap(), text);
        }
    }

    /// A new kind of token needs a place in `PUNCTUATION` or `WORDS` (and there in `word`).
    #[test]
    fn every_kind_of_token_is_in_the_spacing_table() {
        let tokens = syntax::lex(&format!("{PUNCTUATION} {WORDS}")).unwrap();
        let kinds: Vec<Kind> = (0..tokens.len()).map(|t| tokens.kind(t)).collect();
        // Tokens are the kinds from `Ident` to `Eof`. One has no name here if it is missing, so name the
        // one declared before it.
        let mut before = Kind::BlockComment;
        for n in Kind::Ident as u8..=Kind::Eof as u8 {
            if n == Kind::ErrorToken as u8 {
                continue;
            }
            let found = kinds.iter().find(|&&k| k as u8 == n);
            before = *found.unwrap_or_else(|| panic!("the token kind declared after {before:?} is not in the table"));
        }
        for (words, text) in [(true, WORDS), (false, PUNCTUATION)] {
            let tokens = syntax::lex(text).unwrap();
            for t in 0..tokens.len().saturating_sub(1) {
                assert_eq!(word(tokens.kind(t)), words, "{:?}", tokens.kind(t));
            }
        }
        assert!((Kind::Eof as u8) < 128, "`slot` has seven bits for a kind");
    }

    /// So a file with forms that the parser doesn't read yet can't lose a token here once it does.
    #[test]
    fn no_two_tokens_become_others() {
        let text = format!("{PUNCTUATION} {WORDS}");
        let tokens = syntax::lex(&text).unwrap();
        let all: Vec<(Kind, &str)> =
            (0..tokens.len() - 1).map(|t| (tokens.kind(t), &text[tokens.span(t).start as usize..tokens.span(t).end as usize])).collect();
        let part = |k: Kind| matches!(k, Kind::FStrStart | Kind::FStrMid | Kind::FStrEnd);
        for &(p, pt) in all.iter().filter(|(p, _)| !part(*p)) {
            for &(k, kt) in &all {
                let space = if flat_space(p, pt, k, kt, false) { " " } else { "" };
                if part(k) && matches!(p, Kind::LBrace | Kind::RBrace) {
                    continue;
                }
                // The end of a string is one after a value only.
                let line = if part(k) { format!("f\"{{x {pt}{space}}}\"") } else { format!("{pt}{space}{kt}") };
                let read = syntax::lex(&line).unwrap();
                let first = if part(k) { 2 } else { 0 };
                assert_eq!((read.kind(first), read.kind(first + 1)), (p, if part(k) { Kind::FStrEnd } else { k }), "{line}");
            }
        }
        for &(k, kt) in all.iter().filter(|(k, _)| !part(*k) && *k != Kind::RBrace) {
            let space = if flat_space(Kind::FStrStart, "f\"{", k, kt, false) { " " } else { "" };
            let read = syntax::lex(&format!("f\"{{{space}{kt}")).unwrap();
            assert_eq!((read.kind(0), read.kind(1)), (Kind::FStrStart, k), "{kt}");
        }
    }

    #[test]
    fn strings_are_spaced_as_words_and_keep_their_text() {
        check(
            "fn main(){print( \"Hello, world!\" );let s=\"a  // b   /* c \\\" \"  ;g(\"//\",\"{ fn\" , [ \"é\" ]);if s==\"a\"{return\"b\"}}",
            "fn main() {\n    print(\"Hello, world!\");\n    let s = \"a  // b   /* c \\\" \";\n    g(\"//\", \"{ fn\", [\"é\"]);\n    \
             if s == \"a\" {\n        return \"b\"\n    }\n}\n",
        );
    }

    #[test]
    fn a_string_is_as_wide_as_its_characters() {
        // `    g("…", b);` is 100 columns with 87 characters in the string, whatever their bytes.
        for c in ["a", "é", "😀"] {
            let (fits, wide) = (c.repeat(87), c.repeat(88));
            check(&format!("fn f() {{ g(\"{fits}\", b); }}"), &format!("fn f() {{\n    g(\"{fits}\", b);\n}}\n"));
            check(
                &format!("fn f() {{\n    g(\"{wide}\", b);\n}}\n"),
                &format!("fn f() {{\n    g(\n        \"{wide}\",\n        b,\n    );\n}}\n"),
            );
        }
    }

    #[test]
    fn slashes_in_a_string_are_no_comment() {
        // A list of short strings is filled, whether or not they look like comments.
        let list = |s: &str| format(&format!("fn f() {{ let a = [{}]; }}", vec![s; 40].join(", "))).unwrap();
        assert_eq!(list("\"//\""), list("\"ab\"").replace("ab", "//"));
        assert_eq!(list("\"/*\"").lines().count(), 7);
        // A comment after one is still found, and a quote in a comment starts no string.
        check("fn f() { g(\"//\" /* \" */, \"/*\"); // \"\n }", "fn f() {\n    g(\"//\" /* \" */, \"/*\"); // \"\n}\n");
        // What follows the string has no space before it: exactly 100 columns.
        let name = "a".repeat(87);
        check(&format!("fn f() {{ g(\"//\").{name}; }}"), &format!("fn f() {{\n    g(\"//\").{name};\n}}\n"));
    }
}

/// Property tests over the generated programs of `testgen`: formatting is a fixed point, keeps every
/// token but a list's trailing comma and every comment, and leaves a file with errors alone.
#[cfg(test)]
#[expect(clippy::arithmetic_side_effects, reason = "test code on small numbers")]
mod props {
    use super::*;
    use crate::query::{ContentHash, Db, FileId, QueryKind};
    use crate::testgen::{PIECES, Rng, damaged, program};

    /// 1,000 cases a test, or `ROK_FMT_CASES`: a long run by hand.
    fn cases() -> u64 {
        std::env::var("ROK_FMT_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(1000)
    }

    /// The tokens but `Eof` and a list's trailing comma, which the formatter may add or drop.
    fn tokens(text: &str) -> Vec<(Kind, &str)> {
        let tree = syntax::parse(text).unwrap();
        let ts = tree.tokens();
        (0..ts.len())
            .filter(|&t| {
                let next = ts.kind(t.saturating_add(1));
                ts.kind(t) != Kind::Eof && !(ts.kind(t) == Kind::Comma && matches!(next, Kind::RParen | Kind::RBracket | Kind::RBrace))
            })
            .map(|t| (ts.kind(t), tree.token_text(text, t)))
            .collect()
    }

    /// Every comment, byte for byte but for what docs/fmt.md says changes: spaces, tabs and carriage
    /// returns at the end of a line comment, and carriage returns before a line break in a block comment.
    fn comments(text: &str) -> Vec<String> {
        let tree = syntax::parse(text).unwrap();
        let ts = tree.tokens();
        let mut out = Vec::new();
        for t in 0..ts.len() {
            for (kind, span) in syntax::trivia(text, ts.trivia_before(t)) {
                let mut piece = text.get(span.start as usize..span.end as usize).unwrap().to_owned();
                match kind {
                    Kind::LineComment => {
                        while piece.ends_with(' ') || piece.ends_with('\t') || piece.ends_with('\r') {
                            piece.pop();
                        }
                        out.push(piece);
                    }
                    Kind::BlockComment => {
                        while piece.contains("\r\n") {
                            piece = piece.replace("\r\n", "\n");
                        }
                        out.push(piece);
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// Whether a line may break before token `t`, from docs/fmt.md and the tokens around it alone.
    fn may_break(tree: &Tree, starts: &[usize], t: usize) -> bool {
        let ts = tree.tokens();
        let (p, k) = (ts.kind(t - 1), ts.kind(t));
        let operand = matches!(
            p,
            Kind::Ident | Kind::Int | Kind::Float | Kind::Str | Kind::TrueKw | Kind::FalseKw | Kind::RParen | Kind::RBracket | Kind::RBrace
        ) || matches!(p, Kind::BreakKw | Kind::ContinueKw | Kind::ReturnKw)
            && !matches!(k, Kind::Minus | Kind::Star | Kind::Amp | Kind::AmpAmp);
        let assigns = level(p) == 0
            && matches!(
                p,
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
                    | Kind::ShrEq
            );
        (operand && level(k) > 0) || k == Kind::Dot || assigns || matches!(p, Kind::Comma | Kind::Semi) || starts.contains(&t)
    }

    /// No line that could be broken is over the width, but for a comment at its end. A break before an
    /// element is before its labels.
    fn check_width(out: &str) {
        if out.lines().all(|l| l.chars().count() <= WIDTH) {
            return;
        }
        let tree = syntax::parse(out).unwrap();
        let ts = tree.tokens();
        // The first elements of lists, and what is in blocks.
        let mut starts = Vec::new();
        for id in (0..u32::try_from(tree.len()).unwrap()).map(NodeId) {
            if matches!(tree.kind(id), Kind::ArgList | Kind::ParamList | Kind::ArrayExpr | Kind::StructExpr | Kind::Block) {
                starts.extend(tree.children_rev(id).map(|c| tree.token_range(c).0));
            }
        }
        let mut at = 0usize;
        let mut token = 0usize;
        for line in out.split_inclusive('\n') {
            let end = at + line.len();
            let first = token;
            while token < ts.len() && (ts.span(token).start as usize) < end {
                token += 1;
            }
            if token > first {
                let col = |b: u32| out.get(at..b as usize).unwrap().chars().count();
                // A label may start the line.
                let indent =
                    if line.trim_start().starts_with("/*") { line.len() - line.trim_start().len() } else { col(ts.span(first).start) };
                if col(ts.span(token - 1).end) > WIDTH {
                    for t in first + 1..token {
                        let element = ts.kind(t - 1) == Kind::Comma || starts.contains(&t);
                        let label = syntax::trivia(out, ts.trivia_before(t)).find(|&(kind, _)| element && kind == Kind::BlockComment);
                        let gains = col(label.map_or(ts.span(t), |l| l.1).start) > indent + INDENT.len();
                        assert!(
                            !(gains && may_break(&tree, &starts, t)),
                            "over the width, and token {t} could start a line:\n{line}\nin:\n{out}"
                        );
                    }
                }
            }
            at = end;
        }
    }

    /// The same tokens and no comments, with other spaces and line breaks between them, and with or
    /// without the trailing commas of lists.
    fn respaced(text: &str, rng: &mut Rng) -> String {
        let mut out = String::new();
        for (_, t) in tokens(text) {
            out.push_str(t);
            out.push_str(rng.pick(&[" ", " ", "\n", "\r\n    ", "\t", "  "]));
        }
        out
    }

    /// Formats `text` and checks every property; false if it has errors and was refused.
    fn holds(text: &str) -> bool {
        let out = match format(text) {
            Ok(out) => out,
            Err(Error::Syntax { errors: d, .. }) => {
                assert_ne!(d.len(), 0);
                return false;
            }
            Err(e) => panic!("{e}"),
        };
        let tree = syntax::parse(&out).unwrap();
        assert_eq!(tree.diagnostics(), [], "the formatted text has errors:\n{out}\nfrom:\n{text}");
        assert_eq!(tokens(&out), tokens(text), "tokens changed:\n{out}\nfrom:\n{text}");
        assert_eq!(comments(&out), comments(text), "comments changed:\n{out}\nfrom:\n{text}");
        assert_eq!(format(&out).unwrap(), out, "not a fixed point, from:\n{text}");
        assert!(out.is_empty() || out.ends_with('\n') && !out.ends_with("\n\n"), "{out:?}");
        // No line ends in a space, but inside a block comment.
        let ts = tree.tokens();
        for t in 0..ts.len() {
            for (kind, span) in syntax::trivia(&out, ts.trivia_before(t)) {
                let piece = out.get(span.start as usize..span.end as usize).unwrap();
                let before_break = out.get(..span.end as usize).unwrap().ends_with([' ', '\t', '\r'])
                    && out.get(span.end as usize..).unwrap().starts_with('\n');
                assert!(kind == Kind::BlockComment || !before_break, "a trailing space in:\n{out}");
                assert!(
                    kind != Kind::Whitespace || !(piece.contains(" \n") || piece.contains(['\t', '\r'])),
                    "whitespace {piece:?} in:\n{out}"
                );
            }
        }
        check_width(&out);
        true
    }

    /// `holds`, and without its comments the text formats to the same whatever its line breaks. False if
    /// it has errors: a few in ten thousand generated programs do.
    fn holds_however_spaced(text: &str, rng: &mut Rng) -> bool {
        if !holds(text) {
            return false;
        }
        let (a, b) = (respaced(text, rng), respaced(text, rng));
        assert!(holds(&a), "{a}");
        assert_eq!(format(&a).unwrap(), format(&b).unwrap(), "line breaks matter, in:\n{a}\nand:\n{b}");
        true
    }

    #[test]
    fn a_generated_program_formats_to_a_fixed_point_and_keeps_its_tokens() {
        let mut rng = Rng(0xF0);
        let refused = (0..cases()).filter(|&seed| !holds_however_spaced(&program(seed, false), &mut rng)).count();
        assert!(refused as u64 * 500 <= cases(), "{refused} programs have errors");
    }

    #[test]
    fn a_program_with_long_names_breaks_its_lines_and_still_holds() {
        let mut rng = Rng(0xF1);
        // Lists, operators, chains, values after `=` and `if`s on one line.
        let mut seen = [0usize; 5];
        let mut refused = 0u64;
        for seed in 0..cases() {
            let text = program(seed, true);
            if !holds_however_spaced(&text, &mut rng) {
                refused += 1;
                continue;
            }
            let out = format(&respaced(&text, &mut rng)).unwrap();
            let line = |f: fn(&str) -> bool| out.lines().any(|l| f(l.trim_start()));
            let found = [
                out.contains("(\n"),
                line(|l| l.starts_with("+ ") || l.starts_with("|| ")),
                line(|l| l.starts_with('.')),
                line(|l| l.ends_with(" =")),
                line(|l| l.contains("if ") && l.contains("} else {") && !l.starts_with('}') && !l.ends_with('{')),
            ];
            for (n, f) in seen.iter_mut().zip(found) {
                *n += usize::from(f);
            }
        }
        assert!(refused * 500 <= cases(), "{refused} programs have errors");
        assert!(seen.iter().all(|&n| n > 10), "of each kind of break: {seen:?}");
    }

    /// The hash of each definition of the one file, by its key. Every one of `STAGES` has run for it.
    fn hashes(db: &mut Db, text: &str) -> Vec<(String, ContentHash)> {
        db.set_source("a.rok", text.to_owned()).unwrap();
        let view = db.sync();
        view.check();
        let defs = &view.items(FileId(0)).defs;
        defs.iter()
            .map(|&d| {
                let _ = (view.borrow_check(d), view.mir(d), view.codegen(d));
                (format!("{:?}", view.def_key(d)), view.said(QueryKind::DefForm, d))
            })
            .collect()
    }

    /// What must not run again.
    const STAGES: [QueryKind; 5] = [QueryKind::Resolve, QueryKind::TypeCheck, QueryKind::BorrowCheck, QueryKind::Mir, QueryKind::Codegen];

    /// Formatting changes no definition's hash, and after it no definition's names, types, borrows, MIR or code
    /// are worked out again. The definitions whose text changed are parsed, which is how that is found out.
    #[test]
    fn formatting_changes_no_definitions_hash_and_nothing_is_checked_again() {
        let (mut definitions, mut parsed) = (0u64, 0u64);
        for seed in 0..cases() {
            for wide in [false, true] {
                let text = program(seed, wide);
                let Ok(out) = format(&text) else { continue };
                let mut db = Db::new();
                db.set_threads(1);
                let before = hashes(&mut db, &text);
                let ran = db.stats();
                assert_eq!(hashes(&mut db, &out), before, "a hash changed, from:\n{text}\nto:\n{out}");
                let executed = |kind| (db.stats().get(kind) - ran.get(kind)).executed;
                for kind in STAGES {
                    assert_eq!(ran.get(kind).executed, before.len() as u64);
                    assert_eq!(executed(kind), 0, "{} ran again, from:\n{text}\nto:\n{out}", kind.name());
                }
                definitions += before.len() as u64;
                parsed += executed(QueryKind::DefForm);
                // The count sees a change: another name for the first definition.
                if let Some(at) = out.find("fn ").filter(|_| seed % 50 == 0) {
                    let ran = db.stats();
                    let mut changed = out.clone();
                    changed.insert_str(at + "fn ".len(), "other_");
                    if format(&changed).is_ok() {
                        assert_ne!(hashes(&mut db, &changed), before);
                        assert_ne!((db.stats().get(QueryKind::TypeCheck) - ran.get(QueryKind::TypeCheck)).executed, 0);
                    }
                }
            }
        }
        assert!(definitions > cases() && parsed * 2 > definitions, "{parsed} of {definitions} definitions were formatted");
    }

    #[test]
    fn any_number_of_threads_gives_the_same_text() {
        let mut rng = Rng(0x7423);
        let mut cut = 0usize;
        for case in 0..cases() / 4 {
            // Items with every kind of comment before, between and after them, and with none.
            let mut text = String::new();
            for i in 0..8 {
                let next = program(case * 8 + i, rng.chance(50));
                if format(&next).is_ok() {
                    text.push_str(&next);
                    text.push_str(rng.pick(&["", "/* label */ ", "// é\n", "\n\n\n", "/* a\nb */", "\n// own\n\n"]));
                }
            }
            for text in [&text, &format(&text).unwrap()] {
                let tree = syntax::parse(text).unwrap();
                let one = format_pieces(&tree, text, 1).unwrap();
                for pieces in [2, 3, 5, 16, 1000] {
                    assert_eq!(format_pieces(&tree, text, pieces).unwrap(), one, "in {pieces} pieces:\n{text}");
                }
                cut += usize::from(tree.items().len() > 3);
            }
        }
        assert!(cut > 100, "{cut} programs of several items");
        // A text long enough to be cut in earnest.
        let long: String = (0..2000).map(|seed| program(seed, false)).filter(|p| format(p).is_ok()).map(|p| p + "\n").collect();
        assert!(long.len() > 4 * MIN_PIECE, "{} bytes", long.len());
        let one = format(&long).unwrap();
        for threads in [2, 3, 8, 64] {
            assert_eq!(format_on(&long, NonZeroUsize::new(threads).unwrap()).unwrap(), one, "on {threads} threads");
        }
        let broken = long + "fn (";
        assert_eq!(format_on(&broken, NonZeroUsize::new(8).unwrap()), format(&broken));
        assert!(format(&broken).is_err());
    }

    /// A block comment with code after it on its line is on the line of that code in the result too, wherever
    /// in a program it is.
    #[test]
    fn a_label_on_a_line_of_its_own_keeps_its_code_anywhere() {
        let mut rng = Rng(0x1ABE2);
        for seed in 0..cases() {
            let text = program(seed, seed % 2 == 0);
            let tokens = tokens(&text);
            let mut marked = String::new();
            let mut together = Vec::new();
            for (i, (kind, t)) in tokens.iter().enumerate() {
                let closes = matches!(kind, Kind::Comma | Kind::Semi | Kind::RParen | Kind::RBracket | Kind::RBrace);
                if !closes && rng.chance(10) {
                    marked.push_str(&format!("\n/* l{i} */ "));
                    together.push(format!("/* l{i} */ {t}"));
                }
                marked.push_str(t);
                marked.push(' ');
            }
            if !holds(&marked) {
                continue;
            }
            let out = format(&marked).unwrap();
            for t in &together {
                assert!(out.contains(t.as_str()), "{t:?} is not on one line in:\n{out}\nfrom:\n{marked}");
            }
        }
    }

    #[test]
    fn a_damaged_program_is_formatted_or_left_alone() {
        let mut rng = Rng(0x00DA_3A6E);
        let (mut formatted, mut refused) = (0usize, 0usize);
        for seed in 0..cases() {
            if holds(&damaged(seed, &mut rng)) {
                formatted = formatted.saturating_add(1);
            } else {
                refused = refused.saturating_add(1);
            }
        }
        assert!(formatted > 50 && refused > 50, "formatted {formatted}, refused {refused}");
    }

    #[test]
    fn random_pieces_never_panic() {
        let mut rng = Rng(0x5EED);
        for _ in 0..cases().saturating_mul(4) {
            let mut text = String::new();
            for _ in 0..rng.below(200) {
                text.push_str(rng.pick(PIECES));
                if rng.chance(30) {
                    text.push(' ');
                }
            }
            holds(&text);
        }
    }

    /// Values short enough to fill a line with.
    const SHORT: &[&str] = &[
        "0",
        "-1",
        "x",
        "true",
        "1.25",
        "0xffff_ffff",
        "0xffff_fff",
        "100_000_000",
        "0xffffffffffffffff",
        "-9223372036854775808",
        "&mut abc",
        "!a",
        "name",
        "ten_column",
        "\"//\"",
        "\"é€😀\"",
        "\"/* 18 columns */\"",
    ];

    /// Every line of elements but the last before a comment on a line of its own, a label or the end of
    /// its list has no room for the first element of the next.
    fn check_filled(out: &str) {
        let len = |s: &str| s.chars().count();
        // The elements on a line and whether a comment ends it; none if it isn't a line of elements.
        let elements = |l: &str| -> Option<(usize, bool)> {
            let code = l.find(" // c").map_or(l, |i| &l[..i]);
            (l.starts_with("        ") && code.ends_with(',')).then_some((len(code), len(code) < len(l)))
        };
        for (a, b) in out.lines().zip(out.lines().skip(1)) {
            let (Some((wide, commented)), Some(_)) = (elements(a), elements(b)) else { continue };
            assert!(wide <= WIDTH, "{a}");
            if commented || b.trim_start().starts_with("/* l") {
                continue;
            }
            // With the comment before its comma.
            let next = b.trim_start().split(',').next().unwrap();
            assert!(wide + 1 + len(next) + 1 > WIDTH, "room for {next:?}:\n{a}\n{b}");
        }
    }

    #[test]
    fn a_list_of_short_elements_is_filled_however_spaced() {
        let mut rng = Rng(0xF111);
        for case in 0..cases() {
            let n = usize::try_from(case % 300).unwrap() + 1;
            let mut row = || (0..n).map(|_| rng.pick(SHORT)).collect::<Vec<_>>().join(",");
            let nested = case % 7 == 0;
            let text = if nested {
                format!("fn f() {{ let m = [[{}],[{}]]; }}", row(), row())
            } else {
                format!("fn f() {{ let t = [{}]; g({}); }}", row(), row())
            };
            assert!(holds_however_spaced(&text, &mut rng), "{text}");
            if !nested {
                check_filled(&format(&text).unwrap());
            }
        }
    }

    #[test]
    fn a_table_with_comments_is_filled_between_them() {
        // Adds `s` to both, with other space after it.
        let add = |to: [&mut String; 2], rng: &mut Rng, s: &str| {
            for out in to {
                out.push_str(s);
                out.push_str(rng.pick(&["", " ", "\n", "  \n    "]));
            }
        };
        let mut rng = Rng(0x7AB1E);
        for case in 0..cases() {
            let n = usize::try_from(case % 300).unwrap() + 1;
            // From a comment every other element to a few in a table.
            let often = *[50, 10, 2].get(rng.below(3)).unwrap();
            // The same table twice, with other line breaks: only a comment that ends a line keeps its own.
            let (mut one, mut two) = (String::from("fn f() { let t = ["), String::from("fn f() { let t = ["));
            let mut lines = 0usize;
            for i in 0..n {
                if rng.chance(often) {
                    // A label: its element is on the same line.
                    for out in [&mut one, &mut two] {
                        out.push_str(rng.pick(&["/* l */", "/* l */ ", "/* l */\t"]));
                    }
                }
                let value = rng.pick(SHORT);
                add([&mut one, &mut two], &mut rng, value);
                if i + 1 < n || rng.chance(50) {
                    // With no comma after it, one on a line of its own would stay there.
                    if rng.chance(often) {
                        add([&mut one, &mut two], &mut rng, "/* before */");
                    }
                    add([&mut one, &mut two], &mut rng, ",");
                }
                if rng.chance(often) {
                    let comment = rng.pick(&[" // c\n", "\n// c own line\n", " // c\n// c\n"]);
                    for out in [&mut one, &mut two] {
                        // On the line of what is before it, or not.
                        out.truncate(out.trim_end().len());
                        out.push_str(comment);
                    }
                    lines += 1;
                }
            }
            for out in [&mut one, &mut two] {
                out.push_str("]; }");
            }
            assert!(holds(&one) && holds(&two), "{one}");
            let out = format(&one).unwrap();
            // Blank lines are kept before a comment on its own line and a label, and nowhere else.
            let squeezed = |s: &str| s.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
            assert_eq!(squeezed(&out), squeezed(&format(&two).unwrap()), "line breaks matter, in:\n{one}\nand:\n{two}");
            check_filled(&out);
            assert!(lines == 0 || out.contains("[\n"), "a comment that ends a line breaks its list:\n{out}");
        }
    }

    #[test]
    fn a_label_stays_on_the_line_of_its_argument() {
        let mut rng = Rng(0x1ABE1);
        let mut broken = 0u64;
        for case in 0..cases() {
            let n = usize::try_from(case % 300).unwrap() + 1;
            let open = rng.pick(&["g(", "[", "S { "]);
            let mut text = format!("fn f() {{ {open}");
            // What must be on one line of the result.
            let mut together = Vec::new();
            for i in 0..n {
                let long = rng.pick(&["", "_long_enough_for_a_line", "()"]);
                let arg = if open == "S { " { format!("f{i}: 1") } else { format!("a{i}{long}") };
                if rng.chance(50) {
                    // Labels may have been on a line of their own, with the argument.
                    text.push_str(rng.pick(&["", " ", "\n", "\n\n  "]));
                    let label = rng.pick(&["/**/", "/* é */", "/* a */ /* b */"]);
                    text.push_str(&format!("{label}{}{arg}", rng.pick(&["", " ", "\t"])));
                    together.push(format!("{label} {arg}"));
                } else {
                    text.push_str(&arg);
                }
                match rng.below(4) {
                    0 => {
                        text.push_str(&format!(" /* t{i} */,"));
                        together.push(format!("{arg} /* t{i} */"));
                    }
                    1 => {
                        // Nothing after it on its line: about the argument before it.
                        text.push_str(&format!(", /* t{i} */\n"));
                        let comma = if i + 1 < n { "," } else { "" };
                        together.push(format!("{arg}{comma} /* t{i} */"));
                    }
                    _ => text.push(','),
                }
            }
            text.push_str(if open == "[" {
                "]; }"
            } else if open == "g(" {
                "); }"
            } else {
                "}; }"
            });
            assert!(holds(&text), "{text}");
            let out = format(&text).unwrap();
            broken += u64::from(out.lines().count() > 3);
            for t in &together {
                // The last argument's comma is there only in a broken list.
                let found = out.contains(t.as_str()) || out.contains(&t.replacen(" /* t", ", /* t", 1));
                assert!(found, "{t:?} is not on one line in:\n{out}\nfrom:\n{text}");
            }
            for l in out.lines() {
                // A label is never at the end of a line: only `t` comments are.
                assert!(!l.ends_with("*/") || l.rfind("/* t") == l.rfind("/*"), "{l:?} in:\n{out}\nfrom:\n{text}");
            }
        }
        assert!(broken > cases() / 2 && broken < cases(), "{broken} broken lists");
    }
}
