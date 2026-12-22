//! `rok fix`: makes the changes that errors suggest, those that can only be what was meant (src/fixes, docs/cli.md).

use std::collections::BTreeSet;
use std::io::{self, IsTerminal as _};

use super::args::{Arg, Args, Kind};
use super::check::read;
use super::json::Json;
use super::program::Mended;
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, PLACE, Run, Source, diff, input, shown};
use crate::files;
use crate::fixes::Options;

pub(super) static COMMAND: Command = Command {
    name: "fix",
    summary: "Fixes errors in rok files, in place, where there is only one way to, and lists what it changed.",
    details: "Finds the errors that `rok check` does, and makes the changes they suggest that can only be what was meant. It shows the others and \
              leaves them to you. A variable that nothing reads is removed, but not the calls that give it a value. The files make one program. Exits 0 when no error is left, 1 when `--check` or `--diff` found something to fix \
              and nothing else is wrong, 3 when errors are left and 4 when there is no input or a file can't be read or written. With \
              several, the highest. If a file can't be read, nothing is changed.",
    args: &[
        Arg { name: "check", help: "Change nothing: list what it would fix", kind: Kind::Flag },
        Arg { name: "diff", help: "Change nothing: print what it would change, as a patch", kind: Kind::Flag },
        input::ALL,
        input::PATHS,
    ],
    run: Run::Tool {
        run,
        output: &[
            input::FILE_COUNT,
            Field::new("changed", Shape::Array(&Shape::String), "The files it rewrote. Always empty with `check` and `diff`."),
            Field::new(
                "fixable",
                Shape::Array(&Shape::String),
                "The files that `check` or `diff` found something to fix in, and left as they are.",
            ),
            Field::new(
                "fixes",
                Shape::Array(&Shape::Object(&[
                    Field::new("code", Shape::String, "The error's."),
                    Field::new("place", PLACE, "Where it is once all fixes are made."),
                    Field::new("message", Shape::String, "What it does."),
                ])),
                "What it changed in those files, or would. `diagnostics` has the errors that are left, in the files as the fixes make them; a `fix` there says why it wasn't made.",
            ),
            Field::optional("diff", Shape::String, "With `diff`, a patch in the unified format."),
        ],
        effect: Effect::Writes,
    },
};

fn run(args: &Args, context: &mut Context) -> Answer {
    let as_diff = args.flag("diff");
    let check = args.flag("check") || as_diff;
    let (mut program, mut exit) = read(args, context);
    let whole = exit == Exit::Done;
    let mended = if whole { program.fix(Options::default(), context) } else { Vec::new() };
    // Where a file was written: only there is a directory read again, once.
    let mut written = BTreeSet::new();
    let (mut names, mut fixes, mut diffs) = (Vec::new(), Vec::new(), String::new());
    for Mended { file, before, fixed } in mended {
        let path = program.path(file).to_path_buf();
        if !check {
            if context.cancelled() {
                program.set(file, before);
                continue;
            }
            match files::replace(&path, &before, &fixed.text) {
                Ok(dir) => _ = written.insert(dir),
                Err(e) => {
                    exit = exit.max(context.failed(&path, &e));
                    // What is said of it below is about the text that is there.
                    program.set(file, before);
                    continue;
                }
            }
        }
        let name = path.display().to_string();
        let mut source = Source::new(&path, &fixed.text);
        for (fix, &at) in fixed.applied.iter().zip(&fixed.at) {
            let place = source.place(at);
            let code = fix.code.unwrap_or_default();
            if !as_diff && !context.print(&format!("{place}: {}[{code}]: {}", if check { "fixable" } else { "fixed" }, shown(&fix.message)))
            {
                exit = exit.max(Exit::Input);
            }
            fixes.push(Json::object([("code", code.into()), ("place", place.to_json()), ("message", fix.message.as_str().into())]));
        }
        if as_diff {
            diffs += &diff::unified(&name, &before, &fixed.text);
        }
        names.push(name);
        if check {
            exit = exit.max(Exit::No);
        }
    }
    for dir in &written {
        files::remove_leftovers(dir);
    }
    if !diffs.is_empty() && !context.print(printable(&diffs, context.text && io::stdout().is_terminal()).trim_end_matches('\n')) {
        exit = exit.max(Exit::Input);
    }
    if !context.cancelled() {
        exit = exit.max(program.report(whole, context));
    }
    context.finish(program);
    let (changed, fixable) = if check { (Vec::new(), names) } else { (names, Vec::new()) };
    let mut fields = vec![
        ("file_count", context.read.into()),
        ("changed", Json::strings(changed)),
        ("fixable", Json::strings(fixable)),
        ("fixes", Json::Array(fixes)),
    ];
    if as_diff {
        fields.push(("diff", diffs.into()));
    }
    Answer { exit, fields }
}

/// A patch as it is for a program, and without what a terminal would act on for someone who looks at it.
fn printable(patch: &str, terminal: bool) -> String {
    let line = |l: &str| l.split('\t').map(|part| shown(part.trim_end_matches('\r')).into_owned()).collect::<Vec<_>>().join("\t");
    if terminal { patch.split('\n').map(line).collect::<Vec<_>>().join("\n") } else { patch.into() }
}
