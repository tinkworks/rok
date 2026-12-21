//! Text to tokens. Trivia (whitespace and comments) is not a token: it is the gap between one token's
//! end and the next one's start, so the tokens and their gaps give back every byte of the text.

use super::{Diagnostic, Kind, Span, TooLarge};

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
}

/// Splits `text` into tokens. Fails only for a text of 4 GiB or more, whose offsets don't fit in `u32`.
pub fn lex(text: &str) -> Result<Tokens, TooLarge> {
    let b = text.as_bytes();
    let Ok(len) = u32::try_from(b.len()) else { return Err(TooLarge) };
    // At most a token a byte, and Eof. Reserving for the worst case costs only address space: pages
    // that are never written are never mapped.
    let guess = b.len().saturating_add(1);
    let mut out = Out { kinds: Vec::with_capacity(guess), spans: Vec::with_capacity(guess), errors: Vec::new() };
    tokens(b, &classes(b), &mut out);
    out.kinds.push(Kind::Eof);
    out.spans.push(Span { start: len, end: len });
    Ok(Tokens { kinds: out.kinds, spans: out.spans, errors: out.errors })
}

/// What the lexer writes: the tokens and the errors.
struct Out {
    kinds: Vec<Kind>,
    spans: Vec<Span>,
    errors: Vec<Diagnostic>,
}

/// The classes of the bytes of one block of 64, a bit a byte: bit `j` of block `k` is byte `64 k + j`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Class64 {
    /// Letters, digits and `_`: the bytes of a word.
    word: u64,
    /// Space, tab, newline and carriage return.
    space: u64,
    /// Brackets, `,`, `;` and `:`: always a token of one byte. A byte in none of the three masks needs a
    /// closer look.
    plain: u64,
}

/// The classes of 64 bytes, without a branch or a table, so that the compiler does it 16 bytes at a time
/// with the vector instructions every aarch64 and `x86_64` CPU has.
#[inline]
fn classify(block: [u8; 64]) -> Class64 {
    let (mut word, mut space, mut plain) = ([0u8; 64], [0u8; 64], [0u8; 64]);
    for i in 0..64 {
        let c = block[i];
        let lower = c | 0x20;
        word[i] = u8::from(lower.wrapping_sub(b'a') < 26) | u8::from(c.wrapping_sub(b'0') < 10) | u8::from(c == b'_');
        space[i] = u8::from(c == b' ') | u8::from(c == b'\n') | u8::from(c == b'\t') | u8::from(c == b'\r');
        // `(` and `)`, `:` and `;` differ in bit 0; `[` and `{`, `]` and `}` in bit 5.
        let pair = c & 0xFE;
        plain[i] =
            u8::from(pair == b'(') | u8::from(pair == b':') | u8::from(lower == b'{') | u8::from(lower == b'}') | u8::from(c == b',');
    }
    // One call of `pack`, not three, or the compiler doesn't inline it.
    let [word, space, plain] = [word, space, plain].map(|class| pack(&class));
    Class64 { word, space, plain }
}

/// 64 bytes of 0 or 1 to 64 bits.
#[inline]
fn pack(v: &[u8; 64]) -> u64 {
    let mut m = 0u64;
    for (k, part) in v.as_chunks::<16>().0.iter().enumerate() {
        m |= u64::from(pack16(part)) << (k << 4);
    }
    m
}

/// 16 bytes of 0 or 1 to 16 bits. The compiler knows this loop as one operation: `pmovmskb` on `x86_64`,
/// three `addp` on aarch64. Written for 64 bytes at once, or forced inline, it doesn't, and is slower.
#[inline]
fn pack16(v: &[u8; 16]) -> u16 {
    let mut bits = 0u16;
    for (j, &byte) in v.iter().enumerate() {
        bits |= u16::from(byte != 0) << j;
    }
    bits
}

/// A class block for each 64 bytes of `b`, the last padded with zeros, and one more of no class.
fn classes(b: &[u8]) -> Vec<Class64> {
    let mut out = Vec::with_capacity(b.len().div_ceil(64).saturating_add(1));
    let (blocks, rest) = b.as_chunks::<64>();
    let mut last = [0u8; 64];
    for (to, from) in last.iter_mut().zip(rest) {
        *to = *from;
    }
    // One call of `classify` too.
    out.extend((0..b.len().div_ceil(64)).map(|k| classify(*blocks.get(k).unwrap_or(&last))));
    out.push(Class64::default());
    out
}

/// Bits `from..to` of a word, for `from <= to <= 64`.
fn bit_range(from: u32, to: u32) -> u64 {
    let below = |n: u32| if n >= 64 { u64::MAX } else { (1u64 << n).wrapping_sub(1) };
    below(to) & !below(from)
}

/// The tokens of `b` from its classes. A token starts at the first byte of a word and at every byte that
/// is not in a word or whitespace, and ends at the last byte of a word or at that byte, so two masks give
/// every token's span. The few bytes per block that are neither words, whitespace nor `plain` are looked
/// at one by one, in order, to join the bytes of a longer token and drop comments. No byte is read again
/// for a token before it, so the work grows with the text (`the_work_grows_with_the_text`).
// Not inlined into `lex`: with the vector loop beside it, the registers run short.
#[inline(never)]
fn tokens(b: &[u8], classes: &[Class64], out: &mut Out) {
    let blocks = b.len().div_ceil(64);
    let mut now = State::default();
    let mut k = 0usize;
    while k < blocks {
        let (Some(class), Some(next)) = (classes.get(k), classes.get(k.wrapping_add(1))) else { break };
        work(1);
        let prev_top = k.checked_sub(1).and_then(|p| classes.get(p)).map_or(0, |p| p.word.wrapping_shr(63));
        let base = k.wrapping_mul(64);
        let valid = bit_range(0, bit_u32(b.len().wrapping_sub(base).min(64)));
        let m = Marks::new(class, prev_top, next.word, valid);
        // The bytes that go on a token, all but its first, and those of comments.
        let mut rest = std::mem::take(&mut now.over);
        let mut comment = block_range(base, now.resume, base);
        let mut look = m.look & !(rest | comment);
        while look != 0 {
            work(1);
            let bit = look.trailing_zeros();
            look &= look.wrapping_sub(1);
            let i = base.wrapping_add(bit as usize);
            let pair = u16::from_le_bytes([at(b, i), at(b, i.wrapping_add(1))]);
            let (_, len) = PAIRS[usize::from(pair)];
            if (len == 2 || (len == SHIFT && at(b, i.wrapping_add(2)) != b'=')) && bit < 63 {
                let second = 2u64.wrapping_shl(bit);
                rest |= second;
                look &= !second;
            } else if len != 1 || (pair & 0xFF == u16::from(b'.') && pair.wrapping_shr(8).wrapping_sub(u16::from(b'0')) < 10) {
                let more = if len == SPECIAL {
                    special(b, i, base, &mut now, &mut out.errors)
                } else {
                    rare(b, i, base, m.starts & !(rest | comment), &mut now, out)
                };
                rest |= more.0;
                comment |= more.1;
                look &= !(more.0 | more.1);
            }
        }
        // A token ends just before its next byte no more.
        let before_rest = rest.wrapping_shr(1) | now.over.wrapping_shl(63);
        let (starts, ends) = (m.starts & !(rest | comment), m.ends & !(before_rest | comment));
        emit(b, base, starts, ends, &mut now.open, out);
        if !now.kinds.is_empty() {
            // All but that of an open token, which is not there yet.
            now.kinds.retain(|&(i, kind)| out.kinds.get_mut(i).map(|k| *k = kind).is_none());
        }
        // A comment that goes on past this block: straight to the block it ends in.
        k = k.wrapping_add(1).max(now.resume.wrapping_shr(6));
    }
}

/// What `tokens` takes from one block to the next. Between two tokens outside a comment none of it
/// matters, so a text cut there can be lexed in pieces.
#[derive(Default)]
struct State {
    /// The start of a token whose last byte is in a later block.
    open: Option<usize>,
    /// The end of the last comment.
    resume: usize,
    /// The bytes of the next block, a bit a byte, that go on a token of this one that `rare` joined.
    over: u64,
    /// Where the digits after the dot of the last float start: they don't start a float themselves.
    fraction: usize,
    /// The tokens not yet in `out` whose kind their first two bytes don't tell, by index: floats, `<<=` and
    /// `>>=`.
    kinds: Vec<(usize, Kind)>,
}

impl State {
    /// The bytes `from..to` go on a token: a mask of those in the block at `base`, and the others in `over`.
    #[inline]
    fn go_on(&mut self, from: usize, to: usize, base: usize) -> u64 {
        let after = base.wrapping_add(64);
        self.over = block_range(from.max(after), to, after);
        block_range(from, to, base)
    }
}

/// Appends the tokens of the block at `base`, which start and end at the bits of `starts` and `ends`.
// Not inlined, for the registers.
#[inline(never)]
fn emit(b: &[u8], base: usize, mut starts: u64, mut ends: u64, open: &mut Option<usize>, out: &mut Out) {
    let old = out.spans.len();
    if let Some(start) = *open {
        if ends == 0 {
            return;
        }
        out.spans.push(span(start, base.wrapping_add(ends.trailing_zeros() as usize).wrapping_add(1)));
        ends &= ends.wrapping_sub(1);
        *open = None;
    }
    // Offsets are below 4 GiB (checked by `lex`), so they fit in `u32` and adding one can't overflow;
    // `base` is a multiple of 64 and a bit is below 64, so `|` adds them.
    #[expect(clippy::cast_possible_truncation, reason = "offsets fit in u32: checked by lex")]
    let base32 = base as u32;
    out.spans.extend((0..ends.count_ones()).map(|_| {
        let start = base32 | starts.trailing_zeros();
        let end = (base32 | ends.trailing_zeros()).wrapping_add(1);
        starts &= starts.wrapping_sub(1);
        ends &= ends.wrapping_sub(1);
        Span { start, end }
    }));
    if starts != 0 {
        *open = Some(base.wrapping_add(starts.trailing_zeros() as usize));
    }
    out.kinds.extend(out.spans.get(old..).unwrap_or_default().iter().map(|sp| kind_of(b, *sp)));
}

/// Looks at byte `i`, which starts a comment or a character that is no token. Gives two masks of bytes in
/// the block: those that go on a token, and those of a comment.
#[inline(never)]
fn special(b: &[u8], i: usize, base: usize, now: &mut State, errors: &mut Vec<Diagnostic>) -> (u64, u64) {
    let c = at(b, i);
    if c == b'/' {
        let two = i.wrapping_add(2);
        now.resume = if at(b, i.wrapping_add(1)) == b'/' { line_end(b, two) } else { closed_comment(b, i, errors) };
        (0, block_range(i, now.resume, base))
    } else {
        (now.go_on(i.wrapping_add(1), unexpected(b, i, c, errors), base), 0)
    }
}

/// As `special`, for a shift or a pair that goes on into the next block, or a dot before a digit. `starts`
/// are the block's tokens so far.
#[inline(never)]
fn rare(b: &[u8], i: usize, base: usize, starts: u64, now: &mut State, out: &mut Out) -> (u64, u64) {
    let one = i.wrapping_add(1);
    let two = i.wrapping_add(2);
    let (from, to) = match [at(b, i), at(b, one)] {
        [b'.', _] => match number_before(b, i) {
            Some(start) if start != now.fraction || start == 0 => {
                now.fraction = one;
                if start < base && now.open.is_none() {
                    // The digits ended the block before, as an integer: open it again.
                    out.kinds.pop();
                    out.spans.pop();
                    now.open = Some(start);
                }
                now.kinds.push((index(starts, start, base, now.open, out), Kind::Float));
                // The dot and the digit after it: the rest of its word goes on from there.
                (i, two)
            }
            _ => return (0, 0),
        },
        [c @ (b'<' | b'>'), next] if next == c && at(b, two) == b'=' => {
            now.kinds.push((index(starts, i, base, now.open, out), if c == b'<' { Kind::ShlEq } else { Kind::ShrEq }));
            (one, two.wrapping_add(1))
        }
        _ => (one, two),
    };
    (now.go_on(from, to, base), 0)
}

/// The marks on one block, a bit a byte: where tokens start, where they end (their last byte), and the
/// bytes still to look at.
struct Marks {
    starts: u64,
    ends: u64,
    look: u64,
}

impl Marks {
    /// A token starts at the first byte of a word, and ends at its last, which `prev_top` (the last word
    /// bit of the block before) and `next_word` (the next block's) tell at the edges; every other byte
    /// that is not whitespace is a token of its own until `look` says otherwise. Only bits in `keep`.
    fn new(class: &Class64, prev_top: u64, next_word: u64, keep: u64) -> Self {
        let word = class.word;
        let single = !(word | class.space);
        Self {
            starts: ((word & !(word.wrapping_shl(1) | prev_top)) | single) & keep,
            ends: ((word & !(word.wrapping_shr(1) | next_word.wrapping_shl(63))) | single) & keep,
            look: single & !class.plain & keep,
        }
    }
}

/// The index in `out`, once it is there, of the token that starts at `start`, in the block at `base` with
/// these `starts`, or the `open` one.
fn index(starts: u64, start: usize, base: usize, open: Option<usize>, out: &Out) -> usize {
    let before = (starts & block_range(base, start, base)).count_ones() as usize;
    let open = usize::from(open.is_some_and(|open| open < start));
    out.spans.len().wrapping_add(open).wrapping_add(before)
}

/// The bits of the bytes `start..end` in the block at `base`.
#[inline]
fn block_range(start: usize, end: usize, base: usize) -> u64 {
    let bit = |i: usize| bit_u32(i.saturating_sub(base).min(64));
    bit_range(bit(start), bit(end))
}

/// Where the number starts whose digits end just before `dot`, if a fraction can follow it: a word of
/// decimal digits and `_` that starts with a digit.
fn number_before(b: &[u8], dot: usize) -> Option<usize> {
    let head = b.get(..dot)?;
    let digits = head.iter().rev().take_while(|&&c| class(c) & DIGIT != 0).count();
    work(digits);
    let start = dot.wrapping_sub(digits);
    let whole_word = start.checked_sub(1).is_none_or(|p| class(at(b, p)) & IDENT == 0);
    (whole_word && at(b, start).is_ascii_digit()).then_some(start)
}

/// How much the lexer has read, counted only in tests: blocks of 64 or 16 bytes, and bytes read alone.
#[cfg(not(test))]
fn work(_: usize) {}

#[cfg(test)]
thread_local!(static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

#[cfg(test)]
fn work(n: usize) {
    WORK.set(WORK.get().saturating_add(n));
}

/// The kind of a token from its first bytes: all but floats and `<<=` and `>>=`.
#[inline]
fn kind_of(b: &[u8], sp: Span) -> Kind {
    let w = load8(b, sp.start as usize);
    keyword_or(w, sp.end.wrapping_sub(sp.start) as usize, PAIRS[(w & 0xFFFF) as usize].0)
}

/// The tokens of `text` from `scan` alone, byte by byte: what `lex` is tested against.
#[cfg(test)]
pub(super) fn reference(text: &str) -> Tokens {
    let b = text.as_bytes();
    let mut t = Tokens::default();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        let (kind, end) = scan(b, i, c, &mut t.errors);
        if !kind.is_trivia() {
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

fn bit_u32(bit: usize) -> u32 {
    u32::try_from(bit).unwrap_or(0)
}

/// A comment or a character that is no token, whose length the first two bytes don't tell.
const SPECIAL: u8 = u8::MAX;
/// A shift, of two bytes or, with `=`, three.
const SHIFT: u8 = 3;

/// For the first two bytes of a token, as a little-endian `u16`, its kind and length: a length of 0 is
/// a word, whose length is in the mask, and `SPECIAL` and `SHIFT` need a closer look. 128 KiB, of which a text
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
            (b'.', _) => (Kind::Dot, 1),
            (b'/', b'/' | b'*') => (Kind::ErrorToken, SPECIAL),
            (b'<', b'<') => (Kind::Shl, SHIFT),
            (b'>', b'>') => (Kind::Shr, SHIFT),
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
        b'/' if next == b'/' => (Kind::LineComment, line_end(b, two)),
        b'/' if next == b'*' => (Kind::BlockComment, closed_comment(b, i, errors)),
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
        _ => (Kind::ErrorToken, unexpected(b, i, c, errors)),
    }
}

/// The end of the character at `i`, which starts no token and whose first byte is `c`; records the error.
fn unexpected(b: &[u8], i: usize, c: u8, errors: &mut Vec<Diagnostic>) -> usize {
    let end = i.saturating_add(utf8_len(c)).min(b.len());
    errors.push(Diagnostic { span: span(i, end), message: "unexpected character" });
    end
}

/// The first newline from `i`, or the end of the text.
fn line_end(b: &[u8], i: usize) -> usize {
    let (parts, rest) = b.get(i..).unwrap_or_default().as_chunks::<16>();
    let mut end = i;
    for part in parts {
        work(1);
        let newlines = pack16(&part.map(|c| u8::from(c == b'\n')));
        if newlines != 0 {
            return end.wrapping_add(newlines.trailing_zeros() as usize);
        }
        end = end.wrapping_add(16);
    }
    work(rest.len());
    end.wrapping_add(rest.iter().position(|&c| c == b'\n').unwrap_or(rest.len()))
}

/// The end of the block comment that starts at `i`; records an error if it is not closed.
#[inline(never)]
fn closed_comment(b: &[u8], i: usize, errors: &mut Vec<Diagnostic>) -> usize {
    let (end, closed) = block_comment(b, i.saturating_add(2));
    work(end.saturating_sub(i));
    if !closed {
        errors.push(Diagnostic { span: span(i, end), message: "unterminated block comment" });
    }
    end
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

const KEYWORDS: [(&[u8], Kind); 13] = [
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
];

/// A multiplier under which the top six bits of the keywords' words differ: a perfect hash, checked
/// when the table is built.
const KEYWORD_HASH: u64 = 0xC2CE_6F44_7ED4_D57B;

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

/// A block comment that nests, as in Rust, and whether it was closed. Unterminated, it runs to the end
/// of the text.
fn block_comment(b: &[u8], mut i: usize) -> (usize, bool) {
    let mut depth = 1u32;
    while let Some(&c) = b.get(i) {
        let before = |next| at(b, i.saturating_add(1)) == next;
        if c == b'*' && before(b'/') {
            i = i.saturating_add(2);
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return (i, true);
            }
        } else if c == b'/' && before(b'*') {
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

    /// Every byte value at every position, on backgrounds of each class, and random blocks.
    #[test]
    fn classifies_every_byte_at_every_position() {
        let check = |block: [u8; 64]| {
            let mut want = Class64::default();
            for (j, c) in block.iter().enumerate() {
                match c {
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' => want.word |= 1 << j,
                    b' ' | b'\t' | b'\n' | b'\r' => want.space |= 1 << j,
                    b'(' | b')' | b'{' | b'}' | b'[' | b']' | b',' | b';' | b':' => want.plain |= 1 << j,
                    _ => {}
                }
            }
            assert_eq!(classify(block), want, "{block:?}");
        };
        for background in [b'a', 0u8, b' ', b'_', b'7', b'\n', b'(', b'=', b'/', 0x7F, 0x80, 0xC3, 0xFF] {
            for v in 0..=255u8 {
                for j in 0..64 {
                    let mut block = [background; 64];
                    block[j] = v;
                    check(block);
                }
            }
        }
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..20_000 {
            let mut block = [0u8; 64];
            for chunk in block.as_chunks_mut::<8>().0 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *chunk = x.to_le_bytes();
            }
            check(block);
        }
    }

    /// Counts blocks and bytes read, not time. Found in review: a run of block comments was read again
    /// from the last token at every block, 674 ms for 256 KiB.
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
        ];
        for unit in units {
            for head in ["", "a ", "1", "/* ", "// "] {
                let text = format!("{head}{}", unit.repeat(65_536 / unit.len()));
                WORK.set(0);
                lex(&text).unwrap();
                let work = WORK.get();
                // At most each byte looked at and read once more, and a block for each 64.
                assert!(work <= text.len() * 9 / 4, "{work} for {} bytes of {head:?} and {unit:?}", text.len());
            }
        }
    }

    /// Found by the differential test: `1` at the end of a block was sent before `.5` in the next one was
    /// read, and came out as an integer, a dot and an integer.
    #[test]
    fn an_integer_at_the_end_of_a_block_and_a_fraction_after_it() {
        for text in [format!("{}1.5", " ".repeat(63)), format!("{}12.5", "a ".repeat(31))] {
            let t = lex(&text).unwrap();
            assert_eq!(t.kinds.get(t.len() - 2), Some(&Kind::Float));
            assert_eq!(t, reference(&text));
        }
    }

    #[test]
    fn only_a_whole_decimal_number_takes_a_fraction() {
        use Kind::*;
        assert_eq!(kinds("1.5.6.7"), [Float, Dot, Float, Eof]);
        assert_eq!(kinds("0x1.5 a1.5 _1.5 1e5.5"), [Int, Dot, Int, Ident, Dot, Int, Ident, Dot, Int, Int, Dot, Int, Eof]);
        assert_eq!(kinds("x.1.5 1_.5 1.5e3 1..2"), [Ident, Dot, Float, Float, Float, Int, Dot, Dot, Int, Eof]);
    }

    /// Joined tokens and comments that fall on a block's edge.
    #[test]
    fn edges_of_blocks() {
        let pad = |n: usize, s: &str| format!("{}{s}", " ".repeat(n));
        let cases = [
            pad(63, "=="),
            pad(63, "->x"),
            pad(62, "===="),
            pad(63, "// a comment across the edge\nx"),
            pad(60, "//\n"),
            pad(62, "//"),
            format!("x // {}\ny", "c".repeat(200)),
            "w".repeat(200),
            format!("{} {}", "a".repeat(63), "b".repeat(65)),
            pad(62, "1.5"),
            pad(63, "<<="),
            pad(63, "/* a */ x"),
            format!("{}é{}", "a".repeat(63), "b".repeat(64)),
            format!("abc{}1.5 x", " ".repeat(70)),
            format!("{}\n/* {} */ y == z", "q".repeat(100), "*".repeat(130)),
            "1.5 ".repeat(40),
            format!("{}.5", "1".repeat(130)),
            format!("1.{}.5", "2".repeat(130)),
            format!("{}😀", "a".repeat(61)),
        ];
        for text in &cases {
            assert_eq!(lex(text).unwrap(), reference(text), "{text:?}");
        }
    }
}
