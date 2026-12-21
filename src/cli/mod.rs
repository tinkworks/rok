//! The `rok` commands: one table, which the command line, its help, `--json` and `rok mcp` are all made
//! from (docs/cli.md).

mod args;
mod build;
mod check;
mod diagnostic;
mod fmt;
mod help;
mod input;
pub mod json;
mod mcp;
pub mod schema;
#[cfg(test)]
mod tests;
mod version;

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use args::{Arg, Args};
pub use diagnostic::{Diagnostic, Edit, Fix, Place, Position, Range, Related, Severity, Source};
use json::Json;
use schema::{Field, Shape};

/// Every command, in the order help lists them. A new one is an entry here and a file with its [`Command`].
static COMMANDS: &[&Command] =
    &[&build::BUILD, &build::RUN, &check::COMMAND, &fmt::COMMAND, &mcp::COMMAND, &help::COMMAND, &version::COMMAND];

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
#[repr(u8)]
enum Exit {
    Done = 0,
    /// The answer to what was asked is no: `rok fmt --check` found a file that isn't formatted.
    No = 1,
    /// The command line makes no sense. clap exits with this too.
    Usage = 2,
    /// The rok code has errors.
    Source = 3,
    /// There was no input, or a file couldn't be read or written.
    Input = 4,
    /// The command is declared but doesn't exist yet.
    NotBuilt = 5,
}

/// The fields of every command's JSON output.
const COMMON: &[Field] = &[
    Field::new(
        "exit",
        Shape::Integer,
        "The exit code: 0 done, 1 the answer is no, 2 usage, 3 the code has errors, 4 no input or a file that can't be read or written, 5 not built yet.",
    ),
    Field::new("diagnostics", Shape::Array(&Diagnostic::SHAPE), "What is wrong, in the order it was found."),
];

/// What a command answers: its exit code, and its own fields of the JSON output.
struct Answer {
    exit: Exit,
    fields: Vec<(&'static str, Json)>,
}

/// What a running command reports to. As text, that is printed at once; as JSON, it is collected.
struct Context<'a> {
    command: &'static str,
    text: bool,
    cancelled: &'a AtomicBool,
    diagnostics: Vec<Diagnostic>,
}

impl Context<'_> {
    /// Prints a line of the answer, in text only; false if stdout can't be written. A closed pipe, as after
    /// `| head -1`, is not an error: whoever read it has enough, and the work is still done.
    fn print(&self, line: &str) -> bool {
        !self.text || print(self.command, line)
    }

    /// Prints to stderr, in text only.
    fn complain(&self, message: &str) {
        if self.text {
            complain(message);
        }
    }

    /// Reports something about a whole file.
    fn failed(&mut self, path: &Path, e: &dyn std::fmt::Display) -> Exit {
        self.complain(&format!("rok {}: {}: {e}", self.command, path.display()));
        self.diagnostics.push(Diagnostic::error(Some(Place::file(path)), e.to_string()));
        Exit::Input
    }

    /// Reports something about no file in particular.
    fn failed_at_all(&mut self, message: String, exit: Exit) -> Exit {
        self.complain(&format!("rok {}: {message}", self.command));
        self.diagnostics.push(Diagnostic::error(None, message));
        exit
    }

    /// Whether nobody waits for the answer any more. A command asks before each file.
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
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
fn answer_json(run: fn(&Args, &mut Context) -> Answer, command: &Command, args: &Args, cancelled: &AtomicBool) -> (Exit, Json) {
    let mut context = Context { command: command.name, text: false, cancelled, diagnostics: Vec::new() };
    let answer = run(args, &mut context);
    let diagnostics = Json::Array(context.diagnostics.iter().map(Diagnostic::to_json).collect());
    let common = [("exit", usize::from(answer.exit as u8).into()), ("diagnostics", diagnostics)];
    (answer.exit, Json::object(common.into_iter().chain(answer.fields)))
}

/// The `rok` binary: reads the command line and runs its command. A mistake in it is clap's to report.
pub fn main() -> ExitCode {
    let mut matches = clap().get_matches();
    let Some((command, mut matches)) = matches.remove_subcommand().and_then(|(name, m)| Some((find(&name)?, m))) else {
        return ExitCode::from(Exit::Usage as u8);
    };
    let args = Args::from_matches(command.args, &mut matches);
    let cancelled = AtomicBool::new(false);
    let exit = match command.run {
        Run::Server(run) => run(&args),
        Run::Tool { run, .. } if matches.get_flag(JSON) => {
            let (exit, json) = answer_json(run, command, &args, &cancelled);
            if print(command.name, &json.to_string()) { exit } else { exit.max(Exit::Input) }
        }
        Run::Tool { run, .. } => {
            run(&args, &mut Context { command: command.name, text: true, cancelled: &cancelled, diagnostics: Vec::new() }).exit
        }
    };
    ExitCode::from(exit as u8)
}
