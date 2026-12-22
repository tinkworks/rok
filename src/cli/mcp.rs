//! `rok mcp`: the commands as MCP tools, over standard input and output.
//!
//! It speaks revision 2026-07-28 (<https://modelcontextprotocol.io/specification/2026-07-28>), where each
//! request stands alone and names its revision, and answers the `initialize` handshake of 2025-11-25, for
//! clients that know no newer one. One thread reads, so that a cancellation is seen while a tool runs; the
//! calling thread runs one request at a time, in the order they came.

use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak, mpsc};

use super::args::{Arg, Args, Kind};
use super::json::{self, Json};
use super::version::VERSION;
use super::{COMMANDS, Caller, Command, Effect, Exit, Run, answer_json, complain, find, shown};

/// The revision this server is written to.
const REVISION: &str = "2026-07-28";
/// The last one that starts with a handshake.
const HANDSHAKE: &str = "2025-11-25";

/// The longest message read, in bytes. A request holds paths and words, never a file's text.
const LONGEST: usize = 1 << 20;
/// How many requests may wait. The reader stops reading at that.
const WAITING: usize = 16;

pub(super) static COMMAND: Command = Command {
    name: "mcp",
    summary: "Serves these commands to an agent as MCP tools, over standard input and output.",
    details: "Speaks the Model Context Protocol, revision 2026-07-28, and 2025-11-25 to older clients. Tools have \
              the names, arguments and output of the commands (`rok help --json`), and take no path outside the root. \
              Exits 0 when its input ends and 4 when it can't read or write.",
    args: &[Arg {
        name: "root",
        help: "The folder that paths are relative to and may not leave. By default, the current one",
        kind: Kind::Path { short: None },
    }],
    run: Run::Server(run),
};

fn run(args: &Args) -> Exit {
    let root = args.path("root").map_or(Path::new("."), PathBuf::as_path);
    // Paths in a call are then relative to it as they are on the command line, and reported as they came.
    let root = match std::env::set_current_dir(root).and_then(|()| std::env::current_dir()?.canonicalize()) {
        Ok(root) => root,
        Err(e) => {
            complain(&format!("rok mcp: {}: {e}", shown(&root.display().to_string())));
            return Exit::Input;
        }
    };
    match serve(io::BufReader::new(io::stdin()), &mut io::stdout().lock(), &root) {
        // The client has gone, which is how a session ends.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            complain(&format!("rok mcp: {e}"));
            Exit::Input
        }
        _ => Exit::Done,
    }
}

/// Why a request got no result.
struct Error {
    code: i32,
    message: String,
    data: Option<Json>,
}

impl Error {
    fn new(code: i32, message: impl Into<String>) -> Error {
        Error { code, message: message.into(), data: None }
    }
}

// Of JSON-RPC 2.0, and the last of MCP.
const PARSE: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const NO_METHOD: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const UNSUPPORTED_REVISION: i32 = -32022;

struct Request {
    id: Json,
    method: String,
    params: Json,
    caller: Arc<Caller>,
}

/// What the reading thread hands on.
enum Incoming {
    Request(Request),
    /// Not a message this server can take. With its id, if it had one.
    Refused(Option<Json>, Error),
    Failed(io::Error),
}

/// Answers every request on `input` until it ends. Tools take no path outside `root`, which must be
/// canonical and the current directory.
pub(super) fn serve(input: impl BufRead + Send + 'static, output: &mut impl Write, root: &Path) -> io::Result<()> {
    let (sender, receiver) = mpsc::sync_channel(WAITING);
    // Not joined: it may be waiting for input that never comes when the client stops reading.
    std::thread::Builder::new().spawn(move || read(input, &sender))?;
    let mut server = Server { root, handshake: false };
    for incoming in receiver {
        let (id, result) = match incoming {
            Incoming::Failed(e) => return Err(e),
            Incoming::Refused(id, e) => (id, Err(e)),
            Incoming::Request(Request { id, method, params, caller }) => {
                let result = if caller.cancelled() { Ok(Json::Null) } else { server.answer(&method, &params, &caller) };
                if caller.cancelled() {
                    continue;
                }
                // `caller` ends here, before the answer: the client may use the id again after it.
                (Some(id), result)
            }
        };
        writeln!(output, "{}", response(id, result))?;
        output.flush()?;
    }
    Ok(())
}

fn response(id: Option<Json>, result: Result<Json, Error>) -> Json {
    let mut fields = vec![("jsonrpc", "2.0".into())];
    fields.extend(id.map(|id| ("id", id)));
    fields.push(match result {
        Ok(result) => ("result", result),
        Err(e) => {
            let mut error = vec![("code", Json::Number(e.code.to_string())), ("message", e.message.into())];
            error.extend(e.data.map(|data| ("data", data)));
            ("error", Json::object(error))
        }
    });
    Json::object(fields)
}

/// The requests that aren't answered yet: the other end drops its half when one is.
type Open = Vec<(Json, Weak<Caller>)>;

/// Hands on the messages of `input`, until it ends or nobody takes them. Then nobody can cancel a call any more, so a program
/// that runs for one is stopped.
fn read(input: impl BufRead, sender: &mpsc::SyncSender<Incoming>) {
    let mut open = Open::new();
    read_all(input, sender, &mut open);
    for caller in open.iter().filter_map(|(_, caller)| caller.upgrade()) {
        caller.gone.store(true, Ordering::Relaxed);
    }
}

fn read_all(mut input: impl BufRead, sender: &mpsc::SyncSender<Incoming>, open: &mut Open) {
    loop {
        let incoming = match read_line(&mut input) {
            Ok(None) => return,
            Ok(Some(Line::TooLong)) => {
                Incoming::Refused(None, Error::new(INVALID_REQUEST, format!("a message may have at most {LONGEST} bytes")))
            }
            Ok(Some(Line::Message(line))) if line.trim_ascii().is_empty() => continue,
            Ok(Some(Line::Message(line))) => match message(&line) {
                Ok(Message::Request(id, method, params)) => {
                    let caller = Arc::new(Caller::default());
                    open.retain(|(_, caller)| caller.strong_count() > 0);
                    open.push((id.clone(), Arc::downgrade(&caller)));
                    Incoming::Request(Request { id, method, params, caller })
                }
                Ok(Message::Cancel(id)) => {
                    for caller in open.iter().filter(|(open, _)| *open == id).filter_map(|(_, caller)| caller.upgrade()) {
                        caller.cancelled.store(true, Ordering::Relaxed);
                    }
                    continue;
                }
                Ok(Message::Ignored) => continue,
                Err((id, e)) => Incoming::Refused(id, e),
            },
            Err(e) => Incoming::Failed(e),
        };
        let last = matches!(incoming, Incoming::Failed(_));
        if sender.send(incoming).is_err() || last {
            return;
        }
    }
}

enum Line {
    Message(Vec<u8>),
    /// It was skipped, up to its end.
    TooLong,
}

/// The next line, holding no more than `LONGEST` bytes of it; `None` at the end of the input.
fn read_line(input: &mut impl BufRead) -> io::Result<Option<Line>> {
    let mut line = Vec::new();
    let mut too_long = false;
    let mut begun = false;
    loop {
        let bytes = match input.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            bytes => bytes?,
        };
        let end = bytes.iter().position(|&b| b == b'\n');
        let part = &bytes[..end.unwrap_or(bytes.len())];
        begun |= !bytes.is_empty();
        too_long |= part.len() > LONGEST - line.len();
        if too_long {
            line = Vec::new();
        } else {
            line.extend_from_slice(part);
        }
        let ended = end.is_some() || bytes.is_empty();
        let used = part.len() + usize::from(end.is_some());
        input.consume(used);
        if ended {
            return Ok(begun.then_some(if too_long { Line::TooLong } else { Line::Message(line) }));
        }
    }
}

enum Message {
    Request(Json, String, Json),
    Cancel(Json),
    /// A notification that asks for nothing here. None is ever answered, not even a malformed one.
    Ignored,
}

/// Reads a line as a JSON-RPC message. The error comes with the message's id, if it has a proper one.
fn message(line: &[u8]) -> Result<Message, (Option<Json>, Error)> {
    let text = std::str::from_utf8(line).map_err(|_| (None, Error::new(PARSE, "not UTF-8")))?;
    let json = json::parse(text).map_err(|e| (None, Error::new(PARSE, format!("not JSON: {e}"))))?;
    let id = json.get("id");
    let known = id.filter(|id| id.as_str().is_some() || id.is_integer());
    let refuse = |message: &str| Err((known.cloned(), Error::new(INVALID_REQUEST, message)));
    if !json.is_object() {
        return refuse("a message must be one object");
    }
    if json.get("jsonrpc").and_then(Json::as_str) != Some("2.0") {
        return refuse("`jsonrpc` must be \"2.0\"");
    }
    let Some(method) = json.get("method").and_then(Json::as_str) else { return refuse("`method` must be a string") };
    let params = json.get("params").cloned().unwrap_or(Json::Object(Vec::new()));
    match (id, known) {
        (None, _) if method == "notifications/cancelled" => {
            Ok(params.get("requestId").map_or(Message::Ignored, |id| Message::Cancel(id.clone())))
        }
        (None, _) => Ok(Message::Ignored),
        (Some(_), None) => refuse("`id` must be a string or an integer"),
        (_, Some(_)) if !params.is_object() => Err((known.cloned(), Error::new(INVALID_PARAMS, "`params` must be an object"))),
        (_, Some(id)) => Ok(Message::Request(id.clone(), method.into(), params)),
    }
}

struct Server<'a> {
    root: &'a Path,
    /// Whether the client began with `initialize`: its requests then don't name a revision.
    handshake: bool,
}

impl Server<'_> {
    fn answer(&mut self, method: &str, params: &Json, caller: &Caller) -> Result<Json, Error> {
        let fields = match method {
            // The answer names the one revision there is a handshake for, whichever was asked for.
            "initialize" => {
                self.handshake = true;
                return Ok(Json::object([
                    ("protocolVersion", HANDSHAKE.into()),
                    ("capabilities", capabilities()),
                    ("serverInfo", server_info()),
                    ("instructions", self.instructions().into()),
                ]));
            }
            "ping" if self.handshake => return Ok(Json::Object(Vec::new())),
            "server/discover" => {
                self.revision(params)?;
                let mut fields = vec![
                    ("supportedVersions", Json::strings([REVISION])),
                    ("capabilities", capabilities()),
                    ("instructions", self.instructions().into()),
                ];
                fields.extend(cacheable());
                fields
            }
            "tools/list" => {
                self.revision(params)?;
                if params.get("cursor").is_some() {
                    return Err(Error::new(INVALID_PARAMS, "there is no such page: the list has one"));
                }
                let mut fields = vec![("tools", Json::Array(COMMANDS.iter().filter_map(|command| tool(command)).collect()))];
                fields.extend(cacheable());
                fields
            }
            "tools/call" => {
                self.revision(params)?;
                self.call(params, caller)?
            }
            _ => return Err(Error::new(NO_METHOD, format!("there is no method `{}`", method.escape_debug()))),
        };
        let about = Json::object([("io.modelcontextprotocol/serverInfo", server_info())]);
        Ok(Json::object([("resultType", "complete".into())].into_iter().chain(fields).chain([("_meta", about)])))
    }

    /// Checks what every request must say of itself: its revision and the client's capabilities. After a
    /// handshake it need not.
    fn revision(&self, params: &Json) -> Result<(), Error> {
        let field = |name: &str| params.get("_meta").and_then(|meta| meta.get(&format!("io.modelcontextprotocol/{name}")));
        let Some(revision) = field("protocolVersion") else {
            let message = format!("`_meta` must hold `io.modelcontextprotocol/protocolVersion`: this server speaks {REVISION}");
            return if self.handshake { Ok(()) } else { Err(Error::new(INVALID_PARAMS, message)) };
        };
        let Some(revision) = revision.as_str() else {
            return Err(Error::new(INVALID_PARAMS, "`io.modelcontextprotocol/protocolVersion` must be a string"));
        };
        if revision != REVISION {
            let data = Json::object([("supported", Json::strings([REVISION])), ("requested", revision.into())]);
            return Err(Error { code: UNSUPPORTED_REVISION, message: "Unsupported protocol version".into(), data: Some(data) });
        }
        if !field("clientCapabilities").is_some_and(Json::is_object) {
            return Err(Error::new(INVALID_PARAMS, "`_meta` must hold `io.modelcontextprotocol/clientCapabilities`, an object"));
        }
        Ok(())
    }

    fn instructions(&self) -> String {
        format!(
            "Tools for the rok language: each is the `rok` command of the same name. Paths are relative to {}, and none outside it is taken. \
             In a result, `exit` is the command's exit code and `diagnostics` says what is wrong and where.",
            self.root.display()
        )
    }

    /// The fields of a `tools/call` result. What is wrong with the arguments is a result too, so that the
    /// model that wrote them reads it.
    fn call(&self, params: &Json, caller: &Caller) -> Result<Vec<(&'static str, Json)>, Error> {
        let Some(name) = params.get("name").and_then(Json::as_str) else {
            return Err(Error::new(INVALID_PARAMS, "`name` must be a string"));
        };
        let Some((command, run)) = find(name).and_then(|command| match command.run {
            Run::Tool { run, .. } => Some((command, run)),
            Run::Server(_) => None,
        }) else {
            return Err(Error::new(INVALID_PARAMS, format!("there is no tool `{}`", name.escape_debug())));
        };
        let none = Json::Object(Vec::new());
        let arguments = params.get("arguments").unwrap_or(&none);
        if !arguments.is_object() {
            return Err(Error::new(INVALID_PARAMS, "`arguments` must be an object"));
        }
        let text = |text: String| ("content", Json::Array(vec![Json::object([("type", "text".into()), ("text", text.into())])]));
        let args = Args::from_json(command.args, arguments).and_then(|args| {
            for path in args.all_paths() {
                // Nobody reads the answer then: with many paths, asking about each takes a while.
                if caller.cancelled() {
                    return Err("cancelled".into());
                }
                self.inside(path)?;
            }
            Ok(args)
        });
        let args = match args {
            Ok(args) => args,
            Err(e) => return Ok(vec![text(e), ("isError", true.into())]),
        };
        let (exit, json) = answer_json(run, command, &args, caller);
        // Finding errors in the code is an answer; not being able to look is an error.
        let failed = matches!(exit, Exit::Usage | Exit::Input | Exit::Unsupported);
        Ok(vec![text(json.to_string()), ("structuredContent", json), ("isError", failed.into())])
    }

    /// Whether `path` is in the root, with symlinks followed. One that doesn't exist is judged by the part
    /// of it that does. This stops a mistake, not another process that swaps a folder for a symlink meanwhile.
    fn inside(&self, path: &Path) -> Result<(), String> {
        // By its components, so without a `.` or a `/` at the end, which would hide that a part is a symlink.
        let full: PathBuf = self.root.join(path).components().collect();
        // The whole path first. If a part exists, so do all before it, which makes this a binary search: a
        // long path takes a few steps, not one for each part.
        let parts: Vec<&Path> = full.ancestors().collect();
        let missing = parts.partition_point(|part| part.canonicalize().is_err());
        if let Some(part) = missing.checked_sub(1).map(|i| parts[i]) {
            // There, but it leads nowhere: writing to it would create a file wherever it points.
            if part.symlink_metadata().is_ok() {
                return Err(format!("{} goes through a symlink that leads nowhere", path.display()));
            }
            // Only "not found" means that it isn't there yet. After any other error nobody knows: a name too long
            // to look up from the root of the disk can still be opened from the folder rok runs in.
            if let Err(e) = part.canonicalize()
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("{} can't be checked: {e}", path.display()));
            }
        }
        let there = parts.get(missing).and_then(|part| Some((part.canonicalize().ok()?, full.strip_prefix(part).ok()?)));
        // After a part that doesn't exist, nobody can say yet where a `..` leads.
        if there.is_some_and(|(there, rest)| there.starts_with(self.root) && !rest.components().any(|c| c == Component::ParentDir)) {
            return Ok(());
        }
        Err(format!("{} is outside {}, the folder this server may use (`rok mcp --root`)", path.display(), self.root.display()))
    }
}

fn capabilities() -> Json {
    Json::object([("tools", Json::Object(Vec::new()))])
}

fn server_info() -> Json {
    Json::object([("name", "rok".into()), ("version", VERSION.into())])
}

/// The same for everyone, and as long as the server runs. Five minutes, so that a new rok is soon seen.
fn cacheable() -> [(&'static str, Json); 2] {
    [("ttlMs", 300_000.into()), ("cacheScope", "public".into())]
}

fn tool(command: &Command) -> Option<Json> {
    let Run::Tool { effect, .. } = command.run else { return None };
    let (input, output) = command.schemas()?;
    let [reads, destroys, repeats, open] = match effect {
        Effect::Reads => [true, false, true, false],
        Effect::Writes => [false, true, true, false],
        Effect::Runs => [false, true, false, true],
    };
    let annotations = Json::object([
        ("readOnlyHint", reads.into()),
        ("destructiveHint", destroys.into()),
        ("idempotentHint", repeats.into()),
        ("openWorldHint", open.into()),
    ]);
    Some(Json::object([
        ("name", command.name.into()),
        ("description", format!("{} {}", command.summary, command.details).trim_end().into()),
        ("inputSchema", input),
        ("outputSchema", output),
        ("annotations", annotations),
    ]))
}
