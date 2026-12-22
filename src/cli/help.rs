//! `rok help`: the commands, as text or as the table that `rok mcp` lists.

use super::args::{Arg, Args, Kind};
use super::json::Json;
use super::schema::{Field, Shape};
use super::{Answer, COMMANDS, Command, Context, Effect, Exit, Run, clap, find};

pub(super) static COMMAND: Command = Command {
    name: "help",
    summary: "Prints what rok, or one of its commands, does and takes.",
    details: "With `--json`, each command's summary and the JSON Schemas of its input and output: those that `rok mcp` lists.",
    args: &[Arg { name: "command", help: "The command to describe. By default, all of them", kind: Kind::Word("NAME") }],
    run: Run::Tool {
        run,
        output: &[Field::new(
            "commands",
            Shape::Array(&Shape::Object(&[
                Field::new("name", Shape::String, "What it is called, here and as a tool."),
                Field::new("summary", Shape::String, "What it does, in a sentence."),
                Field::new("details", Shape::String, "What else there is to know. May be empty."),
                Field::optional("input", Shape::AnyObject, "The JSON Schema of its arguments. Left out for a server, which is no tool."),
                Field::optional("output", Shape::AnyObject, "The JSON Schema of its JSON output. Left out for a server."),
            ])),
            "The commands asked about.",
        )],
        effect: Effect::Reads,
    },
};

fn run(args: &Args, context: &mut Context) -> Answer {
    let word = args.word("command");
    let one = word.and_then(find);
    if let (Some(word), None) = (word, one) {
        let exit = context.failed_at_all(format!("there is no command `{}`", word.escape_debug()), Exit::Usage);
        return Answer { exit, fields: vec![("commands", Json::Array(Vec::new()))] };
    }
    let mut exit = Exit::Done;
    if context.text {
        let mut rok = clap();
        rok.build();
        let text = match one.and_then(|command| rok.find_subcommand_mut(command.name)) {
            Some(command) => command.render_long_help(),
            None => rok.render_help(),
        };
        if !context.print(text.to_string().trim_end_matches('\n')) {
            exit = Exit::Input;
        }
    }
    let asked = COMMANDS.iter().filter(|command| one.is_none_or(|one| one.name == command.name));
    Answer { exit, fields: vec![("commands", Json::Array(asked.map(|command| describe(command)).collect()))] }
}

fn describe(command: &Command) -> Json {
    let mut fields = vec![("name", command.name.into()), ("summary", command.summary.into()), ("details", command.details.into())];
    if let Some((input, output)) = command.schemas() {
        fields.extend([("input", input), ("output", output)]);
    }
    Json::object(fields)
}
