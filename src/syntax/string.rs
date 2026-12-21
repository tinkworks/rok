//! String literals: where one ends, its escapes and the text it stands for. The rules are in docs/syntax.md.
//!
//! The lexer and [`unescape`] read an escape with the same function, so they can't disagree on one.

use std::borrow::Cow;

use super::Diagnostic;
use super::lexer::{at, span, utf8_len};

/// The end of the string whose opening quote is at `i`: after its closing quote or, unfinished, at the
/// end of its line. Records an error for a string without its closing quote and for each bad escape.
pub(super) fn scan(b: &[u8], i: usize, errors: &mut Vec<Diagnostic>) -> usize {
    let mut end = i.saturating_add(1);
    loop {
        let rest = b.get(end..).unwrap_or_default();
        end = end.saturating_add(rest.iter().position(|&c| matches!(c, b'"' | b'\\' | b'\n' | b'\r')).unwrap_or(rest.len()));
        let next = end.saturating_add(1);
        match b.get(end) {
            Some(b'"') => return next,
            Some(b'\\') if matches!(b.get(next), None | Some(b'\n' | b'\r')) => {
                // Nothing to escape on this line: only the string is unfinished.
                end = next;
                break;
            }
            Some(b'\\') => {
                let (after, read) = escape(b, end);
                if let Err(message) = read {
                    errors.push(Diagnostic { span: span(end, after), message });
                }
                end = after;
            }
            _ => break,
        }
    }
    errors.push(Diagnostic { span: span(i, end), message: "unterminated string" });
    end
}

/// The text a string literal stands for, from its source text with its quotes, as
/// [`Tree::token_text`](super::Tree::token_text) gives it. Its bytes are the literal's value, always
/// UTF-8. Borrowed if the literal has no escape.
///
/// Every text has an answer, so that a literal with errors can be used too: a bad escape stands for
/// U+FFFD, the replacement character, and a missing closing quote for nothing.
pub fn unescape(literal: &str) -> Cow<'_, str> {
    let body = literal.strip_prefix('"').unwrap_or(literal);
    let mut out = String::new();
    let mut from = 0usize;
    loop {
        let rest = body.get(from..).unwrap_or_default();
        let plain = rest.find(['"', '\\']).unwrap_or(rest.len());
        let text = rest.get(..plain).unwrap_or_default();
        let next = from.saturating_add(plain);
        if at(body.as_bytes(), next) != b'\\' {
            if from == 0 {
                return Cow::Borrowed(text);
            }
            out.push_str(text);
            return Cow::Owned(out);
        }
        out.push_str(text);
        let (after, read) = escape(body.as_bytes(), next);
        out.push(read.unwrap_or(char::REPLACEMENT_CHARACTER));
        from = after;
    }
}

/// The escape whose `\` is at `i`: where it ends, always past the `\`, and its character or what is
/// wrong with it. A bad one ends before the first byte that can't belong to it, never past a quote it
/// doesn't escape.
fn escape(b: &[u8], i: usize) -> (usize, Result<char, &'static str>) {
    let one = i.saturating_add(1);
    let two = i.saturating_add(2);
    let c = match b.get(one) {
        Some(b'n') => '\n',
        Some(b'r') => '\r',
        Some(b't') => '\t',
        Some(b'0') => '\0',
        Some(b'\\') => '\\',
        Some(b'"') => '"',
        Some(b'x') => {
            let digits = hex(b.get(two..).unwrap_or_default(), 2);
            let end = two.saturating_add(digits.len());
            let read = match value(digits) {
                _ if digits.len() < 2 => Err("expected two hex digits after `\\x`"),
                Some(c) if c.is_ascii() => Ok(c),
                _ => Err("`\\x` goes up to 7F: use `\\u{…}`"),
            };
            return (end, read);
        }
        Some(b'u') if at(b, two) != b'{' => return (two, Err("expected `{` after `\\u`")),
        Some(b'u') => {
            let open = two.saturating_add(1);
            let digits = hex(b.get(open..).unwrap_or_default(), usize::MAX);
            let end = open.saturating_add(digits.len());
            if at(b, end) != b'}' {
                return (end, Err("expected hex digits and a `}` after `\\u{`"));
            }
            let read = if matches!(digits.len(), 1..=6) {
                value(digits).ok_or("not a character: a surrogate, or above 10FFFF")
            } else {
                Err("`\\u{…}` takes one to six hex digits")
            };
            return (end.saturating_add(1), read);
        }
        // The whole character, so that the span and what follows stay on characters.
        Some(&c) => return (one.saturating_add(utf8_len(c)).min(b.len()), Err("unknown escape")),
        None => return (one, Err("unknown escape")),
    };
    (two, Ok(c))
}

/// The hex digits `b` starts with, at most `max`.
fn hex(b: &[u8], max: usize) -> &[u8] {
    let n = b.iter().take(max).take_while(|c| c.is_ascii_hexdigit()).count();
    b.get(..n).unwrap_or_default()
}

/// The character with this number in hex, if there is one.
fn value(digits: &[u8]) -> Option<char> {
    let digits = std::str::from_utf8(digits).ok()?;
    u32::from_str_radix(digits, 16).ok().and_then(char::from_u32)
}

#[cfg(test)]
mod tests {
    use super::super::{Kind, Span, lex, parse};
    use super::*;

    type Pieces<'t> = Vec<(Kind, &'t str)>;
    type Errors<'t> = Vec<(&'t str, &'static str)>;

    /// The tokens of `text` but `Eof`, as text, and its errors, in the order of their spans.
    fn read(text: &str) -> (Pieces<'_>, Errors<'_>) {
        let tree = parse(text).unwrap();
        let tokens = tree.tokens();
        let kinds = (0..tokens.len().saturating_sub(1)).map(|t| (tokens.kind(t), tree.token_text(text, t))).collect();
        let mut lexed = lex(text).unwrap().errors;
        lexed.sort_by_key(|d| d.span.start);
        let errors = lexed.iter().map(|d| (&text[d.span.start as usize..d.span.end as usize], d.message)).collect();
        (kinds, errors)
    }

    #[test]
    fn a_string_is_one_token_with_its_exact_text() {
        for s in
            [r#""""#, r#""Hello, world!""#, r#""a \"b\" \\""#, r#""// no /* comment */ here""#, r#""fn f() { }""#, "\"é€😀\tx\"", r#""'""#]
        {
            // At the end of the text, and with tokens against it on both sides.
            assert_eq!(read(s), (vec![(Kind::Str, s)], vec![]));
            assert_eq!(read(&format!("a{s}b")).0, [(Kind::Ident, "a"), (Kind::Str, s), (Kind::Ident, "b")]);
            assert_eq!(read(&format!("{s}{s}")).0, [(Kind::Str, s), (Kind::Str, s)]);
        }
    }

    #[test]
    fn a_string_longer_than_a_mask_word_ends_at_its_quote() {
        for n in 0..200 {
            let s = format!("\"{}\"", "a ".repeat(n));
            assert_eq!(read(&format!("{s}+x")).0, [(Kind::Str, s.as_str()), (Kind::Plus, "+"), (Kind::Ident, "x")]);
        }
    }

    #[test]
    fn a_quote_in_a_comment_starts_no_string() {
        assert_eq!(read("a // \"b\nc /* \" */ d"), (vec![(Kind::Ident, "a"), (Kind::Ident, "c"), (Kind::Ident, "d")], vec![]));
    }

    #[test]
    fn an_unfinished_string_ends_with_its_line() {
        for end in ["", "\n", "\r\n", "\r"] {
            for s in ["\"", "\"abc", "\"abc // d ", "\"é", "\"abc\\", "\"abc\\\""] {
                let text = format!("{s}{end}");
                assert_eq!(read(&text), (vec![(Kind::Str, s)], vec![(s, "unterminated string")]), "{text:?}");
            }
        }
        // The next line is read as if nothing had happened.
        let (tokens, errors) = read("\"a;\r\nb \"c\"");
        assert_eq!(tokens, [(Kind::Str, "\"a;"), (Kind::Ident, "b"), (Kind::Str, "\"c\"")]);
        assert_eq!(errors, [("\"a;", "unterminated string")]);
    }

    #[test]
    fn a_bad_escape_is_an_error_at_the_escape_and_the_string_goes_on() {
        let unknown = "unknown escape";
        let braces = "expected hex digits and a `}` after `\\u{`";
        let digits = "`\\u{…}` takes one to six hex digits";
        let number = "not a character: a surrogate, or above 10FFFF";
        let two = "expected two hex digits after `\\x`";
        for (escape, bad, message) in [
            (r"\q", r"\q", unknown),
            (r"\'", r"\'", unknown),
            (r"\é", r"\é", unknown),
            (r"\😀", r"\😀", unknown),
            (r"\ ", r"\ ", unknown),
            (r"\u", r"\u", "expected `{` after `\\u`"),
            (r"\u0041", r"\u", "expected `{` after `\\u`"),
            (r"\u{", r"\u{", braces),
            (r"\u{41", r"\u{41", braces),
            (r"\u{4_1}", r"\u{4", braces),
            (r"\u{é}", r"\u{", braces),
            (r"\u{}", r"\u{}", digits),
            (r"\u{0000041}", r"\u{0000041}", digits),
            (r"\u{D800}", r"\u{D800}", number),
            (r"\u{dfff}", r"\u{dfff}", number),
            (r"\u{110000}", r"\u{110000}", number),
            (r"\x", r"\x", two),
            (r"\x4", r"\x4", two),
            (r"\x4g", r"\x4", two),
            (r"\x80", r"\x80", "`\\x` goes up to 7F: use `\\u{…}`"),
        ] {
            let s = format!("\"a{escape}\"");
            let text = format!("{s};\\");
            let (tokens, errors) = read(&text);
            assert_eq!(tokens, [(Kind::Str, s.as_str()), (Kind::Semi, ";"), (Kind::ErrorToken, "\\")]);
            assert_eq!(errors, [(bad, message), ("\\", "unexpected character")], "{s}");
            assert_eq!(unescape(&s), format!("a\u{FFFD}{}", &escape[bad.len()..]), "{s}");
        }
        assert_eq!(read(r#""\q\u{}"#).1, [(r#""\q\u{}"#, "unterminated string"), (r"\q", unknown), (r"\u{}", digits)]);
    }

    #[test]
    fn escapes_stand_for_their_characters() {
        assert_eq!(unescape(r#""\n\r\t\0\\\"""#).as_bytes(), b"\n\r\t\0\\\"");
        assert_eq!(unescape(r#""\x00\x41\x7f\x7F""#), "\0A\x7F\x7F");
        assert_eq!(unescape(r#""\u{0}\u{e9}\u{20AC}\u{01F600}\u{D7FF}\u{E000}\u{10FFFF}""#), "\0é€😀\u{D7FF}\u{E000}\u{10FFFF}");
        assert_eq!(unescape(r#""\\n""#), r"\n");
    }

    #[test]
    fn a_literal_without_escapes_is_borrowed() {
        for (s, value) in [("\"\"", ""), ("\"é // x\"", "é // x"), ("\"open", "open"), ("\"", "")] {
            assert!(matches!(unescape(s), Cow::Borrowed(v) if v == value), "{s}");
        }
        assert!(matches!(unescape("\"\\n\""), Cow::Owned(_)));
    }

    /// The rules of docs/syntax.md again, a character at a time and with no code shared: the string at
    /// the start of `text`, as its length in bytes, its value and the spans of its errors.
    #[expect(clippy::arithmetic_side_effects, reason = "test code: indexes and lengths of a short text")]
    fn model(text: &str) -> (usize, String, Vec<Span>) {
        let chars: Vec<char> = text.chars().collect();
        let bytes = |n: usize| chars[..n].iter().map(|c| c.len_utf8()).sum::<usize>();
        let is = |n: usize, c: char| chars.get(n) == Some(&c);
        let line_end = |n: usize| n >= chars.len() || is(n, '\n') || is(n, '\r');
        let (mut value, mut errors, mut n) = (String::new(), Vec::new(), 1);
        while !line_end(n) && !is(n, '"') {
            if !is(n, '\\') {
                value.push(chars[n]);
                n += 1;
                continue;
            }
            let start = n;
            n += 1;
            if line_end(n) {
                value.push('\u{FFFD}');
                break;
            }
            let letter = chars[n];
            n += 1;
            let mut number = 0u32;
            let mut digits = 0;
            let good = match letter {
                'x' => {
                    while digits < 2 && n < chars.len() && chars[n].is_ascii_hexdigit() {
                        number = number * 16 + chars[n].to_digit(16).unwrap();
                        (n, digits) = (n + 1, digits + 1);
                    }
                    digits == 2 && number < 0x80
                }
                'u' if is(n, '{') => {
                    n += 1;
                    while n < chars.len() && chars[n].is_ascii_hexdigit() {
                        number = number.saturating_mul(16).saturating_add(chars[n].to_digit(16).unwrap());
                        (n, digits) = (n + 1, digits + 1);
                    }
                    let closed = is(n, '}');
                    n += usize::from(closed);
                    closed && (1..=6).contains(&digits) && number < 0x11_0000 && !(0xD800..0xE000).contains(&number)
                }
                _ => {
                    let known = [('n', 10), ('r', 13), ('t', 9), ('0', 0), ('\\', 92), ('"', 34)];
                    let found = known.iter().find(|(c, _)| *c == letter);
                    number = found.map_or(0, |(_, v)| *v);
                    found.is_some()
                }
            };
            value.push(if good { char::from_u32(number).unwrap() } else { '\u{FFFD}' });
            if !good {
                errors.push(span(bytes(start), bytes(n)));
            }
        }
        if is(n, '"') {
            n += 1;
        } else {
            errors.push(span(0, bytes(n)));
        }
        (bytes(n), value, errors)
    }

    #[test]
    fn every_short_literal_reads_as_the_model_says() {
        // Every text of up to five of these after a quote, damaged ones included.
        const PARTS: [&str; 14] = ["\"", "\\", "n", "0", "x", "u", "{", "}", "7", "D800", "10FFFF", "é", "\r", "/*"];
        let mut texts = vec![String::from("\"")];
        let mut from = 0;
        for _ in 0..5 {
            let to = texts.len();
            for i in from..to {
                texts.extend(PARTS.iter().map(|p| format!("{}{p}", texts[i])).collect::<Vec<_>>());
            }
            from = to;
        }
        for text in &texts {
            let (len, value, spans) = model(text);
            let mut errors = Vec::new();
            assert_eq!(scan(text.as_bytes(), 0, &mut errors), len, "{text:?}");
            assert_eq!(errors.iter().map(|d| d.span).collect::<Vec<_>>(), spans, "{text:?}");
            assert_eq!(unescape(&text[..len]), value, "{text:?}");
        }
    }
}
