//! Text to tokens. Trivia (whitespace and comments) is not a token: it is the gap between one token's
//! end and the next one's start, so the tokens and their gaps give back every byte of the text.

use super::{Diagnostic, Kind, Span, TooLarge};

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[expect(unsafe_code, reason = "vector loads and calls: the one module that may use `unsafe` (AGENTS.md)")]
mod simd;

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
    lex_with(text, Engine::best())
}

/// How the bytes are classified, 64 at a time: the tokens are the same either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Engine {
    Scalar,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    Simd(simd::Isa),
}

impl Engine {
    /// The fastest this CPU has.
    pub(super) fn best() -> Self {
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        if let Some(isa) = simd::best() {
            return Self::Simd(isa);
        }
        Self::Scalar
    }

    /// Every engine this CPU can run, the scalar one first.
    #[cfg(test)]
    pub(super) fn all() -> Vec<Self> {
        std::iter::once(Self::Scalar).chain(vector_engines()).collect()
    }
}

#[cfg(all(test, any(target_arch = "aarch64", target_arch = "x86_64")))]
fn vector_engines() -> Vec<Engine> {
    simd::available().into_iter().map(Engine::Simd).collect()
}

#[cfg(all(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
fn vector_engines() -> Vec<Engine> {
    Vec::new()
}

/// [`lex`] with the given engine.
pub(super) fn lex_with(text: &str, engine: Engine) -> Result<Tokens, TooLarge> {
    let b = text.as_bytes();
    let Ok(len) = u32::try_from(b.len()) else { return Err(TooLarge) };
    // At most a token a byte, and Eof. Reserving for the worst case costs only address space: pages
    // that are never written are never mapped.
    let guess = b.len().saturating_add(1);
    let mut out = Out { kinds: Vec::with_capacity(guess), spans: Vec::with_capacity(guess), errors: Vec::new() };
    let classes = match engine {
        Engine::Scalar => classes(b, Scalar),
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        Engine::Simd(isa) => simd::classes(isa, b),
    };
    tokens(b, &classes, &mut out);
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

impl Out {
    fn last_end(&self) -> usize {
        self.spans.last().map_or(0, |s| s.end as usize)
    }
}

/// The classes of the bytes of one block of 64, a bit a byte: bit `j` of block `k` is byte `64 k + j`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Class64 {
    /// Letters, digits and `_`: the bytes of a word.
    word: u64,
    /// Space, tab, newline and carriage return.
    space: u64,
    /// Bytes that need a closer look: punctuation that may be one of two bytes, start a comment or a
    /// float, and bytes that are no token at all. Not words, whitespace or `PLAIN` bytes.
    attn: u64,
    /// Newlines, which end a line comment.
    nl: u64,
}

impl Class64 {
    pub(super) fn new(word: u64, space: u64, plain: u64, nl: u64) -> Self {
        Self { word, space, attn: !(word | space | plain), nl }
    }
}

/// The bits of `byte_class`: a word byte, whitespace, punctuation that is always a token of one byte, and
/// a newline (which is whitespace too).
pub(super) const WORD: u8 = 1;
pub(super) const SPACE: u8 = 2;
pub(super) const PLAIN: u8 = 4;
pub(super) const NL: u8 = 8;

pub(super) const fn byte_class(c: u8) -> u8 {
    match c {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' => WORD,
        b'\n' => SPACE | NL,
        b' ' | b'\t' | b'\r' => SPACE,
        b'(' | b')' | b'{' | b'}' | b'[' | b']' | b',' | b';' | b':' => PLAIN,
        _ => 0,
    }
}

/// Gives the classes of 64 bytes: the scalar engine here, a vector one for each instruction set in `simd`.
pub(super) trait Classify: Copy {
    fn classify(self, block: &[u8; 64]) -> Class64;

    /// Appends the classes of each block to `out`.
    #[inline]
    fn classify_all(self, blocks: &[[u8; 64]], out: &mut Vec<Class64>) {
        out.extend(blocks.iter().map(|b| self.classify(b)));
    }
}

/// A byte at a time: the engine for CPUs without vector instructions, and what the vector ones are
/// tested against.
#[derive(Clone, Copy)]
struct Scalar;

impl Classify for Scalar {
    fn classify(self, block: &[u8; 64]) -> Class64 {
        let mut m = [0u64; 4];
        for (j, &c) in (0u32..).zip(block) {
            let class = byte_class(c);
            for (bit, mask) in (0u32..).zip(&mut m) {
                *mask |= u64::from(class.wrapping_shr(bit) & 1).wrapping_shl(j);
            }
        }
        let [word, space, plain, nl] = m;
        Class64::new(word, space, plain, nl)
    }
}

/// A class block for each 64 bytes of `b`, the last padded with zeros, and one more of zeros.
#[inline]
pub(super) fn classes<C: Classify>(b: &[u8], c: C) -> Vec<Class64> {
    let mut out = Vec::with_capacity(b.len().div_ceil(64).saturating_add(1));
    let (blocks, rest) = b.as_chunks::<64>();
    c.classify_all(blocks, &mut out);
    if !rest.is_empty() {
        let mut pad = [0u8; 64];
        if let Some(head) = pad.get_mut(..rest.len()) {
            head.copy_from_slice(rest);
        }
        out.push(c.classify(&pad));
    }
    out.push(Class64::default());
    out
}

/// Bits `from..to` of a word, for `from <= to <= 64`.
fn bit_range(from: u32, to: u32) -> u64 {
    let below = |n: u32| if n >= 64 { u64::MAX } else { (1u64 << n).wrapping_sub(1) };
    below(to) & !below(from)
}

/// The tokens of `b` from its classes. Most blocks take the fast path: a token starts at the first byte
/// of a word and at every byte that is not in a word or whitespace, and ends at the last byte of a word
/// or at that byte, so two masks give every token's span, and a few bytes per block are looked at one by
/// one to join two-byte punctuation and drop line comments. A block with anything rarer (a block comment,
/// a shift, a float, a byte that is no token) is lexed byte by byte instead, from the end of the last
/// token.
// Not inlined into `lex_with`: with the vector loop beside it, the registers run short (1.9 ms against
// 1.75 for the lexer in `cargo bench --bench parse`, 2026-12-21).
#[inline(never)]
fn tokens(b: &[u8], classes: &[Class64], out: &mut Out) {
    let blocks = b.len().div_ceil(64);
    // The start of a token whose last byte is in a later block.
    let mut open: Option<usize> = None;
    // A line comment goes on into this block, to its first newline.
    let mut in_comment = false;
    // Byte 0 of this block is the second byte of a pair that started in the block before.
    let mut skip_first = false;
    // Bytes before this are lexed; set after the slow path, which stops after a token or trivia.
    let mut resume = 0usize;
    let mut k = 0usize;
    while k < blocks {
        let (Some(class), Some(next)) = (classes.get(k), classes.get(k.wrapping_add(1))) else { break };
        let prev_top = k.checked_sub(1).and_then(|p| classes.get(p)).map_or(0, |p| p.word.wrapping_shr(63));
        let base = k.wrapping_mul(64);
        let valid = bit_range(0, bit_u32(b.len().wrapping_sub(base).min(64)));
        let from = bit_range(bit_u32(resume.saturating_sub(base).min(64)), 64);
        let mut m = Marks::new(class, prev_top, next.word, valid & from);
        if skip_first {
            m.starts &= !1;
            m.look &= !1;
            skip_first = false;
        }
        if in_comment {
            m.clear(if class.nl == 0 { u64::MAX } else { class.nl.wrapping_sub(1) & !class.nl });
            in_comment = class.nl == 0;
        }
        let mut bail = false;
        while m.look != 0 {
            let bit = m.look.trailing_zeros();
            m.look &= m.look.wrapping_sub(1);
            let at_bit = base.wrapping_add(bit as usize);
            let pair = u16::from_le_bytes([at(b, at_bit), at(b, at_bit.wrapping_add(1))]);
            let (_, len) = PAIRS[usize::from(pair)];
            if len == 2 {
                m.ends &= !1u64.wrapping_shl(bit);
                if bit < 63 {
                    let second = 1u64.wrapping_shl(bit.wrapping_add(1));
                    m.starts &= !second;
                    m.look &= !second;
                } else {
                    skip_first = true;
                }
            } else if len == SPECIAL || (pair & 0xFF == u16::from(b'.') && pair.wrapping_shr(8).wrapping_sub(u16::from(b'0')) < 10) {
                if pair != u16::from_le_bytes(*b"//") {
                    bail = true;
                    break;
                }
                let nl = class.nl & bit_range(bit.saturating_add(2).min(64), 64);
                m.clear(bit_range(bit, if nl == 0 { 64 } else { nl.trailing_zeros() }));
                in_comment = nl == 0;
            }
        }
        if bail {
            open = None;
            in_comment = false;
            skip_first = false;
            // An integer just before may be the start of a float (`1` then `.5` at the next block's
            // start, or after the slow path stopped): lex it again. It has no error to undo.
            if out.kinds.last() == Some(&Kind::Int) {
                out.kinds.pop();
                out.spans.pop();
            }
            resume = slow(b, out.last_end(), base.wrapping_add(64), out);
            k = resume.wrapping_shr(6);
            continue;
        }
        let old = out.spans.len();
        if let Some(start) = open
            && m.ends != 0
        {
            let end = base.wrapping_add(m.ends.trailing_zeros() as usize).wrapping_add(1);
            out.spans.push(span(start, end));
            m.ends &= m.ends.wrapping_sub(1);
            open = None;
        }
        if open.is_none() {
            // Offsets are below 4 GiB (checked by `lex_with`), so they fit in `u32` and adding one
            // can't overflow; `base` is a multiple of 64 and a bit is below 64, so `|` adds them.
            #[expect(clippy::cast_possible_truncation, reason = "offsets fit in u32: checked by lex_with")]
            let base32 = base as u32;
            let (mut starts, mut ends) = (m.starts, m.ends);
            out.spans.extend((0..ends.count_ones()).map(|_| {
                let start = base32 | starts.trailing_zeros();
                let end = (base32 | ends.trailing_zeros()).wrapping_add(1);
                starts &= starts.wrapping_sub(1);
                ends &= ends.wrapping_sub(1);
                Span { start, end }
            }));
            if starts != 0 {
                open = Some(base.wrapping_add(starts.trailing_zeros() as usize));
            }
            out.kinds.extend(out.spans.get(old..).unwrap_or_default().iter().map(|sp| kind_of(b, *sp)));
        }
        k = k.wrapping_add(1);
    }
}

/// The fast path's marks on one block, a bit a byte: where tokens start, where they end (their last
/// byte), and the bytes still to look at.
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
            look: class.attn & keep,
        }
    }

    /// Drops the bytes of `mask`: a comment.
    fn clear(&mut self, mask: u64) {
        self.starts &= !mask;
        self.ends &= !mask;
        self.look &= !mask;
    }
}

/// The kind of a token that the fast path found: a word, or punctuation of one or two bytes.
#[inline]
fn kind_of(b: &[u8], sp: Span) -> Kind {
    let w = load8(b, sp.start as usize);
    keyword_or(w, sp.end.wrapping_sub(sp.start) as usize, PAIRS[(w & 0xFFFF) as usize].0)
}

/// The tokens of `text` from `scan` alone, byte by byte: what every engine is tested against.
#[cfg(test)]
pub(super) fn reference(text: &str) -> Tokens {
    let b = text.as_bytes();
    let mut out = Out { kinds: Vec::new(), spans: Vec::new(), errors: Vec::new() };
    slow(b, 0, usize::MAX, &mut out);
    out.kinds.push(Kind::Eof);
    out.spans.push(span(b.len(), b.len()));
    Tokens { kinds: out.kinds, spans: out.spans, errors: out.errors }
}

/// Lexes byte by byte with `scan` from `pos`, which is not inside a token or a comment, until a token or
/// a piece of trivia ends at `limit` or after it; returns where that is.
fn slow(b: &[u8], pos: usize, limit: usize, out: &mut Out) -> usize {
    let mut i = pos;
    while let Some(&c) = b.get(i) {
        let (kind, end) = scan(b, i, c, &mut out.errors);
        if !kind.is_trivia() {
            out.kinds.push(kind);
            out.spans.push(span(i, end));
        }
        i = end;
        if end >= limit {
            break;
        }
    }
    i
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

/// A token that `scan` reads: comments, shifts, which may take a third byte, and errors.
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
            (b'.', _) => (Kind::Dot, 1),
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

    /// Every engine on the same block: every byte value at every position, on backgrounds of each
    /// class, and random blocks.
    #[test]
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn every_vector_engine_classifies_as_the_scalar_one() {
        let all = Engine::all();
        let check = |block: &[u8; 64]| {
            let want = Scalar.classify(block);
            for engine in &all {
                if let Engine::Simd(isa) = *engine {
                    assert_eq!(simd::classify(isa, block), want, "{isa:?} on {block:?}");
                }
            }
        };
        // Under Miri, which is slow, one background and a position at each edge of 16 bytes.
        let backgrounds = [b'a', 0u8, b' ', b'_', b'7', b'\n', b'(', b'=', b'/', 0x7F, 0x80, 0xC3, 0xFF];
        for &background in backgrounds.iter().take(if cfg!(miri) { 1 } else { backgrounds.len() }) {
            for v in 0..=255u8 {
                for j in (0..64).filter(|j| !cfg!(miri) || matches!(j, 0 | 15 | 16 | 63)) {
                    let mut block = [background; 64];
                    block[j] = v;
                    check(&block);
                }
            }
        }
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..if cfg!(miri) { 4 } else { 20_000 } {
            let mut block = [0u8; 64];
            for chunk in block.as_chunks_mut::<8>().0 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *chunk = x.to_le_bytes();
            }
            check(&block);
        }
    }

    #[test]
    fn the_scalar_classes_follow_byte_class() {
        let block: [u8; 64] = std::array::from_fn(|j| u8::try_from(j * 4 + 1).unwrap());
        let c = Scalar.classify(&block);
        for (j, &b) in block.iter().enumerate() {
            let class = byte_class(b);
            assert_eq!(c.word >> j & 1 == 1, class & WORD != 0);
            assert_eq!(c.space >> j & 1 == 1, class & SPACE != 0);
            assert_eq!(c.nl >> j & 1 == 1, class & NL != 0);
            assert_eq!(c.attn >> j & 1 == 1, class == 0, "byte {b}");
        }
    }

    /// Found by the differential test: the fast path had sent `1` at the end of a block, and the slow
    /// path, started for `.5` in the next one, read a dot and an integer instead of a float.
    #[test]
    fn an_integer_at_the_end_of_a_block_and_a_fraction_after_it() {
        for text in [format!("{}1.5", " ".repeat(63)), format!("{}12.5", "a ".repeat(31))] {
            for engine in Engine::all() {
                let t = lex_with(&text, engine).unwrap();
                assert_eq!(t.kinds.get(t.len() - 2), Some(&Kind::Float), "{engine:?}");
                assert_eq!(t, reference(&text), "{engine:?}");
            }
        }
    }

    /// Each engine, on texts where the fast path's joins and hand-overs fall on a block's edge.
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
        ];
        for text in &cases {
            let want = reference(text);
            for engine in Engine::all() {
                assert_eq!(lex_with(text, engine).unwrap(), want, "{engine:?} on {text:?}");
            }
        }
    }
}
