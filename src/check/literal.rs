//! Integer literals: the number one stands for and the type its suffix names.

use super::ast::Ast;
use super::types::Ty;
use crate::syntax::{Kind, NodeId};

pub(super) const LENGTH: &str = "an array's length must be an integer literal, such as `8`";

/// What is wrong with one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bad {
    /// More than 64 bits.
    TooLarge,
    Suffix,
    Digits,
}

/// The number an integer literal's text writes, and the type of its suffix.
pub(super) fn parse(text: &str) -> Result<(u64, Option<Ty>), Bad> {
    // Nearly all of them.
    if text.len() < 19 && text.bytes().all(|b| b.is_ascii_digit()) {
        return Ok((text.bytes().fold(0, |v, b| v * 10 + u64::from(b - b'0')), None));
    }
    let (radix, rest) = match text.as_bytes() {
        [b'0', b'x', ..] => (16, &text[2..]),
        [b'0', b'o', ..] => (8, &text[2..]),
        [b'0', b'b', ..] => (2, &text[2..]),
        _ => (10, text),
    };
    // No digit is an `i` or a `u`, so a suffix can't be taken for one.
    let split = rest.find(['i', 'u']).unwrap_or(rest.len());
    let (digits, suffix) = rest.split_at(split);
    let ty = match suffix {
        "" => None,
        "i64" => Some(Ty::I64),
        "u64" => Some(Ty::U64),
        _ => return Err(Bad::Suffix),
    };
    let mut value = Some(0u64);
    let mut any = false;
    for c in digits.chars().filter(|&c| c != '_') {
        let d = c.to_digit(radix).ok_or(if radix == 10 { Bad::Suffix } else { Bad::Digits })?;
        value = value.and_then(|v| v.checked_mul(u64::from(radix))?.checked_add(u64::from(d)));
        any = true;
    }
    if !any {
        return Err(Bad::Digits);
    }
    value.map(|v| (v, ty)).ok_or(Bad::TooLarge)
}

/// The value of an array's length, if it is a plain literal.
pub(super) fn length(ast: Ast<'_>, node: NodeId) -> Option<u64> {
    let (start, end) = ast.tree.token_range(node);
    if ast.kind(node) != Kind::Literal || end != start + 1 || ast.token(start) != Kind::Int {
        return None;
    }
    parse(ast.token_text(start)).ok().map(|(n, _)| n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_is_a_number_and_perhaps_a_type() {
        for (text, want) in [
            ("0", Ok((0, None))),
            ("1_000", Ok((1000, None))),
            ("7i64", Ok((7, Some(Ty::I64)))),
            ("0xffu64", Ok((255, Some(Ty::U64)))),
            ("0b101", Ok((5, None))),
            ("0o17_", Ok((15, None))),
            ("18446744073709551615", Ok((u64::MAX, None))),
            ("18446744073709551616", Err(Bad::TooLarge)),
            ("0xffff_ffff_ffff_ffff_f", Err(Bad::TooLarge)),
            ("7i32", Err(Bad::Suffix)),
            ("7abc", Err(Bad::Suffix)),
            ("7e5", Err(Bad::Suffix)),
            ("0b12", Err(Bad::Digits)),
            ("0x", Err(Bad::Digits)),
            ("0x_u64", Err(Bad::Digits)),
        ] {
            assert_eq!(parse(text), want, "{text}");
        }
    }
}
