//! `rok explain`: for each error code, what is wrong, a wrong example, the right one, and why rok has the
//! rule. Each is a page of docs/errors/, compiled in, so that the explanations are those of this compiler.
//!
//! The first two digits of a code say which stage finds the error: `R00` syntax, `R01` names, `R02` types, and
//! `R09` is a mistake of the compiler's own.

mod language;
mod reference;
mod syntax;

pub use reference::{Generated, generate};
pub use syntax::code as syntax_code;

/// The page of one code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Explanation {
    /// Such as `R0201`.
    pub code: &'static str,
    /// What is wrong, in one line.
    pub title: &'static str,
    /// The whole page, in Markdown.
    pub text: &'static str,
}

macro_rules! pages {
    ($($code:ident)*) => {
        /// The pages, in the order of their codes.
        const PAGES: &[(&str, &str)] =
            &[$((stringify!($code), include_str!(concat!("../../docs/errors/", stringify!($code), ".md"))),)*];
    };
}

// One a line.
pages! {
    R0001
    R0002
    R0003
    R0004
    R0005
    R0006
    R0020
    R0021
    R0022
    R0023
    R0024
    R0025
    R0026
    R0027
    R0028
    R0029
    R0030
    R0031
    R0101
    R0102
    R0103
    R0104
    R0105
    R0106
    R0201
    R0202
    R0203
    R0204
    R0205
    R0206
    R0207
    R0208
    R0209
    R0210
    R0211
    R0212
    R0213
    R0214
    R0215
    R0216
    R0217
    R0218
    R0219
    R0901
}

/// Every code's explanation, in the order of the codes.
pub fn all() -> impl Iterator<Item = Explanation> {
    PAGES.iter().map(|&(code, text)| {
        let heading = text.lines().next().unwrap_or_default();
        let title = heading.split_once(": ").map_or(heading, |(_, title)| title);
        Explanation { code, title, text }
    })
}

/// The explanation of a code. Lower case will do: `r0201`.
pub fn explain(code: &str) -> Option<Explanation> {
    all().find(|e| e.code.eq_ignore_ascii_case(code.trim()))
}

impl Explanation {
    /// A whole rok file that has this error and no other. `None` for `R09`: no file should ever have one.
    pub fn wrong(&self) -> Option<String> {
        self.example("\nWrong:\n")
    }

    /// The same file without the error.
    pub fn right(&self) -> Option<String> {
        self.example("\nRight:\n")
    }

    /// The code block after a line. `⟨U+202E⟩` in one stands for that character, which nobody could see.
    fn example(&self, after: &str) -> Option<String> {
        let block = self.text.split_once(after)?.1.split_once("```rok\n")?.1.split_once("```")?.0;
        Some(block.replace("⟨U+202E⟩", "\u{202E}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmt;
    use crate::syntax::parse;

    /// The codes of a file's syntax errors.
    fn codes(text: &str) -> Vec<&'static str> {
        parse(text).unwrap().diagnostics().iter().map(|d| syntax_code(d.message).unwrap_or(d.message)).collect()
    }

    #[test]
    fn the_pages_are_the_files_of_docs_errors() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/docs/errors");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        files.sort();
        assert_eq!(files, all().map(|e| format!("{}.md", e.code)).collect::<Vec<_>>());
    }

    #[test]
    fn every_page_has_the_same_parts() {
        for e in all() {
            assert!(e.text.starts_with(&format!("# {}: {}\n\n", e.code, e.title)), "{}", e.code);
            if e.code.starts_with("R09") {
                assert_eq!((e.wrong(), e.right()), (None, None), "{}", e.code);
                assert_eq!(e.text.matches("\n\nWhy: ").count(), 1, "{}", e.code);
                continue;
            }
            let mut from = 0;
            for part in ["\n\nWrong:\n\n```rok\n", "\n```\n\nRight:\n\n```rok\n", "\n```\n\nWhy: "] {
                assert_eq!(e.text.matches(part).count(), 1, "{}: {part:?}", e.code);
                let at = e.text.find(part).unwrap();
                assert!(at > from, "{}: {part:?} comes too early", e.code);
                from = at;
            }
            assert_ne!(e.wrong(), e.right(), "{}", e.code);
        }
    }

    /// The examples of names and types parse. That each gives its own code, and only that, waits for the
    /// type checker (#5).
    #[test]
    fn a_wrong_example_has_the_error_and_no_other() {
        for (e, wrong) in all().filter_map(|e| Some((e, e.wrong()?))) {
            let mut found = codes(&wrong);
            found.dedup();
            let expected = match e.code {
                // The parser can't place such a character either, and says so.
                "R0001" => vec![e.code, "R0021"],
                code if code.starts_with("R00") => vec![code],
                _ => vec![],
            };
            assert_eq!(found, expected, "{}", e.code);
        }
    }

    #[test]
    fn a_right_example_parses_and_is_formatted() {
        for (e, right) in all().filter_map(|e| Some((e, e.right()?))) {
            assert_eq!(fmt::format(&right).as_deref(), Ok(right.as_str()), "{}", e.code);
        }
    }

    #[test]
    fn a_code_is_found_in_either_case_and_an_unknown_one_is_not() {
        assert_eq!(explain("R0201").unwrap().title, "a value has another type than its place needs");
        assert_eq!(explain(" r0201\n"), explain("R0201"));
        for unknown in ["", "R", "0201", "E0201", "R02011", "R9999"] {
            assert_eq!(explain(unknown), None, "{unknown}");
        }
    }
}
