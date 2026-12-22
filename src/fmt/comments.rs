//! Comments: what each is about, and where it goes.

use std::borrow::Cow;

use super::lines::State;
use super::{Kind, Layout, Span, TRAILING, syntax};

/// A comment. It is printed before the token it precedes; before a `,` or `;` inside a statement, a line
/// comment and those after it wait for the next token, so that a comma never starts a line.
#[derive(Clone, Copy, Debug)]
pub(super) struct Comment {
    pub(super) span: Span,
    /// `LineComment` or `BlockComment`.
    pub(super) kind: Kind,
    /// The line breaks between it and what is before it in the text; one at least at the start of the file.
    pub(super) breaks: usize,
    /// A block comment over several lines.
    pub(super) multi: bool,
    /// A block comment with code after it on the line it ends on, so about that code: a label. Not with
    /// a closing bracket, a `,` or a `;` there.
    pub(super) label: bool,
    /// A block comment right after `(` or `[`: no space before it.
    pub(super) tight: bool,
}

impl Comment {
    pub(super) fn is_line(&self) -> bool {
        self.kind == Kind::LineComment
    }

    /// On a line of its own in the text, but for what follows.
    pub(super) fn own_line(&self) -> bool {
        self.breaks > 0
    }
}

/// Where the comments before a token go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// The token starts a line, a statement's or a list element's: its labels start that line.
    Start,
    /// An element of a list on one line: so are its labels.
    Flat,
    /// Anywhere else.
    Inside,
}

/// Where the comments before a token leave it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum After {
    /// On the line they are on, if any.
    Same,
    /// It must start a line.
    Newline,
    /// Its labels have started its line: it goes after them.
    Label,
}

impl<'a> Layout<'a> {
    /// Whether the gap before token `t` has a comment.
    #[inline]
    pub(super) fn has_comment(&self, t: usize) -> bool {
        let gap = self.tree.tokens().trivia_before(t);
        gap.end.saturating_sub(gap.start) >= 2
            && self.text.as_bytes().get(gap.start as usize..gap.end as usize).is_some_and(|g| g.contains(&b'/'))
    }

    /// Adds the comments in the gap before token `t` to `out`.
    pub(super) fn comments_before(&self, t: usize, out: &mut Vec<Comment>) {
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

    /// A comment before the comma, just printed or dropped, before token `i`, with nothing after it.
    pub(super) fn printed_comment_before(&self, st: &State<'_>, i: usize) -> bool {
        let prev = i.saturating_sub(1);
        self.flags(prev) & TRAILING != 0 && !st.top().broken && {
            let gap = self.tree.tokens().trivia_before(prev);
            self.text.as_bytes().get(gap.start as usize..gap.end as usize).is_some_and(|g| g.contains(&b'/'))
        }
    }

    /// Adds a comma after the last element, and after block comments on its line.
    pub(super) fn add_comma(&self, st: &mut State<'a>) {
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
    pub(super) fn comments(&self, st: &mut State<'a>, indent: usize, blank_due: &mut bool, place: Place) -> After {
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

    pub(super) fn raw(&self, c: &Comment) -> &'a str {
        self.text.get(c.span.start as usize..c.span.end as usize).unwrap_or_default()
    }

    pub(super) fn comment_text(&self, c: &Comment) -> Cow<'a, str> {
        comment_text(self.raw(c), c.is_line())
    }

    /// A blank line in the text before token `t`, after the last comment before it.
    pub(super) fn blank_before(&self, t: usize) -> bool {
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
pub(super) fn tight(k: Kind) -> bool {
    matches!(k, Kind::RParen | Kind::RBracket | Kind::Comma | Kind::Semi)
}

/// A comment as printed: without the spaces, tabs and carriage returns at the end of a line comment, and
/// with `\n` for the CRLFs in a block comment. Nothing else of it changes.
pub(super) fn comment_text(raw: &str, line: bool) -> Cow<'_, str> {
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
