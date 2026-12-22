//! The language's words and operators, asked of the lexer and the parser themselves, so that a reference made
//! from them can't say anything else.

use crate::syntax::{Kind, NodeId, Tree, lex, parse};

/// Operators that bind alike, in one chain from the left or from the right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Level {
    pub(super) operators: Vec<String>,
    pub(super) from_right: bool,
}

/// The kind of a text that is one token and has no error.
fn token(text: &str) -> Option<Kind> {
    let tokens = lex(text).ok()?;
    let one = tokens.len() == 2 && tokens.trivia_before(0).end == 0 && tokens.span(0).end as usize == text.len();
    Some(tokens.kind(0)).filter(|&k| one && k != Kind::ErrorToken)
}

/// Every keyword: the kinds named `…Kw`, whose word the lexer reads as that kind.
pub(super) fn keywords() -> Vec<String> {
    let kinds = include_str!("../syntax/kind.rs").lines().filter_map(|l| l.trim().strip_suffix("Kw,"));
    let word = |kind: &str| if kind == "SelfType" { "Self".to_string() } else { kind.to_lowercase() };
    let mut words: Vec<_> =
        kinds.filter(|kind| token(&word(kind)).is_some_and(|k| format!("{k:?}") == format!("{kind}Kw"))).map(word).collect();
    words.sort_by_key(|w| (w.to_lowercase(), w.clone()));
    words
}

/// Every operator, bracket and separator: all texts of ASCII punctuation that are one token.
pub(super) fn punctuation() -> Vec<String> {
    let characters = || (b'!'..=b'~').map(char::from).filter(char::is_ascii_punctuation);
    let mut found: Vec<String> = Vec::new();
    let mut longer: Vec<String> = vec![String::new()];
    while !longer.is_empty() {
        let all = longer.iter().flat_map(|start| characters().map(move |c| format!("{start}{c}")));
        // `_` is a name, `"!"` a string and `'!'` a character: of these there is no longest.
        longer = all.filter(|t| token(t).is_some_and(|k| !matches!(k, Kind::Ident | Kind::Str | Kind::Char))).collect();
        found.extend_from_slice(&longer);
    }
    found.sort_by_key(|t| (t.len(), t.clone()));
    found
}

/// The expression that is a function's only statement, if it parses.
fn expression(text: &str) -> Option<(Tree, NodeId)> {
    let tree = parse(&format!("fn f() {{ {text}; }}")).ok().filter(|t| t.diagnostics().is_empty())?;
    let block = tree.children_rev(*tree.items().first()?).next()?;
    let [statement] = tree.children(block)[..] else { return None };
    let [expression] = tree.children(statement)[..] else { return None };
    Some((tree, expression))
}

/// The operators that go before a value.
pub(super) fn prefixes() -> Vec<String> {
    // `&&x` parses, as a reference to a reference, and the type checker refuses every one.
    let is = |t: &String| {
        let parsed = expression(&format!("{t}x"));
        t != "&&" && parsed.is_some_and(|(tree, e)| matches!(tree.kind(e), Kind::PrefixExpr | Kind::RefExpr))
    };
    punctuation().into_iter().filter(is).collect()
}

/// The operators between two values, those that bind least first.
pub(super) fn levels() -> Vec<Level> {
    let mut operators = punctuation();
    operators.retain(|t| expression(&format!("x {t} y")).is_some_and(|(tree, e)| tree.kind(e) == Kind::BinExpr));
    // Whether `x a y b z` is `(x a y) b z`.
    let first = |a: &str, b: &str| {
        expression(&format!("x {a} y {b} z"))
            .and_then(|(tree, e)| tree.children(e).first().map(|&left| tree.kind(left) == Kind::BinExpr))
            .unwrap_or_default()
    };
    // One binds tighter than another if it is first on either side of it.
    let below = |a: &str| operators.iter().filter(|b| first(a, b) && !first(b, a)).count();
    let mut ranked: Vec<_> = operators.iter().map(|o| (below(o), o)).collect();
    ranked.sort();
    ranked
        .chunk_by(|a, b| a.0 == b.0)
        .map(|level| Level {
            operators: level.iter().map(|(_, o)| (*o).clone()).collect(),
            from_right: level.iter().all(|(_, o)| !first(o, o)),
        })
        .collect()
}

/// The built-in types and functions, with what each does. A test compares them with the
/// type checker's.
pub(super) const TYPES: &[(&str, &str)] =
    &[("i64", "an integer from -2^63 to 2^63 - 1"), ("u64", "an integer from 0 to 2^64 - 1"), ("bool", "`true` or `false`")];

pub(super) const FUNCTIONS: &[(&str, &str)] = &[
    ("x.len()", "the length of an array or a slice, an `i64`"),
    ("x.copy()", "a copy of a number, a `bool`, an array or a struct, not of a slice"),
    ("print(\"text\")", "writes a string literal and a line break"),
    ("print_i64(x)", "writes an `i64` and a line break"),
    ("debug(x)", "writes an integer, a `bool` or a string and its place to the error output; not for release builds"),
    ("alloc_array(n)", "makes a `&mut [T]` of `n` elements, each 0 or `false`; `T` comes from the `let`'s type, else `i64`"),
    ("i64(x)", "converts a `u64`; the program stops if it doesn't fit"),
    ("u64(x)", "converts an `i64`; the program stops if it doesn't fit"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Builtin, builtin_names};
    use crate::query::Namespace;

    #[test]
    fn the_words_are_those_of_the_lexer() {
        let words = keywords();
        assert!(["break", "fn", "self", "Self", "while"].iter().all(|w| words.iter().any(|k| k == w)), "{words:?}");
        // One for each kind, whatever it is called.
        assert_eq!(words.len(), include_str!("../syntax/kind.rs").matches("Kw,").count());
    }

    #[test]
    fn the_built_in_ones_are_the_type_checkers() {
        let types: Vec<_> = TYPES.iter().map(|t| t.0).collect();
        assert_eq!(types, builtin_names(Namespace::Type).collect::<Vec<_>>());
        let mut functions: Vec<_> =
            FUNCTIONS.iter().filter_map(|f| f.0.split_once('(')).map(|(name, _)| name.trim_start_matches("x.")).collect();
        let methods = [Builtin::Len, Builtin::Copy].map(Builtin::name);
        let mut known: Vec<_> = builtin_names(Namespace::Value).chain(methods).collect();
        functions.sort_unstable();
        known.sort_unstable();
        assert_eq!(functions, known);
    }

    #[test]
    fn operators_are_found_and_words_and_errors_are_not() {
        let found = punctuation();
        assert!(["<<=", "->", "&&", "{", ";", ".", "..", "?"].iter().all(|w| found.iter().any(|p| p == w)), "{found:?}");
        assert!(["_", "#", "//", "/*", "\"", "\"\"", "'", "'!'", "=>", "++"].iter().all(|w| found.iter().all(|p| p != w)), "{found:?}");
    }

    #[test]
    fn precedence_is_the_parsers() {
        let levels = levels();
        let place = |o: &str| levels.iter().position(|l| l.operators.iter().any(|x| x == o)).unwrap();
        let order = ["=", "||", "&&", "==", "|", "^", "&", "<<", "+", "*"].map(place);
        assert_eq!(order, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(levels.len(), 10);
        assert_eq!(levels.iter().filter(|l| l.from_right).count(), 1);
        assert!(levels[place("+=")].from_right && place("<") == place("==") && place("%") == place("*"));
        assert_eq!(prefixes(), ["!", "&", "*", "-"]);
    }
}
