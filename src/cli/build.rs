//! `rok build` and `rok run`: declared, so that their arguments are settled, but there is no compiler to
//! call yet (#5 to #7).

use super::args::{Arg, Args, Kind};
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, Run, input};

pub(super) static BUILD: Command = Command {
    name: "build",
    summary: "Not built yet: builds an executable from rok files.",
    details: "The files make one program. Exits 5 until there is a compiler.",
    args: &[
        Arg {
            name: "output",
            help: "The executable to write. By default it has the name of the first path, in the current directory",
            kind: Kind::Path { short: Some('o') },
        },
        input::PATHS,
    ],
    run: Run::Tool {
        run: not_built,
        output: &[Field::optional("output", Shape::String, "The executable. Left out if none was written.")],
        effect: Effect::Writes,
    },
};

pub(super) static RUN: Command = Command {
    name: "run",
    summary: "Not built yet: builds a program from rok files and runs it.",
    details: "The files make one program. Exits 5 until there is a compiler.",
    args: &[input::PATHS, Arg { name: "args", help: "What the program gets as its own arguments", kind: Kind::Rest }],
    run: Run::Tool {
        run: not_built,
        output: &[Field::optional("program_exit", Shape::Integer, "The program's own exit code. Left out if it didn't run.")],
        effect: Effect::Runs,
    },
};

fn not_built(_: &Args, context: &mut Context) -> Answer {
    Answer { exit: context.failed_at_all("not built yet".into(), Exit::NotBuilt), fields: Vec::new() }
}
