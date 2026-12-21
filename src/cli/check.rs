//! `rok check`: what is wrong with rok files, without building them. Syntax errors for now; type errors
//! join when the type checker is there (#5).

use super::args::Args;
use super::{Answer, Command, Context, Effect, Exit, Run, Source, input};
use crate::syntax;

pub(super) static COMMAND: Command = Command {
    name: "check",
    summary: "Checks rok files for errors, without building them.",
    details: "Finds syntax errors only: there is no type checker yet. Exits 0 when there are no errors, 3 when \
              there are and 4 when there is no input or a file can't be read. With several, the highest.",
    args: &[input::ALL, input::PATHS],
    run: Run::Tool { run, output: &[input::FILE_COUNT], effect: Effect::Reads },
};

fn run(args: &Args, context: &mut Context) -> Answer {
    context.all = args.flag("all-errors");
    let (files, mut exit) = input::find(args.paths("paths"), context);
    for path in &files {
        if context.cancelled() {
            break;
        }
        let Some(text) = input::read(path, context) else {
            exit = Exit::Input;
            continue;
        };
        let tree = match syntax::parse(&text) {
            Ok(tree) => tree,
            Err(e) => {
                exit = context.failed(path, &e);
                continue;
            }
        };
        if tree.diagnostics().is_empty() {
            continue;
        }
        exit = exit.max(Exit::Source);
        let mut source = Source::new(path, &text);
        let room = context.room(tree.diagnostics().len());
        for e in &tree.diagnostics()[..room] {
            let diagnostic = source.error(e.span, e.message);
            context.complain(&diagnostic.to_string());
            context.diagnostics.push(diagnostic);
        }
    }
    Answer { exit, fields: vec![("file_count", context.read.into())] }
}
