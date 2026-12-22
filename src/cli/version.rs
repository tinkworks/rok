//! `rok version`, the same as `rok --version`.

use super::args::Args;
use super::schema::{Field, Shape};
use super::{Answer, Command, Context, Effect, Exit, Run};

pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(super) static COMMAND: Command = Command {
    name: "version",
    summary: "Prints rok's version.",
    details: "",
    args: &[],
    run: Run::Tool { run, output: &[Field::new("version", Shape::String, "Such as `0.1.0`.")], effect: Effect::Reads },
};

fn run(_: &Args, context: &mut Context) -> Answer {
    let exit = if context.print(&format!("rok {VERSION}")) { Exit::Done } else { Exit::Input };
    Answer { exit, fields: vec![("version", VERSION.into())] }
}
