//! Text to tokens. Trivia (whitespace and comments) is not a token: it is the gap between one token's
//! end and the next one's start, so the tokens and their gaps give back every byte of the text.

use super::code::{Code, Problem};
use super::string::Stop;
use super::{Diagnostic, Kind, Span, TooLarge, string};

/// The tokens of one text: a kind and a span per token.
///
/// The last token is `Eof`, empty, at the end of the text. Token `i` is `spans[i]`; the bytes
/// before it, from the end of token `i - 1` (or 0), are trivia.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub(super) kinds: Vec<Kind>,
    pub(super) spans: Vec<Span>,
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

    /// The kind of token `i`. Never trivia.
    pub fn kind(&self, i: usize) -> Kind {
        self.kinds.get(i).copied().unwrap_or(Kind::Eof)
    }

    /// The bytes of token `i`.
    pub fn span(&self, i: usize) -> Span {
        self.spans.get(i).copied().unwrap_or_default()
    }

    /// The trivia before token `i`: from the end of the token before it, or the start of the text, to
    /// its start. Empty if there is none. [`trivia`] splits it into whitespace and comments.
    pub fn trivia_before(&self, i: usize) -> Span {
        let end = self.span(i).start;
        let start = i.checked_sub(1).map_or(0, |p| self.span(p).end);
        Span { start: start.min(end), end }
    }

    /// Whether a line ends between token `i` and the one before it, perhaps in a comment. `text` is what the spans are in.
    #[inline]
    pub(crate) fn breaks_line(&self, text: &[u8], i: usize) -> bool {
        let gap = self.trivia_before(i);
        text.get(gap.start as usize..gap.end as usize).is_some_and(|gap| gap.contains(&b'\n'))
    }
}

/// Splits `text` into tokens. Fails only for a text of 4 GiB or more, whose offsets don't fit in `u32`.
pub fn lex(text: &str) -> Result<Tokens, TooLarge> {
    let b = text.as_bytes();
    let Ok(len) = u32::try_from(b.len()) else { return Err(TooLarge) };
    // At most a token a byte, and Eof. Reserving for the worst case costs only address space: pages
    // that are never written are never mapped.
    let guess = b.len().saturating_add(1);
    let mut kinds = Vec::with_capacity(guess);
    let mut spans: Vec<Span> = Vec::with_capacity(guess);
    let mut errors = Vec::new();
    let (ident, first) = masks(b);
    work(b.len());
    let mut block = 0usize;
    let mut bits = first.first().copied().unwrap_or(0);
    loop {
        // The next token's first byte is the next bit: no token waits on the one before it.
        while bits == 0 {
            block = block.saturating_add(1);
            let Some(&next) = first.get(block) else { break };
            bits = next;
        }
        if bits == 0 {
            break;
        }
        // Offsets are below 4 GiB (checked above), so adding a few to one can't overflow.
        let i = block.wrapping_mul(64).wrapping_add(bits.trailing_zeros() as usize);
        bits &= bits.wrapping_sub(1);
        if i >= b.len() {
            break;
        }
        // Everything about the token comes from its first eight bytes and the word mask, with no branch
        // on its kind: a word's length is in the mask (0 for anything else), punctuation's in the table
        // (0 for a word).
        let w = load8(b, i);
        let run = ident_end(&ident, i).wrapping_sub(i);
        let after = i.wrapping_add(run);
        let (base, len) = PAIRS[(w & 0xFFFF) as usize];
        let (start, stop) = (offset(i), offset(after.wrapping_add(usize::from(len))));
        if len == SPECIAL || (base == Kind::Int && at(b, after) == b'.') {
            // Comments, strings, floats, shifts and errors: rare, read byte by byte. Bytes inside them may
            // be marked as first bytes, so go on from the end.
            let known = errors.len();
            let format = starts_format(b, i, &kinds, &spans);
            let (kind, mut end) = if format {
                (Kind::FStr, format_string(b, &mut kinds, &mut spans, &mut errors))
            } else {
                scan(b, i, (w & 0xFF) as u8, &mut errors)
            };
            match (spans.last_mut(), kinds.last_mut()) {
                _ if format => {}
                _ if kind.is_trivia() => {}
                // A name touching the quote is a prefix, part of the string's token: every one is reserved.
                (Some(name), Some(last))
                    if matches!(kind, Kind::Str | Kind::ErrorToken)
                        && *last == Kind::Ident
                        && name.end == start
                        && let Some(after) = string::prefixed(b, *name, end, known, &mut errors) =>
                {
                    end = after;
                    name.end = offset(end);
                    *last = Kind::Str;
                }
                _ => {
                    kinds.push(kind);
                    spans.push(Span { start, end: offset(end) });
                }
            }
            work(if format { 0 } else { end.wrapping_sub(i) });
            block = end.wrapping_shr(6);
            bits = first.get(block).copied().unwrap_or(0) & u64::MAX.wrapping_shl(bit_u32(end & 63));
        } else {
            kinds.push(keyword_or(w, run, base));
            spans.push(Span { start, end: stop });
            // The second byte of punctuation such as `==` is marked too: it is the next bit.
            if len == 2 {
                if bits == 0 {
                    block = block.wrapping_add(1);
                    bits = first.get(block).copied().unwrap_or(0);
                }
                bits &= bits.wrapping_sub(1);
            }
        }
    }
    kinds.push(Kind::Eof);
    spans.push(Span { start: len, end: len });
    Ok(Tokens { kinds, spans, errors })
}

/// Counts bytes looked at, for `the_work_grows_with_the_text`. Nothing outside tests.
#[cfg(not(test))]
pub(super) fn work(_: usize) {}

#[cfg(test)]
thread_local!(static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

#[cfg(test)]
pub(super) fn work(n: usize) {
    WORK.set(WORK.get().saturating_add(n));
}

/// The tokens of `text` from `scan` alone, byte by byte: what `lex` is tested against.
#[cfg(test)]
pub(super) fn reference(text: &str) -> Tokens {
    let b = text.as_bytes();
    let mut t = Tokens::default();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if starts_format(b, i, &t.kinds, &t.spans) {
            i = format_string(b, &mut t.kinds, &mut t.spans, &mut t.errors);
            continue;
        }
        let known = t.errors.len();
        let (kind, mut end) = scan(b, i, c, &mut t.errors);
        // A string takes the name right before it as its prefix.
        let prefix = t.spans.last().copied().filter(|s| t.kinds.last() == Some(&Kind::Ident) && s.end == offset(i));
        if let Some(prefix) = prefix.filter(|_| matches!(c, b'"' | b'#'))
            && let Some(after) = string::prefixed(b, prefix, end, known, &mut t.errors)
        {
            end = after;
            t.kinds.pop();
            t.spans.pop();
            t.kinds.push(Kind::Str);
            t.spans.push(Span { start: prefix.start, end: offset(end) });
        } else if !kind.is_trivia() {
            t.kinds.push(kind);
            t.spans.push(span(i, end));
        }
        i = end;
    }
    t.kinds.push(Kind::Eof);
    t.spans.push(span(i, i));
    t
}

/// The pieces of trivia in `span`, usually a gap between two tokens (`Tokens::trivia_before`):
/// whitespace, line comments and block comments, in order. The pieces cover `span` exactly: the last
/// is cut at its end, and a span that starts inside a gap or a comment is read as if the text began
/// there, so its first piece starts at `span.start`. Only a span inside one gap is meaningful: bytes
/// that are not trivia come out as the tokens they would be.
pub fn trivia(text: &str, span: Span) -> impl Iterator<Item = (Kind, Span)> + '_ {
    let b = text.as_bytes();
    let mut i = span.start as usize;
    let end = (span.end as usize).min(b.len());
    let mut sink = Vec::new();
    std::iter::from_fn(move || {
        let c = *b.get(i).filter(|_| i < end)?;
        let (kind, next) = scan(b, i, c, &mut sink);
        let next = next.min(end);
        let piece = (kind, self::span(i, next));
        i = next;
        Some(piece)
    })
}

/// Bit `j` of word `k` of each mask is about byte `64 k + j`: one mask of the bytes that can be in a word
/// (letters, digits, `_`), one of the bytes a token may start at: the first byte of a word and every byte
/// that is neither in a word nor whitespace. Past the end the bytes count as such starts, and one more
/// word of zeros ends every run.
fn masks(b: &[u8]) -> (Vec<u64>, Vec<u64>) {
    let words = b.len().div_ceil(64).saturating_add(1);
    let mut ident = Vec::with_capacity(words);
    let mut first = Vec::with_capacity(words);
    let mut carry = 0u64;
    let mut emit = |(word, space): (u64, u64)| {
        first.push((word & !(word.wrapping_shl(1) | carry)) | !(word | space));
        carry = word.wrapping_shr(63);
        ident.push(word);
    };
    let (chunks, rest) = b.as_chunks::<64>();
    for chunk in chunks {
        emit(classify(chunk));
    }
    if !rest.is_empty() {
        let mut pad = [0u8; 64];
        if let Some(head) = pad.get_mut(..rest.len()) {
            head.copy_from_slice(rest);
        }
        emit(classify(&pad));
    }
    ident.push(0);
    (ident, first)
}

/// The word and whitespace masks of 64 bytes: a byte of 0 or 1 per input byte, which the compiler
/// computes 16 at a time, then eight of those bytes to eight bits by one multiplication.
#[inline]
fn classify(chunk: &[u8]) -> (u64, u64) {
    let mut word = [0u8; 64];
    let mut space = [0u8; 64];
    for ((&c, w), s) in chunk.iter().zip(&mut word).zip(&mut space) {
        let lower = c | 0x20;
        *w = u8::from(lower.wrapping_sub(b'a') < 26) | u8::from(c.wrapping_sub(b'0') < 10) | u8::from(c == b'_');
        *s = u8::from(c == b' ') | u8::from(c == b'\n') | u8::from(c == b'\t') | u8::from(c == b'\r');
    }
    (pack(&word), pack(&space))
}

/// 64 bytes of 0 or 1 to 64 bits.
#[inline]
fn pack(v: &[u8; 64]) -> u64 {
    let mut m = 0u64;
    for (k, &eight) in (0u32..).zip(v.as_chunks::<8>().0) {
        let w = u64::from_le_bytes(eight);
        m |= w.wrapping_mul(0x0102_0408_1020_4080).wrapping_shr(56).wrapping_shl(k.saturating_mul(8));
    }
    m
}

fn bit_u32(bit: usize) -> u32 {
    u32::try_from(bit).unwrap_or(0)
}

/// Where the word that starts at `i` ends: the next byte not in `ident`, found a block at a time.
#[inline]
fn ident_end(ident: &[u64], i: usize) -> usize {
    let (mut block, mut bit) = (i.wrapping_shr(6), i & 63);
    let mut end = i;
    loop {
        // Shifted in from the top are zeros, which end the run at the block's end: look at the next one.
        let run = (!ident.get(block).copied().unwrap_or(0).wrapping_shr(bit_u32(bit))).trailing_zeros() as usize;
        end = end.wrapping_add(run);
        work(1);
        if run.wrapping_add(bit) < 64 {
            return end;
        }
        block = block.wrapping_add(1);
        bit = 0;
    }
}

/// A token that `scan` reads: comments, strings, shifts, which may take a third byte, and errors.
const SPECIAL: u8 = u8::MAX;

/// For the first two bytes of a token, as a little-endian `u16`, its kind and length: a length of 0 is
/// a word, whose length is in the mask, and `SPECIAL` is left to `scan`. 128 KiB, of which a text
/// touches a few lines.
static PAIRS: [(Kind, u8); 65536] = {
    let mut t = [(Kind::ErrorToken, SPECIAL); 65536];
    let mut index = 0usize;
    while index < 65536 {
        #[expect(clippy::cast_possible_truncation, reason = "the low byte")]
        let c = index as u8;
        #[expect(clippy::cast_possible_truncation, reason = "the high byte")]
        let next = (index >> 8) as u8;
        t[index] = match (c, next) {
            (b'a'..=b'z' | b'A'..=b'Z' | b'_', _) => (Kind::Ident, 0),
            (b'0'..=b'9', _) => (Kind::Int, 0),
            (b'(', _) => (Kind::LParen, 1),
            (b')', _) => (Kind::RParen, 1),
            (b'{', _) => (Kind::LBrace, 1),
            (b'}', _) => (Kind::RBrace, 1),
            (b'[', _) => (Kind::LBracket, 1),
            (b']', _) => (Kind::RBracket, 1),
            (b',', _) => (Kind::Comma, 1),
            (b';', _) => (Kind::Semi, 1),
            (b':', _) => (Kind::Colon, 1),
            (b'.', b'.') => (Kind::DotDot, 2),
            (b'.', _) => (Kind::Dot, 1),
            (b'?', _) => (Kind::Question, 1),
            (b'/', b'/' | b'*') | (b'<', b'<') | (b'>', b'>') => (Kind::ErrorToken, SPECIAL),
            (b'-', b'>') => (Kind::Arrow, 2),
            (b'&', b'&') => (Kind::AmpAmp, 2),
            (b'|', b'|') => (Kind::PipePipe, 2),
            (b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^', b'=') => (operator(c).1, 2),
            (b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^', _) => (operator(c).0, 1),
            _ => (Kind::ErrorToken, SPECIAL),
        };
        index += 1;
    }
    t
};

/// An offset already known to be at most the length, which fits in `u32`.
fn offset(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

pub(super) fn span(start: usize, end: usize) -> Span {
    Span { start: offset(start), end: offset(end) }
}

pub(super) fn at(b: &[u8], i: usize) -> u8 {
    b.get(i).copied().unwrap_or(0)
}

/// What a byte can be, looked up in one load instead of a chain of comparisons.
const WS: u8 = 1;
pub(super) const IDENT: u8 = 2;
const DIGIT: u8 = 4;

static CLASS: [u8; 256] = {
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

pub(super) fn class(c: u8) -> u8 {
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
#[inline(never)]
fn scan(b: &[u8], i: usize, c: u8, errors: &mut Vec<Diagnostic>) -> (Kind, usize) {
    let one = i.saturating_add(1);
    let two = i.saturating_add(2);
    let next = at(b, one);
    match c {
        b' ' | b'\t' | b'\n' | b'\r' => (Kind::Whitespace, skip(b, one, WS)),
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
            let end = skip(b, one, IDENT);
            (keyword(b, i, end), end)
        }
        b'0'..=b'9' => number(b, i),
        b'"' => (Kind::Str, string::scan(b, i, errors)),
        b'/' if next == b'/' => {
            let end = line_end(b, two);
            string::comment_directions(b, i, end, errors);
            (Kind::LineComment, end)
        }
        b'/' if next == b'*' => {
            let (end, closed) = block_comment::<false>(b, two);
            // Before the error of an open comment, which is always the last (`pieces.rs`).
            string::comment_directions(b, i, end, errors);
            if !closed {
                errors.push(Diagnostic::new(span(i, end), Problem::OpenComment));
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
        b'.' if next == b'.' => (Kind::DotDot, two),
        b'.' => (Kind::Dot, one),
        b'?' => (Kind::Question, one),
        b'\'' => (Kind::Char, string::character(b, i, errors)),
        b'-' if next == b'>' => (Kind::Arrow, two),
        b'&' if next == b'&' => (Kind::AmpAmp, two),
        b'|' if next == b'|' => (Kind::PipePipe, two),
        b'<' if next == b'<' => shift(b, i, Kind::Shl, Kind::ShlEq),
        b'>' if next == b'>' => shift(b, i, Kind::Shr, Kind::ShrEq),
        b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' => {
            let (bare, with_eq) = operator(c);
            if next == b'=' { (with_eq, two) } else { (bare, one) }
        }
        b'#' => string::hashes(b, i, errors),
        // Only at the start of a file: a part of one that is read alone starts at an item's keyword.
        _ if i == 0 && b.starts_with(BYTE_ORDER_MARK.as_bytes()) => (Kind::Whitespace, skip(b, BYTE_ORDER_MARK.len(), WS)),
        _ => {
            let end = i.saturating_add(utf8_len(c)).min(b.len());
            errors.push(Diagnostic::new(span(i, end), Problem::UnexpectedCharacter));
            (Kind::ErrorToken, end)
        }
    }
}

/// Whether the quote at `i` is an f-string's: the token before it is an `f` that touches it.
#[inline]
fn starts_format(b: &[u8], i: usize, kinds: &[Kind], spans: &[Span]) -> bool {
    at(b, i) == b'"'
        && kinds.last() == Some(&Kind::Ident)
        && spans.last().is_some_and(|s| s.end == offset(i) && s.end.wrapping_sub(s.start) == 1 && at(b, s.start as usize) == b'f')
}

/// How many braces may be open in an f-string: as deep as the parser goes.
const MAX_BRACES: usize = 256;

/// Puts the tokens of an f-string in place of its `f`, the last token so far, and returns where it ends: after
/// its closing quote or, unfinished, at the end of its line. So whatever starts a line starts outside of one, and
/// a file can still be cut there.
///
/// Its values are read as code, with strings, and f-strings again, inside. They hold no comment, which could
/// hide the closing quote: one is an error token, up to the end of the line at most.
#[inline(never)]
fn format_string(b: &[u8], kinds: &mut Vec<Kind>, spans: &mut Vec<Span>, errors: &mut Vec<Diagnostic>) -> usize {
    kinds.pop();
    let start = spans.pop().map_or(0, |f| f.start as usize);
    // For each open brace, whether a string's value is in it. The others are braces of the code in one.
    let mut open: Vec<bool> = Vec::new();
    // Where the next piece of text starts: at an `f`, or at the `}` before it.
    let (mut from, mut first) = (start, true);
    'text: loop {
        let (mut i, stop) = string::text(b, from.saturating_add(if first { 2 } else { 1 }), true, errors);
        kinds.push(match (first, stop) {
            (true, Stop::Brace) => Kind::FStrStart,
            (true, _) => Kind::FStr,
            (false, Stop::Brace) => Kind::FStrMid,
            (false, _) => Kind::FStrEnd,
        });
        spans.push(span(from, i));
        work(i.saturating_sub(from));
        match stop {
            Stop::Line => break,
            Stop::Quote if open.is_empty() => return i,
            Stop::Quote => {}
            Stop::Brace => open.push(true),
        }
        loop {
            let known = errors.len();
            let one = i.saturating_add(1);
            let (kind, mut end) = match b.get(i) {
                None | Some(b'\n' | b'\r') => break 'text,
                Some(b' ' | b'\t') => {
                    i = one;
                    continue;
                }
                _ if open.len() > MAX_BRACES => {
                    let end = same_line_end(b, i);
                    string::comment_directions(b, i, end, errors);
                    errors.push(Diagnostic::new(span(i, end), Problem::TooDeep));
                    (Kind::ErrorToken, end)
                }
                Some(b'}') => {
                    if open.pop() == Some(true) {
                        (from, first) = (i, false);
                        continue 'text;
                    }
                    (Kind::RBrace, one)
                }
                Some(b'{') => {
                    open.push(false);
                    (Kind::LBrace, one)
                }
                Some(b'/') if matches!(at(b, one), b'/' | b'*') => {
                    // Never the line's end first and then the comment's: a line can hold many comments.
                    let end = if at(b, one) == b'*' { block_comment::<true>(b, one.saturating_add(1)).0 } else { same_line_end(b, i) };
                    string::comment_directions(b, i, end, errors);
                    errors.push(Diagnostic::new(span(i, end), Problem::CommentInBraces));
                    (Kind::ErrorToken, end)
                }
                Some(b'"') if starts_format(b, i, kinds, spans) => {
                    kinds.pop();
                    spans.pop();
                    (from, first) = (i.saturating_sub(1), true);
                    continue 'text;
                }
                Some(&c) => scan(b, i, c, errors),
            };
            work(end.saturating_sub(i));
            match (spans.last_mut(), kinds.last_mut()) {
                (Some(name), Some(last))
                    if matches!(kind, Kind::Str | Kind::ErrorToken)
                        && *last == Kind::Ident
                        && name.end == offset(i)
                        && let Some(after) = string::prefixed(b, *name, end, known, errors) =>
                {
                    end = after;
                    name.end = offset(end);
                    *last = Kind::Str;
                }
                _ => {
                    kinds.push(kind);
                    spans.push(span(i, end));
                }
            }
            i = end;
        }
    }
    // One error for all that ends with the line. A string in a value, whose quote was to end this one, has the
    // same; a comment that took the rest of the line and too many braces have their own.
    let end = spans.last().map_or(start, |s| s.end as usize);
    if let Some(d) = errors.last().filter(|d| d.span.end == offset(end)) {
        if d.code == Code::OpenString {
            errors.pop();
        } else if d.ends_format_string() {
            return end;
        }
    }
    errors.push(Diagnostic::new(span(start, end), Problem::OpenString));
    end
}

/// The first line break of either kind from `i`, or the end.
fn same_line_end(b: &[u8], i: usize) -> usize {
    let rest = b.get(i..).unwrap_or_default();
    let n = rest.iter().position(|c| matches!(c, b'\n' | b'\r')).unwrap_or(rest.len());
    work(n);
    i.saturating_add(n)
}

/// The first line break from `i`, or the end: 16 bytes at a time, which the compiler vectorizes, then one
/// by one.
fn line_end(b: &[u8], i: usize) -> usize {
    let rest = b.get(i..).unwrap_or_default();
    let (chunks, _) = rest.as_chunks::<16>();
    let without = chunks.iter().take_while(|chunk| chunk.iter().fold(0, |found, &c| found | u8::from(c == b'\n')) == 0).count();
    let near = without.saturating_mul(16);
    let n = rest.get(near..).unwrap_or_default().iter().position(|&c| c == b'\n');
    n.map_or(b.len(), |n| i.saturating_add(near).saturating_add(n))
}

/// An operator alone and followed by `=`.
const fn operator(c: u8) -> (Kind, Kind) {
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
pub(super) fn utf8_len(c: u8) -> usize {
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

const KEYWORDS: &[(&[u8], Kind)] = &[
    (b"break", Kind::BreakKw),
    (b"continue", Kind::ContinueKw),
    (b"else", Kind::ElseKw),
    (b"false", Kind::FalseKw),
    (b"fn", Kind::FnKw),
    (b"if", Kind::IfKw),
    (b"let", Kind::LetKw),
    (b"loop", Kind::LoopKw),
    (b"mut", Kind::MutKw),
    (b"return", Kind::ReturnKw),
    (b"struct", Kind::StructKw),
    (b"true", Kind::TrueKw),
    (b"while", Kind::WhileKw),
    // Reserved.
    (b"const", Kind::ConstKw),
    (b"dyn", Kind::DynKw),
    (b"enum", Kind::EnumKw),
    (b"extern", Kind::ExternKw),
    (b"for", Kind::ForKw),
    (b"impl", Kind::ImplKw),
    (b"in", Kind::InKw),
    (b"move", Kind::MoveKw),
    (b"none", Kind::NoneKw),
    (b"pub", Kind::PubKw),
    (b"self", Kind::SelfKw),
    (b"Self", Kind::SelfTypeKw),
    (b"throw", Kind::ThrowKw),
    (b"throws", Kind::ThrowsKw),
    (b"trait", Kind::TraitKw),
    (b"type", Kind::TypeKw),
    (b"use", Kind::UseKw),
    (b"when", Kind::WhenKw),
    (b"where", Kind::WhereKw),
    (b"with", Kind::WithKw),
];

/// A multiplier under which the top six bits of the keywords' words differ: a perfect hash, checked
/// when the table is built.
const KEYWORD_HASH: u64 = 0x44E2_A17B_080A_C737;

const fn keyword_slot(w: u64) -> usize {
    (w.wrapping_mul(KEYWORD_HASH) >> 58) as usize
}

/// Each keyword's word in its slot; the others hold `u64::MAX`, which no word of at most eight bytes
/// of letters and digits is.
static KEYWORD_TABLE: [(u64, Kind); 64] = {
    let mut t = [(u64::MAX, Kind::Ident); 64];
    let mut k = 0;
    while k < KEYWORDS.len() {
        let w = word(KEYWORDS[k].0);
        let slot = keyword_slot(w);
        assert!(t[slot].0 == u64::MAX, "two keywords in one slot: pick another KEYWORD_HASH");
        t[slot] = (w, KEYWORDS[k].1);
        k += 1;
    }
    t
};

/// The eight bytes from `i`, zeros past the end.
#[inline]
fn load8(b: &[u8], i: usize) -> u64 {
    match b.get(i..i.wrapping_add(8)) {
        Some(&[b0, b1, b2, b3, b4, b5, b6, b7]) => u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]),
        _ => word(b.get(i..).unwrap_or_default()),
    }
}

/// The low `len` bytes of a word for `len` up to 8, and none past it: no keyword is longer.
static LOW_BYTES: [u64; 16] = {
    let mut t = [0u64; 16];
    let mut n = 0;
    while n < 8 {
        t[n] = (1u64 << (n * 8)).wrapping_sub(1);
        n += 1;
    }
    t[8] = u64::MAX;
    t
};

/// The word `i..end` as a keyword or a name.
fn keyword(b: &[u8], i: usize, end: usize) -> Kind {
    keyword_or(load8(b, i), end.saturating_sub(i), Kind::Ident)
}

/// The keyword of `len` bytes at the start of `w`, or `base`: one multiplication, one lookup and one
/// comparison.
#[inline]
fn keyword_or(w: u64, len: usize, base: Kind) -> Kind {
    let w = w & LOW_BYTES[len.min(15)];
    let (kw, kind) = KEYWORD_TABLE[keyword_slot(w)];
    if w == kw { kind } else { base }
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

/// U+FEFF, which some editors write at the start of a UTF-8 file. There it is whitespace.
pub const BYTE_ORDER_MARK: &str = "\u{FEFF}";

/// Where the block comment that starts at `i` ends.
pub(super) fn comment_end(b: &[u8], i: usize) -> usize {
    block_comment::<false>(b, i.saturating_add(2)).0
}

/// A block comment that nests, as in Rust, and whether it was closed. Unterminated, it runs to the end
/// of the text, or of its line if it has to end on `ONE_LINE`.
fn block_comment<const ONE_LINE: bool>(b: &[u8], mut i: usize) -> (usize, bool) {
    let mut depth = 1u32;
    while let Some(&c) = b.get(i) {
        if ONE_LINE && matches!(c, b'\n' | b'\r') {
            break;
        }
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
        lex(text).unwrap().kinds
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
        let text = "/* a /* b */ c */ x /* open";
        let t = lex(text).unwrap();
        assert_eq!(t.kinds, [Kind::Ident, Kind::Eof]);
        let pieces: Vec<Kind> = trivia(text, t.trivia_before(0)).map(|(k, _)| k).collect();
        assert_eq!(pieces, [Kind::BlockComment, Kind::Whitespace]);
        let pieces: Vec<Kind> = trivia(text, t.trivia_before(1)).map(|(k, _)| k).collect();
        assert_eq!(pieces, [Kind::Whitespace, Kind::BlockComment]);
        assert_eq!(t.errors.len(), 1);
        assert_eq!(t.errors.first().map(|d| d.span), Some(Span { start: 20, end: 27 }));
    }

    #[test]
    fn a_comment_of_slash_star_slash_is_not_closed() {
        let t = lex("/*/").unwrap();
        assert_eq!(t.kinds, [Kind::Eof]);
        assert_eq!(t.trivia_before(0), Span { start: 0, end: 3 });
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
        let spans: Vec<(u32, u32)> = t.spans.iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(spans, [(0, 1), (1, 3), (3, 6), (6, 10), (10, 10)]);
    }

    #[test]
    fn a_comment_at_the_end_without_a_newline() {
        let text = "x // done";
        let t = lex(text).unwrap();
        assert_eq!(t.kinds, [Kind::Ident, Kind::Eof]);
        let pieces: Vec<(Kind, Span)> = trivia(text, t.trivia_before(1)).collect();
        assert_eq!(pieces, [(Kind::Whitespace, Span { start: 1, end: 2 }), (Kind::LineComment, Span { start: 2, end: 9 })]);
    }

    #[test]
    fn the_work_grows_with_the_text() {
        let units = [
            "/* c */\n",
            "/* let x = a + b; */\n",
            "// c\n",
            "/*",
            "/* /* */ ",
            "1.5 ",
            "1.",
            "1",
            "1_",
            "a",
            "a << 1; ",
            ">>=",
            "==",
            ".",
            "é",
            "\u{1}",
            "\n",
            "x /* c */ 2.5 // d\n",
            "\"",
            "\"\n",
            "\"a\\q\" ",
            "f\"",
            "f\"a\" ",
            "#",
            "# ",
            "#\"",
            "##\"#",
            "r#",
            "r#\"",
            "r##\"#\"#",
            "\u{202E}",
            "// \u{202E}\n",
            "\"\u{202E}\" ",
            "f\"{",
            "f\"{f\"a{",
            "f\"{x}\" ",
            "f\"{ /* c */ }",
            "f\"{ /*\n",
            "/**/",
            "/* /* */ */",
            "*/",
            "//",
            "f\"{/**/",
            "f\"{x /* /* */",
            "f\"{//\n",
            "\"\\",
            "\\u{",
            "\\u{41",
            "'\\u{4",
            "f\"{'",
            "f\"{'\\",
            "f\"{r#\"",
            "f\"{\"a",
            "{",
            "}}",
            "'",
            "'a",
            "'\\",
            "'\\' ",
            "''",
            "'a' ",
            "' \n",
        ];
        for unit in units {
            for head in ["", "a ", "1", "/* ", "// ", "f\"", "f\"{"] {
                let text = format!("{head}{}", unit.repeat(65_536 / unit.len()));
                WORK.set(0);
                lex(&text).unwrap();
                let work = WORK.get();
                // At most each byte classified, looked up in the word mask and read by `scan`.
                assert!(work <= text.len() * 3, "{work} for {} bytes of {head:?} and {unit:?}", text.len());
            }
        }
    }
}
