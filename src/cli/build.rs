//! `rok build` and `rok run`: declared, so that their arguments are settled, but there is no compiler to
//! call yet (#5 to #7). Where `build` will put the program is in `output`.

use super::args::{Arg, Args, Kind};
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, Run, input};

pub(super) static BUILD: Command = Command {
    name: "build",
    summary: "Not built yet: builds an executable from rok files.",
    details: "The files make one program. It goes to `build/`, in the current directory, under the name of the first \
              path; rok keeps git out of that folder. Exits 0 when it is written, 3 when the code has errors and 4 when \
              there is no input or a file can't be read or written. For now it exits 5: there is no compiler.",
    args: &[
        Arg {
            name: "output",
            help: "The executable to write. By default it has the name of the first path, in `build/`",
            kind: Kind::Path { short: Some('o') },
        },
        input::ALL,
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
    details: "The files make one program, and nothing of it is left in `build/`. Exits with the program's own code, or 128 and \
              the signal's number if a signal killed it. If \
              it didn't run, rok says why and exits 3 when the code has errors and 4 when there is no input or a file \
              can't be read; with `--json`, `program_exit` tells the two apart. For now it exits 5: there is no compiler.",
    args: &[input::ALL, input::PATHS, Arg { name: "args", help: "What the program gets as its own arguments", kind: Kind::Rest }],
    run: Run::Tool {
        run: not_built,
        output: &[Field::optional(
            "program_exit",
            Shape::Integer,
            "The program's own exit code, or 128 and the signal's number, which is then `exit` too. Left out if it didn't run: `exit` is then rok's.",
        )],
        effect: Effect::Runs,
    },
};

fn not_built(_: &Args, context: &mut Context) -> Answer {
    Answer { exit: context.failed_at_all("not built yet".into(), Exit::NotBuilt), fields: Vec::new() }
}
