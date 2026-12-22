//! What a command has to say about a file: one shape for all of them, in text and in JSON.

use std::borrow::Cow;
use std::fmt;
use std::path::Path;

use super::json::Json;
use super::schema::{Field, Shape};
use crate::syntax::{self, BYTE_ORDER_MARK, NotUtf8, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable, and what `rok explain` takes. What is about no place in the code has none.
    pub code: Option<&'static str>,
    pub severity: Severity,
    /// `None` if it is about no file in particular.
    pub place: Option<Place>,
    /// The line `place` starts on, without its line break. `None` if it is longer than [`LONGEST_LINE`].
    pub source: Option<String>,
    pub message: String,
    /// Other places that explain it.
    pub related: Vec<Related>,
    pub fix: Option<Fix>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A file, or a part of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: String,
    pub range: Option<Range>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: Position,
    /// Just after the last character.
    pub end: Position,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    /// In bytes, from 0.
    pub offset: usize,
    /// From 1.
    pub line: usize,
    /// In characters, from 1.
    pub column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    pub place: Place,
    pub message: String,
}

/// A change that would remove the diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub message: String,
    /// Made together or not at all. None overlap.
    pub edits: Vec<Edit>,
    /// Why `rok fix` didn't make it. Only there says anything.
    pub not_applied: Option<String>,
}

/// Text to put where `place` is: a place with an empty range inserts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub place: Place,
    pub replacement: String,
}

const POSITION: Shape = Shape::Object(&[
    Field::new("offset", Shape::Integer, "In bytes from the start of the file, from 0."),
    Field::new("line", Shape::Integer, "From 1."),
    Field::new("column", Shape::Integer, "In characters, from 1."),
]);

pub(super) const PLACE: Shape = Shape::Object(&[
    Field::new("path", Shape::String, "The file, as it was named or found."),
    Field::optional("start", POSITION, "Left out if the whole file is meant."),
    Field::optional("end", POSITION, "Just after the last character. There whenever `start` is."),
]);

impl Diagnostic {
    pub const SHAPE: Shape = Shape::Object(&[
        Field::optional("code", Shape::String, "Stable, if it has one."),
        Field::new(
            "severity",
            Shape::OneOf(&["error", "warning"]),
            "An error stops a build; a warning doesn't. Later versions may add words.",
        ),
        Field::optional("place", PLACE, "Left out if it is about no file in particular."),
        Field::optional("source", Shape::String, "The line that `place` starts on. Left out if it is longer than 200 characters."),
        Field::new("message", Shape::String, "What is wrong."),
        Field::new(
            "related",
            Shape::Array(&Shape::Object(&[Field::new("place", PLACE, "Where."), Field::new("message", Shape::String, "What is there.")])),
            "Other places that explain it.",
        ),
        Field::optional(
            "fix",
            Shape::Object(&[
                Field::new("message", Shape::String, "What it does."),
                Field::new(
                    "edits",
                    Shape::Array(&Shape::Object(&[
                        Field::new("place", PLACE, "The text to replace; empty to insert."),
                        Field::new("replacement", Shape::String, "What to put there."),
                    ])),
                    "To be made together or not at all.",
                ),
                Field::optional("not_applied", Shape::String, "Why `fix` didn't make it. Only in its answer."),
            ]),
            "A change that would remove it.",
        ),
    ]);

    pub fn error(place: Option<Place>, message: impl Into<String>) -> Diagnostic {
        Diagnostic { code: None, severity: Severity::Error, place, source: None, message: message.into(), related: Vec::new(), fix: None }
    }

    /// A file that isn't UTF-8, at the first bytes that are no character. Shown as one column, since they are none.
    pub fn not_utf8(path: &Path, e: &NotUtf8) -> Diagnostic {
        let offset = |at: u32| usize::try_from(at).unwrap_or(usize::MAX);
        let Span { start, end } = e.diagnostic.span;
        let start = Position { offset: offset(start), line: e.line, column: e.column };
        let end = Position { offset: offset(end), line: e.line, column: e.column.saturating_add(1) };
        let place = Place { range: Some(Range { start, end }), ..Place::file(path) };
        Diagnostic { code: Some(e.diagnostic.code.as_str()), ..Diagnostic::error(Some(place), e.diagnostic.message) }
    }

    pub fn to_json(&self) -> Json {
        let mut fields = Vec::new();
        if let Some(code) = self.code {
            fields.push(("code", code.into()));
        }
        fields.push(("severity", self.severity.as_str().into()));
        if let Some(place) = &self.place {
            fields.push(("place", place.to_json()));
        }
        if let Some(source) = &self.source {
            fields.push(("source", source.as_str().into()));
        }
        fields.push(("message", self.message.as_str().into()));
        let related = |r: &Related| Json::object([("place", r.place.to_json()), ("message", r.message.as_str().into())]);
        fields.push(("related", Json::Array(self.related.iter().map(related).collect())));
        if let Some(fix) = &self.fix {
            let edit = |e: &Edit| Json::object([("place", e.place.to_json()), ("replacement", e.replacement.as_str().into())]);
            let edits = Json::Array(fix.edits.iter().map(edit).collect());
            let why = fix.not_applied.as_deref().map(|why| ("not_applied", why.into()));
            fields.push(("fix", Json::object([("message", fix.message.as_str().into()), ("edits", edits)].into_iter().chain(why))));
        }
        Json::object(fields)
    }
}

impl Severity {
    fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

impl Place {
    pub fn file(path: &Path) -> Place {
        Place { path: path.display().to_string(), range: None }
    }

    pub(super) fn to_json(&self) -> Json {
        let mut fields = vec![("path", self.path.as_str().into())];
        if let Some(range) = &self.range {
            fields.push(("start", range.start.to_json()));
            fields.push(("end", range.end.to_json()));
        }
        Json::object(fields)
    }
}

impl Position {
    fn to_json(self) -> Json {
        Json::object([("offset", self.offset.into()), ("line", self.line.into()), ("column", self.column.into())])
    }
}

/// Whether a terminal would act on `c` rather than show it: a control character, a line separator, or a mark
/// that changes the direction of the text around it.
fn acts(c: char) -> bool {
    c.is_control() || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `text`, such as a file's name, as it can be printed: what a terminal would act on is written as `\u{1b}`.
pub(super) fn shown(text: &str) -> Cow<'_, str> {
    if !text.contains(acts) {
        return text.into();
    }
    let mut out = String::new();
    for c in text.chars() {
        if acts(c) { out.extend(c.escape_unicode()) } else { out.push(c) }
    }
    out.into()
}

/// `path:line:column`, or the path alone.
impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&shown(&self.path))?;
        match &self.range {
            Some(range) => write!(f, ":{}:{}", range.start.line, range.start.column),
            None => Ok(()),
        }
    }
}

/// Its place and message, the source line with the place marked, then related places and the fix. No line
/// break at the end.
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(place) = &self.place {
            write!(f, "{place}: ")?;
        }
        f.write_str(self.severity.as_str())?;
        if let Some(code) = self.code {
            write!(f, "[{code}]")?;
        }
        write!(f, ": {}", self.message)?;
        if let (Some(range), Some(source)) = (self.place.as_ref().and_then(|p| p.range.as_ref()), &self.source) {
            range.mark(source, f)?;
        }
        for related in &self.related {
            write!(f, "\n{}: note: {}", related.place, related.message)?;
        }
        if let Some(fix) = &self.fix {
            write!(f, "\nfix: {}", fix.message)?;
            if let Some(why) = &fix.not_applied {
                write!(f, " (not applied: {why})")?;
            }
        }
        Ok(())
    }
}

impl Range {
    /// The line it starts on, with `^` under the part of it that is meant.
    fn mark(&self, source: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // One column each, so that the marks stay below what they mark.
        let shown: String = source.chars().map(|c| if acts(c) { ' ' } else { c }).collect();
        let before = self.start.column.saturating_sub(1);
        let rest = shown.chars().count().saturating_sub(before);
        let marked = if self.end.line == self.start.line { self.end.column.saturating_sub(self.start.column) } else { rest };
        let margin = self.start.line.to_string();
        write!(f, "\n{margin} | {}", shown.trim_end())?;
        write!(f, "\n{:margin$} | {:before$}{}", "", "", "^".repeat(marked.clamp(1, rest.max(1))), margin = margin.len())
    }
}

/// The longest source line a diagnostic repeats, in characters. Without a limit, many errors on one long
/// line would take its length squared.
pub(super) const LONGEST_LINE: usize = 200;

/// Finds the places of spans in one file's text. Spans that come in order take one pass, however many.
pub struct Source<'a> {
    path: String,
    text: &'a str,
    /// Where each line starts.
    lines: Vec<usize>,
    /// The last start and the last end found: the next is counted from there if it is further on the line.
    last: [Position; 2],
}

impl<'a> Source<'a> {
    pub fn new(path: &Path, text: &'a str) -> Source<'a> {
        let lines = std::iter::once(0).chain(text.bytes().enumerate().filter(|&(_, b)| b == b'\n').map(|(i, _)| i + 1)).collect();
        // A byte-order mark is no part of the first line: an editor doesn't show it.
        let start = if text.starts_with(BYTE_ORDER_MARK) { BYTE_ORDER_MARK.len() } else { 0 };
        let first = Position { offset: start, line: 1, column: 1 };
        let mut source = Source { path: path.display().to_string(), text, lines, last: [first; 2] };
        source.lines[0] = start;
        source
    }

    pub fn place(&mut self, span: Span) -> Place {
        let start = self.position(0, span.start);
        let end = self.position(1, span.end.max(span.start));
        Place { path: self.path.clone(), range: Some(Range { start, end }) }
    }

    /// An error at `span`, with its source line.
    pub fn error(&mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        let place = self.place(span);
        let source = place.range.as_ref().and_then(|range| self.line(range.start.line));
        Diagnostic { source, ..Diagnostic::error(Some(place), message) }
    }

    pub fn syntax(&mut self, e: &syntax::Diagnostic) -> Diagnostic {
        Diagnostic { code: Some(e.code.as_str()), ..self.error(e.span, e.message) }
    }

    /// A line without its line break; `None` if it is longer than [`LONGEST_LINE`].
    fn line(&self, number: usize) -> Option<String> {
        let line = self.text.get(self.line_start(number)..).unwrap_or_default();
        // As far as it may go, and one more character: enough to see that it is too long.
        let shown = line.char_indices().nth(LONGEST_LINE + 1).map_or(line, |(i, _)| &line[..i]);
        let shown = shown.split('\n').next().unwrap_or_default();
        let shown = shown.strip_suffix('\r').unwrap_or(shown);
        (shown.chars().count() <= LONGEST_LINE).then(|| shown.to_string())
    }

    fn line_start(&self, line: usize) -> usize {
        self.lines.get(line.saturating_sub(1)).copied().unwrap_or(0)
    }

    fn position(&mut self, which: usize, offset: u32) -> Position {
        let offset = self.text.floor_char_boundary(usize::try_from(offset).unwrap_or(usize::MAX));
        let line = self.lines.partition_point(|&start| start <= offset).max(1);
        let last = self.last[which];
        let (from, column) =
            if last.line == line && last.offset <= offset { (last.offset, last.column) } else { (self.line_start(line), 1) };
        let column = column + self.text.get(from..offset).unwrap_or_default().chars().count();
        self.last[which] = Position { offset, line, column };
        self.last[which]
    }
}

#[cfg(test)]
mod tests {
    use super::super::schema::validate;
    use super::*;

    fn full() -> Diagnostic {
        let text = "fn f() {\r\n\tlet é = x;\n}\n";
        let mut source = Source::new(Path::new("a.rok"), text);
        let x = u32::try_from(text.find('x').unwrap()).unwrap();
        let place = source.place(Span { start: x, end: x + 1 });
        Diagnostic {
            code: Some("E0101"),
            severity: Severity::Error,
            place: Some(place.clone()),
            source: source.line(2),
            message: "nothing is named `x`".into(),
            related: vec![Related { place: source.place(Span { start: 3, end: 4 }), message: "in this function".into() }],
            fix: Some(Fix { message: "write `y`".into(), edits: vec![Edit { place, replacement: "y".into() }], not_applied: None }),
        }
    }

    #[test]
    fn a_diagnostic_as_text() {
        let expected = "\
a.rok:2:10: error[E0101]: nothing is named `x`
2 |  let é = x;
  |          ^
a.rok:1:4: note: in this function
fix: write `y`";
        assert_eq!(full().to_string(), expected);
        assert_eq!(Diagnostic::error(None, "no").to_string(), "error: no");
        let warning = Diagnostic { severity: Severity::Warning, ..Diagnostic::error(Some(Place::file(Path::new("a"))), "no") };
        assert_eq!(warning.to_string(), "a: warning: no");
    }

    #[test]
    fn a_diagnostic_as_json_fits_its_shape() {
        let json = full().to_json();
        validate(&Diagnostic::SHAPE.schema(), &json).unwrap();
        let place = r#"{"path":"a.rok","start":{"offset":20,"line":2,"column":10},"end":{"offset":21,"line":2,"column":11}}"#;
        assert_eq!(json.get("place").unwrap().to_string(), place);
        assert_eq!(json.get("source"), Some(&"\tlet é = x;".into()));
        validate(&Diagnostic::SHAPE.schema(), &Diagnostic::error(None, "no").to_json()).unwrap();
        // The check itself can fail.
        assert!(validate(&Diagnostic::SHAPE.schema(), &Json::object([("message", "no".into())])).is_err());
    }

    #[test]
    fn a_terminal_gets_nothing_it_would_act_on() {
        let bad = "\u{1b}\u{7f}\u{9b}\r\u{202e}\u{2066}\u{2028}\u{200f}";
        let text = Source::new(Path::new(bad), &format!("{bad} x")).error(Span { start: 0, end: 1 }, "no").to_string();
        assert!(!text.contains(|c| c != '\n' && acts(c)), "{text:?}");
        assert!(text.starts_with("\\u{1b}\\u{7f}"), "{text:?}");
        assert_eq!(shown("é 😀.rok"), "é 😀.rok");
    }

    #[test]
    fn a_line_that_is_too_long_is_left_out() {
        for (length, shown) in [(LONGEST_LINE, true), (LONGEST_LINE + 1, false), (LONGEST_LINE * 9, false)] {
            let text = format!("{}\nb", "é".repeat(length));
            let error = Source::new(Path::new("a"), &text).error(Span { start: 2, end: 4 }, "no");
            assert_eq!(error.source.is_some(), shown, "{length}");
        }
    }

    #[test]
    fn a_byte_order_mark_is_no_column() {
        let error = Source::new(Path::new("a"), "\u{FEFF}ab c\nd").error(Span { start: 6, end: 7 }, "no");
        assert_eq!(error.to_string(), "a:1:4: error: no\n1 | ab c\n  |    ^");
        let place = Source::new(Path::new("a"), "\u{FEFF}").place(Span { start: 0, end: 3 }).range.unwrap();
        assert_eq!((place.start.line, place.start.column, place.end.column), (1, 1, 1));
        let mut source = Source::new(Path::new("a"), "\u{FEFF}\nd");
        assert_eq!(source.place(Span { start: 4, end: 5 }).to_string(), "a:2:1");
    }

    /// In any order, in any text and even outside it: the same as counting from the start.
    #[test]
    fn places_are_those_counted_from_the_start() {
        let mut rng = crate::testgen::Rng(0x0009_1ACE);
        for _ in 0..500 {
            let text: String = (0..rng.below(60)).map(|_| rng.pick(&["a", "é", "😀", "\n", "\r\n", " "])).collect();
            let mut source = Source::new(Path::new("a"), &text);
            for _ in 0..20 {
                let [a, b] = [0; 2].map(|_| rng.below(text.len() + 3));
                let span = Span { start: u32::try_from(a.min(b)).unwrap(), end: u32::try_from(a.max(b)).unwrap() };
                let range = source.place(span).range.unwrap();
                for (found, offset) in [(range.start, a.min(b)), (range.end, a.max(b))] {
                    let before = &text[..text.floor_char_boundary(offset)];
                    let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
                    let expected = Position { offset: before.len(), line: before.matches('\n').count() + 1, column };
                    assert_eq!(found, expected, "{offset} in {text:?}");
                }
            }
        }
    }
}
