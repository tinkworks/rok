//! A command's arguments, declared once: the command line's options and a tool's input schema are both made
//! from them, and both give the command the same [`Args`].

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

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
    /// A word named by position, which may be left out. Help calls it this.
    Word(&'static str),
    /// `--name <SECONDS>`: a time.
    Seconds,
    /// Everything after `--`, passed on as it is.
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Flag(bool),
    Path(PathBuf),
    Paths(Vec<PathBuf>),
    Word(String),
    Seconds(u64),
    Rest(Vec<OsString>),
}

/// The arguments a command was called with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Args {
    /// Each argument the command has, and what it was given.
    values: Vec<(&'static str, Option<Value>)>,
}

impl Args {
    fn get(&self, name: &str) -> Option<&Value> {
        let declared = self.values.iter().find(|(n, _)| *n == name);
        debug_assert!(declared.is_some(), "the command declares no argument `{name}`");
        declared?.1.as_ref()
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

    pub(super) fn seconds(&self, name: &str) -> Option<Duration> {
        match self.get(name) {
            Some(Value::Seconds(seconds)) => Some(Duration::from_secs(*seconds)),
            _ => None,
        }
    }

    pub(super) fn rest(&self, name: &str) -> &[OsString] {
        match self.get(name) {
            Some(Value::Rest(words)) => words,
            _ => &[],
        }
    }

    /// Every path among them, whatever it is for.
    pub(super) fn all_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.values.iter().filter_map(|(_, value)| value.as_ref()).flat_map(|value| match value {
            Value::Path(path) => std::slice::from_ref(path),
            Value::Paths(paths) => paths,
            _ => &[],
        })
    }

    /// From a command line that `clap_arg`s of the same `args` read.
    pub(super) fn from_matches(args: &[Arg], matches: &mut clap::ArgMatches) -> Args {
        let mut value = |arg: &Arg| match arg.kind {
            Kind::Flag => Some(Value::Flag(matches.get_flag(arg.name))),
            Kind::Path { .. } => matches.remove_one(arg.name).map(Value::Path),
            Kind::Paths => matches.remove_many(arg.name).map(|paths| Value::Paths(paths.collect())),
            Kind::Word(_) => matches.remove_one(arg.name).map(Value::Word),
            Kind::Seconds => matches.remove_one(arg.name).map(Value::Seconds),
            Kind::Rest => matches.remove_many(arg.name).map(|words| Value::Rest(words.collect())),
        };
        Args { values: args.iter().map(|arg| (arg.name, value(arg))).collect() }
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
                (Kind::Flag, None) => Value::Flag(false),
                (_, None) => {
                    values.push((arg.name, None));
                    continue;
                }
                (Kind::Flag, Some(json)) => match json {
                    Json::Bool(b) => Value::Flag(*b),
                    _ => return Err(wrong("true or false")),
                },
                (Kind::Path { .. }, Some(json)) => {
                    Value::Path(json.as_str().filter(|s| is_path(s)).ok_or_else(|| wrong(&format!("a path {PATH}")))?.into())
                }
                (Kind::Paths, Some(json)) => {
                    let paths = strings("an array of paths", json)?;
                    if paths.is_empty() || !paths.iter().all(|path| is_path(path)) {
                        return Err(wrong(&format!("one or more paths, each {PATH}")));
                    }
                    Value::Paths(paths.into_iter().map(Into::into).collect())
                }
                (Kind::Word(_), Some(json)) => Value::Word(json.as_str().ok_or_else(|| wrong("a string"))?.into()),
                (Kind::Seconds, Some(json)) => {
                    let number = if let Json::Number(n) = json { n.parse().ok() } else { None };
                    let number = number.filter(|n| (1..=MOST_SECONDS).contains(n));
                    Value::Seconds(number.ok_or_else(|| wrong(&format!("a whole number from 1 to {MOST_SECONDS}")))?)
                }
                (Kind::Rest, Some(json)) => Value::Rest(strings("an array of strings", json)?.into_iter().map(Into::into).collect()),
            };
            values.push((arg.name, Some(value)));
        }
        Ok(Args { values })
    }
}

/// The longest time that can be asked for: a day.
const MOST_SECONDS: u64 = 24 * 60 * 60;

/// The longest path a tool call may name, in characters. No system rok runs on opens a longer one.
const LONGEST_PATH: usize = 4096;
const PATH: &str = "of 1 to 4096 characters";

fn is_path(path: &str) -> bool {
    !path.is_empty() && path.chars().count() <= LONGEST_PATH
}

impl Arg {
    pub(super) fn clap_arg(&self) -> clap::Arg {
        let arg = clap::Arg::new(self.name).help(self.help);
        let paths = ValueParser::path_buf();
        match self.kind {
            Kind::Flag => arg.long(self.name).action(ArgAction::SetTrue),
            Kind::Path { short } => arg.long(self.name).short(short).value_name("PATH").value_parser(paths),
            Kind::Paths => arg.value_name("PATHS").num_args(1..).action(ArgAction::Append).required(true).value_parser(paths),
            Kind::Word(name) => arg.value_name(name),
            Kind::Seconds => arg.long(self.name).value_name("SECONDS").value_parser(clap::value_parser!(u64).range(1..=MOST_SECONDS)),
            Kind::Rest => arg.value_name("ARGS").num_args(0..).last(true).value_parser(ValueParser::os_string()),
        }
    }

    fn schema(&self) -> Json {
        let of = |name: &str| ("type", Json::from(name));
        let path = [of("string"), ("minLength", 1.into()), ("maxLength", LONGEST_PATH.into())];
        let strings = |item: &[(&'static str, Json)]| ("items", Json::object(item.iter().cloned()));
        let help = ("description", Json::from(self.help));
        match self.kind {
            Kind::Flag => Json::object([of("boolean"), help]),
            Kind::Path { .. } => Json::object(path.into_iter().chain([help])),
            Kind::Word(_) => Json::object([of("string"), help]),
            Kind::Seconds => {
                Json::object([of("integer"), ("minimum", 1.into()), ("maximum", Json::Number(MOST_SECONDS.to_string())), help])
            }
            Kind::Paths => Json::object([of("array"), strings(&path), ("minItems", 1.into()), help]),
            Kind::Rest => Json::object([of("array"), strings(&[of("string")]), help]),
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
