//! `rok explain`: for each error code, what is wrong, a wrong example, the right one, and why rok has the
//! rule. Each is a page of docs/errors/, compiled in, so that the explanations are those of this compiler.
//!
//! The first two digits of a code say which stage finds the error: `R00` syntax, `R01` names, `R02` types, `R03`
//! values and references, `R09` is a mistake of the compiler's own, and `R11` is about a project: its `rok.toml` and its folders.

mod language;
mod reference;

pub use reference::{Generated, generate};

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
    R0003
    R0004
    R0005
    R0010
    R0011
    R0012
    R0013
    R0014
    R0015
    R0016
    R0020
    R0021
    R0022
    R0023
    R0024
    R0025
    R0026
    R0030
    R0031
    R0032
    R0033
    R0034
    R0040
    R0041
    R0042
    R0043
    R0044
    R0050
    R0051
    R0052
    R0060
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
    R0220
    R0221
    R0222
    R0223
    R0224
    R0301
    R0302
    R0303
    R0304
    R0305
    R0306
    R0307
    R0308
    R0309
    R0901
    R1101
    R1102
    R1103
    R1104
    R1105
    R1106
    R1107
    R1108
    R1109
    R1110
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
    /// A whole rok file that has this error and no other. `None` for `R0309`, whose file would be too long, for `R09`:
    /// no file should ever have one, and for `R11`, which is about no rok file. In bytes, for one isn't UTF-8: `⟨B0⟩` stands for that byte.
    pub fn wrong(&self) -> Option<Vec<u8>> {
        let text = self.example("\nWrong:\n")?;
        let parts: Vec<_> = text.split("⟨B0⟩").map(str::as_bytes).collect();
        Some(parts.join(&0xB0))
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
    use std::path::Path;

    use super::*;
    use crate::{check, fmt, project, syntax};

    #[test]
    fn the_pages_are_the_files_of_docs_errors() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/docs/errors");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        files.sort();
        assert_eq!(files, all().map(|e| format!("{}.md", e.code)).collect::<Vec<_>>());
    }

    /// Every `= "R…"` in the Rust files below a directory: how a table gives an error its code.
    fn codes_below(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                codes_below(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                let codes = text.split(" = \"R").skip(1).filter_map(|rest| rest.split_once('"')).map(|(digits, _)| digits);
                let codes = codes.filter(|d| d.len() == 4 && d.bytes().all(|b| b.is_ascii_digit()));
                found.extend(codes.map(|digits| format!("R{digits}")));
            }
        }
    }

    /// When this fails, a code is new: write docs/errors/<code>.md, like the others, and add the code to `pages!` above.
    /// Or a page is left whose code is gone.
    #[test]
    fn every_code_in_src_has_a_page_and_every_page_a_code() {
        let pages: Vec<_> = all().map(|e| (e.code, e.title)).collect();
        let syntax = syntax::Code::ALL.iter().map(|c| (c.as_str(), c.title()));
        let codes: Vec<_> = syntax
            .chain(check::Code::ALL.iter().map(|c| (c.as_str(), c.title())))
            .chain(project::Code::ALL.iter().map(|c| (c.as_str(), c.title())))
            .collect();
        assert_eq!(pages, codes, "each code has a page in docs/errors/ with its title, and a line in `pages!`");
        // A table that this test doesn't know, too.
        let mut found = Vec::new();
        codes_below(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut found);
        found.sort();
        assert_eq!(found, pages.iter().map(|p| p.0).collect::<Vec<_>>());
    }

    #[test]
    fn every_page_has_the_same_parts() {
        for e in all() {
            assert!(e.text.starts_with(&format!("# {}: {}\n\n", e.code, e.title)), "{}", e.code);
            if e.code == "R0309" || e.code.starts_with("R09") {
                assert_eq!((e.wrong(), e.right()), (None, None), "{}", e.code);
                assert_eq!(e.text.matches("\n\nWhy: ").count(), 1, "{}", e.code);
                continue;
            }
            // `rok.toml`, or the files of a project: src/project/tests.rs tries them.
            let is_project = e.code.starts_with("R11");
            let language = if !is_project {
                "rok"
            } else if e.text.contains("```toml") {
                "toml"
            } else {
                "text"
            };
            let mut from = 0;
            for part in ["\n\nWrong:\n\n```rok\n", "\n```\n\nRight:\n\n```rok\n", "\n```\n\nWhy: "] {
                let part = &part.replace("rok\n", &format!("{language}\n"));
                assert_eq!(e.text.matches(part).count(), 1, "{}: {part:?}", e.code);
                let at = e.text.find(part).unwrap();
                assert!(at > from, "{}: {part:?} comes too early", e.code);
                from = at;
            }
            if is_project {
                assert_eq!((e.wrong(), e.right()), (None, None), "{}", e.code);
            } else {
                assert_ne!(e.wrong(), e.right().map(String::into_bytes), "{}", e.code);
            }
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
