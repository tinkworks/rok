//! Text to tokens. Every byte is in exactly one token, so the tokens give back the text.

use super::{Diagnostic, Kind, Span, TooLarge};

/// The tokens of one text: a kind per token and where each starts.
///
/// The last token is `Eof`, empty, at the end of the text. `starts` has one entry more than `kinds`, the
/// length of the text, so that token `i` is `starts[i]..starts[i + 1]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub(super) kinds: Vec<Kind>,
    pub(super) starts: Vec<u32>,
    pub(super) errors: Vec<Diagnostic>,
}

impl Tokens {
    /// The number of tokens, `Eof` included.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// Never true: there is always `Eof`.
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// The kind of token `i`.
    pub fn kind(&self, i: usize) -> Kind {
        self.kinds.get(i).copied().unwrap_or(Kind::Eof)
    }

    /// The bytes of token `i`.
    pub fn span(&self, i: usize) -> Span {
        let start = self.starts.get(i).copied().unwrap_or(0);
        let end = self.starts.get(i.saturating_add(1)).copied().unwrap_or(start);
        Span { start, end }
    }
}

/// Splits `text` into tokens. Fails only for a text of 4 GiB or more, whose offsets don't fit in `u32`.
pub fn lex(text: &str) -> Result<Tokens, TooLarge> {
    let b = text.as_bytes();
    let Ok(len) = u32::try_from(b.len()) else { return Err(TooLarge) };
    // At most a token a byte, and Eof. Reserving for the worst case costs only address space: pages
    // that are never written are never mapped.
    let guess = b.len().saturating_add(2);
    let mut kinds = Vec::with_capacity(guess);
    let mut starts = Vec::with_capacity(guess);
    let mut errors = Vec::new();
    let mut i = 0usize;
    while let Some(&c) = b.get(i) {
        let (kind, end) = scan(b, i, c, &mut errors);
        kinds.push(kind);
        starts.push(offset(i));
        i = end;
    }
    kinds.push(Kind::Eof);
    starts.push(len);
    starts.push(len);
    Ok(Tokens { kinds, starts, errors })
}

/// An offset already known to be at most the length, which fits in `u32`.
fn offset(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn span(start: usize, end: usize) -> Span {
    Span { start: offset(start), end: offset(end) }
}

fn at(b: &[u8], i: usize) -> u8 {
    b.get(i).copied().unwrap_or(0)
}

/// What a byte can be, looked up in one load instead of a chain of comparisons.
const WS: u8 = 1;
const IDENT: u8 = 2;
const DIGIT: u8 = 4;

const CLASS: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut c = 0usize;
    while c < 256 {
        #[expect(clippy::cast_possible_truncation, reason = "c < 256")]
        let b = c as u8;
        t[c] = if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            WS
        } else if b.is_ascii_digit() || b == b'_' {
            IDENT | DIGIT
        } else if b.is_ascii_alphabetic() {
            IDENT
        } else {
            0
        };
        c = c.saturating_add(1);
    }
    t
};

fn class(c: u8) -> u8 {
    CLASS[c as usize]
}

/// The first index from `i` whose byte is not in `keep`, a set of classes.
fn skip(b: &[u8], i: usize, keep: u8) -> usize {
    match b.get(i..).and_then(|rest| rest.iter().position(|&c| class(c) & keep == 0)) {
        Some(n) => i.saturating_add(n),
        None => b.len(),
    }
}

/// The token that starts at `i`, whose first byte is `c`, and where it ends. Records lexical errors.
fn scan(b: &[u8], i: usize, c: u8, errors: &mut Vec<Diagnostic>) -> (Kind, usize) {
    let one = i.saturating_add(1);
    let two = i.saturating_add(2);
    let next = at(b, one);
    match c {
        b' ' | b'\t' | b'\n' | b'\r' => (Kind::Whitespace, skip(b, one, WS)),
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
            let end = skip(b, one, IDENT);
            (keyword(b.get(i..end).unwrap_or_default()), end)
        }
        b'0'..=b'9' => number(b, i),
        b'/' if next == b'/' => {
            let end = b.get(two..).and_then(|rest| rest.iter().position(|&c| c == b'\n')).map_or(b.len(), |n| two.saturating_add(n));
            (Kind::LineComment, end)
        }
        b'/' if next == b'*' => {
            let (end, closed) = block_comment(b, two);
            if !closed {
                errors.push(Diagnostic { span: span(i, end), message: "unterminated block comment" });
            }
            (Kind::BlockComment, end)
        }
        b'(' => (Kind::LParen, one),
        b')' => (Kind::RParen, one),
        b'{' => (Kind::LBrace, one),
        b'}' => (Kind::RBrace, one),
        b'[' => (Kind::LBracket, one),
        b']' => (Kind::RBracket, one),
        b',' => (Kind::Comma, one),
        b';' => (Kind::Semi, one),
        b':' => (Kind::Colon, one),
        b'.' => (Kind::Dot, one),
        b'-' if next == b'>' => (Kind::Arrow, two),
        b'&' if next == b'&' => (Kind::AmpAmp, two),
        b'|' if next == b'|' => (Kind::PipePipe, two),
        b'<' if next == b'<' => shift(b, i, Kind::Shl, Kind::ShlEq),
        b'>' if next == b'>' => shift(b, i, Kind::Shr, Kind::ShrEq),
        b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' => {
            let (bare, with_eq) = operator(c);
            if next == b'=' { (with_eq, two) } else { (bare, one) }
        }
        _ => {
            let end = i.saturating_add(utf8_len(c)).min(b.len());
            errors.push(Diagnostic { span: span(i, end), message: "unexpected character" });
            (Kind::ErrorToken, end)
        }
    }
}

/// An operator alone and followed by `=`.
fn operator(c: u8) -> (Kind, Kind) {
    match c {
        b'=' => (Kind::Eq, Kind::EqEq),
        b'!' => (Kind::Bang, Kind::Neq),
        b'<' => (Kind::Lt, Kind::Le),
        b'>' => (Kind::Gt, Kind::Ge),
        b'+' => (Kind::Plus, Kind::PlusEq),
        b'-' => (Kind::Minus, Kind::MinusEq),
        b'*' => (Kind::Star, Kind::StarEq),
        b'/' => (Kind::Slash, Kind::SlashEq),
        b'%' => (Kind::Percent, Kind::PercentEq),
        b'&' => (Kind::Amp, Kind::AmpEq),
        b'|' => (Kind::Pipe, Kind::PipeEq),
        _ => (Kind::Caret, Kind::CaretEq),
    }
}

fn shift(b: &[u8], i: usize, bare: Kind, with_eq: Kind) -> (Kind, usize) {
    if at(b, i.saturating_add(2)) == b'=' { (with_eq, i.saturating_add(3)) } else { (bare, i.saturating_add(2)) }
}

/// The byte length of the UTF-8 character whose first byte is `c`, so that tokens end on a character.
fn utf8_len(c: u8) -> usize {
    match c {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

/// A word of at most eight bytes as a number, so that a keyword is one comparison.
const fn word(w: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    let mut i = 0;
    while i < w.len() && i < 8 {
        buf[i] = w[i];
        i = i.saturating_add(1);
    }
    u64::from_le_bytes(buf)
}

fn keyword(w: &[u8]) -> Kind {
    const BREAK: u64 = word(b"break");
    const CONTINUE: u64 = word(b"continue");
    const ELSE: u64 = word(b"else");
    const FALSE: u64 = word(b"false");
    const FN: u64 = word(b"fn");
    const IF: u64 = word(b"if");
    const LET: u64 = word(b"let");
    const LOOP: u64 = word(b"loop");
    const MUT: u64 = word(b"mut");
    const RETURN: u64 = word(b"return");
    const STRUCT: u64 = word(b"struct");
    const TRUE: u64 = word(b"true");
    const WHILE: u64 = word(b"while");
    if !(2..=8).contains(&w.len()) {
        return Kind::Ident;
    }
    match word(w) {
        BREAK => Kind::BreakKw,
        CONTINUE => Kind::ContinueKw,
        ELSE => Kind::ElseKw,
        FALSE => Kind::FalseKw,
        FN => Kind::FnKw,
        IF => Kind::IfKw,
        LET => Kind::LetKw,
        LOOP => Kind::LoopKw,
        MUT => Kind::MutKw,
        RETURN => Kind::ReturnKw,
        STRUCT => Kind::StructKw,
        TRUE => Kind::TrueKw,
        WHILE => Kind::WhileKw,
        _ => Kind::Ident,
    }
}

/// Digits, then a fraction if a digit follows the dot, then any letters as a suffix, which the type
/// checker judges.
fn number(b: &[u8], i: usize) -> (Kind, usize) {
    let one = i.saturating_add(1);
    if at(b, i) == b'0' && matches!(at(b, one), b'x' | b'o' | b'b') {
        return (Kind::Int, skip(b, i.saturating_add(2), IDENT));
    }
    let mut end = skip(b, one, DIGIT);
    let mut kind = Kind::Int;
    if at(b, end) == b'.' && at(b, end.saturating_add(1)).is_ascii_digit() {
        kind = Kind::Float;
        end = skip(b, end.saturating_add(1), DIGIT);
    }
    (kind, skip(b, end, IDENT))
}

/// A block comment that nests, as in Rust, and whether it was closed. Unterminated, it runs to the end
/// of the text.
fn block_comment(b: &[u8], mut i: usize) -> (usize, bool) {
    let mut depth = 1u32;
    while let Some(&c) = b.get(i) {
        let next = at(b, i.saturating_add(1));
        if c == b'*' && next == b'/' {
            i = i.saturating_add(2);
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return (i, true);
            }
        } else if c == b'/' && next == b'*' {
            i = i.saturating_add(2);
            depth = depth.saturating_add(1);
        } else {
            i = i.saturating_add(1);
        }
    }
    (i, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<Kind> {
        let t = lex(text).unwrap();
        t.kinds.into_iter().filter(|k| !k.is_trivia()).collect()
    }

    #[test]
    fn splits_operators_greedily() {
        use Kind::*;
        assert_eq!(
            kinds("a<<=b>>c->d&&e||f!=g"),
            [Ident, ShlEq, Ident, Shr, Ident, Arrow, Ident, AmpAmp, Ident, PipePipe, Ident, Neq, Ident, Eof]
        );
    }

    #[test]
    fn tells_keywords_from_names() {
        use Kind::*;
        assert_eq!(kinds("fn fnord let letter mut"), [FnKw, Ident, LetKw, Ident, MutKw, Eof]);
    }

    #[test]
    fn reads_numbers() {
        use Kind::*;
        assert_eq!(kinds("1_000 0xff 3.25 1.x 7i64"), [Int, Int, Float, Int, Dot, Ident, Int, Eof]);
    }

    #[test]
    fn nests_block_comments_and_flags_an_open_one() {
        let t = lex("/* a /* b */ c */ x /* open").unwrap();
        assert_eq!(t.kinds, [Kind::BlockComment, Kind::Whitespace, Kind::Ident, Kind::Whitespace, Kind::BlockComment, Kind::Eof]);
        assert_eq!(t.errors.len(), 1);
        assert_eq!(t.errors.first().map(|d| d.span), Some(Span { start: 20, end: 27 }));
    }

    #[test]
    fn a_comment_of_slash_star_slash_is_not_closed() {
        let t = lex("/*/").unwrap();
        assert_eq!(t.kinds, [Kind::BlockComment, Kind::Eof]);
        assert_eq!(t.errors.len(), 1);
    }

    #[test]
    fn a_keyword_is_the_whole_word() {
        use Kind::*;
        assert_eq!(
            kinds("f fn fnn i if iff wh while whiles continue continued"),
            [Ident, FnKw, Ident, Ident, IfKw, Ident, Ident, WhileKw, Ident, ContinueKw, Ident, Eof]
        );
    }

    #[test]
    fn keeps_a_non_ascii_character_whole() {
        let t = lex("aé€😀").unwrap();
        assert_eq!(t.kinds, [Kind::Ident, Kind::ErrorToken, Kind::ErrorToken, Kind::ErrorToken, Kind::Eof]);
        assert_eq!(t.starts, [0, 1, 3, 6, 10, 10]);
    }

    #[test]
    fn a_comment_at_the_end_without_a_newline() {
        let t = lex("x // done").unwrap();
        assert_eq!(t.kinds, [Kind::Ident, Kind::Whitespace, Kind::LineComment, Kind::Eof]);
    }
}
