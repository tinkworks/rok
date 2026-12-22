//! What a `rok.toml` says, with the place of everything in it.
//!
//! The file is TOML, but only a small part of TOML is allowed: comments, and lines with a key and a text in `"` or a list of such
//! texts. A text has no escapes, for no value needs one, so it stands in the file as it is. After a mistake the reader goes on
//! with the next line, or the next entry of a list.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::code::Code;
use super::{Place, Problem, is_name, is_word, not_a_name};
use crate::check::closest;
use crate::fixes::{Edit, Fix};
use crate::syntax::{BYTE_ORDER_MARK, Span};

/// The values of a `rok.toml`. A key that isn't there, or whose value is wrong, is `None`; a wrong entry of a list is left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// A rok name that may have `-` in it: `my-tool`. Files and messages have it as it is, and [`word`] is what code writes.
    pub name: Option<Text>,
    /// Three numbers with dots between them.
    pub version: Option<Text>,
    /// The folders that are optimized in a dev build, with those below them, as a `use` writes them: `net.codec`.
    pub optimize: Option<List>,
    /// The libraries that may call code that isn't rok, each by the `name` in its own `rok.toml`. No two have one [`word`].
    pub native: Option<List>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    /// Where its key is.
    pub key: Span,
    pub text: String,
    /// Where it is, without its quotes.
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    /// Where its key is.
    pub key: Span,
    /// None is there twice.
    pub entries: Vec<(String, Span)>,
}

/// The longest name: it is also a file's, and those end at 255 bytes.
const LONGEST_NAME: usize = 100;

/// What an entry has to be.
struct Rule {
    /// Why it isn't.
    check: fn(&str) -> Result<(), String>,
    /// What was surely, or else probably, meant by a wrong one.
    mend: fn(&str) -> Option<(String, bool)>,
    example: &'static str,
}

const NAME: Rule = Rule {
    check: check_name,
    mend: |text| Some((text.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-"), false)),
    example: "notes",
};
const VERSION: Rule = Rule { check: check_version, mend: |_| None, example: "0.1.0" };
const FOLDER: Rule = Rule {
    check: check_folder,
    mend: |text| {
        let below = text.strip_prefix("./").unwrap_or(text);
        let below = below.strip_prefix("src/").unwrap_or(below);
        Some((below.trim_end_matches('/').replace('/', "."), true))
    },
    example: "net.codec",
};

/// Each key, whether it takes a list, and what its texts have to be.
const KEYS: &[(&str, bool, Rule)] =
    &[("name", false, NAME), ("version", false, VERSION), ("optimize", true, FOLDER), ("native", true, NAME)];

/// What a `use` writes for a project of this name: `my_tool` for `my-tool`.
pub fn word(name: &str) -> String {
    name.replace('-', "_")
}

fn check_name(text: &str) -> Result<(), String> {
    if text.contains('-') && text.split('-').any(str::is_empty) {
        Err(format!("`{text}` is not a name: a `-` stands between two other characters, and never beside another `-`"))
    } else if !is_name(&word(text)) {
        let why =
            if is_word(text) { not_a_name(text) } else { "a project's name has letters, digits, `_` and `-`, and no digit first".into() };
        Err(format!("`{text}` is not a name: {why}"))
    } else if text == "std" {
        Err("`std` is the standard library".into())
    } else if text.len() > LONGEST_NAME {
        Err(format!("a name has at most {LONGEST_NAME} characters"))
    } else {
        Ok(())
    }
}

fn check_version(text: &str) -> Result<(), String> {
    let number = |n: &str| n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok() && (n == "0" || !n.starts_with('0'));
    if text.split('.').count() == 3 && text.split('.').all(number) {
        Ok(())
    } else {
        Err(format!("`{text}` is not a version: it has three numbers, such as `0.1.0`"))
    }
}

fn check_folder(text: &str) -> Result<(), String> {
    match text.split('.').next() {
        Some("bin") => return Err("the programs in `src/bin` can't be optimized by name".into()),
        Some("std") => return Err("`std` is a library, and those are always optimized".into()),
        _ => {}
    }
    match text.split('.').find(|part| !is_name(part)) {
        None => Ok(()),
        Some(part) => Err(format!("`{text}` is not a folder as `use` writes it, such as `net.codec`: in `{part}`, {}", not_a_name(part))),
    }
}

/// Reads the text of the `rok.toml` at `path`. The problems are in the order of the text.
pub(super) fn read(text: &str, path: &Path) -> (Settings, Vec<Problem>) {
    let mut reader = Reader { text, at: 0, path, problems: Vec::new() };
    reader.eat(BYTE_ORDER_MARK);
    let lines = reader.lines();
    let settings = reader.settings(&lines);
    reader.problems.sort_by_key(|p| p.at.span.map(|s| (s.start, s.end)));
    (settings, reader.problems)
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    path: &'a Path,
    problems: Vec<Problem>,
}

/// A value as it is written.
enum Value {
    /// Between its quotes.
    Text(Span),
    /// Something without quotes.
    Bare(Span),
    List(Vec<Value>),
    /// Already reported.
    Broken,
    /// A list without its `]`, reported. The reader is at the next key, or at the end.
    Unclosed,
}

struct Line {
    key: Span,
    value: Value,
    /// From the value's first character to its last.
    all: Span,
}

fn is_key(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

/// Control characters, and those that change the order in which the others are shown.
fn is_unseen(c: char) -> bool {
    let direction = matches!(c, '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    direction || (c.is_control() && c != '\t')
}

/// The file has at most [`super::LARGEST`] bytes.
fn span(start: usize, end: usize) -> Span {
    let offset = |i| u32::try_from(i).unwrap_or(u32::MAX);
    Span { start: offset(start), end: offset(end) }
}

/// How rok.toml is written.
impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        self.text.get(self.at..).unwrap_or_default()
    }

    fn next(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn eat(&mut self, what: &str) -> bool {
        let found = self.rest().starts_with(what);
        if found {
            self.at = self.at.saturating_add(what.len());
        }
        found
    }

    fn take(&mut self, these: impl Fn(char) -> bool) -> Span {
        let rest = self.rest();
        let start = self.at;
        self.at = start.saturating_add(rest.find(|c| !these(c)).unwrap_or(rest.len()));
        span(start, self.at)
    }

    fn slice(&self, at: Span) -> &'a str {
        self.text.get(at.start as usize..at.end as usize).unwrap_or_default()
    }

    /// What is before the first character that `stops`, or else what is left of the line, without its line break. Looks no
    /// further, so that a long line with many entries is read once.
    fn until(&self, stops: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.find(|c| c == '\n' || stops(c)).unwrap_or(rest.len());
        let (before, after) = rest.split_at_checked(end).unwrap_or_default();
        if after.starts_with('\n') { before.strip_suffix('\r').unwrap_or(before) } else { before }
    }

    fn line(&self) -> &'a str {
        self.until(|_| false)
    }

    fn at_line_end(&self) -> bool {
        let rest = self.rest();
        rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n")
    }

    fn report(&mut self, code: Code, at: Span, message: impl Into<String>) -> &mut Problem {
        let mut problem = Problem::new(code, self.path, message);
        problem.at.span = Some(at);
        self.problems.push(problem);
        self.problems.last_mut().expect("one was just pushed")
    }

    fn unreadable(&mut self, at: Span, message: impl Into<String>) -> &mut Problem {
        self.report(Code::Unreadable, at, message)
    }

    /// Spaces and a comment, up to the line's end. False if something else is there.
    fn space(&mut self) -> bool {
        self.take(is_blank);
        if self.next() == Some('#') {
            let line = self.line();
            if let Some((i, c)) = line.char_indices().find(|&(_, c)| is_unseen(c)) {
                let start = self.at.saturating_add(i);
                self.unseen(start, c);
            }
            self.at = self.at.saturating_add(line.len());
        }
        self.at_line_end()
    }

    fn unseen(&mut self, start: usize, c: char) {
        let at = span(start, start.saturating_add(c.len_utf8()));
        self.unreadable(at, format!("an invisible character, {}", c.escape_unicode()));
    }

    /// Past the line break, if this is one.
    fn line_break(&mut self) -> bool {
        self.eat("\n") || self.eat("\r\n")
    }

    fn skip_line(&mut self) {
        self.at = self.at.saturating_add(self.line().len());
        self.line_break();
    }

    fn lines(&mut self) -> Vec<Line> {
        let mut lines = Vec::new();
        // One mistake is one error: what is in a table isn't reported once more for being there.
        let mut in_table = false;
        while !self.rest().is_empty() {
            if self.space() {
                self.line_break();
            } else if self.next() == Some('[') {
                in_table = true;
                let start = self.at;
                let header = self.line().split(']').next().unwrap_or_default();
                let at = span(start, start.saturating_add(header.len()).saturating_add(1).min(self.text.len()));
                self.report(Code::UnknownKey, at, "`rok.toml` has no tables: its keys stand by themselves");
                self.skip_line();
            } else if let Some(line) = self.key_and_value() {
                if !matches!(line.value, Value::Unclosed) {
                    self.end_of_line();
                }
                if !in_table {
                    lines.push(line);
                }
            } else {
                self.skip_line();
            }
        }
        lines
    }

    fn end_of_line(&mut self) {
        if !self.space() {
            let at = span(self.at, self.at.saturating_add(self.line().trim_end_matches(is_blank).len()));
            self.unreadable(at, "something after the value: each key has a line of its own");
        }
        self.skip_line();
    }

    /// `None`, with the reason reported, if the line doesn't start as one with a key does.
    fn key_and_value(&mut self) -> Option<Line> {
        let start = self.at;
        let key = self.take(is_key);
        if key.start == key.end {
            let at = span(start, start.saturating_add(self.next().map_or(0, char::len_utf8)));
            match self.next() {
                Some(c) if is_unseen(c) => self.unseen(start, c),
                Some('"' | '\'') => _ = self.unreadable(at, "a key is written without quotes"),
                _ => _ = self.unreadable(at, "expected a key, such as `name = \"notes\"`"),
            }
            return None;
        }
        self.take(is_blank);
        if !self.eat("=") {
            let key = self.slice(key);
            let len = if self.at_line_end() { 0 } else { self.next().map_or(0, char::len_utf8) };
            let at = span(self.at, self.at.saturating_add(len));
            self.unreadable(at, format!("expected `=` after the key `{key}`"));
            return None;
        }
        self.take(is_blank);
        let start = self.at;
        let value = if self.at_line_end() || self.next() == Some('#') {
            let name = self.slice(key);
            self.unreadable(key, format!("`{name}` has no value"));
            Value::Broken
        } else if self.eat("[") {
            self.list(start)
        } else {
            self.item(|c| c != '#')
        };
        Some(Line { key, value, all: span(start, self.at) })
    }

    /// A text, or whatever is there in place of one, up to the first character that isn't one of `bare`.
    fn item(&mut self, bare: impl Fn(char) -> bool) -> Value {
        match self.next() {
            Some('"') => self.string(),
            Some('\'') => self.single_quoted(),
            _ => {
                let start = self.at;
                let all = self.until(|c| !bare(c)).trim_end_matches(is_blank);
                self.at = start.saturating_add(all.len());
                match all.char_indices().find(|&(_, c)| is_unseen(c)) {
                    Some((i, c)) => {
                        self.unseen(start.saturating_add(i), c);
                        Value::Broken
                    }
                    None => Value::Bare(span(start, self.at)),
                }
            }
        }
    }

    /// Reads a text between two of `quotes`, of three signs each, and says that it's wrong.
    fn three(&mut self, quotes: &str) -> bool {
        let open = self.at;
        let found = self.eat(quotes);
        if found {
            let rest = self.rest();
            self.at = rest.find(quotes).map_or(self.text.len(), |i| self.at.saturating_add(i).saturating_add(3));
            self.unreadable(span(open, open.saturating_add(3)), "a text has one `\"` on each side, and one line");
        }
        found
    }

    fn string(&mut self) -> Value {
        let open = self.at;
        if self.three("\"\"\"") {
            return Value::Broken;
        }
        self.eat("\"");
        let start = self.at;
        let escaped = Cell::new(false);
        let inside = self.until(|c| {
            let closes = c == '"' && !escaped.get();
            escaped.set(c == '\\' && !escaped.get());
            closes
        });
        let end = start.saturating_add(inside.len());
        self.at = end;
        if !self.eat("\"") {
            self.unreadable(span(open, end), "a text isn't closed on its line: expected `\"`");
            return Value::Broken;
        }
        match inside.char_indices().find(|&(_, c)| c == '\\' || is_unseen(c)) {
            Some((i, '\\')) => {
                let at = start.saturating_add(i);
                self.unreadable(span(at, at.saturating_add(1)), "a text in `rok.toml` has no escapes");
                Value::Broken
            }
            Some((i, c)) => {
                self.unseen(start.saturating_add(i), c);
                Value::Broken
            }
            None => Value::Text(span(start, end)),
        }
    }

    /// TOML has these, and rok has one way to write a text.
    fn single_quoted(&mut self) -> Value {
        let start = self.at;
        if self.three("'''") {
            return Value::Broken;
        }
        self.eat("'");
        let inside = self.until(|c| c == '\'');
        self.at = self.at.saturating_add(inside.len());
        let closed = self.eat("'");
        let at = span(start, self.at);
        let problem = self.unreadable(at, "a text is in `\"`, not in `'`");
        if closed && !inside.contains(|c| matches!(c, '"' | '\\') || is_unseen(c)) {
            problem.suggest(true, at, format!("\"{inside}\""));
        }
        Value::Broken
    }

    /// The rest of a list whose `[` is at `open`.
    fn list(&mut self, open: usize) -> Value {
        let mut items = Vec::new();
        // Where the last item ends, if no comma came after it.
        let mut last: Option<usize> = None;
        loop {
            if self.space() {
                if self.line_break() {
                    continue;
                }
                break;
            }
            let start = self.at;
            if self.eat("]") {
                return Value::List(items);
            }
            if self.eat(",") {
                if last.take().is_none() {
                    self.unreadable(span(start, self.at), "a `,` with nothing before it");
                }
                continue;
            }
            // A key: the list ended before it, without its `]`.
            self.take(is_key);
            self.take(is_blank);
            let is_key = self.at > start && self.next() == Some('=');
            self.at = start;
            if is_key {
                break;
            }
            if let Some(end) = last {
                self.unreadable(span(end, end), "expected `,` between two entries").suggest(true, span(end, end), ",".into());
            }
            if self.eat("[") {
                let inner = self.rest().find(']').map_or(self.text.len(), |i| self.at.saturating_add(i).saturating_add(1));
                self.at = inner;
                self.unreadable(span(start, start.saturating_add(1)), "a list has only texts in it");
            } else {
                let item = self.item(|c| !matches!(c, ',' | ']' | '#' | '"' | '\''));
                items.push(item);
            }
            last = Some(self.at);
        }
        self.unreadable(span(open, open.saturating_add(1)), "the list isn't closed: expected `]`");
        Value::Unclosed
    }
}

/// What its keys and values mean.
impl Reader<'_> {
    fn settings(&mut self, lines: &[Line]) -> Settings {
        let mut settings = Settings::default();
        let mut first: HashMap<&str, Span> = HashMap::new();
        let keys: HashSet<&str> = lines.iter().map(|line| self.slice(line.key)).collect();
        for line in lines {
            let key = self.slice(line.key);
            let Some((_, is_list, rule)) = KEYS.iter().find(|k| k.0 == key) else {
                self.unknown_key(line.key, &keys);
                continue;
            };
            if let Some(&before) = first.get(key) {
                let path = self.path.to_path_buf();
                let problem = self.report(Code::Twice, line.key, format!("`{key}` is there twice"));
                problem.related.push((Place { path, span: Some(before) }, "the first one".into()));
                continue;
            }
            first.insert(key, line.key);
            if *is_list {
                let entries = self.entries(key, rule, line);
                let list = entries.map(|entries| List { key: line.key, entries });
                if key == "optimize" { settings.optimize = list } else { settings.native = list }
            } else {
                let text = self.one(key, rule, line);
                if key == "name" { settings.name = text } else { settings.version = text }
            }
        }
        if let (Some(name), Some(native)) = (&settings.name, &mut settings.native)
            && let Some(i) = native.entries.iter().position(|(library, _)| word(library) == word(&name.text))
        {
            let (library, at) = native.entries.remove(i);
            let what = if library == name.text { "is this project" } else { "is the same name in a `use` as this project's" };
            self.report(Code::BadValue, at, format!("`{library}` {what}, whose own code always may"));
        }
        settings
    }

    fn unknown_key(&mut self, at: Span, keys: &HashSet<&str>) {
        let key = self.slice(at);
        let near = closest(key, KEYS.iter().map(|k| k.0)).or_else(|| KEYS.iter().map(|k| k.0).find(|k| k.eq_ignore_ascii_case(key)));
        let free = near.filter(|near| !keys.contains(near));
        let known = KEYS.iter().map(|k| format!("`{}`", k.0)).collect::<Vec<_>>().join(", ");
        let hint = near.map_or(format!("it has {known}"), |near| format!("did you mean `{near}`?"));
        let problem = self.report(Code::UnknownKey, at, format!("`rok.toml` has no key `{key}`: {hint}"));
        if let Some(near) = free {
            problem.suggest(false, at, near.into());
        }
    }

    /// The value of a key that takes one text.
    fn one(&mut self, key: &str, rule: &Rule, line: &Line) -> Option<Text> {
        let wanted = |example| format!("`{key}` takes a text: `{key} = \"{example}\"`");
        match line.value {
            Value::Text(at) => self.check(rule, at).map(|text| Text { key: line.key, text, span: at }),
            Value::Bare(at) => {
                let text = self.slice(at);
                let problem = self.report(Code::BadValue, at, wanted(rule.example));
                if (rule.check)(text).is_ok() {
                    problem.suggest(true, at, format!("\"{text}\""));
                }
                None
            }
            Value::List(_) => {
                self.report(Code::BadValue, line.all, wanted(rule.example));
                None
            }
            Value::Broken | Value::Unclosed => None,
        }
    }

    /// The value of a key that takes a list.
    fn entries(&mut self, key: &str, rule: &Rule, line: &Line) -> Option<Vec<(String, Span)>> {
        let items = match &line.value {
            Value::List(items) => items,
            Value::Broken | Value::Unclosed => return None,
            Value::Text(at) | Value::Bare(at) => {
                let text = self.slice(*at);
                let message = format!("`{key}` takes a list: `{key} = [\"{}\"]`", rule.example);
                let problem = self.report(Code::BadValue, line.all, message);
                if (rule.check)(text).is_ok() {
                    problem.suggest(true, line.all, format!("[\"{text}\"]"));
                }
                return None;
            }
        };
        // By what a `use` writes. A folder has no `-`.
        let mut first: HashMap<String, (String, Span)> = HashMap::new();
        let mut entries = Vec::new();
        for item in items {
            let at = match item {
                Value::Text(at) => *at,
                Value::Bare(at) => {
                    let text = self.slice(*at);
                    let problem = self.report(Code::BadValue, *at, format!("`{key}` takes texts: `\"{}\"`", rule.example));
                    if (rule.check)(text).is_ok() {
                        problem.suggest(true, *at, format!("\"{text}\""));
                    }
                    continue;
                }
                Value::List(_) | Value::Broken | Value::Unclosed => continue,
            };
            let Some(text) = self.check(rule, at) else { continue };
            if let Some((other, before)) = first.get(&word(&text)) {
                let path = self.path.to_path_buf();
                let before = *before;
                let message = if *other == text {
                    format!("`{text}` is in `{key}` twice")
                } else {
                    format!("`{text}` and `{other}` are both `{}` in a `use`", word(&text))
                };
                let problem = self.report(Code::Twice, at, message);
                problem.related.push((Place { path, span: Some(before) }, "the first one".into()));
                continue;
            }
            first.insert(word(&text), (text.clone(), at));
            entries.push((text, at));
        }
        Some(entries)
    }

    fn check(&mut self, rule: &Rule, at: Span) -> Option<String> {
        let text = self.slice(at);
        let Err(message) = (rule.check)(text) else { return Some(text.into()) };
        let mended = (rule.mend)(text).filter(|(mended, _)| mended != text && (rule.check)(mended).is_ok());
        let problem = self.report(Code::BadValue, at, message);
        if let Some((mended, safe)) = mended {
            problem.suggest(safe, at, mended);
        }
        None
    }
}

impl Problem {
    /// Adds a fix that writes something in one place. `safe`: it is surely what was meant.
    pub(super) fn suggest(&mut self, safe: bool, at: Span, replacement: String) {
        let message = format!("write `{replacement}`");
        self.fix = Some(Box::new(Fix { code: self.code, message, safe, edits: vec![Edit { span: at, replacement }] }));
    }
}
