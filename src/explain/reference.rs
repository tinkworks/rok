//! docs/reference/ and llms.txt, made from the compiler: its words and operators, the pages of its errors, and
//! the grammar in docs/syntax.md. What no table holds is prose, in llms.md beside this file.

use std::fmt::Write as _;

use super::language::{self, FUNCTIONS, TYPES};
use super::{Explanation, all};

/// A file of the repository that is made and never edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generated {
    /// From the repository's root.
    pub path: &'static str,
    pub text: String,
}

const NOTE: &str = "<!-- Made by src/explain/reference.rs: don't edit. tests/reference.rs says how to make it again. -->\n";

/// Every generated file. The same for the same compiler, always.
pub fn generate() -> Vec<Generated> {
    vec![
        Generated { path: "docs/reference/errors.md", text: errors_page() },
        Generated { path: "docs/reference/language.md", text: language_page() },
        Generated { path: "llms.txt", text: llms() },
    ]
}

/// The heading of the codes that start with this.
const STAGES: &[(&str, &str)] = &[
    ("R00", "Syntax"),
    ("R01", "Names"),
    ("R02", "Types"),
    ("R03", "Values and references"),
    ("R09", "The compiler"),
    ("R11", "Projects"),
];

fn stage(e: &Explanation) -> &'static str {
    STAGES.iter().find(|(start, _)| e.code.starts_with(start)).map_or("Other", |(_, name)| name)
}

fn errors_page() -> String {
    let mut out = format!("# rok: error codes\n\n{NOTE}\nA code keeps its meaning for ever.\n");
    let mut last = "";
    for e in all() {
        if stage(&e) != last {
            last = stage(&e);
            let _ = write!(out, "\n## {last}\n\n| Code | What is wrong |\n|---|---|\n");
        }
        let _ = writeln!(out, "| [{0}](../errors/{0}.md) | {1} |", e.code, e.title);
    }
    out
}

fn code(words: &[String]) -> String {
    words.iter().map(|w| format!("`{w}`")).collect::<Vec<_>>().join(" ")
}

/// The binary operators, tightest first, as a list.
fn operators() -> String {
    let mut out = format!("1. before a value: {}\n", code(&language::prefixes()));
    for (n, level) in (2..).zip(language::levels().iter().rev()) {
        let side = if level.from_right { ", grouped from the right" } else { "" };
        let _ = writeln!(out, "{n}. {}{side}", code(&level.operators));
    }
    out
}

fn list(entries: &[(&str, &str)]) -> String {
    entries.iter().fold(String::new(), |out, (name, what)| out + "- `" + name + "`: " + what + "\n")
}

/// The first `text` block after a heading of docs/syntax.md.
fn grammar(heading: &str) -> &'static str {
    let syntax = include_str!("../../docs/syntax.md");
    let block = syntax.split_once(heading).and_then(|(_, rest)| rest.split_once("```text\n"));
    block.and_then(|(_, rest)| rest.split_once("```")).map_or("", |(block, _)| block)
}

fn language_page() -> String {
    format!(
        "# rok: language reference\n\n{NOTE}
The first subset of rok. [llms.txt](../../llms.txt) has the rules in prose, and [errors.md](errors.md) the errors.
A word, a token or a string that the grammar below doesn't use is there for a later version: it is an error now, mostly
[R0026](../errors/R0026.md) or [R0060](../errors/R0060.md). So is what the grammar marks as read and not checked.

## Keywords

{}

## Punctuation

```text
{}
```

## Operators

Those that bind tightest first. Calls, `[]` and `.` bind tighter than all of them.

{}
## Built-in types

{}
## Built-in functions

{}
## Tokens

```text
{}```

## Grammar

`?` is optional, `*` is any number, `( )` groups.

```text
{}```
",
        code(&language::keywords()),
        language::punctuation().join(" "),
        operators(),
        list(TYPES),
        list(FUNCTIONS),
        grammar("\n## Tokens\n"),
        grammar("\n## Grammar\n"),
    )
}

/// llms.md with its lists filled in, in the format of <https://llmstxt.org>.
fn llms() -> String {
    // Those of `rok.toml`, R11, are left out: this page is about programs, and doesn't say what the file holds.
    let errors = all().filter(|e| !e.code.starts_with("R11")).fold(String::new(), |out, e| out + e.code + ": " + e.title + "\n");
    let lists = [
        ("{{keywords}}\n", code(&language::keywords()) + "\n"),
        ("{{operators}}\n", operators()),
        ("{{types}}\n", list(TYPES)),
        ("{{functions}}\n", list(FUNCTIONS)),
        ("{{errors}}\n", errors),
    ];
    lists.iter().fold(include_str!("llms.md").to_string(), |text, (name, list)| text.replace(name, list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmt;

    #[test]
    fn nothing_is_left_out() {
        for file in generate() {
            // `{{` alone is a token of an f-string.
            let list = file.text.split("{{").skip(1).any(|rest| rest.starts_with(|c: char| c.is_ascii_lowercase()));
            assert!(!list, "{}: a list wasn't filled in", file.path);
            assert!(!file.text.contains("```text\n```"), "{}: docs/syntax.md has no such block", file.path);
            assert!(!file.text.contains("## Other"), "{}: a code of no stage", file.path);
            assert!(file.text.ends_with('\n') && !file.text.ends_with("\n\n"), "{}", file.path);
        }
        assert!(grammar("\n## Tokens\n").contains("ident ") && grammar("\n## Grammar\n").contains("block_like"));
    }

    /// One H1, a summary in a quote, then details with no H2, then H2s that only list links.
    #[test]
    fn llms_txt_has_the_format_of_llmstxt_org() {
        let text = llms();
        assert!(text.starts_with("# rok\n\n> "));
        // Outside code, where `#` could only be a mistake.
        let lines: Vec<_> = text.split("```").step_by(2).flat_map(str::lines).collect();
        assert_eq!(lines.iter().filter(|l| l.starts_with("# ")).count(), 1);
        let documents = lines.iter().skip_while(|l| !l.starts_with("## "));
        assert!(documents.clone().count() > 1);
        assert!(documents.into_iter().all(|l| l.is_empty() || l.starts_with("## ") || (l.starts_with("- [") && l.contains("]("))));
    }

    #[test]
    fn the_programs_in_llms_txt_parse_and_are_formatted() {
        let text = llms();
        let programs: Vec<_> = text.split("```rok\n").skip(1).map(|p| p.split_once("```").unwrap().0).collect();
        assert_ne!(programs, [] as [&str; 0]);
        for p in programs {
            assert_eq!(fmt::format(p).as_deref(), Ok(p));
        }
    }
}
