//! What the server can do for a document. A new feature is a file with its [`Feature`] and a line in
//! [`FEATURES`].

use std::borrow::Cow;

use super::position::{Encoding, Lines, Locator};
use super::wire::Cancel;
use super::{actions, buffer, wire};
use crate::cli::json::Json;
use crate::fmt;
use crate::query::{Db, FileId};
use crate::syntax::TooLarge;

/// The requests answered, each about one document.
pub(super) static FEATURES: &[Feature] = &[actions::ACTIONS, FORMATTING];

/// A request whose `params` name one `textDocument`.
pub(super) struct Feature {
    pub(super) method: &'static str,
    /// The field of the server's capabilities that offers it.
    pub(super) capability: &'static str,
    /// What it offers to this client, if anything.
    pub(super) options: fn(Client) -> Option<Json>,
    pub(super) run: fn(&mut Document<'_>, &Json) -> Result<Json, Failure>,
}

/// What the client said it can do.
#[expect(clippy::struct_excessive_bools, reason = "each is a capability of the protocol, and any may be there without the others")]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Client {
    /// Takes the version of the document that diagnostics are about.
    pub(super) versions: bool,
    /// Shows other places that explain a diagnostic.
    pub(super) related: bool,
    /// Takes quick fixes as edits, not only as names of commands.
    pub(super) actions: bool,
    /// Takes edits with the version of the document that they are for.
    pub(super) versioned_edits: bool,
}

/// An open document and its program, as of the last edit before the request.
pub(super) struct Document<'a> {
    /// With the edits before the request. A feature leaves every text in it as it was.
    pub(super) db: &'a mut Db,
    pub(super) file: FileId,
    pub(super) uri: &'a str,
    /// As the client counts, or null.
    pub(super) version: &'a Json,
    /// Every file of the program could be read, so names in it can be checked.
    pub(super) whole: bool,
    /// The program was checked since its last edit.
    pub(super) checked: bool,
    pub(super) text: &'a str,
    pub(super) lines: &'a Lines,
    pub(super) encoding: Encoding,
    pub(super) client: Client,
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

const FORMATTING: Feature =
    Feature { method: "textDocument/formatting", capability: "documentFormattingProvider", options: |_| Some(true.into()), run: format };

/// The client's options, such as the width of a tab, change nothing: rok has one layout (docs/fmt.md).
fn format(document: &mut Document<'_>, _: &Json) -> Result<Json, Failure> {
    let tree = document.db.sync().parse_file(document.file).and_then(|p| p.tree.as_ref());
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
