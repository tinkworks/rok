//! Places in a text as the protocol counts them: a line, and a column in the client's encoding.
//!
//! A line ends in `\n`, `\r\n` or a `\r` alone, as the protocol says. The compiler's own messages count only
//! `\n`, so a line number here is not always theirs; the byte offset both are made from is.

use std::borrow::Cow;

use crate::cli::json::Json;

/// What a column counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Encoding {
    /// Bytes.
    Utf8,
    /// UTF-16 code units: what every client knows.
    Utf16,
}

impl Encoding {
    pub(super) fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16 => "utf-16",
        }
    }

    fn width(self, c: char) -> usize {
        match self {
            Encoding::Utf8 => c.len_utf8(),
            Encoding::Utf16 => c.len_utf16(),
        }
    }

    fn length(self, text: &str) -> usize {
        match self {
            Encoding::Utf8 => text.len(),
            Encoding::Utf16 => text.chars().map(char::len_utf16).sum(),
        }
    }
}

/// A line and a column, both from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Position {
    pub(super) line: usize,
    pub(super) column: usize,
}

impl Position {
    /// `None` if this isn't a position.
    pub(super) fn from_json(json: &Json) -> Option<Position> {
        Some(Position { line: integer(json.get("line")?)?, column: integer(json.get("character")?)? })
    }

    pub(super) fn to_json(self) -> Json {
        Json::object([("line", self.line.into()), ("character", self.column.into())])
    }
}

/// The protocol's `uinteger`, which has at most 31 bits.
fn integer(json: &Json) -> Option<usize> {
    let Json::Number(n) = json else { return None };
    n.parse().ok().filter(|&n| n <= 0x7FFF_FFFF)
}

/// Where a position is in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Found {
    /// On the edge of a character.
    pub(super) offset: usize,
    /// The position is between the two halves of a UTF-16 pair: in the middle of the character at `offset`.
    pub(super) split: bool,
}

/// Where each line of a text starts. Kept up to date through edits, so that one costs no search of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Lines(Vec<usize>);

/// Whether a line starts at `at`: just after a line's end, and not inside a `\r\n`.
fn starts(text: &[u8], at: usize) -> bool {
    let Some(before) = at.checked_sub(1) else { return true };
    match text.get(before) {
        Some(b'\n') => true,
        Some(b'\r') => text.get(at) != Some(&b'\n'),
        _ => false,
    }
}

impl Lines {
    pub(super) fn new(text: &str) -> Lines {
        let bytes = text.as_bytes();
        let ends = bytes.iter().enumerate().filter(|&(_, &b)| b == b'\n' || b == b'\r').map(|(i, _)| i.saturating_add(1));
        Lines(std::iter::once(0).chain(ends.filter(|&at| starts(bytes, at))).collect())
    }

    /// After `old` bytes at `start` became `new` bytes, which gave `text`.
    pub(super) fn replaced(&mut self, text: &str, start: usize, old: usize, new: usize) {
        // Whether a line starts at a place follows from the bytes on both sides of it. So only from `start`
        // to the end of what was replaced, both included, can that have changed.
        let old_end = start.saturating_add(old);
        let from = self.0.partition_point(|&at| at < start);
        let to = self.0.partition_point(|&at| at <= old_end);
        for at in self.0.iter_mut().skip(to) {
            *at = at.saturating_sub(old).saturating_add(new);
        }
        let bytes = text.as_bytes();
        let new_end = start.saturating_add(new);
        self.0.splice(from..to, (start..=new_end).filter(|&at| starts(bytes, at)));
    }

    /// The bytes of a line without its end; at the end of the text if there is no such line.
    fn line(&self, text: &str, line: usize) -> (usize, usize) {
        let Some(&start) = self.0.get(line) else { return (text.len(), text.len()) };
        let end = self.0.get(line.saturating_add(1)).copied().unwrap_or(text.len());
        let own = text.get(start..end).unwrap_or_default();
        let own = own.strip_suffix('\n').unwrap_or(own);
        let own = own.strip_suffix('\r').unwrap_or(own);
        (start, start.saturating_add(own.len()))
    }

    /// A column after the line's end is the end, and a line after the last is the end of the text. A
    /// column in bytes that is inside a character is that character's start.
    pub(super) fn find(&self, text: &str, at: Position, encoding: Encoding) -> Found {
        let (start, end) = self.line(text, at.line);
        let own = text.get(start..end).unwrap_or_default();
        if encoding == Encoding::Utf8 {
            return Found { offset: start.saturating_add(own.floor_char_boundary(at.column)), split: false };
        }
        let mut column = 0usize;
        for (i, c) in own.char_indices() {
            let next = column.saturating_add(encoding.width(c));
            if next > at.column {
                return Found { offset: start.saturating_add(i), split: column < at.column };
            }
            column = next;
        }
        Found { offset: end, split: false }
    }
}

/// Finds the positions of offsets in one text. Each is counted from the last one found or from its line's start, whichever
/// is nearer, so many that are close to each other on one long line take one pass over it.
pub(super) struct Locator<'a> {
    text: &'a str,
    lines: Cow<'a, Lines>,
    encoding: Encoding,
    /// The last offset found, and where it is.
    last: (usize, Position),
}

impl<'a> Locator<'a> {
    pub(super) fn new(text: &'a str, lines: &'a Lines, encoding: Encoding) -> Locator<'a> {
        Locator { text, lines: Cow::Borrowed(lines), encoding, last: (0, Position::default()) }
    }

    /// Of a text whose lines nobody has found yet.
    pub(super) fn of(text: &'a str, encoding: Encoding) -> Locator<'a> {
        Locator { text, lines: Cow::Owned(Lines::new(text)), encoding, last: (0, Position::default()) }
    }

    pub(super) fn position(&mut self, offset: usize) -> Position {
        let offset = self.text.floor_char_boundary(offset);
        // The first line starts at 0, so there is always one before.
        let line = self.lines.0.partition_point(|&start| start <= offset).saturating_sub(1);
        let start = self.lines.0.get(line).copied().unwrap_or(0);
        let length = |from: usize, to: usize| self.encoding.length(self.text.get(from..to).unwrap_or_default());
        let column = match self.last {
            (at, last) if last.line == line && at <= offset => last.column.saturating_add(length(at, offset)),
            (at, last) if last.line == line && at.saturating_sub(offset) < offset.saturating_sub(start) => {
                last.column.saturating_sub(length(offset, at))
            }
            _ => length(start, offset),
        };
        self.last = (offset, Position { line, column });
        self.last.1
    }

    /// The protocol's range from `start` to `end`.
    pub(super) fn range(&mut self, start: usize, end: usize) -> Json {
        let start = self.position(start);
        Json::object([("start", start.to_json()), ("end", self.position(end).to_json())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testgen::Rng;

    // An emoji, a letter with a combining accent, a tab, and each end of a line.
    const TEXT: &str = "a😀b\r\n\te\u{301}x\rlast\n";

    #[test]
    fn a_position_in_each_encoding() {
        let lines = Lines::new(TEXT);
        let b = TEXT.find('b').unwrap();
        let x = TEXT.find('x').unwrap();
        for (encoding, b_column, x_column) in [(Encoding::Utf8, 5, 4), (Encoding::Utf16, 3, 3)] {
            let mut places = Locator::new(TEXT, &lines, encoding);
            for (offset, position) in [
                (b, Position { line: 0, column: b_column }),
                (x, Position { line: 1, column: x_column }),
                (TEXT.find("last").unwrap(), Position { line: 2, column: 0 }),
                (TEXT.len(), Position { line: 3, column: 0 }),
                (0, Position::default()),
            ] {
                assert_eq!(places.position(offset), position, "{encoding:?}");
                assert_eq!(lines.find(TEXT, position, encoding), Found { offset, split: false });
            }
        }
    }

    #[test]
    fn positions_in_any_order_are_those_counted_from_the_start() {
        let mut rng = Rng(0x0010_CA70);
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            let text = TEXT.repeat(3) + &"é😀x".repeat(9);
            let mut places = Locator::of(&text, encoding);
            for _ in 0..500 {
                let offset = rng.below(text.len() + 2);
                assert_eq!(places.position(offset), Locator::of(&text, encoding).position(offset), "{offset}");
            }
        }
    }

    #[test]
    fn a_position_that_is_nowhere_is_the_nearest_before() {
        let lines = Lines::new(TEXT);
        let find = |line, column, encoding| lines.find(TEXT, Position { line, column }, encoding);
        let at = |offset| Found { offset, split: false };
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            // Never between `\r` and `\n`.
            assert_eq!(find(0, 7, encoding), at(6));
            assert_eq!(find(0, 0x7FFF_FFFF, encoding), at(6));
            assert_eq!(find(4, 0, encoding), at(TEXT.len()));
        }
        assert_eq!(find(0, 3, Encoding::Utf8), at(1));
        assert_eq!(find(0, 2, Encoding::Utf16), Found { offset: 1, split: true });
    }

    #[test]
    fn only_a_uinteger_is_a_line_or_a_column() {
        let read = |n: &str| Position::from_json(&crate::cli::json::parse(&format!(r#"{{"line":{n},"character":0}}"#)).unwrap());
        assert_eq!(read("2147483647"), Some(Position { line: 0x7FFF_FFFF, column: 0 }));
        for bad in ["-1", "1.0", "1e3", "2147483648", "99999999999999999999999", "\"1\"", "null"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn an_edit_leaves_the_lines_that_a_search_finds() {
        const PIECES: &[&str] = &["a", "\n", "\r", "\r\n", "😀", "bc"];
        let mut rng = Rng(0x0011_4E50);
        for _ in 0..2000 {
            let mut text = String::new();
            let mut lines = Lines::new("");
            for _ in 0..12 {
                let [a, b] = [0; 2].map(|_| text.floor_char_boundary(rng.below(text.len() + 1)));
                let (start, end) = (a.min(b), a.max(b));
                let new: String = (0..rng.below(5)).map(|_| rng.pick(PIECES)).collect();
                text.replace_range(start..end, &new);
                lines.replaced(&text, start, end - start, new.len());
                assert_eq!(lines, Lines::new(&text), "{text:?}");
            }
        }
    }
}
