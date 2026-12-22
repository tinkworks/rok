//! What the server can do for a document. A new feature is a file with its [`Feature`] and a line in
//! [`FEATURES`]; a new source of diagnostics is a line in [`CHECKS`].

use std::borrow::Cow;

use super::position::{Encoding, Lines, Locator};
use super::wire::Cancel;
use super::{buffer, wire};
use crate::cli::json::Json;
use crate::fmt;
use crate::query::{FileId, View};
use crate::syntax::{Span, TooLarge};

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
    pub(super) span: Span,
    pub(super) message: Cow<'static, str>,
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
    match &parsed.tree {
        Some(tree) => out.extend(tree.diagnostics().iter().map(|d| Problem { span: d.span, message: d.message.into() })),
        None => out.push(Problem { span: Span::default(), message: TooLarge.to_string().into() }),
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
