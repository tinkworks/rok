//! The language server over pipes, with files on disk, and against the built binary.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::JoinHandle;

use rok::cli::json::{Json, parse};
use rok::lsp::{End, run};

/// A client of a server on a thread.
struct Client {
    input: Option<PipeWriter>,
    output: BufReader<PipeReader>,
    server: JoinHandle<io::Result<End>>,
    last_id: usize,
    /// The diagnostics last told for each URI, as JSON, and the version they are about.
    diagnostics: BTreeMap<String, (Option<String>, String)>,
    log: Vec<String>,
    watched: bool,
}

fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

impl Client {
    fn new(folders: &[&Path], utf8: bool) -> Client {
        let (theirs, input) = io::pipe().unwrap();
        let (output, out) = io::pipe().unwrap();
        let mut client = Client {
            input: Some(input),
            output: BufReader::new(output),
            server: std::thread::spawn(move || run(theirs, out)),
            last_id: 0,
            diagnostics: BTreeMap::new(),
            log: Vec::new(),
            watched: false,
        };
        let folders: Vec<String> = folders.iter().map(|f| format!(r#"{{"uri":"{}","name":"w"}}"#, uri(f))).collect();
        let encodings = if utf8 { r#"["utf-8"]"# } else { "[]" };
        client.ask(
            "initialize",
            &format!(
                r#"{{"workspaceFolders":[{}],"capabilities":{{"general":{{"positionEncodings":{encodings}}},
                "workspace":{{"didChangeWatchedFiles":{{"dynamicRegistration":true}}}},
                "textDocument":{{"publishDiagnostics":{{"versionSupport":true}}}}}}}}"#,
                folders.join(",")
            ),
        );
        client.tell("initialized", "{}");
        client
    }

    fn send(&mut self, body: &str) {
        self.input.as_mut().unwrap().write_all(frame(body).as_bytes()).unwrap();
    }

    fn tell(&mut self, method: &str, params: &str) {
        self.send(&format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#));
    }

    /// Reads one message: an answer is returned, the rest is kept.
    fn receive(&mut self) -> Option<Json> {
        let mut header = String::new();
        self.output.read_line(&mut header).unwrap();
        let length = header.trim().strip_prefix("Content-Length: ").unwrap().parse().unwrap();
        self.output.read_line(&mut header).unwrap();
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        let message = parse(std::str::from_utf8(&body).unwrap()).unwrap();
        let params = message.get("params");
        match message.get("method").and_then(Json::as_str) {
            None => return Some(message),
            Some("textDocument/publishDiagnostics") => {
                let params = params.unwrap();
                let uri = params.get("uri").unwrap().as_str().unwrap().to_string();
                let version = params.get("version").map(Json::to_string);
                self.diagnostics.insert(uri, (version, params.get("diagnostics").unwrap().to_string()));
            }
            Some("window/logMessage") => self.log.push(params.unwrap().to_string()),
            Some("client/registerCapability") => {
                self.watched = true;
                let id = message.get("id").unwrap();
                self.send(&format!(r#"{{"jsonrpc":"2.0","id":{id},"result":null}}"#));
            }
            Some(other) => panic!("{other}"),
        }
        None
    }

    fn ask(&mut self, method: &str, params: &str) -> Json {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#));
        loop {
            if let Some(answer) = self.receive() {
                assert_eq!(answer.get("id").unwrap().to_string(), id.to_string());
                return answer;
            }
        }
    }

    /// Waits until the server has nothing left to say, in a workspace of fewer than 20 folders. It tells what
    /// changed, and reads one folder, each time it has handled what had come. So one round for each is enough.
    fn settle(&mut self) {
        for _ in 0..22 {
            self.ask("rok/none", "{}");
        }
    }

    fn open(&mut self, uri: &str, text: &str) {
        let text = Json::from(text);
        self.tell("textDocument/didOpen", &format!(r#"{{"textDocument":{{"uri":"{uri}","version":1,"text":{text}}}}}"#));
    }

    /// The files with problems.
    fn wrong(&self) -> BTreeMap<String, String> {
        self.diagnostics.iter().filter(|(_, (_, d))| d != "[]").map(|(uri, (_, d))| (uri.clone(), d.clone())).collect()
    }

    /// Closes the client's end and returns how the session ended.
    fn leave(mut self) -> io::Result<End> {
        self.input = None;
        io::copy(&mut self.output, &mut io::sink()).unwrap();
        self.server.join().unwrap()
    }
}

/// A URI for a path that has only letters, digits and `-._/`.
fn uri(path: &Path) -> String {
    format!("file://{}", path.to_str().unwrap())
}

fn dir(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        write(&dir.join(path), text);
    }
    dir
}

fn write(path: &Path, text: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

const WRONG: &[&str] = &[
    "fn f( {\n",
    "fn f() { let x = ; }\r\nstruct S { é: i64 }\r\n",
    "fn f() {\n\t\"😀\" e\u{301} + \u{202E};\n}\n",
    "/* a 👩‍🚀 */ fn f() { g(1, }\n/* open",
    "x\n\n\n😀😀 }\nfn",
    "fn f() {\n    print(\"abc);\n    let y = 1 2 3 4;\n}\nstruct { }\nfn g() -> { }\n",
];

/// A protocol position in the compiler's terms, as its JSON says it, after `mark` bytes that are no column.
fn compilers(text: &str, at: &Json, utf8: bool, mark: usize) -> String {
    let n = |name: &str| at.get(name).unwrap().to_string().parse::<usize>().unwrap();
    // None of the texts has a `\r` alone, so the lines are the same.
    let line = text.split('\n').nth(n("line")).unwrap();
    let (mut units, mut chars, mut bytes) = (0, 0, 0);
    for c in line.chars() {
        if units == n("character") {
            break;
        }
        units += if utf8 { c.len_utf8() } else { c.len_utf16() };
        chars += 1;
        bytes += c.len_utf8();
    }
    assert_eq!(units, n("character"), "a column in the middle of a character");
    let before: usize = text.split_inclusive('\n').take(n("line")).map(str::len).sum();
    format!(r#"{{"offset":{},"line":{},"column":{}}}"#, mark + before + bytes, n("line") + 1, chars + 1)
}

/// The syntax errors that `rok check` finds in a file, each as its code, place and message. The server doesn't show
/// what else `rok check` finds yet.
fn checked(path: &Path) -> Vec<[String; 4]> {
    let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(["check", "--json", "--all-errors"]).arg(path).output().unwrap();
    let answer = parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert_eq!(answer.get("omitted").unwrap().to_string(), "0");
    let mut found = Vec::new();
    for d in answer.get("diagnostics").unwrap().as_array().unwrap() {
        let code = d.get("code").and_then(Json::as_str).unwrap_or_default();
        if code >= "R0100" {
            continue;
        }
        // The server has no way to show these yet: a syntax error that gets one needs it.
        assert_eq!((d.get("fix"), d.get("related").unwrap().to_string().as_str()), (None, "[]"));
        let place = |end: &str| d.get("place").unwrap().get(end).unwrap().to_string();
        found.push([code.into(), place("start"), place("end"), d.get("message").unwrap().as_str().unwrap().into()]);
    }
    found
}

/// The same of what the server told. `text` is as the client has it.
fn told(client: &Client, path: &Path, text: &str, utf8: bool, mark: usize) -> Vec<[String; 4]> {
    let told = parse(&client.diagnostics[&uri(path)].1).unwrap();
    let error = |d: &Json| {
        let place = |end: &str| compilers(text, d.get("range").unwrap().get(end).unwrap(), utf8, mark);
        let said = |field: &str| d.get(field).unwrap().as_str().unwrap().to_string();
        [said("code"), place("start"), place("end"), said("message")]
    };
    told.as_array().unwrap().iter().map(error).collect()
}

#[test]
fn diagnostics_are_the_compilers_byte_for_byte() {
    let dir = dir("lsp-same", &[]);
    for (i, text) in WRONG.iter().enumerate() {
        for mark in ["", "\u{FEFF}"] {
            let path = dir.join(format!("{i}.rok"));
            fs::write(&path, format!("{mark}{text}")).unwrap();
            let expected = checked(&path);
            assert!(!expected.is_empty(), "{text}");
            for utf8 in [true, false] {
                // Once as it is on disk, once open in the editor, which takes a byte-order mark away.
                for open in [false, true] {
                    let mut client = Client::new(&[&dir], utf8);
                    if open {
                        client.open(&uri(&path), text);
                    }
                    client.settle();
                    assert_eq!(told(&client, &path, text, utf8, mark.len()), expected, "{text}");
                    assert_eq!(client.leave().unwrap(), End::Gone);
                }
            }
        }
    }
}

#[test]
fn a_file_that_is_not_utf_8_has_its_error_where_the_compiler_says() {
    let before = "fn f() {}\n/* 😀é";
    for mark in ["", "\u{FEFF}"] {
        let dir = dir("lsp-not-utf8", &[("a.rok", &[mark.as_bytes(), before.as_bytes(), b"\xE9 */\n"].concat())]);
        let path = dir.join("a.rok");
        let expected = checked(&path);
        for utf8 in [true, false] {
            let mut client = Client::new(&[&dir], utf8);
            client.settle();
            let told = told(&client, &path, before, utf8, mark.len());
            assert_eq!((told.len(), expected.len()), (1, 1));
            // All but the end: what is there is no character, so the server's range is empty.
            for part in [0, 1, 3] {
                assert_eq!(told[0][part], expected[0][part]);
            }
            assert_eq!(client.leave().unwrap(), End::Gone);
        }
    }
}

#[test]
fn files_that_are_not_open_are_those_on_disk() {
    let bad = b"fn f( {\n";
    let good = b"fn f() {}\n";
    let d = dir(
        "lsp-disk",
        &[("a.rok", bad), ("sub/deep/b.rok", bad), ("ok.rok", good), (".hidden/c.rok", bad), ("d.txt", bad), ("latin.rok", b"\xE9")],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(d.join("a.rok"), d.join("link.rok")).unwrap();
    let at = |name: &str| uri(&d.join(name));
    let mut c = Client::new(&[&d], true);
    c.settle();
    assert!(c.watched);
    assert_eq!(c.wrong().into_keys().collect::<Vec<_>>(), [at("a.rok"), at("latin.rok"), at("sub/deep/b.rok")]);
    assert!(c.diagnostics[&at("latin.rok")].1.contains(r#""message":"not UTF-8 text""#));
    assert_eq!(c.diagnostics.len(), 3, "nothing is said about files without problems");

    // What the editor has counts, not the disk; and the disk again once it is closed.
    c.open(&at("a.rok"), "fn f() {}\n");
    c.settle();
    assert_eq!(c.diagnostics[&at("a.rok")], (Some("1".into()), "[]".into()));
    let changed = |name: &str| format!(r#"{{"changes":[{{"uri":"{}","type":2}}]}}"#, at(name));
    c.tell("workspace/didChangeWatchedFiles", &changed("a.rok"));
    c.settle();
    assert!(!c.wrong().contains_key(&at("a.rok")));
    c.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{}"}}}}"#, at("a.rok")));
    c.settle();
    assert!(c.wrong().contains_key(&at("a.rok")));

    // Changed, deleted, made, and some that are none of the workspace's.
    fs::write(d.join("a.rok"), good).unwrap();
    fs::remove_file(d.join("sub/deep/b.rok")).unwrap();
    fs::write(d.join("latin.rok"), good).unwrap();
    write(&d.join("new/e.rok"), bad);
    for name in ["a.rok", "sub/deep/b.rok", "latin.rok", "new/e.rok", ".hidden/c.rok", "d.txt", "link.rok"] {
        c.tell("workspace/didChangeWatchedFiles", &changed(name));
    }
    c.settle();
    assert_eq!(c.wrong().into_keys().collect::<Vec<_>>(), [at("new/e.rok")]);

    // A symlink in place of a file is no file of the workspace.
    #[cfg(unix)]
    {
        fs::rename(d.join("new/e.rok"), d.join("e.txt")).unwrap();
        std::os::unix::fs::symlink(d.join("e.txt"), d.join("new/e.rok")).unwrap();
        c.tell("workspace/didChangeWatchedFiles", &changed("new/e.rok"));
        c.settle();
        assert_eq!(c.wrong(), BTreeMap::new());
        fs::rename(d.join("e.txt"), d.join("new/e.rok")).unwrap();
        c.tell("workspace/didChangeWatchedFiles", &changed("new/e.rok"));
    }

    // A file the compiler wouldn't find is still checked while it is open.
    c.open(&at(".hidden/c.rok"), "fn f( {\n");
    c.settle();
    c.tell("workspace/didChangeWatchedFiles", &changed(".hidden/c.rok"));
    c.settle();
    assert!(c.wrong().contains_key(&at(".hidden/c.rok")));
    c.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{}"}}}}"#, at(".hidden/c.rok")));
    let folder = |field: &str| format!(r#"{{"event":{{"{field}":[{{"uri":"{}","name":"w"}}]}}}}"#, uri(&d));
    c.settle();
    assert_eq!(c.wrong().into_keys().collect::<Vec<_>>(), [at("new/e.rok")]);
    c.tell("workspace/didChangeWorkspaceFolders", &folder("removed"));
    c.settle();
    assert_eq!(c.wrong(), BTreeMap::new());
    c.tell("workspace/didChangeWorkspaceFolders", &folder("added"));
    c.settle();
    assert_eq!(c.wrong().into_keys().collect::<Vec<_>>(), [at("new/e.rok")]);
    assert_eq!(c.log, Vec::<String>::new());
    assert_eq!(c.leave().unwrap(), End::Gone);
}

/// Found by the model below: the disk's text was checked and shown for the document still open, and what was
/// wrong with the closed one stayed.
#[test]
fn regression_a_file_open_under_two_uris_stays_open_when_one_is_closed() {
    let d = dir("lsp-two", &[("a.rok", b"fn f( {\n")]);
    let (one, two) = (uri(&d.join("%61.rok")), uri(&d.join("a.rok")));
    let mut c = Client::new(&[&d], true);
    c.open(&one, "fn f( {\n");
    c.open(&two, "fn f() {}\n");
    c.settle();
    assert_eq!(c.wrong().into_keys().collect::<Vec<_>>(), [one.as_str()]);
    c.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{one}"}}}}"#));
    c.settle();
    assert_eq!(c.wrong(), BTreeMap::new());
    c.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{two}"}}}}"#));
    c.settle();
    assert_eq!(c.wrong().into_keys().collect::<Vec<_>>(), [two]);
    assert_eq!(c.leave().unwrap(), End::Gone);
}

/// `SplitMix64`, as in src/testgen.rs.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((z ^ (z >> 31)) % u64::try_from(n).unwrap()).unwrap()
    }
}

/// Opens, edits, closes, writes and deletes files at random, some under two names. In the end every file's
/// problems are those a new server finds with the same documents open.
#[test]
fn model_a_workspace_is_as_a_server_that_starts_fresh_sees_it() {
    const NAMES: &[&str] = &["a.rok", "sub/a.rok", "sub/%61.rok", "b.rok", ".x/a.rok"];
    const TEXTS: &[&str] = &["fn f() {}\n", "fn f( {\n", "fn g() { 1 2 }\r\n", "struct S { x }\n", "", "😀"];
    for seed in 0..std::env::var("ROK_LSP_CASES").map_or(40, |n| n.parse().unwrap()) {
        let mut rng = Rng(seed);
        let d = dir(&format!("lsp-model-{seed}"), &[("a.rok", TEXTS[1].as_bytes()), ("sub/a.rok", TEXTS[2].as_bytes())]);
        let mut client = Client::new(&[&d], seed % 2 == 0);
        let mut open: BTreeMap<&str, &str> = BTreeMap::new();
        for _ in 0..60 {
            let name = NAMES[rng.below(NAMES.len())];
            let text = TEXTS[rng.below(TEXTS.len())];
            let (path, uri) = (d.join(name.replace("%61", "a")), uri(&d.join(name)));
            let json = Json::from(text);
            match (rng.below(4), open.contains_key(name)) {
                (0 | 1, true) => {
                    open.insert(name, text);
                    client.tell(
                        "textDocument/didChange",
                        &format!(r#"{{"textDocument":{{"uri":"{uri}","version":1}},"contentChanges":[{{"text":{json}}}]}}"#),
                    );
                }
                (0, false) => {
                    open.insert(name, text);
                    client.open(&uri, text);
                }
                (2, true) => {
                    open.remove(name);
                    client.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{uri}"}}}}"#));
                }
                (which, _) => {
                    if which == 1 {
                        let _ = fs::remove_file(&path);
                    } else {
                        write(&path, text.as_bytes());
                    }
                    client.tell("workspace/didChangeWatchedFiles", &format!(r#"{{"changes":[{{"uri":"{uri}","type":2}}]}}"#));
                }
            }
            if rng.below(8) == 0 {
                client.settle();
            }
        }
        // Which of a file's two names has it, and which is on its own, depends on the order.
        if open.contains_key("sub/a.rok") && open.contains_key("sub/%61.rok") {
            open.remove("sub/%61.rok");
            client.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{}"}}}}"#, uri(&d.join("sub/%61.rok"))));
        }
        client.settle();
        let mut fresh = Client::new(&[&d], seed % 2 == 0);
        for (name, text) in &open {
            fresh.open(&uri(&d.join(name)), text);
        }
        fresh.settle();
        assert_eq!(client.wrong(), fresh.wrong(), "seed {seed}, open {open:?}");
        assert_eq!(client.log, Vec::<String>::new());
        assert_eq!(client.leave().unwrap(), End::Gone);
        assert_eq!(fresh.leave().unwrap(), End::Gone);
    }
}

#[test]
fn typing_faster_than_the_server_ends_with_the_last_text() {
    let mut c = Client::new(&[], true);
    let at = "untitled:a";
    c.open(at, "");
    let text = "fn f() { g(1, }\n".repeat(200);
    let count = text.chars().count();
    for (i, ch) in text.chars().enumerate() {
        let (line, column) = (i / 16, i % 16);
        let ch = Json::from(ch.to_string());
        c.tell(
            "textDocument/didChange",
            &format!(
                r#"{{"textDocument":{{"uri":"{at}","version":{i}}},"contentChanges":[{{"range":{{"start":{{"line":{line},"character":{column}}},"end":{{"line":{line},"character":{column}}}}},"text":{ch}}}]}}"#
            ),
        );
    }
    while c.diagnostics.get(at).and_then(|d| d.0.as_deref()) != Some(&(count - 1).to_string()) {
        assert_eq!(c.receive(), None);
    }
    let mut fresh = Client::new(&[], true);
    fresh.open(at, &text);
    fresh.settle();
    assert_eq!(c.diagnostics[at].1, fresh.diagnostics[at].1);
    assert_eq!(c.leave().unwrap(), End::Gone);
    assert_eq!(fresh.leave().unwrap(), End::Gone);
}

#[test]
fn a_session_ends_as_the_client_ends_it() {
    let run_on = |bodies: &[&str], cut: usize| {
        let input: String = bodies.iter().map(|b| frame(b)).collect();
        let mut out = Vec::new();
        run(io::Cursor::new(input[..input.len() - cut].to_string()), &mut out).map_err(|e| e.kind())
    };
    let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    let shutdown = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    assert_eq!(run_on(&[initialize, shutdown, exit], 0), Ok(End::Exit));
    assert_eq!(run_on(&[initialize, exit], 0), Ok(End::NoShutdown));
    assert_eq!(run_on(&[initialize, shutdown], 0), Ok(End::Gone));
    assert_eq!(run_on(&[], 0), Ok(End::Gone));
    // Killed in the middle of a message.
    assert_eq!(run_on(&[initialize, shutdown], 5), Ok(End::Gone));
    assert_eq!(run(io::Cursor::new("GET / HTTP/1.1\r\n\r\n"), io::sink()).unwrap_err().kind(), io::ErrorKind::InvalidData);

    // The client reads no more, but its other end stays open.
    let (theirs, mut input) = io::pipe().unwrap();
    let (output, out) = io::pipe().unwrap();
    drop(output);
    let server = std::thread::spawn(move || run(theirs, out));
    input.write_all(frame(initialize).as_bytes()).unwrap();
    assert_eq!(server.join().unwrap().unwrap(), End::Gone);
}
