//! The text of an open document, and the smallest edits from one text to another.

use std::borrow::Cow;

use super::position::{Encoding, Lines, Locator, Position};
use crate::cli::json::Json;

/// The text of an open document, as the client has it.
#[derive(Clone, Debug)]
pub(super) struct Buffer {
    pub(super) text: String,
    pub(super) lines: Lines,
}

/// One of a notification's changes, in the text that the one before it left.
#[derive(Clone, Debug)]
pub(super) struct Change {
    /// `None` for the whole text.
    range: Option<(Position, Position)>,
    text: String,
}

impl Change {
    /// `None` if this isn't a change.
    pub(super) fn from_json(json: &Json) -> Option<Change> {
        let range = match json.get("range") {
            None => None,
            Some(range) => Some((Position::from_json(range.get("start")?)?, Position::from_json(range.get("end")?)?)),
        };
        Some(Change { range, text: json.get("text")?.as_str()?.into() })
    }
}

impl Buffer {
    pub(super) fn new(text: String) -> Buffer {
        let lines = Lines::new(&text);
        Buffer { text, lines }
    }

    pub(super) fn apply(&mut self, change: Change, encoding: Encoding) {
        let Some((a, b)) = change.range else {
            *self = Buffer::new(change.text);
            return;
        };
        let start = self.lines.find(&self.text, a.min(b), encoding);
        let end = self.lines.find(&self.text, a.max(b), encoding);
        // A client whose strings are UTF-16 can cut a character in two. Half of one isn't text here, so
        // U+FFFD stands for it: one unit too, so that every later position is still right.
        let half = |split: bool| if split { "\u{fffd}" } else { "" };
        let new: Cow<'_, str> =
            if start.split || end.split { [half(start.split), &change.text, half(end.split)].concat().into() } else { change.text.into() };
        let split = self.text.get(end.offset..).and_then(|rest| rest.chars().next()).filter(|_| end.split);
        let to = end.offset.saturating_add(split.map_or(0, char::len_utf8));
        self.text.replace_range(start.offset..to, &new);
        self.lines.replaced(&self.text, start.offset, to.saturating_sub(start.offset), new.len());
    }
}

/// Bytes of the old text, and what to put there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edit<'a> {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) new: Cow<'a, str>,
}

/// What formatting may change: space, a byte-order mark, and a comma or a semicolon that a comment was in front of.
fn is_loose(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | '\u{FEFF}')
}

/// The edits that make `new`, the formatted text, of `old`: in order, none overlapping. They touch only what
/// [`is_loose`] says, so a cursor or a marker on code stays where it is. It takes one pass, where a diff of any two
/// texts would need a search. If the texts differ in more, one last edit replaces the rest.
pub(super) fn edits<'a>(old: &str, new: &'a str) -> Vec<Edit<'a>> {
    let mut edits = Vec::new();
    let (mut at, mut to) = (0usize, 0usize);
    loop {
        let (rest, target) = (old.get(at..).unwrap_or_default(), new.get(to..).unwrap_or_default());
        let same = rest.floor_char_boundary(common(rest.as_bytes().iter(), target.as_bytes().iter()));
        let (rest, target) = (&rest[same..], &target[same..]);
        (at, to) = (at.saturating_add(same), to.saturating_add(same));
        if rest.is_empty() && target.is_empty() {
            return edits;
        }
        let loose = |s: &str| s.len().saturating_sub(s.trim_start_matches(is_loose).len());
        let (mut gone, mut put) = (loose(rest), loose(target));
        if rest[gone..].chars().next() != target[put..].chars().next() {
            (gone, put) = (rest.len(), target.len());
        }
        // The end that both have is no change.
        let shared = common(rest.as_bytes()[..gone].iter().rev(), target.as_bytes()[..put].iter().rev());
        let kept = gone.saturating_sub(shared);
        let kept = kept.saturating_add(rest[kept..].bytes().take_while(|b| b & 0xC0 == 0x80).count());
        let shared = gone.saturating_sub(kept);
        edits.push(edit(old, at, at.saturating_add(kept), &target[..put.saturating_sub(shared)]));
        (at, to) = (at.saturating_add(gone), to.saturating_add(put));
    }
}

/// How many bytes both begin with.
fn common<'a>(a: impl Iterator<Item = &'a u8>, b: impl Iterator<Item = &'a u8>) -> usize {
    a.zip(b).take_while(|(a, b)| a == b).count()
}

/// No position is between `\r` and `\n`, so an edit that starts or ends there takes in the other one.
fn edit<'a>(old: &str, start: usize, end: usize, new: &'a str) -> Edit<'a> {
    let byte = |at: usize| old.as_bytes().get(at);
    let inside = |at: usize| at.checked_sub(1).and_then(byte) == Some(&b'\r') && byte(at) == Some(&b'\n');
    match (inside(start), inside(end)) {
        (false, false) => Edit { start, end, new: new.into() },
        (first, last) => Edit {
            start: start.saturating_sub(usize::from(first)),
            end: end.saturating_add(usize::from(last)),
            new: [if first { "\r" } else { "" }, new, if last { "\n" } else { "" }].concat().into(),
        },
    }
}

/// As the protocol's `TextEdit[]`.
pub(super) fn to_json(edits: &[Edit<'_>], mut places: Locator<'_>) -> Json {
    let one = |e: &Edit<'_>| Json::object([("range", places.range(e.start, e.end)), ("newText", (&*e.new).into())]);
    Json::Array(edits.iter().map(one).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testgen::{Rng, damaged, program};

    fn change(range: Option<[usize; 4]>, text: &str) -> Change {
        let range = range.map(|[a, b, c, d]| (Position { line: a, column: b }, Position { line: c, column: d }));
        Change { range, text: text.into() }
    }

    #[test]
    fn a_change_in_each_encoding() {
        for (encoding, after) in [(Encoding::Utf8, 5), (Encoding::Utf16, 3)] {
            let mut b = Buffer::new("a😀b\r\nc".into());
            b.apply(change(Some([0, after, 0, after + 1]), "é"), encoding);
            assert_eq!(b.text, "a😀é\r\nc");
            // The ends may come in the wrong order.
            b.apply(change(Some([1, 0, 0, 99]), ""), encoding);
            assert_eq!(b.text, "a😀éc");
            b.apply(change(None, "x\ny"), encoding);
            assert_eq!((b.text.as_str(), &b.lines), ("x\ny", &Lines::new("x\ny")));
        }
    }

    #[test]
    fn half_a_character_keeps_its_width() {
        let cut = |range| {
            let mut b = Buffer::new("a😀b😀c".into());
            b.apply(change(Some(range), "-"), Encoding::Utf16);
            assert_eq!(b.lines, Lines::new(&b.text));
            b.text
        };
        assert_eq!(cut([0, 2, 0, 2]), "a\u{fffd}-\u{fffd}b😀c");
        assert_eq!(cut([0, 2, 0, 4]), "a\u{fffd}-😀c");
        assert_eq!(cut([0, 0, 0, 2]), "-\u{fffd}b😀c");
        assert_eq!(cut([0, 2, 0, 5]), "a\u{fffd}-\u{fffd}c");
    }

    fn applied(old: &str, edits: &[Edit<'_>]) -> String {
        let (mut out, mut at) = (String::new(), 0);
        for e in edits {
            out.push_str(&old[at..e.start]);
            out.push_str(&e.new);
            at = e.end;
        }
        out + &old[at..]
    }

    #[test]
    fn an_edit_is_no_larger_than_the_change() {
        let one = |old: &str, new: &str| {
            let edits = edits(old, new);
            assert_eq!(applied(old, &edits), new);
            edits.into_iter().map(|e| (e.start, e.end, e.new.into_owned())).collect::<Vec<_>>()
        };
        assert_eq!(one("fn f() {}\n", "fn f() {}\n"), []);
        assert_eq!(one("a  b", "a b"), [(2, 3, String::new())]);
        assert_eq!(one("{\n  x\n}", "{\n    x\n}"), [(4, 4, "  ".into())]);
        assert_eq!(one("f(a,b)", "f(a, b)"), [(4, 4, " ".into())]);
        assert_eq!(one("a // c\n, b", "a, // c\nb"), [(1, 1, ",".into()), (7, 9, String::new())]);
        // From `\r\n` to `\n`: never a position between the two.
        assert_eq!(one("a\r\nb", "a\nb"), [(1, 3, "\n".into())]);
        assert_eq!(one("a\r\n\r\nb", "a\n\nb"), [(1, 5, "\n\n".into())]);
        // More than formatting does.
        assert_eq!(one("a é c", "a è c"), [(2, 4, "è".into())]);
        assert_eq!(one("", "é"), [(0, 0, "é".into())]);
    }

    #[test]
    fn edits_of_random_texts_give_the_new_text() {
        const PIECES: &[&str] = &["a", "b", " ", "\n", "\r\n", "\r", ",", "é", "è", "\u{a0}", "\u{2003}", "\u{2002}", "😀"];
        let mut rng = Rng(0x000E_D175);
        for _ in 0..20_000 {
            let [old, new] = [0; 2].map(|_| (0..rng.below(9)).map(|_| rng.pick(PIECES)).collect::<String>());
            let edits = edits(&old, &new);
            assert_eq!(applied(&old, &edits), new, "{old:?}");
            assert!(edits.windows(2).all(|w| w[0].end <= w[1].start), "{old:?} {new:?}");
        }
    }

    #[test]
    fn formatting_a_random_program_moves_no_code() {
        let (mut formatted, mut rng) = (0, Rng(0x00F0_4A47));
        for seed in 0..600 {
            let text = if seed % 3 == 0 { damaged(seed, &mut rng) } else { program(seed, seed % 2 == 0) };
            let Ok(new) = crate::fmt::format(&text) else { continue };
            formatted += 1;
            let edits = edits(&text, &new);
            assert_eq!(applied(&text, &edits), new);
            for e in edits {
                assert!(text[e.start..e.end].chars().chain(e.new.chars()).all(is_loose), "{e:?} in {text}");
            }
        }
        assert!(formatted > 300, "{formatted}");
    }
}
