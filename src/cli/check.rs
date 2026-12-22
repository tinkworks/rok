//! `rok check`: what is wrong with a program's files, without building it.

use super::args::Args;
use super::program::Program;
use super::{Answer, Command, Context, Effect, Exit, Run, input};

pub(super) static COMMAND: Command = Command {
    name: "check",
    summary: "Checks rok files for errors, without building them.",
    details: "Finds the errors that `rok build` would: in syntax, names and types, and in how values and references are used. The files make one program, but need no \
              `main`. Exits 0 when there are no errors, 3 when there are and 4 when there is no input or a file can't be \
              read. With several, the highest. If a file can't be read, only the syntax of the others is checked.",
    args: &[input::ALL, input::PATHS],
    run: Run::Tool { run, output: &[input::FILE_COUNT], effect: Effect::Reads },
};

fn run(args: &Args, context: &mut Context) -> Answer {
    let (program, exit) = checked(args, context);
    context.finish(program);
    Answer { exit, fields: vec![("file_count", context.read.into())] }
}

/// The program that the command's paths make, once everything that is wrong with it is reported. The exit code says
/// whether anything is.
pub(super) fn checked(args: &Args, context: &mut Context) -> (Program, Exit) {
    let (mut program, mut exit) = read(args, context);
    if context.cancelled() {
        return (program, exit);
    }
    let whole = exit == Exit::Done;
    exit = exit.max(program.report(whole, context));
    (program, exit)
}

/// The program that the command's paths make, with nothing said of what is in it. The exit code says whether every file
/// could be read.
pub(super) fn read(args: &Args, context: &mut Context) -> (Program, Exit) {
    context.all = args.flag("all-errors");
    let mut program = Program::new();
    let (files, mut exit) = input::find(args.paths("paths"), context);
    for path in &files {
        if context.cancelled() {
            break;
        }
        match input::read(path, context) {
            Some(text) => program.add(path, text),
            None => exit = Exit::Input,
        }
    }
    (program, exit)
}
