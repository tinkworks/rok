//! A file's bytes to the text that the lexer takes.

use std::fmt;

use super::code::Problem;
use super::{BYTE_ORDER_MARK, Diagnostic, Span};

/// A file isn't UTF-8 text: its one error, and the place for whoever shows it, who has no text to find it in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotUtf8 {
    /// Over the first bytes that are no character. An offset past 4 GiB is given as the last one there is.
    pub diagnostic: Diagnostic,
    /// From 1.
    pub line: usize,
    /// From 1, in characters.
    pub column: usize,
    /// The text before it.
    pub before: String,
}

impl fmt::Display for NotUtf8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.diagnostic.message)
    }
}

impl std::error::Error for NotUtf8 {}

/// The text of a file, or its one error if it isn't UTF-8. Every command and the language server read a
/// file through this, so that they say the same. A byte-order mark is left in the text, for the lexer,
/// and is no column.
pub fn decode(bytes: Vec<u8>) -> Result<String, NotUtf8> {
    String::from_utf8(bytes).map_err(|e| {
        let error = e.utf8_error();
        let start = error.valid_up_to();
        // No length: the file ends inside a character.
        let end = error.error_len().map_or(e.as_bytes().len(), |len| start.saturating_add(len));
        let mut before = e.into_bytes();
        before.truncate(start);
        let before = String::from_utf8(before).unwrap_or_default();
        let last = before.strip_prefix(BYTE_ORDER_MARK).unwrap_or(&before).rsplit('\n').next().unwrap_or_default();
        let offset = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
        NotUtf8 {
            diagnostic: Diagnostic::new(Span { start: offset(start), end: offset(end) }, Problem::NotUtf8),
            line: before.matches('\n').count().saturating_add(1),
            column: last.chars().count().saturating_add(1),
            before,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::Code;
    use super::*;

    #[test]
    fn text_comes_back_as_it_is() {
        for text in ["", "fn f() {}\r\n", "é€😀\0", "\u{FEFF}fn"] {
            assert_eq!(decode(text.into()).as_deref(), Ok(text));
        }
    }

    #[test]
    fn the_error_is_at_the_first_bad_byte() {
        for (bytes, start, end, line, column) in [
            (&b"\xFF"[..], 0, 1, 1, 1),
            (b"a\n\xC3\xA9b\x80\xFF", 5, 6, 2, 3),
            // Cut inside a character, by the end or by another one.
            (b"a\xE2\x82", 1, 3, 1, 2),
            (b"a\xE2\x82b", 1, 3, 1, 2),
            // A surrogate, an overlong `/`, UTF-16.
            (b"\n\n\xED\xA0\x80", 2, 3, 3, 1),
            (b"\xC0\xAF", 0, 1, 1, 1),
            // A byte-order mark before it is no column.
            (b"\xEF\xBB\xBFa\xFF", 4, 5, 1, 2),
            (b"\xFF\xFEf\0n\0", 0, 1, 1, 1),
        ] {
            let error = decode(bytes.to_vec()).unwrap_err();
            assert_eq!(error.diagnostic.span, Span { start, end }, "{bytes:?}");
            assert_eq!((error.line, error.column), (line, column), "{bytes:?}");
            assert_eq!(Some(error.before.as_bytes()), bytes.get(..start as usize), "{bytes:?}");
            assert_eq!((error.diagnostic.code, error.to_string().as_str()), (Code::NotUtf8, "not UTF-8 text"));
        }
    }
}
