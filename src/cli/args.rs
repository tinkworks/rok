//! A command's arguments, declared once: the command line's options and a tool's input schema are both made
//! from them, and both give the command the same [`Args`].

use std::ffi::OsString;
use std::path::PathBuf;

use clap::ArgAction;
use clap::builder::ValueParser;

use super::json::Json;

#[derive(Clone, Copy, Debug)]
pub(super) struct Arg {
    /// Its name in both: `--name` or `<NAME>`, and the field `name`.
    pub(super) name: &'static str,
    pub(super) help: &'static str,
    pub(super) kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// `--name`: false unless given.
    Flag,
    /// `--name <PATH>`, and a one-letter form if it has one.
    Path { short: Option<char> },
    /// One or more files and directories, named by position.
    Paths,
    /// A word named by position, which may be left out.
    Word,
    /// Everything after `--`, passed on as it is.
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Flag(bool),
    Path(PathBuf),
    Paths(Vec<PathBuf>),
    Word(String),
    Rest(Vec<OsString>),
}

/// The arguments a command was called with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Args {
    values: Vec<(&'static str, Value)>,
}

impl Args {
    fn get(&self, name: &str) -> Option<&Value> {
        self.values.iter().find(|(n, _)| *n == name).map(|(_, value)| value)
    }

    pub(super) fn flag(&self, name: &str) -> bool {
        matches!(self.get(name), Some(Value::Flag(true)))
    }

    pub(super) fn path(&self, name: &str) -> Option<&PathBuf> {
        match self.get(name) {
            Some(Value::Path(path)) => Some(path),
            _ => None,
        }
    }

    pub(super) fn paths(&self, name: &str) -> &[PathBuf] {
        match self.get(name) {
            Some(Value::Paths(paths)) => paths,
            _ => &[],
        }
    }

    pub(super) fn word(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(Value::Word(word)) => Some(word),
            _ => None,
        }
    }

    /// Every path among them, whatever it is for.
    pub(super) fn all_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.values.iter().flat_map(|(_, value)| match value {
            Value::Path(path) => std::slice::from_ref(path),
            Value::Paths(paths) => paths,
            _ => &[],
        })
    }

    /// From a command line that `clap_arg`s of the same `args` read.
    pub(super) fn from_matches(args: &[Arg], matches: &mut clap::ArgMatches) -> Args {
        let value = |arg: &Arg| match arg.kind {
            Kind::Flag => Some(Value::Flag(matches.get_flag(arg.name))),
            Kind::Path { .. } => matches.remove_one(arg.name).map(Value::Path),
            Kind::Paths => matches.remove_many(arg.name).map(|paths| Value::Paths(paths.collect())),
            Kind::Word => matches.remove_one(arg.name).map(Value::Word),
            Kind::Rest => matches.remove_many(arg.name).map(|words| Value::Rest(words.collect())),
        };
        Args { values: collect(args, value) }
    }

    /// From a tool call's `arguments`. The error says what is wrong with them.
    pub(super) fn from_json(args: &[Arg], json: &Json) -> Result<Args, String> {
        let Json::Object(fields) = json else { return Err("the arguments are not an object".into()) };
        if let Some((name, _)) = fields.iter().find(|(name, _)| !args.iter().any(|arg| arg.name == name)) {
            return Err(format!("there is no argument `{}`", name.escape_debug()));
        }
        let mut values = Vec::new();
        for arg in args {
            let wrong = |what: &str| format!("`{}` must be {what}", arg.name);
            let strings = |what: &str, json: &Json| -> Result<Vec<String>, String> {
                let strings = json.as_array().and_then(|items| items.iter().map(|s| s.as_str().map(Into::into)).collect());
                strings.ok_or_else(|| wrong(what))
            };
            let value = match (arg.kind, json.get(arg.name)) {
                (Kind::Paths, None) => return Err(format!("`{}` is missing", arg.name)),
                (_, None) => continue,
                (Kind::Flag, Some(json)) => match json {
                    Json::Bool(b) => Value::Flag(*b),
                    _ => return Err(wrong("true or false")),
                },
                (Kind::Path { .. }, Some(json)) => {
                    Value::Path(json.as_str().filter(|s| !s.is_empty()).ok_or_else(|| wrong("a path"))?.into())
                }
                (Kind::Paths, Some(json)) => {
                    let paths = strings("an array of paths", json)?;
                    if paths.is_empty() || paths.iter().any(String::is_empty) {
                        return Err(wrong("one or more paths, none of them empty"));
                    }
                    Value::Paths(paths.into_iter().map(Into::into).collect())
                }
                (Kind::Word, Some(json)) => Value::Word(json.as_str().ok_or_else(|| wrong("a string"))?.into()),
                (Kind::Rest, Some(json)) => Value::Rest(strings("an array of strings", json)?.into_iter().map(Into::into).collect()),
            };
            values.push((arg.name, value));
        }
        Ok(Args { values })
    }
}

fn collect(args: &[Arg], mut value: impl FnMut(&Arg) -> Option<Value>) -> Vec<(&'static str, Value)> {
    args.iter().filter_map(|arg| value(arg).map(|v| (arg.name, v))).collect()
}

impl Arg {
    pub(super) fn clap_arg(&self) -> clap::Arg {
        let arg = clap::Arg::new(self.name).help(self.help);
        let paths = ValueParser::path_buf();
        match self.kind {
            Kind::Flag => arg.long(self.name).action(ArgAction::SetTrue),
            Kind::Path { short } => arg.long(self.name).short(short).value_name("PATH").value_parser(paths),
            Kind::Paths => arg.value_name("PATHS").num_args(1..).action(ArgAction::Append).required(true).value_parser(paths),
            Kind::Word => arg.value_name("NAME"),
            Kind::Rest => arg.value_name("ARGS").num_args(0..).last(true).value_parser(ValueParser::os_string()),
        }
    }

    fn schema(&self) -> Json {
        let of = |name: &str| ("type", Json::from(name));
        let strings = ("items", Json::object([of("string")]));
        let help = ("description", Json::from(self.help));
        match self.kind {
            Kind::Flag => Json::object([of("boolean"), help]),
            Kind::Path { .. } | Kind::Word => Json::object([of("string"), help]),
            Kind::Paths => Json::object([of("array"), strings, ("minItems", 1.into()), help]),
            Kind::Rest => Json::object([of("array"), strings, help]),
        }
    }
}

/// The JSON Schema (2020-12) of what [`Args::from_json`] takes.
pub(super) fn input_schema(args: &[Arg]) -> Json {
    let required = args.iter().filter(|arg| arg.kind == Kind::Paths).map(|arg| arg.name);
    Json::object([
        ("type", "object".into()),
        ("properties", Json::object(args.iter().map(|arg| (arg.name, arg.schema())))),
        ("required", Json::strings(required)),
        ("additionalProperties", false.into()),
    ])
}
