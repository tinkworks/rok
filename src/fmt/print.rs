//! The output: runs of the text, copied where they are right already.

use super::{Span, WIDTH};

pub(super) const INDENT: &str = "    ";
/// A blank line and the indentation of the next: a line break and `n` levels are a part of it.
const BREAKS: &str = "\n\n                                                              ";

/// The column where a line of this level starts.
pub(super) fn column(indent: usize) -> usize {
    indent.saturating_mul(INDENT.len())
}

/// The columns `text[from..to]` takes, which holds no line break: its characters.
#[inline]
pub(super) fn columns(text: &str, from: usize, to: usize) -> usize {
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

/// Whether the text from byte `from` to `to` is `breaks` line breaks (one or two) and the indentation of
/// level `indent`, and nothing else.
#[inline]
pub(super) fn is_break(text: &[u8], from: usize, to: usize, breaks: usize, indent: usize) -> bool {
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

/// The output. Where it is the same as the text, as in a file already formatted, it is not copied a
/// token at a time but as a run of the text, `run.0..run.1`, copied when something else is written.
pub(super) struct Printer<'a> {
    pub(super) text: &'a str,
    /// Where the next character that isn't ASCII is, or the end: up to there a byte is a column.
    pub(super) ascii: usize,
    pub(super) out: String,
    pub(super) run: (usize, usize),
    /// Something is printed: here, or before the first of these items.
    pub(super) begun: bool,
    /// Characters on the current line.
    pub(super) col: usize,
    /// Where the current line's first token or comment is.
    pub(super) line_indent: usize,
    /// The last thing printed opened a block or a broken list: no blank line after it.
    pub(super) after_open: bool,
}

impl<'a> Printer<'a> {
    /// Prints what is past byte `at`: the start of the text, or the end of an item.
    pub(super) fn new(text: &'a str, at: usize, room: usize) -> Self {
        let out = String::with_capacity(room);
        Printer { text, ascii: at, out, run: (at, at), begun: at > 0, col: 0, line_indent: 0, after_open: false }
    }

    /// The columns `text[from..to]` takes. Only a token or comment that isn't ASCII itself has its characters
    /// counted: what is copied goes forward through the text, but for comments held until after a comma,
    /// and those are copied only if they are ASCII.
    #[inline]
    pub(super) fn columns(&mut self, from: usize, to: usize) -> usize {
        if to <= self.ascii { to.saturating_sub(from) } else { self.count(from, to) }
    }

    #[cold]
    #[inline(never)]
    fn count(&mut self, from: usize, to: usize) -> usize {
        self.ascii = ascii_until(self.text, to);
        columns(self.text, from, to)
    }

    /// Nothing printed yet.
    pub(super) fn is_empty(&self) -> bool {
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
    pub(super) fn token(&mut self, span: Span, space: bool) {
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

    pub(super) fn push(&mut self, s: &str) {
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
    pub(super) fn line(&mut self, indent: usize, blank: bool, span: Span) {
        if !self.copy_line(indent, blank, span) {
            self.newline(indent, blank);
            self.copy(span.start as usize, span.end as usize);
        }
    }

    /// Prints the line break, indentation and token at `span` by copying them, if the text has just
    /// those right after what was printed last.
    #[inline]
    pub(super) fn copy_line(&mut self, indent: usize, blank: bool, span: Span) -> bool {
        let breaks = 1usize.saturating_add(usize::from(blank));
        if self.is_empty() || !is_break(self.text.as_bytes(), self.run.1, span.start as usize, breaks, indent) {
            return false;
        }
        self.start_copied(column(indent), span);
        true
    }

    /// Prints the token or comment at `span`, which starts a line in column `width`, with what is before it.
    #[inline]
    pub(super) fn start_copied(&mut self, width: usize, span: Span) {
        let (start, end) = (span.start as usize, span.end as usize);
        self.run.1 = end;
        self.col = width.saturating_add(self.columns(start, end));
        self.line_indent = width;
        self.after_open = false;
    }

    /// Prints the text up to byte `end`, the rest of a line, if with `more` columns it isn't too wide.
    #[inline]
    pub(super) fn copy_rest(&mut self, end: usize, more: usize) -> bool {
        let col = self.col.saturating_add(self.columns(self.run.1, end));
        let fits = col.saturating_add(more) <= WIDTH;
        if fits {
            (self.run.1, self.col) = (end, col);
        }
        fits
    }

    /// Ends the line, with a blank line if asked, and indents the next. Nothing at the start of the file.
    pub(super) fn newline(&mut self, indent: usize, blank: bool) {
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
    pub(super) fn finish(mut self, end: bool) -> String {
        let empty = self.is_empty();
        self.flush();
        if end && !empty {
            self.out.push('\n');
        }
        self.out
    }
}
