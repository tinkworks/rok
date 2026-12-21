//! `rok fmt`: the lossless tree printed in one layout, with no options. The rules are in docs/fmt.md.
//!
//! Three passes, none recursive: the nodes mark where lines break and where lists open and close, a
//! search for `//` and `/*` finds where comments may be, and the printer writes the text, with the
//! space between two tokens from a table of their kinds, deciding at each list's opening whether it
//! fits on its line. Where the text is formatted already, the printer copies runs of it.

// Offsets, widths and columns come from the text: checked math only.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::sync::OnceLock;

use crate::syntax::{self, Diagnostic, Kind, NodeId, Span, TooLarge, Tree};

/// The widest a line may be, in characters, before a list on it is broken one element per line.
pub const WIDTH: usize = 100;

const INDENT: &str = "    ";
const SPACES: &str = "                                                                ";

/// Why a text was not formatted. It is then left as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The text doesn't parse: a file with errors is never changed.
    Syntax(Vec<Diagnostic>),
    /// The text is 4 GiB or more.
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax(d) => write!(f, "{} syntax error(s): not formatted", d.len()),
            Error::TooLarge => TooLarge.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Formats a whole file.
pub fn format(text: &str) -> Result<String, Error> {
    let tree = syntax::parse(text).map_err(|TooLarge| Error::TooLarge)?;
    format_tree(&tree, text)
}

/// Formats a file already parsed; `text` must be the text `tree` was parsed from.
pub fn format_tree(tree: &Tree, text: &str) -> Result<String, Error> {
    if !tree.diagnostics().is_empty() {
        return Err(Error::Syntax(tree.diagnostics().to_vec()));
    }
    let layout = Layout::new(tree, text);
    Ok(layout.print())
}

// What comes before a token, in the low three bits of its layout. A soft break is a line break in a list
// that is broken and the space after it (or none) in one that fits. The nodes set the others; a token
// they leave at `NONE` gets `NONE` or `SPACE` from its kind and the kind before it (`spacing`).
const NONE: u16 = 0;
const SPACE: u16 = 1;
/// The token starts a line: a statement, a field, the `}` of a block that isn't empty.
const HARD: u16 = 2;
/// The token starts an item: a line, with one blank line before it.
const ITEM: u16 = 3;
const SOFT_NONE: u16 = 4;
const SOFT_SPACE: u16 = 5;
const CLASS: u16 = 0b111;

/// `{` of a block or a struct's fields: one level deeper after it.
const PUSH: u16 = 1 << 3;
/// The closing token of a block, a struct's fields or a list: back one level.
const POP: u16 = 1 << 4;
/// Opens a list that may be broken: arguments, parameters, array elements, a struct literal's fields.
const LIST: u16 = 1 << 5;
/// A list's trailing comma: dropped when the list fits on one line.
const TRAILING: u16 = 1 << 6;
/// A prefix operator: no space after it.
const PREFIX: u16 = 1 << 8;
/// `(` of a call or of parameters, `[` of an index: no space before it.
const ATTACHED: u16 = 1 << 9;
/// The close of a list without a trailing comma: one is added when the list is broken.
const NEEDS_COMMA: u16 = 1 << 10;
/// `Eof`.
const END: u16 = 1 << 11;

/// The flags but the class.
const FLAGS: u16 = PUSH | POP | LIST | TRAILING | NEEDS_COMMA | END;
/// What the printer must look at: a flag, or a class but `NONE` and `SPACE` (the bits of `HARD` and
/// `SOFT_NONE` cover `HARD`, `ITEM` and both soft classes).
const SLOW: u16 = FLAGS | HARD | SOFT_NONE;

/// A comment. It is printed before the token it precedes, or, if that is a `,` or `;`, before the
/// next token, so that a comma never starts a line.
#[derive(Clone, Copy, Debug)]
struct Comment {
    span: Span,
    /// `LineComment` or `BlockComment`.
    kind: Kind,
    /// On a line of its own in the text: at the start of the file or after a line break.
    own_line: bool,
    /// A blank line before it.
    blank: bool,
    /// A block comment over several lines.
    multi: bool,
}

impl Comment {
    fn is_line(&self) -> bool {
        self.kind == Kind::LineComment
    }
}

struct Layout<'a> {
    tree: &'a Tree,
    text: &'a str,
    lay: Vec<u16>,
    /// Where `//` or `/*` is in the text, in order: every comment starts at one, and no token does.
    /// Some are inside comments.
    slashes: Vec<u32>,
}

/// One level of the printer's stack: a block, a struct's fields or a list.
#[derive(Clone, Copy)]
struct Frame {
    indent: usize,
    /// A block, fields or a broken list: its soft breaks are line breaks.
    broken: bool,
}

fn word(k: Kind) -> bool {
    matches!(
        k,
        Kind::Ident
            | Kind::Int
            | Kind::Float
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
    )
}

/// Every kind of punctuation, and a word of each kind: the tokens of a file without errors.
const PUNCTUATION: &str = "( ) { } [ ] , ; : . -> = == != < <= > >= << >> <<= >>= + - * / % += -= *= /= %= & && &= | || |= ^ ^= !";
const WORDS: &str = "x 1 1.5 break continue else false fn if let loop mut return struct true while";

const SLOTS: usize = 1 << 15;

#[inline]
fn slot(p: Kind, k: Kind, attached: bool) -> usize {
    // Kinds are below 128.
    (usize::from(attached) << 14) | (usize::from(p as u8 & 127) << 7) | usize::from(k as u8 & 127)
}

/// The space between two kinds of token on a line, by [`slot`]: computed once, since two pieces of
/// punctuation glue or not by their kinds alone.
fn spacing() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![1u8; SLOTS];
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
                    if let Some(c) = table.get_mut(slot(p, k, attached)) {
                        *c = u8::try_from(flat_space(p, pt, k, kt, attached)).unwrap_or(1);
                    }
                }
            }
        }
        table
    })
}

/// The space between a token of kind `p` and text `pt` and the next, of kind `k` and text `kt`, on a
/// line; `attached` after a prefix operator and before a call's `(` or an index's `[`.
fn flat_space(p: Kind, pt: &str, k: Kind, kt: &str, attached: bool) -> u16 {
    let none = matches!(k, Kind::Comma | Kind::Semi | Kind::Colon | Kind::Dot | Kind::RParen | Kind::RBracket | Kind::Eof)
        || matches!(p, Kind::LParen | Kind::LBracket | Kind::Dot)
        || attached
        || (k == Kind::RBrace && p == Kind::LBrace);
    if !none || k == Kind::Eof {
        return if none { NONE } else { SPACE };
    }
    // Never glue two tokens into others: `& &x` is not `&&x`. Nor print `--x`, which reads as a
    // decrement.
    if word(p) && word(k) || (p == Kind::Minus && k == Kind::Minus) {
        return SPACE;
    }
    if word(p) || word(k) {
        return NONE;
    }
    let both = format!("{pt}{kt}");
    let apart = syntax::lex(&both)
        .is_ok_and(|ts| ts.len() == 3 && ts.kind(0) == p && ts.kind(1) == k && ts.trivia_before(1).start == ts.trivia_before(1).end);
    if apart { NONE } else { SPACE }
}

fn set_class(lay: &mut [u16], t: usize, class: u16) {
    if let Some(l) = lay.get_mut(t) {
        *l = (*l & !CLASS) | class;
    }
}

fn or(lay: &mut [u16], t: usize, flag: u16) {
    if let Some(l) = lay.get_mut(t) {
        *l |= flag;
    }
}

impl<'a> Layout<'a> {
    fn new(tree: &'a Tree, text: &'a str) -> Self {
        let tokens = tree.tokens();
        let n = tokens.len();
        let mut layout = Layout { tree, text, lay: vec![NONE; n], slashes: Vec::new() };
        layout.mark_nodes();
        layout.find_slashes();
        or(&mut layout.lay, n.saturating_sub(1), END);
        layout
    }

    fn kind(&self, t: usize) -> Kind {
        self.tree.tokens().kind(t)
    }

    fn token_text(&self, t: usize) -> &'a str {
        self.tree.token_text(self.text, t)
    }

    /// Lines, levels and lists, from the nodes.
    fn mark_nodes(&mut self) {
        let tree = self.tree;
        let count = u32::try_from(tree.len()).unwrap_or(u32::MAX);
        for id in (0..count).map(NodeId) {
            let kind = tree.kind(id);
            let (start, end) = tree.token_range(id);
            if end <= start {
                continue;
            }
            let last = end.saturating_sub(1);
            match kind {
                Kind::File => {
                    for c in tree.children_rev(id) {
                        set_class(&mut self.lay, tree.token_range(c).0, ITEM);
                    }
                }
                Kind::Block | Kind::FieldList => {
                    or(&mut self.lay, start, PUSH);
                    or(&mut self.lay, last, POP);
                    let mut any = false;
                    for c in tree.children_rev(id) {
                        set_class(&mut self.lay, tree.token_range(c).0, HARD);
                        any = true;
                    }
                    if any {
                        set_class(&mut self.lay, last, HARD);
                        if kind == Kind::FieldList && self.kind(last.saturating_sub(1)) != Kind::Comma {
                            or(&mut self.lay, last, NEEDS_COMMA);
                        }
                    }
                }
                Kind::ParamList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr => self.mark_list(id, kind, start, last),
                Kind::IndexExpr => {
                    if let Some(base) = tree.children_rev(id).last() {
                        or(&mut self.lay, tree.token_range(base).1, ATTACHED);
                    }
                }
                Kind::PrefixExpr | Kind::RefExpr | Kind::RefType => or(&mut self.lay, start, PREFIX),
                _ => {}
            }
        }
    }

    fn mark_list(&mut self, id: NodeId, kind: Kind, start: usize, close: usize) {
        let open = if kind == Kind::StructExpr { start.saturating_add(1) } else { start };
        if matches!(kind, Kind::ParamList | Kind::ArgList) {
            or(&mut self.lay, open, ATTACHED);
        }
        let first = open.saturating_add(1);
        if close <= first {
            return;
        }
        let (edge, between) = if kind == Kind::StructExpr { (SOFT_SPACE, SOFT_SPACE) } else { (SOFT_NONE, SOFT_SPACE) };
        or(&mut self.lay, open, LIST);
        or(&mut self.lay, close, POP);
        set_class(&mut self.lay, first, edge);
        set_class(&mut self.lay, close, edge);
        // The commas are the list's own tokens: those between its elements.
        let mut at = close;
        for c in self.tree.children_rev(id) {
            let (s, e) = self.tree.token_range(c);
            for t in e..at {
                if self.kind(t) == Kind::Comma {
                    if t.saturating_add(1) == close {
                        or(&mut self.lay, t, TRAILING);
                    } else {
                        set_class(&mut self.lay, t.saturating_add(1), between);
                    }
                }
            }
            at = s;
        }
        if self.kind(close.saturating_sub(1)) != Kind::Comma {
            or(&mut self.lay, close, NEEDS_COMMA);
        }
    }

    fn find_slashes(&mut self) {
        let b = self.text.as_bytes();
        let mut from = 0usize;
        while let Some(i) = self.text.get(from..).and_then(|r| r.find('/')) {
            let at = from.saturating_add(i);
            if matches!(b.get(at.saturating_add(1)), Some(b'/' | b'*')) {
                self.slashes.push(u32::try_from(at).unwrap_or(u32::MAX));
            }
            from = at.saturating_add(1);
        }
    }

    /// Whether the gap before token `t` has a comment: a `//` or `/*` before `t`, past `slashes[j]`.
    #[inline]
    fn has_comment(&self, j: usize, t: usize) -> bool {
        self.slashes.get(j).is_some_and(|&at| at < self.tree.tokens().span(t).start)
    }

    /// The first of `slashes[j..]` past the start of token `t`.
    fn skip_slashes(&self, mut j: usize, t: usize) -> usize {
        let start = self.tree.tokens().span(t).start;
        while self.slashes.get(j).is_some_and(|&at| at < start) {
            j = j.saturating_add(1);
        }
        j
    }

    /// The space before token `t`, whose layout is `l`, if no line or list decided it.
    #[inline]
    fn class(&self, t: usize, l: u16) -> u16 {
        let class = l & CLASS;
        if class != NONE || t == 0 {
            return class;
        }
        let tokens = self.tree.tokens();
        let prev = t.saturating_sub(1);
        let (p, k) = (tokens.kind(prev), tokens.kind(t));
        if p == Kind::Int && k == Kind::Dot {
            // `t.0 .1` is not `t.0.1`.
            return if tokens.kind(t.saturating_add(1)) == Kind::Int { SPACE } else { NONE };
        }
        let attached = l & ATTACHED != 0 || self.lay.get(prev).is_some_and(|&pl| pl & PREFIX != 0);
        u16::from(spacing().get(slot(p, k, attached)).copied().unwrap_or(1))
    }

    /// Adds the comments in the gap before token `t` to `out`.
    fn comments_before(&self, t: usize, out: &mut Vec<Comment>) {
        let mut newlines = 0usize;
        let mut first = t == 0;
        for (kind, span) in syntax::trivia(self.text, self.tree.tokens().trivia_before(t)) {
            let piece = self.text.get(span.start as usize..span.end as usize).unwrap_or_default();
            if kind == Kind::Whitespace {
                newlines = newlines.saturating_add(piece.bytes().filter(|&b| b == b'\n').count());
                continue;
            }
            let multi = kind == Kind::BlockComment && piece.contains('\n');
            out.push(Comment { span, kind, own_line: first || newlines > 0, blank: newlines > 1, multi });
            newlines = 0;
            first = false;
        }
    }

    /// The comments in the gap before token `t`, for `fits`: their width on a line, a space and the
    /// comment each, and whether one of them ends a line.
    fn comment_width(&self, t: usize) -> (usize, bool) {
        let mut found = Vec::new();
        self.comments_before(t, &mut found);
        let mut w = 0usize;
        let mut ends = false;
        for c in &found {
            let text = self.text.get(c.span.start as usize..c.span.end as usize).unwrap_or_default();
            w = w.saturating_add(text.chars().count()).saturating_add(2);
            ends |= c.is_line() || c.own_line || c.multi;
        }
        (w, ends)
    }

    /// The flat width of token `t` and the space before it.
    #[inline]
    fn flat_width(&self, t: usize, l: u16) -> usize {
        let space = usize::from(matches!(self.class(t, l), SPACE | SOFT_SPACE));
        let span = self.tree.tokens().span(t);
        let len = if l & TRAILING != 0 { 0 } else { span.end.saturating_sub(span.start) as usize };
        space.saturating_add(len)
    }

    /// Whether the list opened at `open` fits on one line from column `col`, with what follows it up to
    /// the next place a line may break. Its close is where the levels opened after it are closed.
    fn fits(&self, open: usize, col: usize, slashes: usize) -> bool {
        let mut w = col.saturating_add(self.token_text(open).len());
        let mut j = slashes;
        let mut t = open.saturating_add(1);
        let mut inside = true;
        let mut depth = 1usize;
        // Comments before a `,` or `;`, printed after it: they count for the token after.
        let (mut carried, mut carried_ends) = (0usize, false);
        loop {
            let Some(&l) = self.lay.get(t) else { return w <= WIDTH };
            let (mut cw, mut ends) = (0usize, false);
            if self.has_comment(j, t) {
                (cw, ends) = self.comment_width(t);
                j = self.skip_slashes(j, t);
            }
            if matches!(self.kind(t), Kind::Comma | Kind::Semi) {
                carried = carried.saturating_add(cw);
                carried_ends |= ends;
                (cw, ends) = (0, false);
            } else {
                cw = cw.saturating_add(carried);
                ends |= carried_ends;
                (carried, carried_ends) = (0, false);
            }
            if !inside && (l & CLASS >= HARD || ends) {
                // A broken list around it adds a comma before its close.
                let comma = usize::from(l & POP != 0 && l & NEEDS_COMMA != 0);
                return w.saturating_add(comma) <= WIDTH;
            }
            if inside && (matches!(l & CLASS, HARD | ITEM) || ends) {
                return false;
            }
            // Past the close, a trailing comma is in the broken list around this one, and printed.
            let kept = usize::from(!inside && l & TRAILING != 0);
            w = w.saturating_add(self.flat_width(t, l)).saturating_add(kept).saturating_add(cw);
            if w > WIDTH {
                return false;
            }
            if !inside && l & LIST != 0 {
                return true;
            }
            if inside && l & POP != 0 {
                depth = depth.saturating_sub(1);
                inside = depth > 0;
            } else if l & (PUSH | LIST) != 0 {
                depth = depth.saturating_add(1);
            }
            t = t.saturating_add(1);
        }
    }

    #[expect(clippy::too_many_lines, reason = "one loop over the tokens, with its fast paths inline (bench/README.md)")]
    fn print(&self) -> String {
        let mut p = Printer::new(self.text);
        let mut frames = vec![Frame { indent: 0, broken: true }];
        let mut j = 0usize;
        // Comments not printed yet: those of the gap before this token, and before a `,` or `;` before it.
        let mut pending: Vec<Comment> = Vec::new();
        let mut need_newline = false;
        let mut after_comment = false;
        let tokens = self.tree.tokens();
        let table = spacing();
        let (mut pk, mut pl) = (Kind::Eof, 0u16);
        // Where the next comment may be.
        let mut next_slash = self.slashes.first().copied().unwrap_or(u32::MAX);
        for (t, &l) in self.lay.iter().enumerate() {
            let k = tokens.kind(t);
            let span = tokens.span(t);
            // The class the nodes gave, or the space the kinds give; the first token is an item or `Eof`.
            let from_kinds = u16::from(table.get(slot(pk, k, l & ATTACHED != 0 || pl & PREFIX != 0)).copied().unwrap_or(1));
            let mut class = if l & CLASS == NONE { from_kinds } else { l & CLASS };
            if pk == Kind::Int && k == Kind::Dot {
                class = self.class(t, l);
            }
            (pk, pl) = (k, l);
            let comments = next_slash < span.start;
            if !comments && pending.is_empty() && !need_newline && !after_comment {
                // Most tokens: a space or none, then the token.
                if l & SLOW == 0 {
                    p.token(span, class == SPACE);
                    p.after_open = false;
                    continue;
                }
                // Then a statement or field, the `{` of a block and its `}`, and lists.
                let Frame { indent, broken } = frames.last().copied().unwrap_or(Frame { indent: 0, broken: true });
                match (l & FLAGS, class) {
                    // In a list on one line.
                    (0, SOFT_NONE | SOFT_SPACE) if !broken => {
                        p.token(span, class == SOFT_SPACE);
                        p.after_open = false;
                        continue;
                    }
                    (POP, SOFT_NONE | SOFT_SPACE) if !broken => {
                        frames.pop();
                        p.token(span, class == SOFT_SPACE);
                        p.after_open = false;
                        continue;
                    }
                    (LIST, NONE | SPACE) => {
                        p.token(span, class == SPACE);
                        let col = p.col.saturating_sub(span.end.saturating_sub(span.start) as usize);
                        let broken = broken && !self.fits(t, col, j);
                        frames.push(Frame { indent: if broken { indent.saturating_add(1) } else { indent }, broken });
                        p.after_open = broken;
                        continue;
                    }
                    (0, HARD) => {
                        if !p.copy_line(indent, false, span) {
                            let blank = !p.after_open && self.blank_before(t);
                            p.line(indent, blank, span);
                        }
                        p.after_open = false;
                        continue;
                    }
                    (PUSH, NONE | SPACE) => {
                        p.token(span, class == SPACE);
                        frames.push(Frame { indent: indent.saturating_add(1), broken: true });
                        p.after_open = true;
                        continue;
                    }
                    (POP, HARD) => {
                        frames.pop();
                        let indent = frames.last().map_or(0, |f| f.indent);
                        if !p.copy_line(indent, false, span) {
                            p.line(indent, false, span);
                        }
                        p.after_open = false;
                        continue;
                    }
                    _ => {}
                }
            }
            let top = frames.last().copied().unwrap_or(Frame { indent: 0, broken: true });
            if l & POP != 0 && l & NEEDS_COMMA != 0 && top.broken {
                p.push(",");
            }
            if comments {
                self.comments_before(t, &mut pending);
                j = self.skip_slashes(j, t);
                next_slash = self.slashes.get(j).copied().unwrap_or(u32::MAX);
            }
            let mut blank_due = class == ITEM;
            let hold = matches!(k, Kind::Comma | Kind::Semi);
            let now = if hold { Vec::new() } else { std::mem::take(&mut pending) };
            for c in now {
                let raw = self.text.get(c.span.start as usize..c.span.end as usize).unwrap_or_default();
                let lines;
                let text = if c.is_line() {
                    raw.trim_end()
                } else if c.multi {
                    lines = trim_lines(raw);
                    &lines
                } else {
                    raw
                };
                // As written and on one line: copied from the text where it is in place already.
                let copy = text.len() == raw.len() && !c.multi && raw.is_ascii();
                if c.own_line || need_newline || p.is_empty() {
                    let blank = (c.blank || blank_due) && !p.after_open;
                    if !(copy && p.copy_line(top.indent, blank, c.span)) {
                        p.newline(top.indent, blank);
                        p.push(text);
                    }
                    blank_due = false;
                    need_newline = true;
                } else {
                    if copy {
                        p.token(c.span, true);
                    } else {
                        p.push(" ");
                        p.push(text);
                    }
                    need_newline = c.is_line();
                }
                p.after_open = false;
                after_comment = true;
            }
            if l & END != 0 {
                break;
            }
            if l & TRAILING != 0 && !top.broken {
                continue;
            }
            if l & POP != 0 {
                frames.pop();
            }
            let here = frames.last().copied().unwrap_or(Frame { indent: 0, broken: true });
            let soft = matches!(class, SOFT_NONE | SOFT_SPACE);
            if need_newline || matches!(class, HARD | ITEM) || (soft && top.broken) {
                // A line break and the indentation in the text already, with no blank line: copied.
                if blank_due || !p.copy_line(here.indent, false, span) {
                    let blank = match class {
                        ITEM => blank_due || self.blank_before(t),
                        HARD if l & POP == 0 => self.blank_before(t),
                        _ => false,
                    };
                    p.line(here.indent, blank && !p.after_open, span);
                }
            } else {
                let space = !p.is_empty()
                    && (matches!(class, SPACE | SOFT_SPACE) || (after_comment && !matches!(self.kind(t), Kind::RParen | Kind::RBracket)));
                p.token(span, space);
            }
            let col = p.col.saturating_sub(span.end.saturating_sub(span.start) as usize);
            need_newline = false;
            after_comment = false;
            p.after_open = false;
            if l & PUSH != 0 {
                frames.push(Frame { indent: here.indent.saturating_add(1), broken: true });
                p.after_open = true;
            } else if l & LIST != 0 {
                let broken = here.broken && !self.fits(t, col, j);
                let indent = if broken { here.indent.saturating_add(1) } else { here.indent };
                frames.push(Frame { indent, broken });
                p.after_open = broken;
            }
        }
        p.finish()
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

/// A comment's lines without the spaces at their ends.
fn trim_lines(text: &str) -> String {
    text.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n")
}

/// The output. Where it is the same as the text, as in a file already formatted, it is not copied a
/// token at a time but as a run of the text, `run.0..run.1`, copied when something else is written.
struct Printer<'a> {
    text: &'a str,
    out: String,
    run: (usize, usize),
    /// Characters on the current line.
    col: usize,
    /// The last thing printed opened a block or a broken list: no blank line after it.
    after_open: bool,
}

impl<'a> Printer<'a> {
    fn new(text: &'a str) -> Self {
        let out = String::with_capacity(text.len().saturating_add(text.len() / 8));
        Printer { text, out, run: (0, 0), col: 0, after_open: false }
    }

    /// Nothing printed yet.
    fn is_empty(&self) -> bool {
        self.out.is_empty() && self.run.0 == self.run.1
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
        self.col = self.col.saturating_add(to.saturating_sub(from));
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
            self.col = self.col.wrapping_add(end.wrapping_sub(prev));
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
        let width = indent.saturating_mul(INDENT.len());
        let (start, end) = (span.start as usize, span.end as usize);
        let prev = self.run.1;
        let breaks = 1usize.saturating_add(usize::from(blank));
        if self.is_empty() || start.checked_sub(prev) != Some(breaks.saturating_add(width)) {
            return false;
        }
        let gap = self.text.as_bytes().get(prev..start).unwrap_or_default();
        let (nl, sp) = gap.split_at(breaks.min(gap.len()));
        if nl.iter().all(|&b| b == b'\n') && sp.iter().all(|&b| b == b' ') {
            self.run.1 = end;
            self.col = width.saturating_add(end.saturating_sub(start));
            return true;
        }
        false
    }

    /// Ends the line, with a blank line if asked, and indents the next. Nothing at the start of the file.
    fn newline(&mut self, indent: usize, blank: bool) {
        self.flush();
        if !self.out.is_empty() {
            self.out.push('\n');
            if blank {
                self.out.push('\n');
            }
        }
        let width = indent.saturating_mul(INDENT.len());
        let mut left = width;
        while left > 0 {
            let n = left.min(SPACES.len());
            self.out.push_str(SPACES.get(..n).unwrap_or_default());
            left = left.saturating_sub(n);
        }
        self.col = width;
    }

    fn finish(mut self) -> String {
        self.flush();
        if !self.out.is_empty() {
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
            "fn f() { g(if a { 1 } else { 2 }); }",
            "fn f() {\n    g(\n        if a {\n            1\n        } else {\n            2\n        },\n    );\n}\n",
        );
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
            "// lead\nfn f() { // after the brace\n    let a = 1; /* inline */\n    let b = 2;\n    // own line\n\n    // after a blank\n    g(a, /* c */ b);\n} // end\n// tail\n",
        );
        // A comment before a comma or a semicolon goes after it, and a line comment breaks its list.
        check("fn f() { g(a /* c */, b) /* d */; }", "fn f() {\n    g(a, /* c */ b); /* d */\n}\n");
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
            assert!(matches!(format(text), Err(Error::Syntax(d)) if !d.is_empty()), "{text:?}");
        }
    }

    #[test]
    fn the_fixture_is_formatted() {
        let text = include_str!("../tests/fixtures/subset.rok");
        assert_eq!(format(text).unwrap(), text);
    }
}

/// Property tests over the generated programs of `testgen`: formatting is a fixed point, keeps every
/// token but a list's trailing comma and every comment, and leaves a file with errors alone.
#[cfg(test)]
mod props {
    use super::*;
    use crate::testgen::{PIECES, Rng, damaged, program};

    const CASES: u64 = 1000;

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

    /// Every comment, without the spaces at the ends of its lines.
    fn comments(text: &str) -> Vec<String> {
        let tree = syntax::parse(text).unwrap();
        let ts = tree.tokens();
        let mut out = Vec::new();
        for t in 0..ts.len() {
            for (kind, span) in syntax::trivia(text, ts.trivia_before(t)) {
                let piece = text.get(span.start as usize..span.end as usize).unwrap();
                match kind {
                    Kind::LineComment => out.push(piece.trim_end().to_owned()),
                    Kind::BlockComment => out.push(trim_lines(piece)),
                    _ => {}
                }
            }
        }
        out
    }

    /// Formats `text` and checks every property; false if it has errors and was refused.
    fn holds(text: &str) -> bool {
        let out = match format(text) {
            Ok(out) => out,
            Err(Error::Syntax(d)) => {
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
        for line in out.lines() {
            assert!(!line.ends_with([' ', '\t', '\r']), "trailing space: {line:?}\nin:\n{out}");
        }
        true
    }

    #[test]
    fn a_generated_program_formats_to_a_fixed_point_and_keeps_its_tokens() {
        for seed in 0..CASES {
            let text = program(seed, false);
            assert!(holds(&text), "seed {seed}: {:?}\n{text}", syntax::parse(&text).map(|t| t.diagnostics().to_vec()));
        }
    }

    #[test]
    fn a_program_with_long_names_breaks_its_lists_and_still_holds() {
        let mut broken = 0usize;
        for seed in 0..CASES {
            let text = program(seed, true);
            assert!(holds(&text), "seed {seed}: {:?}\n{text}", syntax::parse(&text).map(|t| t.diagnostics().to_vec()));
            broken = broken.saturating_add(usize::from(format(&text).is_ok_and(|f| f.contains("(\n"))));
        }
        assert!(broken > 50, "only {broken} programs broke a list");
    }

    #[test]
    fn a_damaged_program_is_formatted_or_left_alone() {
        let mut rng = Rng(0x00DA_3A6E);
        let (mut formatted, mut refused) = (0usize, 0usize);
        for seed in 0..CASES {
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
        for _ in 0..CASES.saturating_mul(4) {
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
}
