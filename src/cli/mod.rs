//! The `rok` commands: one table, which the command line, its help, `--json` and `rok mcp` are all made
//! from (docs/cli.md).

mod args;
mod build;
mod check;
mod diagnostic;
mod diff;
mod explain;
mod fix;
mod fmt;
mod help;
mod input;
pub mod json;
mod launch;
mod lsp;
mod mcp;
pub mod output;
mod process;
pub mod program;
pub mod schema;
#[cfg(test)]
mod tests;
mod version;

use std::fmt::Write as _;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use args::{Arg, Args};
pub use diagnostic::{Diagnostic, Edit, Fix, Place, Position, Range, Related, Severity, Source};
use diagnostic::{PLACE, shown};
use json::Json;
use program::Program;
use schema::{Field, Shape};

/// Every command, in the order help lists them. A new one is an entry here and a file with its [`Command`].
static COMMANDS: &[&Command] = &[
    &build::BUILD,
    &build::RUN,
    &check::COMMAND,
    &fix::COMMAND,
    &fmt::COMMAND,
    &explain::COMMAND,
    &lsp::COMMAND,
    &mcp::COMMAND,
    &help::COMMAND,
    &version::COMMAND,
];

struct Command {
    name: &'static str,
    /// One sentence, with its period.
    summary: &'static str,
    /// What else its help says: what it does with files, and its exit codes.
    details: &'static str,
    args: &'static [Arg],
    run: Run,
}

enum Run {
    /// Does its work and answers: on the command line, with `--json`, and as a tool of `rok mcp`.
    Tool {
        run: fn(&Args, &mut Context) -> Answer,
        /// The fields of its JSON output, beside `COMMON`.
        output: &'static [Field],
        effect: Effect,
    },
    /// Speaks a protocol on its standard input and output until that ends, so it has no JSON output and is
    /// no tool.
    Server(fn(&Args) -> Exit),
}

/// What a command may do to its surroundings, as a tool's annotations tell an agent's user.
#[derive(Clone, Copy)]
enum Effect {
    /// Changes nothing.
    Reads,
    /// Replaces files. Doing it again changes nothing more.
    Writes,
    /// Runs a program, which can do anything.
    Runs,
}

/// The exit codes of all commands. With several reasons, the highest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Exit {
    Done,
    /// The answer to what was asked is no: `rok fmt --check` found a file that isn't formatted, or `rok fix --check` something to fix.
    No,
    /// The command line makes no sense. clap exits with this too.
    Usage,
    /// The rok code has errors.
    Source,
    /// There was no input, or a file couldn't be read or written.
    Input,
    /// There is no back end for this system. Temporary: it goes away when there is one for each.
    Unsupported,
    /// The program that `rok run` ran exited with this.
    Program(u8),
}

impl Exit {
    fn code(self) -> u8 {
        match self {
            Exit::Done => 0,
            Exit::No => 1,
            Exit::Usage => 2,
            Exit::Source => 3,
            Exit::Input => 4,
            Exit::Unsupported => 5,
            Exit::Program(code) => code,
        }
    }
}

/// The fields of every command's JSON output.
const COMMON: &[Field] = &[
    Field::new(
        "exit",
        Shape::Integer,
        "The exit code: 0 done, 1 the answer is no, 2 usage, 3 the code has errors, 4 no input or a file that can't be read or written; for now also 5, a system that rok can't build for yet. `run` exits with the program's own code once that ran.",
    ),
    Field::new(
        "diagnostics",
        Shape::Array(&Diagnostic::SHAPE),
        "What is wrong, in the order it was found. At most 100 for a file and 1,000 in all, but always the first for each file.",
    ),
    Field::new(
        "omitted",
        Shape::Integer,
        "How many more diagnostics there were. With `all-errors`, only those that rok didn't keep: past 10,000 syntax errors in a file it only counts them.",
    ),
];

/// What a command answers: its exit code, and its own fields of the JSON output.
struct Answer {
    exit: Exit,
    fields: Vec<(&'static str, Json)>,
}

/// Who waits for an answer.
#[derive(Debug, Default)]
struct Caller {
    /// It wants none any more.
    cancelled: AtomicBool,
    /// It closed its end, so it may be there or not. What takes long isn't worth going on with.
    gone: AtomicBool,
}

impl Caller {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }
}

/// What a running command reports to. As text, that is printed at once; as JSON, it is collected.
struct Context<'a> {
    command: &'static str,
    text: bool,
    caller: &'a Caller,
    diagnostics: Vec<Diagnostic>,
    /// Whether to report every error in the code, however many.
    all: bool,
    /// How many errors in the code are reported so far, and how many were left out.
    reported: usize,
    omitted: usize,
    /// How many of those left out nothing can show: a tree only counts them.
    unkept: usize,
    /// How many files were read.
    read: usize,
}

/// The most errors in the code that are reported for a file, and in one answer.
const PER_FILE: usize = 100;
const PER_ANSWER: usize = 1000;

impl<'a> Context<'a> {
    fn new(command: &'static str, text: bool, caller: &'a Caller) -> Context<'a> {
        Context { command, text, caller, diagnostics: Vec::new(), all: false, reported: 0, omitted: 0, unkept: 0, read: 0 }
    }

    /// How many of a file's `errors` to report. The rest count as left out. It is never none of them, so that
    /// every file with errors is named.
    fn room(&mut self, errors: usize) -> usize {
        let left = PER_ANSWER.saturating_sub(self.reported).clamp(1, PER_FILE);
        let room = if self.all { errors } else { errors.min(left) };
        self.reported += room;
        self.omitted += errors - room;
        room
    }

    /// Counts errors in a file that its tree doesn't hold ([`Tree::omitted`](crate::syntax::Tree::omitted)).
    fn unkept(&mut self, errors: usize) {
        self.omitted += errors;
        self.unkept += errors;
    }

    /// The last line of an answer that left errors out, as text.
    fn more(&self) -> Option<String> {
        let kept = self.omitted - self.unkept;
        let how = match (kept, self.unkept) {
            (0, 0) => return None,
            (_, 0) => "`--all-errors` shows every one".into(),
            (0, _) => format!("rok keeps only the first {} syntax errors of a file", crate::syntax::MAX_DIAGNOSTICS),
            (_, _) => format!("`--all-errors` shows {kept} of them"),
        };
        Some(format!("rok {}: {} more not shown: {how}", self.command, self.omitted))
    }

    /// Prints a line of the answer, in text only; false if stdout can't be written. A closed pipe, as after
    /// `| head -1`, is not an error: whoever read it has enough, and the work is still done.
    fn print(&self, line: &str) -> bool {
        !self.text || print(self.command, line)
    }

    /// Prints a file's name as a line of the answer. A program that reads the names gets them as they are.
    fn print_name(&self, name: &str) -> bool {
        if self.text && io::stdout().is_terminal() { self.print(&shown(name)) } else { self.print(name) }
    }

    /// Prints to stderr, in text only.
    fn complain(&self, message: &str) {
        if self.text {
            complain(message);
        }
    }

    /// Reports something about a whole file.
    fn failed(&mut self, path: &Path, e: &dyn std::fmt::Display) -> Exit {
        self.complain(&format!("rok {}: {}: {e}", self.command, shown(&path.display().to_string())));
        self.diagnostics.push(Diagnostic::error(Some(Place::file(path)), e.to_string()));
        Exit::Input
    }

    /// Reports something about no file in particular.
    fn failed_at_all(&mut self, message: String, exit: Exit) -> Exit {
        self.complain(&format!("rok {}: {}", self.command, shown(&message)));
        self.diagnostics.push(Diagnostic::error(None, message));
        exit
    }

    /// Ends the use of a program, once the work on it is done. As text, the process ends after this command, so giving its
    /// memory back piece by piece would only take time: a quarter of a build of 100,000 lines.
    fn finish(&self, program: Program) {
        if self.text {
            std::mem::forget(program);
        }
    }

    /// Whether nobody waits for the answer any more. A command asks before each file.
    fn cancelled(&self) -> bool {
        self.caller.cancelled()
    }
}

/// If stderr is closed there is nobody to tell; the exit code still says it.
fn complain(message: &str) {
    let _ = writeln!(io::stderr().lock(), "{message}");
}

fn print(command: &str, line: &str) -> bool {
    match writeln!(io::stdout().lock(), "{line}") {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            complain(&format!("rok {command}: stdout: {e}"));
            false
        }
        _ => true,
    }
}

fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().copied().find(|command| command.name == name)
}

impl Command {
    /// The schemas of its input and its JSON output; `None` for a server.
    fn schemas(&self) -> Option<(Json, Json)> {
        match self.run {
            Run::Tool { output, .. } => Some((args::input_schema(self.args), schema::object(COMMON.iter().chain(output)))),
            Run::Server(_) => None,
        }
    }

    fn clap(&self) -> clap::Command {
        // As clap's own derive does: a summary in a list has no period.
        let short = self.summary.strip_suffix('.').unwrap_or(self.summary);
        let mut command = clap::Command::new(self.name).about(short).args(self.args.iter().map(Arg::clap_arg));
        if !self.details.is_empty() {
            let mut long = clap::builder::StyledStr::new();
            let _ = write!(long, "{}\n\n{}", self.summary, self.details);
            command = command.long_about(long);
        }
        if matches!(self.run, Run::Tool { .. }) {
            let json = clap::Arg::new(JSON).long(JSON).action(clap::ArgAction::SetTrue);
            command = command.arg(json.help("Print one JSON object to stdout, and nothing else (docs/cli.md)"));
        }
        command
    }
}

const JSON: &str = "json";

fn clap() -> clap::Command {
    clap::Command::new("rok")
        .version(env!("CARGO_PKG_VERSION"))
        .about(env!("CARGO_PKG_DESCRIPTION"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .disable_help_subcommand(true)
        .subcommands(COMMANDS.iter().map(|command| command.clap()))
}

/// A command's whole JSON output. `run` is a tool's.
fn answer_json(run: fn(&Args, &mut Context) -> Answer, command: &Command, args: &Args, caller: &Caller) -> (Exit, Json) {
    let mut context = Context::new(command.name, false, caller);
    let answer = run(args, &mut context);
    let diagnostics = Json::Array(context.diagnostics.iter().map(Diagnostic::to_json).collect());
    let exit = usize::from(answer.exit.code());
    let common = [("exit", exit.into()), ("diagnostics", diagnostics), ("omitted", context.omitted.into())];
    (answer.exit, Json::object(common.into_iter().chain(answer.fields)))
}

/// The `rok` binary: reads the command line and runs its command. A mistake in it is clap's to report.
pub fn main() -> ExitCode {
    let mut matches = clap().get_matches();
    let Some((command, mut matches)) = matches.remove_subcommand().and_then(|(name, m)| Some((find(&name)?, m))) else {
        return ExitCode::from(Exit::Usage.code());
    };
    let args = Args::from_matches(command.args, &mut matches);
    let caller = Caller::default();
    let exit = match command.run {
        Run::Server(run) => run(&args),
        Run::Tool { run, .. } if matches.get_flag(JSON) => {
            let (exit, json) = answer_json(run, command, &args, &caller);
            if print(command.name, &json.to_string()) { exit } else { exit.max(Exit::Input) }
        }
        Run::Tool { run, .. } => {
            let mut context = Context::new(command.name, true, &caller);
            let exit = run(&args, &mut context).exit;
            if let Some(more) = context.more() {
                complain(&more);
            }
            exit
        }
    };
    ExitCode::from(exit.code())
}
