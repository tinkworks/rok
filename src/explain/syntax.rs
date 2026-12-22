//! The codes of syntax errors. `src/syntax` gives an error a message and no code, so for now a code is found
//! by the message.

/// The code of a syntax error, by its message. `None` for a message this table doesn't have: a test makes
/// sure that the lexer and the parser give none such.
pub fn code(message: &str) -> Option<&'static str> {
    Some(match message {
        // Characters, comments and strings.
        "unexpected character" => "R0001",
        "unterminated block comment" => "R0002",
        "unterminated string" => "R0003",
        "`\\u{…}` goes up to 10FFFF"
        | "`\\u{…}` takes one to six hex digits"
        | "`\\x` goes up to 7F: use `\\u{…}`"
        | "a surrogate, D800 to DFFF, is not a character"
        | "expected `{` after `\\u`"
        | "expected hex digits and a `}` after `\\u{`"
        | "expected two hex digits after `\\x`"
        | "unknown escape" => "R0004",
        "reserved string prefix" => "R0005",
        "invisible text-direction character" | "invisible text-direction character: write it as `\\u{…}`" => "R0006",
        // Structure.
        "nested too deeply" => "R0020",
        "expected an item: `fn` or `struct`" => "R0021",
        "expected `;`" => "R0022",
        "expected `)`" | "expected `]`" | "expected `]` or `;`" | "expected `}`" => "R0023",
        "expected `,`" | "expected `,` or `]`" => "R0024",
        "expected `:`" => "R0025",
        "expected `{`" | "expected a function body" => "R0026",
        "expected a field"
        | "expected a field name"
        | "expected a function name"
        | "expected a name"
        | "expected a parameter"
        | "expected a parameter name"
        | "expected a struct name" => "R0027",
        "expected a type" => "R0028",
        "expected an argument" | "expected an expression" => "R0029",
        "expected a statement" => "R0030",
        "expected `(`" => "R0031",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::code;
    use crate::explain::explain;
    use crate::syntax::parse;
    use crate::testgen::{PIECES, Rng, damaged};

    /// Every message the lexer and the parser gave for damaged programs has a code with a page. When this
    /// fails, a message in `src/syntax` is new or was reworded: add it above.
    #[test]
    fn every_syntax_error_has_a_code() {
        let mut rng = Rng(29);
        let mut seen: BTreeMap<&str, String> = BTreeMap::new();
        let deep = "(".repeat(300);
        let rare = ["\"\\x9F\"", "\"\\u{D800}\"", "\"\\u{110000}\"", "\"\\u{1234567}\"", "fn f() { let x: [i64 8]; }", &deep]
            .map(|s| if s.starts_with("fn") { s.to_string() } else { format!("fn f() {{ {s} }}") });
        let texts = rare.into_iter().chain((0..20_000).map(|seed| {
            if seed % 2 == 0 {
                return damaged(seed, &mut rng);
            }
            let pieces: Vec<_> = (0..rng.below(20)).map(|_| rng.pick(PIECES)).collect();
            format!("fn f() {{ {} }}", pieces.join(" "))
        }));
        for text in texts {
            for d in parse(&text).unwrap().diagnostics() {
                seen.entry(d.message).or_insert_with(|| text.clone());
            }
        }
        for (message, text) in &seen {
            assert!(code(message).is_some_and(|c| explain(c).is_some()), "no code for {message:?}, as in {text:?}");
        }
        // As many as the table has: a message that is gone from `src/syntax` should go from here too.
        let table = include_str!("syntax.rs").split_once("match message {").unwrap().1.split_once("_ => return None").unwrap().0;
        let gone: Vec<_> = table
            .lines()
            .map(|l| l.split_once("=>").map_or(l, |(messages, _)| messages))
            .flat_map(|l| l.split(" | "))
            .filter_map(|m| Some(m.trim().trim_start_matches("| ").strip_prefix('"')?.strip_suffix('"')?.replace("\\\\", "\\")))
            .filter(|m| !seen.contains_key(m.as_str()))
            .collect();
        assert!(gone.is_empty(), "never seen: {gone:?}");
    }
}
