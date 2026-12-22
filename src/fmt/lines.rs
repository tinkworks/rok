//! The printer: from one line start to the next.

use super::comments::{After, Comment, Place, tight};
use super::exprs::{Groups, Shape};
use super::print::{INDENT, Printer, column, is_break};
use super::spacing::{ASK, ONE, slot, spacing};
use super::{
    BREAK, CLOSE, CLOSE_COMMA, DOT, ELEM, FORCE, GUARD, ITEM, Kind, LINE, Layout, NEEDS_COMMA, OP, OPEN, POP, PUSH, RHS, TRAILING, WEAK,
    WIDTH,
};

/// One level of the printer's stack: a block, a struct's fields or a group.
#[derive(Clone, Copy)]
pub(super) struct Frame {
    /// The first token past the group; a block's frame ends at its `}` instead.
    pub(super) end: usize,
    /// The level of the line the group starts on, and that of the lines in it.
    pub(super) base: usize,
    pub(super) indent: usize,
    /// Not on one line.
    pub(super) broken: bool,
    /// A list of short elements, or patterns joined by `|`: as many on a line as fit.
    pub(super) fill: bool,
    /// The column it starts at.
    pub(super) col: usize,
}

const BLOCK: usize = usize::MAX;

/// The tokens from one that starts a line up to the next that does.
pub(super) struct Line {
    pub(super) to: usize,
    /// Where the last token ends in the text.
    pub(super) end: usize,
    /// What the tokens after the first are, all together, and what the last is.
    pub(super) flags: u16,
    pub(super) last: u16,
    /// The space between them is as it must be, and no comma is dropped.
    pub(super) neat: bool,
}

/// The printer's state between two tokens.
pub(super) struct State<'a> {
    pub(super) p: Printer<'a>,
    pub(super) frames: Vec<Frame>,
    /// Comments not printed yet: those of the gap before this token, and before a `,` or `;` before it.
    pub(super) pending: Vec<Comment>,
    /// The first item not begun yet.
    pub(super) next_item: usize,
    pub(super) groups: Groups,
}

impl State<'_> {
    pub(super) fn top(&self) -> Frame {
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

impl<'a> Layout<'a> {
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
            let last_resort = mark == WEAK && st.groups.mark(t) & GUARD == 0;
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
                || self.may_stand_apart(st, t) && line_indent > column(st.frames.iter().rev().find(|f| f.end > t).map_or(0, |f| f.indent));
            if past && (line_ends || (mark != 0 && (end.is_some() || !last_resort)) || own_brace()) {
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

    /// The same, but not behind `return` or `break`: in an arm of a `when` a line break there ends the arm.
    fn may_stand_apart(&self, st: &State<'_>, t: usize) -> bool {
        self.is_open(st, t) && !matches!(self.kind(t.saturating_sub(1)), Kind::BreakKw | Kind::ReturnKw)
    }

    pub(super) fn print(&self, room: usize) -> String {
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
            let fill = matches!(g.shape, Shape::List { fill: true } | Shape::Patterns);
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
        let whole = st.groups.mark(i) & GUARD != 0;
        let col = st.p.col.saturating_add(usize::from(space));
        let next = column(top.base.saturating_add(1));
        // A break would not bring it further left.
        if col <= next {
            return true;
        }
        let first = top.indent == top.base;
        let fits = || self.fits(st, i, col, None, st.p.line_indent);
        match mark {
            WEAK if whole => self.fits(st, i, col, Some(top.end), st.p.line_indent),
            WEAK => fits(),
            OP if top.fill => fits(),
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
            _ => newline |= top.broken && self.may_stand_apart(st, i) && st.p.line_indent > column(indent),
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
}
