//! String literals: where one ends, its escapes and the text it stands for. The rules are in docs/syntax.md.
//!
//! The lexer and [`unescape`] read an escape with the same function, so they can't disagree on one.

use std::borrow::Cow;

use super::code::{Code, Problem};
use super::lexer::{IDENT, at, class, span, utf8_len, work};
use super::{Diagnostic, Kind, Span};

/// The end of the string whose opening quote is at `i`: after its closing quote or, unfinished, at the
/// end of its line. Records an error for each bad escape and each text-direction character, in order, and
/// last one for a string without its closing quote.
pub(super) fn scan(b: &[u8], i: usize, errors: &mut Vec<Diagnostic>) -> usize {
    let (end, stop) = text(b, i.saturating_add(1), false, errors);
    if stop != Stop::Quote {
        errors.push(Diagnostic::new(span(i, end), Problem::OpenString));
    }
    end
}

/// What ends a piece of a string's text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    Quote,
    /// The `{` before a value.
    Brace,
    /// The end of the line, or of the file.
    Line,
}

/// The end of the piece of text that starts at `end`, past what ends it but for a line break. In a string that
/// has `values`, `{{` and `}}` are braces and one `{` starts a value. Records errors as `scan` does.
pub(super) fn text(b: &[u8], mut end: usize, values: bool, errors: &mut Vec<Diagnostic>) -> (usize, Stop) {
    loop {
        let rest = b.get(end..).unwrap_or_default();
        let from = end;
        let stops = |&c: &u8| matches!(c, b'"' | b'\\' | b'\n' | b'\r') || values && matches!(c, b'{' | b'}');
        end = end.saturating_add(rest.iter().position(stops).unwrap_or(rest.len()));
        directions(b, from, end, Problem::DirectionInString, errors);
        let next = end.saturating_add(1);
        match b.get(end) {
            Some(b'"') => return (next, Stop::Quote),
            Some(&c @ (b'{' | b'}')) => {
                let double = b.get(next) == Some(&c);
                if !double && c == b'{' {
                    return (next, Stop::Brace);
                }
                if !double {
                    errors.push(Diagnostic::new(span(end, next), Problem::LoneBrace));
                }
                end = if double { next.saturating_add(1) } else { next };
            }
            // Nothing to escape on this line: only the string is unfinished.
            Some(b'\\') if matches!(b.get(next), None | Some(b'\n' | b'\r')) => return (next, Stop::Line),
            Some(b'\\') => {
                let (after, read) = escape(b, end);
                if let Err(problem) = read {
                    errors.push(Diagnostic::new(span(end, after), problem));
                    directions(b, end, after, Problem::DirectionInString, errors);
                }
                end = after;
            }
            _ => return (end, Stop::Line),
        }
    }
}

/// The end of the character literal whose opening quote is at `i`. Records its errors: what is wrong with its
/// escape or its text-direction character, or else that it doesn't hold one character.
///
/// `'some text'` is one token with one error: other languages write a string that way. Without a closing quote on
/// the line, it ends after its first character or word, so that a quote alone, as in `don't`, takes little with it.
pub(super) fn character(b: &[u8], i: usize, errors: &mut Vec<Diagnostic>) -> usize {
    let known = errors.len();
    let first = i.saturating_add(1);
    let next = first.saturating_add(1);
    let after = match b.get(first) {
        None | Some(b'\n' | b'\r') => first,
        Some(b'\'') => {
            // `'''` is a quote that needs its `\`.
            let end = if at(b, next) == b'\'' { next.saturating_add(1) } else { next };
            errors.push(Diagnostic::new(span(i, end), Problem::EmptyCharacter));
            return end;
        }
        Some(b'\\') if at(b, next) == b'\'' => next.saturating_add(1),
        Some(b'\\') if matches!(b.get(next), None | Some(b'\n' | b'\r')) => next,
        Some(b'\\') => {
            let (after, read) = escape(b, first);
            if let Err(problem) = read {
                errors.push(Diagnostic::new(span(first, after), problem));
            }
            after
        }
        Some(&c) => first.saturating_add(utf8_len(c)).min(b.len()),
    };
    if after > first && at(b, after) == b'\'' {
        directions(b, first, after, Problem::DirectionInString, errors);
        return after.saturating_add(1);
    }
    errors.truncate(known);
    // Finds no quote at most once a line: any other quote before the line's end would be found.
    let rest = b.get(after..).unwrap_or_default();
    let stop = rest.iter().position(|c| matches!(c, b'\'' | b'\n' | b'\r'));
    work(stop.unwrap_or(rest.len()));
    let stop = stop.filter(|&n| rest.get(n) == Some(&b'\''));
    let (end, problem) = match stop {
        Some(n) => (after.saturating_add(n).saturating_add(1), Problem::ManyCharacters),
        None if b.get(first..after).and_then(<[u8]>::last).is_some_and(|&c| class(c) & IDENT != 0) => {
            let word = rest.iter().take_while(|&&c| class(c) & IDENT != 0).count();
            (after.saturating_add(word), Problem::OpenCharacter)
        }
        None => (after, Problem::OpenCharacter),
    };
    directions(b, first, end, Problem::DirectionInString, errors);
    errors.push(Diagnostic::new(span(i, end), problem));
    end
}

/// The end of the string whose prefix, a name, is `prefix`, if there is one: right after the name is a
/// token that ends at `end`, its opening quote or a `#` that is followed by one, as in `r#"a"#`. Makes the
/// token's errors, those from `first` on, the string's.
///
/// What an escape means would depend on the prefix, so the errors about escapes go. The prefix has no
/// error if the string is unfinished: after `print(abc");` it is the opening quote that is missing. With a
/// `#` it is a prefix all the same.
pub(super) fn prefixed(b: &[u8], prefix: Span, end: usize, first: usize, errors: &mut Vec<Diagnostic>) -> Option<usize> {
    let i = prefix.end as usize;
    if at(b, i) == b'"' {
        let own = errors.split_off(first.min(errors.len()));
        if own.last().is_none_or(|d| d.code != Code::OpenString) {
            errors.push(Diagnostic::new(prefix, Problem::ReservedPrefix));
        }
        errors.extend(own.into_iter().filter(|d| matches!(d.code, Code::OpenString | Code::TextDirection)));
        return Some(end);
    }
    let hashes = count_hashes(b, i);
    if hashes == 0 || at(b, i.saturating_add(hashes)) != b'"' {
        return None;
    }
    errors.truncate(first);
    Some(hashed(b, i, hashes, prefix, errors))
}

fn count_hashes(b: &[u8], i: usize) -> usize {
    b.get(i..).unwrap_or_default().iter().take_while(|&&c| c == b'#').count()
}

/// What starts with the `#` at `i`: a string if a quote follows the `#`s, reserved as one with a name before
/// them is, or else one error token of all of them.
pub(super) fn hashes(b: &[u8], i: usize, errors: &mut Vec<Diagnostic>) -> (Kind, usize) {
    let hashes = count_hashes(b, i);
    let end = i.saturating_add(hashes);
    if at(b, end) == b'"' {
        return (Kind::Str, hashed(b, i, hashes, span(i, end), errors));
    }
    errors.push(Diagnostic::new(span(i, end), Problem::UnexpectedCharacter));
    (Kind::ErrorToken, end)
}

/// The end of the string whose quote follows the `hashes` `#`s at `i`: after a quote and as many `#`, or, as
/// any string, the end of the line. `prefix` is what its error is about. Reads nothing past its end but for
/// the `#`.
fn hashed(b: &[u8], i: usize, hashes: usize, prefix: Span, errors: &mut Vec<Diagnostic>) -> usize {
    let rest = b.get(i..).unwrap_or_default();
    let mut end = hashes.saturating_add(1);
    let mut closed = false;
    while !closed {
        let body = rest.get(end..).unwrap_or_default();
        end = end.saturating_add(body.iter().position(|c| matches!(c, b'"' | b'\n' | b'\r')).unwrap_or(body.len()));
        if rest.get(end) != Some(&b'"') {
            break;
        }
        end = end.saturating_add(1);
        let after = rest.get(end..).unwrap_or_default().iter().take(hashes).take_while(|&&c| c == b'#').count();
        end = end.saturating_add(after);
        closed = after == hashes;
    }
    let end = i.saturating_add(end);
    errors.push(Diagnostic::new(prefix, Problem::ReservedPrefix));
    directions(b, i, end, Problem::DirectionInString, errors);
    if !closed {
        errors.push(Diagnostic::new(span(i, end), Problem::OpenString));
    }
    end
}

/// Records an error for each text-direction character of the comment `i..end`.
pub(super) fn comment_directions(b: &[u8], i: usize, end: usize, errors: &mut Vec<Diagnostic>) {
    directions(b, i, end, Problem::DirectionInComment, errors);
}

/// Records an error for each character in `i..end` that changes the direction of the text after it, U+202A
/// to U+202E and U+2066 to U+2069: invisible, they can make code look like something else.
fn directions(b: &[u8], i: usize, end: usize, problem: Problem, errors: &mut Vec<Diagnostic>) {
    let text = b.get(i..end).unwrap_or_default();
    if text.is_ascii() {
        return;
    }
    for (n, c) in text.windows(3).enumerate() {
        if matches!(c, [0xE2, 0x80, 0xAA..=0xAE] | [0xE2, 0x81, 0xA6..=0xA9]) {
            let start = i.saturating_add(n);
            errors.push(Diagnostic::new(span(start, start.saturating_add(3)), problem));
        }
    }
}

/// The text a string literal stands for, from its source text with its quotes, as
/// [`Tree::token_text`](super::Tree::token_text) gives it. Its bytes are the literal's value, always
/// UTF-8. Borrowed if the literal has no escape.
///
/// Every text has an answer, so that a literal with errors can be used too: a bad escape stands for
/// U+FFFD, the replacement character, and a missing closing quote and a reserved prefix for nothing. It
/// doesn't say that it did so: only the tree's diagnostics tell a literal with errors from one without.
pub fn unescape(literal: &str) -> Cow<'_, str> {
    let body = literal.split_once('"').map_or(literal, |(_, body)| body);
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
fn escape(b: &[u8], i: usize) -> (usize, Result<char, Problem>) {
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
                _ if digits.len() < 2 => Err(Problem::TwoHexDigits),
                Some(c) if c.is_ascii() => Ok(c),
                _ => Err(Problem::AboveAscii),
            };
            return (end, read);
        }
        Some(b'u') if at(b, two) != b'{' => return (two, Err(Problem::BraceAfterU)),
        Some(b'u') => {
            let open = two.saturating_add(1);
            let digits = hex(b.get(open..).unwrap_or_default(), usize::MAX);
            let end = open.saturating_add(digits.len());
            if at(b, end) != b'}' {
                return (end, Err(Problem::OpenBraces));
            }
            let read = if matches!(digits.len(), 1..=6) {
                // Six digits that start with neither `0` nor `10` are above 10FFFF; what else fails is a surrogate.
                let above = digits.len() == 6 && !digits.starts_with(b"0") && !digits.starts_with(b"10");
                value(digits).ok_or(if above { Problem::AboveUnicode } else { Problem::Surrogate })
            } else {
                Err(Problem::SixHexDigits)
            };
            return (end.saturating_add(1), read);
        }
        // The whole character, so that the span and what follows stay on characters.
        Some(&c) => return (one.saturating_add(utf8_len(c)).min(b.len()), Err(Problem::UnknownEscape)),
        None => return (one, Err(Problem::UnknownEscape)),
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
    use super::super::{Kind, lex, parse};
    use super::*;

    const UNTERMINATED: &str = Problem::OpenString.message();
    const RESERVED_PREFIX: &str = Problem::ReservedPrefix.message();
    const DIRECTION: &str = Problem::DirectionInString.message();
    const DIRECTION_IN_COMMENT: &str = Problem::DirectionInComment.message();
    const SURROGATE: &str = Problem::Surrogate.message();
    const ABOVE: &str = Problem::AboveUnicode.message();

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
            assert_eq!(read(&format!("({s}b")).0, [(Kind::LParen, "("), (Kind::Str, s), (Kind::Ident, "b")]);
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
            (r"\u{D800}", r"\u{D800}", SURROGATE),
            (r"\u{dfff}", r"\u{dfff}", SURROGATE),
            (r"\u{00D800}", r"\u{00D800}", SURROGATE),
            (r"\u{110000}", r"\u{110000}", ABOVE),
            (r"\u{ffffff}", r"\u{ffffff}", ABOVE),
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
    fn a_name_touching_a_quote_is_a_reserved_prefix() {
        for prefix in ["F", "r", "b", "foo", "_", "f1", "ff", "returned"] {
            // One token, and one error, over the prefix; its escapes are not judged.
            for body in [r#""a {name}""#, r#""\d \u""#, "\"\""] {
                let s = format!("{prefix}{body}");
                let expected = (vec![(Kind::Plus, "+"), (Kind::Str, s.as_str()), (Kind::Semi, ";")], vec![(prefix, RESERVED_PREFIX)]);
                assert_eq!(read(&format!("+{s};")), expected, "{s}");
                assert_eq!(unescape(&s), unescape(body), "{s}");
            }
        }
        // Unfinished, the opening quote is likelier to be missing.
        assert_eq!(read("abc\");"), (vec![(Kind::Str, "abc\");")], vec![("\");", UNTERMINATED)]));
        // With `#`, up to the same number of them, on the line.
        for s in ["r#\"a\"#", "r##\"a\"# \\q\"##", "foo#\"\"#", "r#\"\"a\"#"] {
            let prefix = &s[..s.find('#').unwrap()];
            assert_eq!(read(&format!("{s}+")), (vec![(Kind::Str, s), (Kind::Plus, "+")], vec![(prefix, RESERVED_PREFIX)]));
        }
        assert_eq!(read("r#\"a\"\n+").1, [("r", RESERVED_PREFIX), ("#\"a\"", UNTERMINATED)]);
        // With no name before the `#`, they are the prefix.
        for (before, s) in [("return", "#\"a\"#"), ("r ", "##\"a\"#\"##"), ("1", "#\"\\q\"#"), ("é", "#\"a\"#")] {
            let hashes = &s[..s.find('"').unwrap()];
            let text = format!("{before}{s}+");
            let (tokens, errors) = read(&text);
            assert_eq!(tokens[1..], [(Kind::Str, s), (Kind::Plus, "+")], "{text}");
            assert_eq!(errors.last(), Some(&(hashes, RESERVED_PREFIX)), "{text}");
        }
        assert_eq!(read("#\"a\"\n+").1, [("#", RESERVED_PREFIX), ("#\"a\"", UNTERMINATED)]);
        // Without a quote, a run of them is one error.
        for (text, run) in [("r#a", "#"), ("r# \"a\"", "#"), ("r##", "##"), ("### a", "###")] {
            assert_eq!(read(text).1, [(run, "unexpected character")], "{text}");
        }
        assert_eq!(read("1.r\"\"").1, [("r", RESERVED_PREFIX)]);
        // Not a name, or not touching.
        for text in ["f \"a\"", "f/**/\"a\"", "return\"a\"", "1\"a\"", "0f\"a\"", "1.5f\"a\"", "\"a\"\"b\"", "\"f\""] {
            assert_eq!(read(text).1, [], "{text}");
        }
    }

    #[test]
    fn a_string_with_values_is_its_pieces_and_the_tokens_between_them() {
        use Kind::{Comma, Dot, FStr, FStrEnd, FStrMid, FStrStart, Ident, LBrace, LParen, RBrace, RParen, Semi, Str};
        let (start, mid, end) = (FStrStart, FStrMid, FStrEnd);
        for (text, tokens) in [
            (r#"f"";"#, vec![(FStr, r#"f"""#), (Semi, ";")]),
            (r#"f"a {{b}} \n // c" d"#, vec![(FStr, r#"f"a {{b}} \n // c""#), (Ident, "d")]),
            (r#"f"{a}""#, vec![(start, r#"f"{"#), (Ident, "a"), (end, r#"}""#)]),
            (r#"f"x{ a }y{b}z")"#, vec![(start, r#"f"x{"#), (Ident, "a"), (mid, "}y{"), (Ident, "b"), (end, r#"}z""#), (RParen, ")")]),
            (r#"f"{{{a}}}""#, vec![(start, r#"f"{{{"#), (Ident, "a"), (end, r#"}}}""#)]),
            (r#"f"{ {a} }""#, vec![(start, r#"f"{"#), (LBrace, "{"), (Ident, "a"), (RBrace, "}"), (end, r#"}""#)]),
            (r#"f"{f"{a}b"}c""#, vec![(start, r#"f"{"#), (start, r#"f"{"#), (Ident, "a"), (end, r#"}b""#), (end, r#"}c""#)]),
            (
                r#"f"{a.b("}, {", 'c')}";"#,
                vec![
                    (start, r#"f"{"#),
                    (Ident, "a"),
                    (Dot, "."),
                    (Ident, "b"),
                    (LParen, "("),
                    (Str, r#""}, {""#),
                    (Comma, ","),
                    (Kind::Char, "'c'"),
                    (RParen, ")"),
                    (end, r#"}""#),
                    (Semi, ";"),
                ],
            ),
        ] {
            assert_eq!(lexed(text), (tokens, vec![]), "{text}");
        }
    }

    /// The tokens but `Eof`, and the errors, from the lexer alone.
    fn lexed(text: &str) -> (Pieces<'_>, Errors<'_>) {
        let tokens = lex(text).unwrap();
        let of = |s: Span| &text[s.start as usize..s.end as usize];
        let kinds = (0..tokens.len().saturating_sub(1)).map(|t| (tokens.kind(t), of(tokens.span(t)))).collect();
        (kinds, tokens.errors.iter().map(|d| (of(d.span), d.message)).collect())
    }

    #[test]
    fn a_mistake_in_a_string_with_values_is_one_error_and_ends_with_the_line() {
        let (lone, comment, deep) = (Problem::LoneBrace.message(), Problem::CommentInBraces.message(), Problem::TooDeep.message());
        for (text, bad, message) in [
            (r#"f"a"#, r#"f"a"#, UNTERMINATED),
            (r#"f"a{"#, r#"f"a{"#, UNTERMINATED),
            (r#"f"a{b"#, r#"f"a{b"#, UNTERMINATED),
            (r#"f"a{b;  "#, r#"f"a{b;"#, UNTERMINATED),
            (r#"f"a{b} c"#, r#"f"a{b} c"#, UNTERMINATED),
            // Without its `}`: the closing quote starts a string.
            (r#"f"a{b");"#, r#"f"a{b");"#, UNTERMINATED),
            (r#"f"a{f"b{c"#, r#"f"a{f"b{c"#, UNTERMINATED),
            (r#"f"a } b""#, "}", lone),
            (r#"f"{a}}""#, "}", lone),
            (r#"f"\q{a}""#, r"\q", "unknown escape"),
            (r#"f"{a // b}""#, r#"// b}""#, comment),
            (r#"f"{a /* b */}""#, "/* b */", comment),
            (r#"f"{a /* b}""#, r#"/* b}""#, comment),
            (r#"f"{r"a"}""#, "r", RESERVED_PREFIX),
        ] {
            for end in ["", "\n", "\r\n"] {
                let text = format!("{text}{end}x \"y\"");
                if end.is_empty() {
                    assert!(!lexed(&text).1.is_empty(), "{text}");
                    continue;
                }
                let (tokens, errors) = lexed(&text);
                assert_eq!(errors, [(bad, message)], "{text}");
                assert_eq!(tokens[tokens.len() - 2..], [(Kind::Ident, "x"), (Kind::Str, "\"y\"")], "{text}");
            }
        }
        for (open, limit) in [(" {", 256), ("f\"{", 256)] {
            let deep_at = |n: usize| format!("f\"{{{}a\nb", open.repeat(n));
            assert_eq!(lexed(&deep_at(limit - 1)).1.first().map(|e| e.1), Some(UNTERMINATED));
            assert_eq!(lexed(&deep_at(limit)).1, [("a", deep)]);
            assert_eq!(lexed(&deep_at(100_000)).1.iter().map(|e| e.1).collect::<Vec<_>>(), [deep]);
        }
    }

    #[test]
    fn a_character_is_one_token_between_quotes() {
        for s in ["'a'", "'é'", "'😀'", "'\"'", "' '", "'{'", r"'\n'", r"'\''", r"'\\'", r#"'\"'"#, r"'\x41'", r"'\u{1F600}'"] {
            for text in [s.to_string(), format!("x{s}y"), format!("{s}{s}")] {
                let (tokens, errors) = lexed(&text);
                assert_eq!(errors, [], "{text}");
                assert!(tokens.contains(&(Kind::Char, s)), "{text}: {tokens:?}");
            }
        }
        let (empty, many, open) = (Problem::EmptyCharacter.message(), Problem::ManyCharacters.message(), Problem::OpenCharacter.message());
        for (text, token, bad, message) in [
            ("'' x", "''", "''", empty),
            ("''' x", "'''", "'''", empty),
            ("'ab' x", "'ab'", "'ab'", many),
            ("'Hello, world!');", "'Hello, world!'", "'Hello, world!'", many),
            (r"'\qa' x", r"'\qa'", r"'\qa'", many),
            (r"'\q' x", r"'\q'", r"\q", "unknown escape"),
            ("'\u{202E}' x", "'\u{202E}'", "\u{202E}", DIRECTION),
            // Not closed: only a word goes with the quote.
            ("'a", "'a", "'a", open),
            ("'abc + 1", "'abc", "'abc", open),
            ("'; x", "';", "';", open),
            ("'\nx'y'", "'", "'", open),
            ("'\\\n", "'\\", "'\\", open),
            (r"'\nmore x", r"'\nmore", r"'\nmore", open),
        ] {
            let (tokens, errors) = lexed(text);
            assert_eq!((tokens[0], errors), ((Kind::Char, token), vec![(bad, message)]), "{text:?}");
        }
    }

    #[test]
    fn a_text_direction_character_is_an_error_in_a_string_and_a_comment() {
        for c in ('\u{2000}'..='\u{2100}').chain(['é', '😀', '\u{61C}']) {
            let refused = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            let c = c.to_string();
            for text in
                [format!("\"é{c}a\""), format!("\"{c}"), format!("f\"{c}\""), format!("f\"{{a}}{c}"), format!("'{c}'"), format!("'{c}")]
            {
                assert_eq!(read(&text).1.contains(&(c.as_str(), DIRECTION)), refused, "{text:?}");
            }
            for text in [format!("// é{c}\nx"), format!("/* {c} */ x"), format!("//{c}")] {
                let expected = if refused { vec![(c.as_str(), DIRECTION_IN_COMMENT)] } else { vec![] };
                assert_eq!(read(&text).1, expected, "{text:?}");
            }
        }
        // Written as an escape it is fine.
        assert_eq!(read(r#""\u{202E}\u{2066}""#).1, []);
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
        let turns = |c: char| ('\u{202A}'..='\u{202E}').contains(&c) || ('\u{2066}'..='\u{2069}').contains(&c);
        let line_end = |n: usize| n >= chars.len() || is(n, '\n') || is(n, '\r');
        let (mut value, mut errors, mut n) = (String::new(), Vec::new(), 1);
        while !line_end(n) && !is(n, '"') {
            if !is(n, '\\') {
                if turns(chars[n]) {
                    errors.push(span(bytes(n), bytes(n + 1)));
                }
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
                if turns(letter) {
                    errors.push(span(bytes(n - 1), bytes(n)));
                }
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
        const PARTS: [&str; 15] = ["\u{202E}", "\"", "\\", "n", "0", "x", "u", "{", "}", "7", "D800", "10FFFF", "é", "\r", "/*"];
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
