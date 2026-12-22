//! `rok fmt`: docs/fmt.md.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::args::{Arg, Args, Kind};
use super::json::Json;
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, Run, Source, input, shown};
use crate::{files, fmt};

pub(super) static COMMAND: Command = Command {
    name: "fmt",
    summary: "Formats rok files in the one layout of docs/fmt.md, in place, and lists the files it changed.",
    details: "Exits 0 when every file is formatted, 1 when `--check` found one that isn't, 3 when a file has \
              syntax errors (it is left as it is) and 4 when there is no input or a file can't be read or \
              written. With several, the highest.",
    args: &[
        Arg { name: "check", help: "Change nothing: list the files that are not formatted", kind: Kind::Flag },
        input::ALL,
        input::PATHS,
    ],
    run: Run::Tool {
        run,
        output: &[
            input::FILE_COUNT,
            Field::new("changed", Shape::Array(&Shape::String), "The files it rewrote. Always empty with `check`."),
            Field::new(
                "unformatted",
                Shape::Array(&Shape::String),
                "The files `check` found that are not formatted, and left as they are.",
            ),
        ],
        effect: Effect::Writes,
    },
};

fn run(args: &Args, context: &mut Context) -> Answer {
    let check = args.flag("check");
    context.all = args.flag("all-errors");
    let (files, mut exit) = input::find(args.paths("paths"), context);
    // Where a file was written: only there is a directory read again, once.
    let mut written = BTreeSet::new();
    let mut listed = Vec::new();
    for file in &files {
        if context.cancelled() {
            break;
        }
        exit = exit.max(one(file, check, &mut written, &mut listed, context));
    }
    for dir in &written {
        files::remove_leftovers(dir);
    }
    let (changed, unformatted) = if check { (Vec::new(), listed) } else { (listed, Vec::new()) };
    let fields =
        vec![("file_count", context.read.into()), ("changed", Json::strings(changed)), ("unformatted", Json::strings(unformatted))];
    Answer { exit, fields }
}

/// Formats one file. Adds its directory to `written` if it was replaced, and its name to `listed` if it was
/// not formatted.
fn one(path: &Path, check: bool, written: &mut BTreeSet<PathBuf>, listed: &mut Vec<String>, context: &mut Context) -> Exit {
    let Some(text) = input::read(path, context) else { return Exit::Input };
    let formatted = match fmt::format_on(&text, std::thread::available_parallelism().unwrap_or(std::num::NonZeroUsize::MIN)) {
        Ok(f) => f,
        Err(fmt::Error::Syntax { errors, omitted }) => {
            context.unkept(omitted);
            let mut source = Source::new(path, &text);
            let mut message = String::new();
            for e in &errors[..context.room(errors.len())] {
                let diagnostic = source.syntax(e);
                if let Some(place) = &diagnostic.place {
                    let _ = writeln!(message, "{place}: error[{}]: {}", e.code.as_str(), e.message);
                }
                context.diagnostics.push(diagnostic);
            }
            let name = shown(&path.display().to_string()).into_owned();
            context.complain(&format!("{message}rok fmt: {name}: not formatted: it has syntax errors"));
            return Exit::Source;
        }
        Err(e @ fmt::Error::TooLarge) => return context.failed(path, &e),
    };
    if formatted == text {
        return Exit::Done;
    }
    if !check {
        match files::replace(path, &text, &formatted) {
            Ok(dir) => _ = written.insert(dir),
            Err(e) => return context.failed(path, &e),
        }
    }
    let name = path.display().to_string();
    let printed = context.print_name(&name);
    listed.push(name);
    match (printed, check) {
        (false, _) => Exit::Input,
        (true, true) => Exit::No,
        (true, false) => Exit::Done,
    }
}
