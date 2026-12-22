//! The protocol's lifecycle, and what each message does.

use super::End;
use super::buffer::Change;
use super::features::{Client, FEATURES, Failure};
use super::position::Encoding;
use super::wire::{self, Cancel, Message};
use super::workspace::Workspace;
use crate::cli::json::Json;

/// The server without its threads and streams: messages go in, and what to send comes out of `out`.
pub(super) struct Server {
    state: State,
    pub(super) out: Vec<Json>,
}

enum State {
    /// Before `initialize`.
    New,
    Running(Box<Running>),
    /// After `shutdown`.
    Shutdown,
}

struct Running {
    workspace: Workspace,
    /// The client registers watchers when asked.
    can_watch: bool,
}

const SYNC_INCREMENTAL: usize = 2;
const MESSAGE_ERROR: usize = 1;

impl Server {
    pub(super) fn new() -> Server {
        Server { state: State::New, out: Vec::new() }
    }

    /// Whether [`Server::work`] has something to do.
    pub(super) fn is_busy(&self) -> bool {
        matches!(&self.state, State::Running(r) if r.workspace.is_busy())
    }

    /// Does the next piece of what there is to do. A check goes on for as long as `go_on` says so; false if it was stopped.
    pub(super) fn work(&mut self, go_on: &(dyn Fn() -> bool + Sync)) -> bool {
        let State::Running(running) = &mut self.state else { return true };
        let (done, log) = running.workspace.work(go_on, &mut self.out);
        for line in log {
            self.log(&line);
        }
        done
    }

    pub(super) fn handle(&mut self, message: Message) -> Option<End> {
        match message {
            Message::Request { id, method, params, cancel } => {
                let answer = match self.request(&method, &params, &cancel) {
                    Ok(result) => wire::answer(id, result),
                    Err(failure) => wire::error(id, failure.code, &failure.message),
                };
                self.out.push(answer);
            }
            Message::Notification { method, .. } if method == "exit" => {
                return Some(if matches!(self.state, State::Shutdown) { End::Exit } else { End::NoShutdown });
            }
            Message::Notification { method, params } => {
                if let State::Running(running) = &mut self.state
                    && let Err(why) = running.notified(&method, &params, &mut self.out)
                {
                    self.log(&format!("{method}: {why}"));
                }
            }
            Message::Response { error } => {
                if let Some(error) = error {
                    self.log(&format!("the client refused a request: {error}"));
                }
            }
            Message::Bad { id, code, message } => self.out.push(wire::error(id, code, &message)),
        }
        None
    }

    #[cfg(test)]
    pub(super) fn text(&self, uri: &str) -> Option<&str> {
        if let State::Running(running) = &self.state { running.workspace.text(uri) } else { None }
    }

    #[cfg(test)]
    pub(super) fn spare_rows(&mut self, spare: usize) {
        let State::Running(running) = &mut self.state else { return };
        running.workspace.spare_rows = spare;
    }

    /// Of the largest database.
    #[cfg(test)]
    pub(super) fn rows(&self) -> usize {
        if let State::Running(running) = &self.state { running.workspace.rows() } else { 0 }
    }

    fn request(&mut self, method: &str, params: &Json, cancel: &Cancel) -> Result<Json, Failure> {
        if cancel.cancelled() {
            return Err(Failure::cancelled());
        }
        match (&mut self.state, method) {
            (State::New, "initialize") => {
                let (running, result) = Running::new(params);
                self.state = State::Running(Box::new(running));
                Ok(result)
            }
            (State::New, _) => Err(Failure::new(wire::NOT_INITIALIZED, "`initialize` comes first")),
            (State::Running(_), "initialize") => Err(Failure::new(wire::INVALID_REQUEST, "initialized already")),
            (State::Shutdown, _) => Err(Failure::new(wire::INVALID_REQUEST, "after `shutdown` comes only `exit`")),
            (State::Running(_), "shutdown") => {
                self.state = State::Shutdown;
                Ok(Json::Null)
            }
            (State::Running(running), _) => {
                let feature = FEATURES.iter().find(|f| f.method == method);
                let feature = feature.ok_or_else(|| Failure::new(wire::METHOD_NOT_FOUND, format!("no method {method}")))?;
                let uri = document(params).ok_or_else(|| Failure::new(wire::INVALID_PARAMS, "no `textDocument.uri`"))?;
                running.workspace.ask(feature, uri, params, cancel)
            }
        }
    }

    /// Shows up in the client's log for this server.
    fn log(&mut self, message: &str) {
        let params = Json::object([("type", MESSAGE_ERROR.into()), ("message", message.into())]);
        self.out.push(wire::notification("window/logMessage", params));
    }
}

/// The field at the end of a path of names.
fn field<'a>(json: &'a Json, names: &[&str]) -> Option<&'a Json> {
    names.iter().try_fold(json, |json, name| json.get(name))
}

fn document(params: &Json) -> Option<&str> {
    field(params, &["textDocument", "uri"])?.as_str()
}

/// The URIs of an array's elements, each an object.
fn uris(items: Option<&Json>) -> Vec<&str> {
    items.and_then(Json::as_array).unwrap_or_default().iter().filter_map(|f| f.get("uri")?.as_str()).collect()
}

impl Running {
    /// Reads `initialize` and makes its result.
    fn new(params: &Json) -> (Running, Json) {
        let capability = |names: &[&str]| field(params, &["capabilities"]).and_then(|c| field(c, names));
        let offered = capability(&["general", "positionEncodings"]).and_then(Json::as_array).unwrap_or_default();
        let utf8 = offered.iter().any(|e| e.as_str() == Some(Encoding::Utf8.name()));
        let encoding = if utf8 { Encoding::Utf8 } else { Encoding::Utf16 };

        let mut folders = uris(params.get("workspaceFolders"));
        if folders.is_empty() {
            folders.extend(params.get("rootUri").and_then(Json::as_str));
        }
        let yes = |names| capability(names) == Some(&Json::Bool(true));
        let client = Client {
            versions: yes(&["textDocument", "publishDiagnostics", "versionSupport"]),
            related: yes(&["textDocument", "publishDiagnostics", "relatedInformation"]),
            actions: capability(&["textDocument", "codeAction", "codeActionLiteralSupport"]).is_some_and(|c| *c != Json::Null),
            versioned_edits: yes(&["workspace", "workspaceEdit", "documentChanges"]),
        };
        let mut workspace = Workspace::new(encoding, client);
        workspace.set_folders(&folders, &[]);

        let sync = Json::object([("openClose", true.into()), ("change", SYNC_INCREMENTAL.into())]);
        let folders = Json::object([("supported", true), ("changeNotifications", true)].map(|(k, v)| (k, v.into())));
        let mut capabilities: Vec<(&str, Json)> = vec![
            ("positionEncoding", encoding.name().into()),
            ("textDocumentSync", sync),
            ("workspace", Json::object([("workspaceFolders", folders)])),
        ];
        capabilities.extend(FEATURES.iter().filter_map(|f| Some((f.capability, (f.options)(client)?))));
        let info = Json::object([("name", "rok"), ("version", env!("CARGO_PKG_VERSION"))].map(|(k, v)| (k, v.into())));
        let running = Running { workspace, can_watch: yes(&["workspace", "didChangeWatchedFiles", "dynamicRegistration"]) };
        (running, Json::object([("capabilities", Json::object(capabilities)), ("serverInfo", info)]))
    }

    /// An error is a notification that changed nothing.
    fn notified(&mut self, method: &str, params: &Json, out: &mut Vec<Json>) -> Result<(), String> {
        let uri = || document(params).ok_or("no `textDocument.uri`");
        let version = || field(params, &["textDocument", "version"]).filter(|v| v.is_integer()).cloned().unwrap_or(Json::Null);
        match method {
            "initialized" if self.can_watch => out.push(watch()),
            "textDocument/didOpen" => {
                let uri = uri()?;
                let text = field(params, &["textDocument", "text"]).and_then(Json::as_str).ok_or("no `text`")?;
                if self.workspace.is_open(uri) {
                    return Err(format!("{uri} is open already"));
                }
                self.workspace.open(uri.into(), version(), text.into());
            }
            "textDocument/didChange" => {
                let uri = uri()?;
                let changes = params.get("contentChanges").and_then(Json::as_array).ok_or("no `contentChanges`")?;
                let changes = changes.iter().map(Change::from_json).collect::<Option<_>>().ok_or("a change that is none")?;
                if !self.workspace.change(uri, version(), changes) {
                    return Err(format!("{uri} is not open"));
                }
            }
            "textDocument/didClose" => {
                let uri = uri()?;
                if !self.workspace.close(uri) {
                    return Err(format!("{uri} is not open"));
                }
            }
            "workspace/didChangeWatchedFiles" => {
                for uri in uris(params.get("changes")) {
                    self.workspace.changed_on_disk(uri);
                }
            }
            "workspace/didChangeWorkspaceFolders" => {
                let event = params.get("event").ok_or("no `event`")?;
                self.workspace.set_folders(&uris(event.get("added")), &uris(event.get("removed")));
            }
            // The protocol lets a server ignore what it doesn't know.
            _ => {}
        }
        Ok(())
    }
}

/// Asks the client to report changes on disk. Its answer needs no matching: this is the only request sent.
fn watch() -> Json {
    let options = Json::object([("watchers", Json::Array(vec![Json::object([("globPattern", "**/*.rok".into())])]))]);
    let registration =
        Json::object([("id", "watch".into()), ("method", "workspace/didChangeWatchedFiles".into()), ("registerOptions", options)]);
    Json::object([
        ("jsonrpc", "2.0".into()),
        ("id", "watch".into()),
        ("method", "client/registerCapability".into()),
        ("params", Json::object([("registrations", Json::Array(vec![registration]))])),
    ])
}
