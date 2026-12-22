//! What the server can do for a document. A new feature is a file with its [`Feature`] and a line in
//! [`FEATURES`]; a new source of diagnostics is a line in [`CHECKS`].

use std::borrow::Cow;

use super::position::{Encoding, Lines, Locator};
use super::wire::Cancel;
use super::{buffer, wire};
use crate::cli::json::Json;
use crate::fmt;
use crate::query::{FileId, View};
use crate::syntax::{self, MAX_DIAGNOSTICS, Span, TooLarge};

/// The requests answered, each about one document.
pub(super) static FEATURES: &[Feature] = &[FORMATTING];

/// What finds the errors in a file, in the order they are listed.
static CHECKS: &[fn(View<'_>, FileId, &mut Vec<Problem>)] = &[syntax_errors];

/// A request whose `params` name one `textDocument`.
pub(super) struct Feature {
    pub(super) method: &'static str,
    /// The field of the server's capabilities that offers it.
    pub(super) capability: &'static str,
    pub(super) options: fn() -> Json,
    pub(super) run: fn(&Document<'_>, &Json) -> Result<Json, Failure>,
}

/// An open document and its program, as of the last edit before the request.
pub(super) struct Document<'a> {
    pub(super) view: View<'a>,
    pub(super) file: FileId,
    pub(super) text: &'a str,
    pub(super) lines: &'a Lines,
    pub(super) encoding: Encoding,
    /// To look at between steps that take long.
    pub(super) cancel: &'a Cancel,
}

/// Why a request has no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub(super) code: i32,
    pub(super) message: Cow<'static, str>,
}

impl Failure {
    pub(super) fn new(code: i32, message: impl Into<Cow<'static, str>>) -> Failure {
        Failure { code, message: message.into() }
    }

    pub(super) fn cancelled() -> Failure {
        Failure::new(wire::REQUEST_CANCELLED, "cancelled")
    }
}

/// Something wrong with a file, as the compiler says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Problem {
    /// As `rok check` prints it. What is about no place in the code has none.
    pub(super) code: Option<&'static str>,
    pub(super) span: Span,
    pub(super) message: Cow<'static, str>,
}

impl Problem {
    /// About the whole file, and shown at its start.
    pub(super) fn whole(message: impl Into<Cow<'static, str>>) -> Problem {
        Problem { code: None, span: Span::default(), message: message.into() }
    }
}

impl From<&syntax::Diagnostic> for Problem {
    fn from(d: &syntax::Diagnostic) -> Problem {
        Problem { code: Some(d.code.as_str()), span: d.span, message: d.message.into() }
    }
}

/// Everything wrong with a file.
pub(super) fn problems(view: View<'_>, file: FileId) -> Vec<Problem> {
    let mut out = Vec::new();
    for check in CHECKS {
        check(view, file, &mut out);
    }
    out
}

fn syntax_errors(view: View<'_>, file: FileId, out: &mut Vec<Problem>) {
    let Some(parsed) = view.parse_file(file) else { return };
    let Some(tree) = &parsed.tree else {
        out.push(Problem::whole(TooLarge.to_string()));
        return;
    };
    out.extend(tree.diagnostics().iter().map(Problem::from));
    // By place, as `rok check` lists them.
    out.sort_by_key(|p| p.span.start);
    if tree.omitted() > 0 {
        let message = format!("{} more not shown: rok keeps only the first {MAX_DIAGNOSTICS} syntax errors of a file", tree.omitted());
        let span = out.last().map_or(Span::default(), |p| p.span);
        out.push(Problem { code: None, span, message: message.into() });
    }
}

const FORMATTING: Feature =
    Feature { method: "textDocument/formatting", capability: "documentFormattingProvider", options: || true.into(), run: format };

/// The client's options, such as the width of a tab, change nothing: rok has one layout (docs/fmt.md).
fn format(document: &Document<'_>, _: &Json) -> Result<Json, Failure> {
    let tree = document.view.parse_file(document.file).and_then(|p| p.tree.as_ref());
    let tree = tree.ok_or_else(|| Failure::new(wire::REQUEST_FAILED, TooLarge.to_string()))?;
    let new = match fmt::format_tree(tree, document.text) {
        Ok(new) => new,
        // No edits, and no message at every save while the user is typing: the errors are already shown.
        Err(fmt::Error::Syntax { .. }) => return Ok(Json::Null),
        Err(e @ fmt::Error::TooLarge) => return Err(Failure::new(wire::REQUEST_FAILED, e.to_string())),
    };
    if document.cancel.cancelled() {
        return Err(Failure::cancelled());
    }
    Ok(buffer::to_json(&buffer::edits(document.text, &new), Locator::new(document.text, document.lines, document.encoding)))
}
