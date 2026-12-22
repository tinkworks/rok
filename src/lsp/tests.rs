//! Scripted sessions, and random ones compared with a server that starts fresh, both without threads.

use std::collections::BTreeMap;
use std::io::Cursor;

use super::End;
use super::inbox::{Inbox, Incoming};
use super::position::Encoding;
use super::server::Server;
use super::wire;
use crate::cli::json::{Json, parse};
use crate::syntax::MAX_DIAGNOSTICS;
use crate::testgen::{PIECES, Rng, damaged, program};

/// A client that keeps what it was told.
struct Client {
    server: Server,
    last_id: usize,
    /// For each URI, the last version and diagnostics.
    diagnostics: BTreeMap<String, (Option<String>, Json)>,
    /// How often diagnostics came.
    published: usize,
    log: Vec<String>,
}

fn initialize(encoding: Encoding) -> String {
    let offered = if encoding == Encoding::Utf8 { r#"["utf-16","utf-8"]"# } else { r#"["utf-32"]"# };
    format!(
        r#"{{"processId":null,"rootUri":null,"capabilities":{{"general":{{"positionEncodings":{offered}}},
        "textDocument":{{"publishDiagnostics":{{"versionSupport":true}}}}}}}}"#
    )
}

impl Client {
    fn silent() -> Client {
        Client { server: Server::new(), last_id: 0, diagnostics: BTreeMap::new(), published: 0, log: Vec::new() }
    }

    fn new(encoding: Encoding) -> Client {
        let mut client = Client::silent();
        let result = client.ask("initialize", &initialize(encoding)).unwrap();
        assert_eq!(result.get("capabilities").unwrap().get("positionEncoding"), Some(&encoding.name().into()));
        client.tell("initialized", "{}");
        client
    }

    fn receive(&mut self) -> Vec<Json> {
        let mut answers = Vec::new();
        for m in self.server.out.drain(..) {
            let params = m.get("params");
            match m.get("method").and_then(Json::as_str) {
                None => answers.push(m),
                Some("window/logMessage") => self.log.push(params.unwrap().get("message").unwrap().as_str().unwrap().into()),
                Some("textDocument/publishDiagnostics") => {
                    let params = params.unwrap();
                    let uri = params.get("uri").unwrap().as_str().unwrap().to_string();
                    let told = (params.get("version").map(Json::to_string), params.get("diagnostics").unwrap().clone());
                    self.diagnostics.insert(uri, told);
                    self.published += 1;
                }
                Some(other) => panic!("{other}"),
            }
        }
        answers
    }

    /// Sends a message's body and returns the answers to it.
    fn send(&mut self, body: &str) -> (Option<End>, Vec<Json>) {
        let end = self.server.handle(wire::parse(body.as_bytes()));
        (end, self.receive())
    }

    fn tell(&mut self, method: &str, params: &str) {
        let (end, answers) = self.send(&format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#));
        assert_eq!((end, answers), (None, Vec::new()));
    }

    /// The result, or the error's code.
    fn ask(&mut self, method: &str, params: &str) -> Result<Json, String> {
        self.last_id += 1;
        let id = self.last_id;
        let (end, mut answers) = self.send(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#));
        assert_eq!((end, answers.len()), (None, 1));
        let answer = answers.remove(0);
        assert_eq!(answer.get("id"), Some(&id.into()));
        answer.get("result").cloned().ok_or_else(|| answer.get("error").unwrap().get("code").unwrap().to_string())
    }

    fn open(&mut self, uri: &str, text: &str) {
        let text = Json::from(text);
        self.tell("textDocument/didOpen", &format!(r#"{{"textDocument":{{"uri":"{uri}","languageId":"rok","version":1,"text":{text}}}}}"#));
    }

    /// Changes, each a JSON object.
    fn change(&mut self, uri: &str, version: usize, changes: &[String]) {
        let changes = changes.join(",");
        self.tell(
            "textDocument/didChange",
            &format!(r#"{{"textDocument":{{"uri":"{uri}","version":{version}}},"contentChanges":[{changes}]}}"#),
        );
    }

    fn format(&mut self, uri: &str) -> Result<Json, String> {
        self.ask(
            "textDocument/formatting",
            &format!(r#"{{"textDocument":{{"uri":"{uri}"}},"options":{{"tabSize":2,"insertSpaces":false}}}}"#),
        )
    }

    fn settle(&mut self) {
        while self.server.is_busy() {
            self.server.work();
            assert_eq!(self.receive(), []);
        }
    }

    fn told(&mut self, uri: &str) -> String {
        self.settle();
        self.diagnostics.get(uri).map_or_default(|(version, d)| format!("{} {d}", version.as_deref().unwrap_or("-")))
    }
}

const URI: &str = "untitled:a.rok";

fn range(start: (usize, usize), end: (usize, usize)) -> String {
    format!(r#"{{"start":{{"line":{},"character":{}}},"end":{{"line":{},"character":{}}}}}"#, start.0, start.1, end.0, end.1)
}

fn change(start: (usize, usize), end: (usize, usize), text: &str) -> String {
    format!(r#"{{"range":{},"text":{}}}"#, range(start, end), Json::from(text))
}

#[test]
fn a_session_from_start_to_end() {
    let mut c = Client::silent();
    // Before `initialize`: an error for a request, nothing for a notification.
    assert_eq!(c.ask("textDocument/formatting", "{}"), Err("-32002".into()));
    c.open(URI, "fn");
    assert_eq!(c.told(URI), "");
    let result = c.ask("initialize", "{\"capabilities\":{}}").unwrap();
    assert_eq!(
        result.get("capabilities").unwrap().to_string(),
        r#"{"positionEncoding":"utf-16","textDocumentSync":{"openClose":true,"change":2},"workspace":{"workspaceFolders":{"supported":true,"changeNotifications":true}},"documentFormattingProvider":true}"#
    );
    assert_eq!(c.ask("initialize", "{}"), Err("-32600".into()));
    c.tell("initialized", "{}");
    c.open(URI, "fn f() {}\n");
    // This client doesn't take versions.
    assert_eq!(c.told(URI), "- []");
    c.change(URI, 2, &[change((0, 8), (0, 8), "\r\n\"😀\" é ")]);
    let place = range((1, 5), (1, 6));
    let error = r#""severity":1,"source":"rok","message":"unexpected character","code":"R0003""#;
    assert_eq!(c.told(URI), format!(r#"- [{{"range":{place},{error}}}]"#));
    c.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#));
    assert_eq!(c.told(URI), "- []");
    assert_eq!(c.log, Vec::<String>::new());
    assert_eq!(c.ask("shutdown", "null"), Ok(Json::Null));
    assert_eq!(c.format(URI), Err("-32600".into()));
    assert_eq!(c.send(r#"{"jsonrpc":"2.0","method":"exit"}"#).0, Some(End::Exit));
    assert_eq!(Client::new(Encoding::Utf8).send(r#"{"jsonrpc":"2.0","method":"exit"}"#).0, Some(End::NoShutdown));
    assert_eq!(Client::silent().send(r#"{"jsonrpc":"2.0","method":"exit"}"#).0, Some(End::NoShutdown));
}

#[test]
fn a_bad_message_is_an_error_and_the_next_one_is_answered() {
    let mut c = Client::new(Encoding::Utf16);
    c.open(URI, "fn  f() {}\n");
    for (method, params, code) in [
        ("nothing/like", "{}", "-32601"),
        ("$/nothing", "{}", "-32601"),
        ("textDocument/formatting", "{}", "-32602"),
        ("textDocument/formatting", "[]", "-32602"),
        ("textDocument/formatting", r#"{"textDocument":{"uri":7}}"#, "-32602"),
        ("textDocument/formatting", r#"{"textDocument":{"uri":"file:///not/open.rok"}}"#, "-32602"),
    ] {
        assert_eq!(c.ask(method, params), Err(code.into()), "{method} {params}");
    }
    let (_, answers) = c.send("{nonsense");
    assert_eq!(answers[0].get("error").unwrap().get("code").unwrap().to_string(), "-32700");
    let document = format!(r#""textDocument":{{"uri":"{URI}","version":2}}"#);
    for (method, params) in [
        ("textDocument/didOpen", "{}".to_string()),
        ("textDocument/didOpen", format!(r#"{{"textDocument":{{"uri":"{URI}","text":""}}}}"#)),
        ("textDocument/didChange", format!("{{{document}}}")),
        // The first change is good, but it's all of them or none.
        ("textDocument/didChange", format!(r#"{{{document},"contentChanges":[{{"text":"x"}},{{"text":1}}]}}"#)),
        ("textDocument/didChange", format!(r#"{{{document},"contentChanges":[{{"text":"","range":{{"start":{{}}}}}}]}}"#)),
        ("textDocument/didChange", r#"{"textDocument":{"uri":"file:///x"},"contentChanges":[]}"#.into()),
        ("textDocument/didClose", r#"{"textDocument":{"uri":"file:///x"}}"#.into()),
        ("workspace/didChangeWorkspaceFolders", "{}".into()),
    ] {
        c.log.clear();
        c.tell(method, &params);
        assert_eq!(c.log.len(), 1, "{method} {params}");
        assert!(c.log[0].starts_with(method), "{:?}", c.log);
    }
    // What the server doesn't know is no error.
    c.log.clear();
    c.tell("$/setTrace", "{}");
    c.tell("workspace/didChangeWatchedFiles", r#"{"changes":[{"uri":"http://x"},{},7]}"#);
    assert_eq!(c.log, Vec::<String>::new());
    let edit = format!(r#"[{{"range":{},"newText":""}}]"#, range((0, 3), (0, 4)));
    assert_eq!(c.format(URI).unwrap().to_string(), edit);
}

/// Most editors take the mark away before they send the text. One that doesn't counts it.
#[test]
fn a_byte_order_mark_that_the_client_sends_is_counted_as_its_text_has_it() {
    for (encoding, width) in [(Encoding::Utf8, 3), (Encoding::Utf16, 1)] {
        let mut c = Client::new(encoding);
        c.open(URI, "\u{FEFF}fn  f() {}\n");
        assert_eq!(c.told(URI), "1 []");
        let mark = format!(r#"{{"range":{},"newText":""}}"#, range((0, 0), (0, width)));
        let space = format!(r#"{{"range":{},"newText":""}}"#, range((0, width + 3), (0, width + 4)));
        assert_eq!(c.format(URI).unwrap().to_string(), format!("[{mark},{space}]"));
        c.change(URI, 2, &[change((0, width + 4), (0, width + 5), "\u{FEFF}")]);
        assert!(c.told(URI).contains(&range((0, width + 4), (0, 2 * width + 4))), "{}", c.told(URI));
    }
}

#[test]
fn errors_past_the_limit_are_counted() {
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, &"\nfn f() { é }".repeat(MAX_DIAGNOSTICS + 7));
    c.settle();
    let told = c.diagnostics[URI].1.as_array().unwrap();
    let last = told.last().unwrap();
    assert_eq!((told.len(), last.get("code")), (MAX_DIAGNOSTICS + 1, None));
    assert_eq!(last.get("message").unwrap().as_str(), Some("7 more not shown: rok keeps only the first 10000 syntax errors of a file"));
}

#[test]
fn formatting_a_file_with_errors_changes_nothing() {
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, "fn  f( {}");
    assert_eq!(c.format(URI), Ok(Json::Null));
    c.change(URI, 2, &[r#"{"text":"fn f() {}\n"}"#.into()]);
    assert_eq!(c.format(URI).unwrap().to_string(), "[]");
}

/// Sends all the bodies at once, as they lie in the pipe when the server is slower than the client.
fn at_once(client: &mut Client, bodies: &[String]) -> Vec<Json> {
    let mut input = Vec::new();
    for body in bodies {
        wire::write_frame(&mut input, &parse(body).unwrap()).unwrap();
    }
    let inbox = Inbox::default();
    inbox.fill(Cursor::new(input));
    let mut answers = Vec::new();
    for incoming in inbox.take(true) {
        if let Incoming::Message(message) = incoming {
            client.server.handle(message);
            answers.extend(client.receive());
        }
    }
    client.settle();
    answers
}

#[test]
fn edits_that_come_together_are_checked_once() {
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, "\n");
    c.settle();
    c.published = 0;
    let typed = "fn f() { 1 }";
    let edits: Vec<String> = typed
        .char_indices()
        .map(|(i, ch)| {
            let change = change((0, i), (0, i), &ch.to_string());
            let version = i + 2;
            format!(
                r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{URI}","version":{version}}},"contentChanges":[{change}]}}}}"#
            )
        })
        .collect();
    at_once(&mut c, &edits);
    assert_eq!((c.told(URI), c.published), (format!("{} []", typed.len() + 1), 1));
}

#[test]
fn a_request_sees_the_edits_before_it_and_a_cancelled_one_is_not_run() {
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, "fn  f() {}\n");
    let format = |id: usize| {
        format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"textDocument/formatting","params":{{"textDocument":{{"uri":"{URI}"}}}}}}"#)
    };
    let change = |text: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{URI}","version":2}},"contentChanges":[{{"text":"{text}"}}]}}}}"#
        )
    };
    let cancel = r#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":2}}"#.to_string();
    let answers = at_once(&mut c, &[format(1), format(2), change(r"\nfn f() {}\n"), format(3), cancel]);
    let edit = |start, end| format!(r#"[{{"range":{},"newText":""}}]"#, range(start, end));
    assert_eq!(answers[0].get("result").unwrap().to_string(), edit((0, 3), (0, 4)));
    assert_eq!(answers[1].to_string(), r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32800,"message":"cancelled"}}"#);
    assert_eq!(answers[2].get("result").unwrap().to_string(), edit((0, 0), (1, 0)));
}

/// What a client holds: its text in its own units, found the slow way. Each line is given with its end.
struct Held {
    encoding: Encoding,
    text: String,
}

impl Held {
    /// Every place a position can name, and its offset.
    fn places(&self) -> Vec<((usize, usize), usize)> {
        let (mut out, mut line, mut column) = (Vec::new(), 0, 0);
        let mut before = ' ';
        for (i, c) in self.text.char_indices() {
            if !(before == '\r' && c == '\n') {
                out.push(((line, column), i));
            }
            let ends = c == '\n' || (c == '\r' && !self.text[i..].starts_with("\r\n"));
            (line, column) = match self.encoding {
                _ if ends => (line + 1, 0),
                Encoding::Utf8 => (line, column + c.len_utf8()),
                Encoding::Utf16 => (line, column + c.len_utf16()),
            };
            before = c;
        }
        out.push(((line, column), self.text.len()));
        out
    }

    fn random_change(&mut self, rng: &mut Rng) -> String {
        const MORE: &[&str] = &["\r\n", "e\u{301}", "👩‍🚀", "fn g() {}\r\n", "\u{2028}", "// é\n", "}\n", "{\n"];
        if rng.chance(3) {
            self.text = damaged(rng.next(), rng);
            return format!(r#"{{"text":{}}}"#, Json::from(self.text.as_str()));
        }
        let places = self.places();
        let a = rng.below(places.len());
        let b = (a + if rng.chance(60) { 0 } else { rng.below(12) }).min(places.len() - 1);
        let ((start, from), (end, to)) = (places[a], places[b]);
        let text: String = (0..rng.below(3)).map(|_| if rng.chance(50) { rng.pick(PIECES) } else { rng.pick(MORE) }).collect();
        self.text.replace_range(from..to, &text);
        change(start, end, &text)
    }

    /// Makes the edits of an answer to a request to format.
    fn edit(&mut self, edits: &Json) {
        let places: BTreeMap<_, _> = self.places().into_iter().collect();
        let place = |e: &Json, which: &str| {
            let at = e.get("range").unwrap().get(which).unwrap();
            let n = |name: &str| at.get(name).unwrap().to_string().parse::<usize>().unwrap();
            // A place the client doesn't know would fail here.
            places[&(n("line"), n("character"))]
        };
        for e in edits.as_array().unwrap().iter().rev() {
            self.text.replace_range(place(e, "start")..place(e, "end"), e.get("newText").unwrap().as_str().unwrap());
        }
    }
}

#[test]
fn model_after_random_edits_the_server_is_as_one_that_starts_fresh() {
    let (mut formatted, mut wrong) = (0, 0);
    for seed in 0..120 {
        let mut rng = Rng(seed);
        let encoding = if seed % 2 == 0 { Encoding::Utf8 } else { Encoding::Utf16 };
        let mut held = Held { encoding, text: program(seed, false) };
        let mut client = Client::new(encoding);
        client.open(URI, &held.text);
        for version in 2..40 {
            let changes: Vec<String> = (0..=rng.below(3)).map(|_| held.random_change(&mut rng)).collect();
            client.change(URI, version, &changes);
            if rng.chance(30) {
                // More edits before anything is checked.
                continue;
            }
            let mut fresh = Client::new(encoding);
            fresh.open(URI, &held.text);
            fresh.settle();
            client.settle();
            assert_eq!(client.diagnostics[URI].1, fresh.diagnostics[URI].1, "seed {seed}: {:?}", held.text);
            assert_eq!(client.diagnostics[URI].0, Some(version.to_string()));
            wrong += usize::from(client.diagnostics[URI].1 != Json::Array(Vec::new()));
            // The edits are right only if the server has the client's text.
            let edits = client.format(URI).unwrap();
            assert_eq!(edits, fresh.format(URI).unwrap());
            if let Ok(expected) = crate::fmt::format(&held.text) {
                held.edit(&edits);
                assert_eq!(held.text, expected, "seed {seed}");
                client.change(URI, version, &[format!(r#"{{"text":{}}}"#, Json::from(held.text.as_str()))]);
                formatted += 1;
            } else {
                assert_eq!(edits, Json::Null);
            }
            // Not through an answer, which would hide a difference both servers make.
            assert_eq!(client.server.text(URI), Some(held.text.as_str()), "seed {seed}");
        }
        assert_eq!(client.log, Vec::<String>::new());
    }
    assert!(formatted > 50 && wrong > 1000, "{formatted} {wrong}");
}

#[test]
fn random_messages_never_panic() {
    const METHODS: &[&str] = &[
        "initialize",
        "initialized",
        "shutdown",
        "textDocument/didOpen",
        "textDocument/didChange",
        "textDocument/didClose",
        "textDocument/formatting",
        "workspace/didChangeWatchedFiles",
        "workspace/didChangeWorkspaceFolders",
        "$/cancelRequest",
    ];
    let words = ["textDocument", "uri", URI, "file:///nowhere/a.rok", "text", "version", "contentChanges", "range", "start", "end"];
    let words = [&words[..], &["line", "character", "changes", "event", "added", "removed", "capabilities", "rootUri", "id"]].concat();
    let mut rng = Rng(0x0BAD_3E55);
    for _ in 0..300 {
        let mut c = if rng.chance(80) { Client::new(Encoding::Utf16) } else { Client::silent() };
        for _ in 0..30 {
            let params = crate::cli::json::tests::random(&mut rng, &words, 5);
            let id = if rng.chance(50) { r#""id":1,"# } else { "" };
            let method = rng.pick(METHODS);
            c.server.handle(wire::parse(format!(r#"{{"jsonrpc":"2.0",{id}"method":"{method}","params":{params}}}"#).as_bytes()));
            c.server.work();
            c.server.out.clear();
        }
    }
}
