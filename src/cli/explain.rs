//! `rok explain`: the page of an error code, or the list of codes (docs/errors/).

use std::io::{self, IsTerminal as _};

use super::args::{Arg, Args, Kind};
use super::json::Json;
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, Run};
use crate::explain::{Explanation, all, explain};

pub(super) static COMMAND: Command = Command {
    name: "explain",
    summary: "Explains an error code, with a wrong example and the right one.",
    details: "Without a code it lists all of them. Exits 0, or 2 when there is no such code.",
    args: &[Arg { name: "code", help: "The code, such as R0306. By default, a list of all", kind: Kind::Word("CODE") }],
    run: Run::Tool {
        run,
        output: &[Field::new(
            "errors",
            Shape::Array(&Shape::Object(&[
                Field::new("code", Shape::String, "Such as `R0306`."),
                Field::new("title", Shape::String, "What is wrong, in one line."),
                Field::optional("text", Shape::String, "The whole page, in Markdown. Left out in the list of all."),
            ])),
            "The error asked about, or all of them.",
        )],
        effect: Effect::Reads,
    },
};

fn run(args: &Args, context: &mut Context) -> Answer {
    let word = args.word("code");
    let one = word.and_then(explain);
    if let (Some(word), None) = (word, one) {
        let near = near(word);
        let near = if near.is_empty() { String::new() } else { format!(". Near it: {}", near.join(", ")) };
        let message = format!("there is no error code `{}`{near}. `rok explain` lists all", word.escape_debug());
        let exit = context.failed_at_all(message, Exit::Usage);
        return Answer { exit, fields: vec![("errors", Json::Array(Vec::new()))] };
    }
    let printed = match one {
        Some(page) => context.print(&layout(page.text, styled())),
        // One print, so that a pipe that closes early ends it.
        None => context.print(&all().map(|e| format!("{}  {}", e.code, e.title)).collect::<Vec<_>>().join("\n")),
    };
    let json = |e: Explanation| {
        let text = one.map(|page| ("text", page.text.into()));
        Json::object([("code", e.code.into()), ("title", e.title.into())].into_iter().chain(text))
    };
    let errors = one.map_or_else(|| all().map(json).collect(), |page| vec![json(page)]);
    Answer { exit: if printed { Exit::Done } else { Exit::Input }, fields: vec![("errors", Json::Array(errors))] }
}

/// Up to three codes whose numbers are closest to the one in `word`, whatever letter is before it.
fn near(word: &str) -> Vec<&'static str> {
    let number = |code: &str| code.trim().trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse::<u32>().ok();
    let Some(wanted) = number(word) else { return Vec::new() };
    let mut found: Vec<_> = all().filter_map(|e| Some((number(e.code)?.abs_diff(wanted), e.code))).filter(|(d, _)| *d < 100).collect();
    found.sort_unstable();
    found.into_iter().take(3).map(|(_, code)| code).collect()
}

/// Whether to print headings in bold: only where someone looks at them (<https://no-color.org>).
fn styled() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    io::stdout().is_terminal() && !set("NO_COLOR") && std::env::var_os("TERM").is_some_and(|t| t != "dumb")
}

/// A page to read as text: its Markdown without `#` and fences, its code indented.
fn layout(page: &str, styled: bool) -> String {
    let bold = |line: &str| if styled { format!("\x1b[1m{line}\x1b[0m") } else { line.to_string() };
    let mut out = Vec::new();
    let mut code = false;
    for line in page.lines() {
        if line.starts_with("```") {
            code = !code;
        } else if code {
            out.push(if line.is_empty() { String::new() } else { format!("    {line}") });
        } else if let Some(heading) = line.strip_prefix("# ") {
            out.push(bold(heading));
        } else if matches!(line, "Wrong:" | "Right:") {
            out.push(bold(line));
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_laid_out_and_only_a_terminal_gets_bold() {
        let page = "# R1: no\n\nText `x`.\n\nWrong:\n\n```rok\nfn f() {\n\n    # x\n}\n```\n\nWhy: so.\n";
        let plain = "R1: no\n\nText `x`.\n\nWrong:\n\n    fn f() {\n\n        # x\n    }\n\nWhy: so.";
        assert_eq!(layout(page, false), plain);
        let bold = plain.replace("R1: no", "\x1b[1mR1: no\x1b[0m").replace("Wrong:", "\x1b[1mWrong:\x1b[0m");
        assert_eq!(layout(page, true), bold);
        // Nothing that a page holds is lost on the way: `#`, a fence or a heading of another kind would be seen here.
        for e in all() {
            let text = layout(e.text, false);
            assert!(!text.contains("```") && !text.lines().any(|l| l.starts_with('#')), "{}", e.code);
        }
    }

    #[test]
    fn a_wrong_code_gets_near_ones() {
        for (word, want) in [
            ("E0306", &["R0306", "R0305", "R0307"][..]),
            ("306", &["R0306", "R0305", "R0307"]),
            ("R0310", &["R0309", "R0308", "R0307"]),
            ("R0902", &["R0901"]),
            ("R9999", &[]),
            ("borrow", &[]),
            ("", &[]),
            ("R99999999999999", &[]),
        ] {
            assert_eq!(near(word), want, "{word}");
        }
    }
}
