//! `rok build` and `rok run`: a program's executable, on disk or only for as long as it takes to start it.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use super::args::{Arg, Args, Kind};
use super::check::checked;
use super::program::Program;
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, Run, input, launch, output};
use crate::link::{Image, write};

/// Whether programs for this system can be made: the linker writes no other (docs/link.md).
const SUPPORTED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

pub(super) static BUILD: Command = Command {
    name: "build",
    summary: "Builds an executable from rok files.",
    details: "The files make one program, which starts in `main`. It goes to `build/`, in the current directory, under the \
              name of the first path; rok keeps git out of that folder. Prints where it is. Exits 0 when it is written, 3 when \
              the code has errors, 4 when there is no input or a file can't be read or written, and 5 on a system there is no \
              back end for yet: only macOS on Apple silicon has one. After an error the program that was there stays.",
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
        run: build,
        output: &[Field::optional("output", Shape::String, "The executable. Left out if there is none.")],
        effect: Effect::Writes,
    },
};

pub(super) static RUN: Command = Command {
    name: "run",
    summary: "Builds a program from rok files and runs it.",
    details: "The files make one program, and nothing of it is left on disk. Exits with the program's own code, or 128 and \
              the signal's number if a signal killed it. If a check in the program stopped it, rok says at which line. If \
              it didn't run, rok says why and exits 3 when the code has errors, 4 when there is no input or a file \
              can't be read, and 5 on a system there is no back end for yet; with `--json`, `program_exit` tells the two \
              apart. With `--json` the program reads nothing and what it writes is in the answer.",
    args: &[
        Arg {
            name: "timeout",
            help: "Stop the program if it still runs after so many seconds. By default 30 with `--json` and as a tool, else never",
            kind: Kind::Seconds,
        },
        input::ALL,
        input::PATHS,
        Arg { name: "args", help: "What the program gets as its own arguments", kind: Kind::Rest },
    ],
    run: Run::Tool {
        run,
        output: &[
            Field::optional(
                "program_exit",
                Shape::Integer,
                "The program's own exit code, or 128 and the signal's number, which is then `exit` too. Left out if it didn't run: `exit` is then rok's.",
            ),
            Field::optional(
                "stdout",
                Shape::String,
                "What the program wrote to its output, at most the first 65536 bytes. There if it ran.",
            ),
            Field::optional("stderr", Shape::String, "What it wrote to its error output, as much of it. There if it ran."),
            Field::optional("output_omitted", Shape::Integer, "How many bytes of both were left out. There if it ran."),
            Field::optional("timed_out", Shape::Boolean, "Whether it was stopped because it took longer than `timeout`. There if it ran."),
        ],
        effect: Effect::Runs,
    },
};

fn build(args: &Args, context: &mut Context) -> Answer {
    match built(args, context) {
        Ok(path) => {
            let path = path.display().to_string();
            let exit = if context.print_name(&path) { Exit::Done } else { Exit::Input };
            Answer { exit, fields: vec![("output", path.into())] }
        }
        Err(exit) => Answer { exit, fields: Vec::new() },
    }
}

fn built(args: &Args, context: &mut Context) -> Result<PathBuf, Exit> {
    let (paths, output) = (args.paths("paths"), args.path("output").map(PathBuf::as_path));
    let mut program = without_errors(args, context)?;
    let here = Path::new("");
    // Before there is anything to write: what is wrong here is wrong with the command line.
    let planned = output::planned(here, paths, output).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidInput => context.failed_at_all(e.to_string(), Exit::Usage),
        _ => context.failed_at_all(e.to_string(), Exit::Input),
    })?;
    if let Ok(there) = planned.canonicalize()
        && program.paths().iter().any(|file| file.canonicalize().is_ok_and(|file| file == there))
    {
        return Err(
            context.failed_at_all(format!("{} is a file of the program: name another with --output", planned.display()), Exit::Usage)
        );
    }
    // Even if there is none yet: it would look like code, and the next `rok build` of its folder would read it.
    if output.is_some_and(|output| output.extension().is_some_and(|e| e.eq_ignore_ascii_case("rok"))) {
        return Err(context.failed_at_all(format!("{}: a program can't have the name of a rok file", planned.display()), Exit::Usage));
    }
    let name = planned.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let image = program.link(&name, context)?;
    // Nobody waits for it any more, so it isn't written.
    if context.cancelled() {
        return Err(Exit::Done);
    }
    let path = output::program(here, paths, output).map_err(|e| context.failed_at_all(e.to_string(), Exit::Input))?;
    if !is_there(&path, &image) {
        // A new file, renamed: a symlink of that name is replaced, and not followed, and a program that runs goes on.
        write(&path, &image).map_err(|e| context.failed(&path, &e))?;
    }
    context.finish(program);
    Ok(path)
}

/// The program, unless something is wrong with it or this system has no back end.
fn without_errors(args: &Args, context: &mut Context) -> Result<Program, Exit> {
    let (program, exit) = checked(args, context);
    if exit != Exit::Done || context.cancelled() {
        return Err(exit);
    }
    if !SUPPORTED {
        let message = "rok can't build programs on this system yet, only on macOS on Apple silicon";
        return Err(context.failed_at_all(message.into(), Exit::Unsupported));
    }
    Ok(program)
}

/// Whether the file at `path` is this program already. Left as it is, it starts sooner: macOS checks a new file when it
/// first runs.
fn is_there(path: &Path, image: &Image) -> bool {
    // About the name itself: a symlink is replaced, whatever it leads to.
    let same_kind = fs::symlink_metadata(path).is_ok_and(|there| {
        there.is_file() && usize::try_from(there.len()).is_ok_and(|len| len == image.bytes().len()) && is_executable(&there)
    });
    let mut bytes = Vec::with_capacity(image.bytes().len());
    same_kind && File::open(path).and_then(|mut file| file.read_to_end(&mut bytes)).is_ok() && bytes == image.bytes()
}

#[cfg(unix)]
fn is_executable(file: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&file.permissions()) & 0o111 == 0o111
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    true
}

fn run(args: &Args, context: &mut Context) -> Answer {
    let ended = without_errors(args, context).and_then(|mut program| {
        // It is only the name of a file that is gone at once, so any will do for a path without one.
        let name = output::name(Path::new(""), args.paths("paths")).unwrap_or_else(|_| "program".into());
        let image = program.link(&name.to_string_lossy(), context)?;
        let ended = launch::launch(&image, &name, args.rest("args"), args.seconds("timeout"), &mut program, context)?;
        launch::explain(&ended, &mut program, context);
        context.finish(program);
        Ok(ended)
    });
    match ended {
        Ok(ended) => Answer { exit: Exit::Program(ended.code), fields: ended.fields(context) },
        Err(exit) => Answer { exit, fields: Vec::new() },
    }
}
