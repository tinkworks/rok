//! The space between two tokens on a line.

use std::sync::OnceLock;

use super::{ATTACHED, Kind, Layout, PREFIX, syntax};

pub(super) fn word(k: Kind) -> bool {
    matches!(
        k,
        Kind::Ident
            | Kind::Int
            | Kind::Float
            | Kind::Str
            | Kind::BreakKw
            | Kind::ContinueKw
            | Kind::ElseKw
            | Kind::EnumKw
            | Kind::FalseKw
            | Kind::FnKw
            | Kind::IfKw
            | Kind::LetKw
            | Kind::LoopKw
            | Kind::MutKw
            | Kind::ReturnKw
            | Kind::StructKw
            | Kind::TrueKw
            | Kind::WhileKw
            | Kind::Char
            | Kind::FStr
            | Kind::FStrStart
            | Kind::FStrMid
            | Kind::FStrEnd
    ) || k.is_reserved()
}

/// Every kind of punctuation, and a word of each kind: the tokens of a file without errors.
pub(super) const PUNCTUATION: &str =
    "( ) { } [ ] , ; : . -> = == != < <= > >= << >> <<= >>= + - * / % += -= *= /= %= & && &= | || |= ^ ^= ! .. ?";
pub(super) const WORDS: &str = "x 1 1.5 \"\" 'a' f\"\" f\"{x}{x}\" break continue else false fn if let loop mut return struct true while \
    const dyn enum extern for impl in move none pub self Self throw throws trait type use when where with";

const SLOTS: usize = 1 << 15;

// What the spacing table says: 0 for no space, or one of these.
pub(super) const ONE: u8 = 1;
/// It depends on the token after: see [`Layout::space`].
pub(super) const ASK: u8 = 2;

/// `l` and `before` are what is known of the token and of the one before it.
#[inline]
pub(super) fn slot(p: Kind, k: Kind, before: u16, l: u16) -> usize {
    let attached = u8::from(l & ATTACHED != 0) | u8::from(before & PREFIX != 0);
    // Kinds are below 128.
    (usize::from(attached) << 14) | (usize::from(p as u8 & 127) << 7) | usize::from(k as u8 & 127)
}

/// The space between two kinds of token on a line, by [`slot`]: computed once, since two pieces of
/// punctuation glue or not by their kinds alone.
pub(super) fn spacing() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![ONE; SLOTS];
        let text = format!("{PUNCTUATION} {WORDS}");
        let Ok(tokens) = syntax::lex(&text) else { return table };
        let all: Vec<(Kind, &str)> = (0..tokens.len())
            .map(|t| {
                let s = tokens.span(t);
                (tokens.kind(t), text.get(s.start as usize..s.end as usize).unwrap_or_default())
            })
            .collect();
        for &(p, pt) in &all {
            for &(k, kt) in &all {
                for attached in [false, true] {
                    if let Some(c) = table.get_mut(slot(p, k, 0, if attached { ATTACHED } else { 0 })) {
                        *c = if (p, k) == (Kind::Int, Kind::Dot) { ASK } else { u8::from(flat_space(p, pt, k, kt, attached)) };
                    }
                }
            }
        }
        table
    })
}

/// The space between a token of kind `p` and text `pt` and the next, of kind `k` and text `kt`, on a
/// line; `attached` after a prefix operator and before a call's `(` or an index's `[`.
pub(super) fn flat_space(p: Kind, pt: &str, k: Kind, kt: &str, attached: bool) -> bool {
    // Nothing between the braces of an f-string and its value, but where two braces would be the text `{`.
    if matches!(p, Kind::FStrStart | Kind::FStrMid) || matches!(k, Kind::FStrMid | Kind::FStrEnd) {
        return k == Kind::LBrace;
    }
    let none = matches!(k, Kind::Comma | Kind::Semi | Kind::Colon | Kind::Dot | Kind::RParen | Kind::RBracket | Kind::Eof)
        || matches!(p, Kind::LParen | Kind::LBracket | Kind::Dot)
        || attached
        || (k == Kind::RBrace && p == Kind::LBrace);
    if !none || k == Kind::Eof {
        return !none;
    }
    // Never glue two tokens into others: `& &x` is not `&&x`. Nor print `--x`, which reads as a
    // decrement.
    if word(p) && word(k) || (p == Kind::Minus && k == Kind::Minus) {
        return true;
    }
    if word(p) || word(k) {
        return false;
    }
    let both = format!("{pt}{kt}");
    let apart = syntax::lex(&both)
        .is_ok_and(|ts| ts.len() == 3 && ts.kind(0) == p && ts.kind(1) == k && ts.trivia_before(1).start == ts.trivia_before(1).end);
    !apart
}

impl Layout<'_> {
    /// Whether a space comes before token `t` on a line.
    #[inline]
    pub(super) fn space(&self, t: usize) -> bool {
        let tokens = self.tree.tokens();
        let prev = t.saturating_sub(1);
        let (p, k) = (tokens.kind(prev), tokens.kind(t));
        if p == Kind::Int && k == Kind::Dot {
            // `t.0 .1` is not `t.0.1`.
            return tokens.kind(t.saturating_add(1)) == Kind::Int;
        }
        spacing().get(slot(p, k, self.flags(prev), self.flags(t))).is_none_or(|&s| s != 0)
    }
}
