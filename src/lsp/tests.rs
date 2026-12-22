//! Scripted sessions, and random ones compared with a server that starts fresh, both without threads.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};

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
        Client::with(encoding, &initialize(encoding))
    }

    /// One that shows places that explain, and takes quick fixes.
    fn able(encoding: Encoding) -> Client {
        let can = r#""relatedInformation":true},"codeAction":{"codeActionLiteralSupport":{}},"x":{"#;
        Client::with(encoding, &initialize(encoding).replace(r#""versionSupport":true"#, &format!(r#""versionSupport":true,{can}"#)))
    }

    fn with(encoding: Encoding, params: &str) -> Client {
        let mut client = Client::silent();
        let result = client.ask("initialize", params).unwrap();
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
            assert!(self.server.work(&|| true));
            assert_eq!(self.receive(), []);
        }
    }

    /// Does one piece of work, in which a check may look at `count` definitions. Whether it wasn't stopped.
    fn work_for(&mut self, count: usize) -> bool {
        let left = AtomicUsize::new(count);
        let done = self.server.work(&|| left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok());
        assert_eq!(self.receive(), []);
        done
    }

    /// The quick fixes between two places, given what the client was told.
    fn actions(&mut self, uri: &str, range: &str) -> Json {
        let told = self.diagnostics.get(uri).map_or(Json::Array(Vec::new()), |d| d.1.clone());
        let params = format!(r#"{{"textDocument":{{"uri":"{uri}"}},"range":{range},"context":{{"diagnostics":{told}}}}}"#);
        self.ask("textDocument/codeAction", &params).unwrap()
    }

    /// Every diagnostic there is now, without waiting for more.
    fn told_so_far(&self) -> String {
        self.diagnostics.values().map(|d| d.1.to_string()).collect()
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
    // One syntax error each, more than the tree keeps; and one of a name.
    for wrong in ["é", "x;"] {
        let mut text = String::new();
        for i in 0..MAX_DIAGNOSTICS + 7 {
            text.push_str(&format!("fn f{i}() {{ {wrong} }}\n"));
        }
        let mut c = Client::new(Encoding::Utf8);
        c.open(URI, &text);
        c.settle();
        let told = c.diagnostics[URI].1.as_array().unwrap();
        let last = told.last().unwrap();
        assert_eq!((told.len(), last.get("code")), (1001, None));
        assert_eq!(last.get("message").unwrap().as_str(), Some("9007 more not shown"));
    }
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
    let typed = "fn f() {   }";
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
                // More edits before anything is checked, or all of it.
                if rng.chance(50) {
                    client.work_for(rng.below(4));
                }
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
        client.log.retain(|line| !line.contains("isn't built yet"));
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
        "textDocument/codeAction",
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
            c.server.work(&|| true);
            c.server.out.clear();
        }
    }
}

/// A program with an error of each kind that is told in its own way: a place that explains, a name that is close, a fix.
const WRONG: &str = "fn g(x: u64) {}\nfn f() {\n    let count = 0;\n    g(count);\n    cuont;\n}\n";

#[test]
fn all_that_check_says_is_told_with_what_explains_it() {
    let error = |range: String, message: &str, code: &str, more: &str| {
        format!(r#"{{"range":{range},"severity":1,"source":"rok","message":{},"code":"{code}"{more}}}"#, Json::from(message))
    };
    let mut c = Client::able(Encoding::Utf16);
    c.open(URI, &format!("{WRONG}fn g() {{}}\n"));
    let told = c.told(URI);
    let first = format!(
        r#","relatedInformation":[{{"location":{{"uri":"{URI}","range":{}}},"message":"the first is here"}}]"#,
        range((0, 3), (0, 4))
    );
    assert!(told.contains(&error(range((6, 3), (6, 4)), "a function named `g` is defined already", "R0103", &first)), "{told}");
    assert!(told.contains(&error(range((4, 4), (4, 9)), "unknown name `cuont`: did you mean `count`?", "R0101", "")), "{told}");
    // A client that can't show such places has them in the message.
    let mut c = Client::new(Encoding::Utf16);
    c.open(URI, &format!("{WRONG}fn g() {{}}\n"));
    let told = c.told(URI);
    let message = "a function named `g` is defined already\nuntitled.rok:1: note: the first is here";
    assert!(told.contains(&error(range((6, 3), (6, 4)), message, "R0103", "")), "{told}");
}

#[test]
fn what_is_not_built_leaves_only_the_syntax_and_the_log_says_so_once() {
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, "fn f() { x; }\nenum E { A }\n");
    let told = c.told(URI);
    assert!(told.contains("R0060") && !told.contains("R0101"), "{told}");
    c.change(URI, 2, &[change((0, 0), (0, 0), " ")]);
    c.settle();
    assert_eq!(c.log, ["a file of its own: names and types were not checked: a part of the program isn't built yet"]);
    c.change(URI, 3, &[change((1, 0), (2, 0), "")]);
    assert!(c.told(URI).contains("R0101"));
}

#[test]
fn a_quick_fix_is_preferred_only_if_rok_fix_makes_it() {
    // The text, where the cursor is, and each fix there: its title, whether it is preferred, and what it gives.
    type Case<'a> = (&'a str, (usize, usize), &'a [(&'a str, bool, &'a str)]);
    let cases: &[Case<'_>] = &[
        (
            "fn g(_: u64) {}\nfn f() { let a = 0; g(a); }\n",
            (1, 23),
            &[("write `0u64`", true, "fn g(_: u64) {}\nfn f() { let a = 0u64; g(a); }\n")],
        ),
        // It may have been meant to go below zero.
        (
            "fn g(_: u64) {}\nfn f() { let mut a = 0; g(a); a -= 1; }\n",
            (1, 27),
            &[("write `0u64`", false, "fn g(_: u64) {}\nfn f() { let mut a = 0u64; g(a); a -= 1; }\n")],
        ),
        // The lines go with what was on them, as `rok fix` does it.
        ("fn f() {\n    let a = 1;\n    print_i64(2);\n}\n", (1, 8), &[("remove `a`", true, "fn f() {\n    print_i64(2);\n}\n")]),
        ("fn f(n: i64) {}\n", (0, 6), &[("name it `_n`", false, "fn f(_n: i64) {}\n")]),
        ("fn f() {\n    let a = /* why */ 1;\n}\n", (1, 8), &[("remove `a`", false, "fn f() {\n}\n")]),
        // Of a file with a syntax error `rok fix` changes nothing.
        ("fn f() {\n    let a = 1;\n}\nfn g( {}\n", (1, 8), &[("remove `a`", false, "fn f() {\n}\nfn g( {}\n")]),
        ("fn f() {\n    let a = 1;\n}\n", (0, 0), &[]),
        // Not every name is known.
        ("fn f() {\n    let a = 1;\n}\nenum E { A }\n", (1, 8), &[]),
    ];
    for &(text, at, expected) in cases {
        for checked in [true, false] {
            let mut c = Client::able(Encoding::Utf16);
            c.open(URI, text);
            if checked {
                c.settle();
            }
            let told = c.told_so_far();
            let actions = c.actions(URI, &range(at, at));
            let actions = actions.as_array().unwrap();
            assert_eq!(actions.len(), expected.len(), "{text}");
            for (action, &(title, preferred, fixed)) in actions.iter().zip(expected) {
                assert_eq!(action.get("title").unwrap().as_str(), Some(title));
                assert_eq!(action.get("kind").unwrap().as_str(), Some("quickfix"));
                assert_eq!(action.get("isPreferred").is_some(), preferred && checked, "{text}");
                // It goes with the diagnostic the client has.
                let of = action.get("diagnostics").map(|d| d.as_array().unwrap()[0].clone());
                assert!(of.is_some() == checked && of.iter().all(|d| told.contains(&d.to_string())), "{action}");
                let mut held = Held { encoding: Encoding::Utf16, text: text.into() };
                held.edit(action.get("edit").unwrap().get("changes").unwrap().get(URI).unwrap());
                assert_eq!(held.text, fixed);
            }
            // It only looked: nothing changed, and nothing is told again.
            c.settle();
            c.published = 0;
            assert_eq!(c.server.text(URI), Some(text));
            c.actions(URI, &range(at, at));
            c.settle();
            assert_eq!(c.published, 0);
        }
    }
    // Only what the client asks for and takes.
    let mut c = Client::able(Encoding::Utf8);
    c.open(URI, cases[0].0);
    c.settle();
    let ask = |only: &str| {
        let place = range((1, 23), (1, 23));
        format!(r#"{{"textDocument":{{"uri":"{URI}"}},"range":{place},"context":{{"diagnostics":[],"only":{only}}}}}"#)
    };
    for (only, count) in [(r#"["quickfix"]"#, 1), (r#"[""]"#, 1), (r#"["refactor","source"]"#, 0), ("[]", 0)] {
        assert_eq!(c.ask("textDocument/codeAction", &ask(only)).unwrap().as_array().unwrap().len(), count, "{only}");
    }
    assert_eq!(c.ask("textDocument/codeAction", &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#)), Err("-32602".into()));
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, cases[0].0);
    assert_eq!(c.ask("textDocument/codeAction", &ask("null")).unwrap().to_string(), "[]");
}

/// An edit that comes while a program is checked: nothing is told of the text before it, and a request is answered.
#[test]
fn a_stopped_check_says_nothing_and_goes_on_later() {
    let text = (0..50).map(|i| format!("fn f{i}() {{ x{i}; }}\n")).collect::<Vec<_>>().concat();
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, &text);
    assert!(!c.work_for(3), "it had 50 to look at");
    assert_eq!((c.published, c.server.is_busy()), (0, true));
    assert_eq!(c.format(URI).unwrap().as_array().map(<[Json]>::is_empty), Some(false));
    assert!(!c.work_for(3));
    c.change(URI, 2, &[change((0, 0), (49, 0), "")]);
    assert!(c.work_for(100));
    let (version, told) = &c.diagnostics[URI];
    assert_eq!((version.as_deref(), told.as_array().unwrap().len(), c.published), (Some("2"), 1, 1));
}

/// The name that an unknown one is close to is looked for again once names have changed.
#[test]
fn a_close_name_is_one_there_is_now() {
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, "fn count() {}\nfn f() { cuont(); }\n");
    assert!(c.told(URI).contains("`cuont`: did you mean `count`?"));
    c.change(URI, 2, &[change((0, 3), (0, 8), "total")]);
    assert!(c.told(URI).contains("unknown function `cuont`\""), "{}", c.told(URI));
}

/// Each takes a look at every name there is, so only the first ones get it, but those wherever they are used.
#[test]
fn twenty_unknown_names_of_a_file_get_a_hint() {
    let calls = |i| (10..35).map(|n| format!("fn user{i}_{n}() {{ cuont_{n}(); }}\n")).collect::<Vec<_>>().concat();
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, &format!("{}{}{}", (10..35).map(|n| format!("fn count_{n}() {{}}\n")).collect::<Vec<_>>().concat(), calls(1), calls(2)));
    let told = c.told(URI);
    assert_eq!((told.matches("unknown function").count(), told.matches("did you mean").count()), (50, 40));
    assert!(told.contains("`cuont_29`: did you mean `count_29`?") && !told.contains("did you mean `count_30`?"), "{told}");
}

/// The closest variable is another at each use of `abcdz`. It is one name all the same.
#[test]
fn a_name_counts_once_for_hints_whatever_variables_are_near() {
    let uses = ('a'..='x').map(|v| format!("fn v{v}() {{ let abcd{v} = 1; print_i64(abcd{v}); abcdz; }}\n")).collect::<Vec<_>>().concat();
    let mut c = Client::new(Encoding::Utf8);
    c.open(URI, &format!("fn count_a() {{}}\n{uses}fn last() {{ cuont_a(); }}\n"));
    let told = c.told(URI);
    for v in 'a'..='x' {
        assert!(told.contains(&format!("`abcdz`: did you mean `abcd{v}`?")), "{v}: {told}");
    }
    assert!(told.contains("`cuont_a`: did you mean `count_a`?"), "{told}");
}

/// Trying fixes takes them back, so the next request, with no check between, gets the same answer.
#[test]
fn quick_fixes_asked_for_twice_are_the_same() {
    let mut c = Client::able(Encoding::Utf8);
    c.open(URI, "fn g(_: u64) {}\nfn f() { let a = 0; g(a); }\nfn h() { x; }\n");
    let told = c.told(URI);
    let at = range((1, 23), (1, 23));
    let first = c.actions(URI, &at);
    assert!(first.to_string().contains(r#""isPreferred":true"#), "{first}");
    for _ in 0..4 {
        assert_eq!(c.actions(URI, &at), first);
    }
    assert!(!c.server.is_busy(), "there is nothing to check again");
    // What is found from here on is of the text as it is.
    c.change(URI, 1, &[change((3, 0), (3, 0), "\n")]);
    assert_eq!(c.told(URI), told);
}

/// Names that were typed and are gone: the database starts anew before it holds many more than the program has.
#[test]
fn memory_does_not_grow_with_every_name_ever_typed() {
    let mut c = Client::new(Encoding::Utf8);
    c.server.spare_rows(20);
    c.open(URI, "fn f() { g(); }\n");
    c.settle();
    let mut most = 0;
    for i in 0..500 {
        c.change(URI, i + 2, &[format!(r#"{{"text":"fn f{i}() {{ g{i}(); }}\\n"}}"#)]);
        most = most.max(c.server.rows());
        assert!(c.told(URI).contains(&format!("unknown function `g{i}`")), "{}", c.told(URI));
    }
    assert!(most < 60, "{most} rows");
    // The new one is checked at once, so that the next edit doesn't wait for all of it.
    let (mut version, mut renewed) = (502, false);
    while !renewed {
        c.change(URI, version, &[format!(r#"{{"text":"fn f{version}() {{}}\\n"}}"#)]);
        while c.server.is_busy() && !renewed {
            let before = c.server.rows();
            assert!(c.server.work(&|| true));
            assert_eq!(c.receive(), []);
            renewed = c.server.rows() < before;
        }
        version += 1;
    }
    assert!(c.server.is_busy());
}
