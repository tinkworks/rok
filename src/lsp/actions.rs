//! Quick fixes: the changes that errors suggest, those that `rok fix` knows (docs/cli.md, "Fixing errors").

use super::features::{Client, Document, Failure, Feature};
use super::position::{Locator, Position};
use super::wire;
use crate::cli::json::Json;
use crate::cli::program::{Words, fixable_at, made_by_fix};
use crate::fixes::Fix;
use crate::syntax::Span;

pub(super) const ACTIONS: Feature =
    Feature { method: "textDocument/codeAction", capability: "codeActionProvider", options: offered, run: actions };

const KIND: &str = "quickfix";

/// A client that takes no edits has nothing to do with a fix.
fn offered(client: Client) -> Option<Json> {
    client.actions.then(|| Json::object([("codeActionKinds", Json::strings([KIND]))]))
}

/// The fixes of the errors that meet a range. The server changes no file: the client makes the edit that a person picks.
fn actions(document: &mut Document<'_>, params: &Json) -> Result<Json, Failure> {
    let place = |end: &str| Position::from_json(params.get("range")?.get(end)?);
    let (Some(a), Some(b)) = (place("start"), place("end")) else {
        return Err(Failure::new(wire::INVALID_PARAMS, "no `range`"));
    };
    let context = params.get("context");
    let only = context.and_then(|c| c.get("only")).and_then(Json::as_array);
    // A kind stands for those below it, and the empty one for all.
    if !document.client.actions || !document.whole || only.is_some_and(|o| !o.iter().any(|k| matches!(k.as_str(), Some("" | KIND)))) {
        return Ok(Json::Array(Vec::new()));
    }
    let offset = |at| u32::try_from(document.lines.find(document.text, at, document.encoding).offset).unwrap_or(u32::MAX);
    let at = Span { start: offset(a.min(b)), end: offset(a.max(b)) };
    let mut found = fixable_at(document.db.sync(), document.file, at);
    // The engine knows a fix by its place in one file.
    found.retain(|w| w.fix.iter().flat_map(|f| &f.edits).all(|e| e.file == document.file));
    if document.cancel.cancelled() {
        return Err(Failure::cancelled());
    }
    // Whether `rok fix` makes one depends on what the rest of its function says then, so only trying tells.
    let made = if document.checked && found.iter().any(|w| w.safe) { made_by_fix(document.db, document.file) } else { Vec::new() };
    let told = context.and_then(|c| c.get("diagnostics")).and_then(Json::as_array).unwrap_or_default();
    let mut places = Locator::new(document.text, document.lines, document.encoding);
    Ok(Json::Array(found.iter().filter_map(|words| action(document, words, &made, told, &mut places)).collect()))
}

/// As the protocol's `CodeAction`.
fn action(document: &Document<'_>, words: &Words, made: &[Fix], told: &[Json], places: &mut Locator<'_>) -> Option<Json> {
    let fix = words.fix.as_ref()?;
    let mut range = |span: Span| places.range(span.start as usize, span.end as usize);
    let edits = fix.edits.iter().map(|e| Json::object([("range", range(e.span)), ("newText", e.message.as_str().into())]));
    let edits = Json::Array(edits.collect());
    let edit = if document.client.versioned_edits {
        let id = Json::object([("uri", document.uri.into()), ("version", document.version.clone())]);
        ("documentChanges", Json::Array(vec![Json::object([("textDocument", id), ("edits", edits)])]))
    } else {
        ("changes", Json::Object(vec![(document.uri.into(), edits)]))
    };
    let mut fields = vec![("title", fix.message.as_str().into()), ("kind", KIND.into()), ("edit", Json::object([edit]))];
    // The client's own copies of the diagnostics it goes with.
    let main = range(words.main.span);
    let own = |d: &&Json| d.get("range") == Some(&main) && d.get("code").and_then(Json::as_str) == words.code;
    let own: Vec<Json> = told.iter().filter(own).cloned().collect();
    if !own.is_empty() {
        fields.push(("diagnostics", Json::Array(own)));
    }
    let first = fix.edits.first()?.span;
    let same = |m: &Fix| {
        let around = |e: &crate::fixes::Edit| e.span.start <= first.start && first.end <= e.span.end;
        m.code == words.code && m.message == fix.message && m.edits.first().is_some_and(around)
    };
    if words.safe && made.iter().any(same) {
        fields.push(("isPreferred", true.into()));
    }
    Some(Json::object(fields))
}
