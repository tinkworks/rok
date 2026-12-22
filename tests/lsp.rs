//! The language server over pipes, with files on disk, and against the built binary.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
                "textDocument":{{"publishDiagnostics":{{"versionSupport":true,"relatedInformation":true}}}}}}}}"#,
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
    /// changed, reads one folder or checks all, each time it has handled what had come. A check stops when the next request
    /// comes, but each time later, so a few rounds more are enough.
    fn settle(&mut self) {
        for _ in 0..50 {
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
    "fn f() -> u64 {\r\n    let é😀 = 1; let n = 1;\r\n    g(n)\r\n}\r\nfn g(n: &u64) { /* 😀 */ n += 1; }\r\nfn g() {}\r\n",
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

/// An error as both say it: its code, where it starts and ends, its message, and the same of the places that explain it.
type Said = Vec<[String; 5]>;

/// What `rok check` finds in a file or a folder, by file.
fn checked(path: &Path) -> BTreeMap<PathBuf, Said> {
    let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(["check", "--json", "--all-errors"]).arg(path).output().unwrap();
    let answer = parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert_eq!(answer.get("omitted").unwrap().to_string(), "0");
    let mut found: BTreeMap<PathBuf, Said> = BTreeMap::new();
    let text = |json: &Json, field: &str| json.get(field).and_then(Json::as_str).unwrap_or_default().to_string();
    let place = |d: &Json| {
        let place = d.get("place").unwrap();
        (PathBuf::from(text(place, "path")), ["start", "end"].map(|end| place.get(end).unwrap().to_string()))
    };
    for d in answer.get("diagnostics").unwrap().as_array().unwrap() {
        let (file, [start, end]) = place(d);
        let related = d.get("related").unwrap().as_array().unwrap().iter().map(|r| {
            let (file, [start, end]) = place(r);
            format!("{} {start} {end} {}\n", file.display(), text(r, "message"))
        });
        found.entry(file).or_default().push([text(d, "code"), start, end, text(d, "message"), related.collect()]);
    }
    found
}

/// The same of what the server told. `text` is a file's as the client has it, and `mark` the bytes of its byte-order mark on disk.
fn told(client: &Client, text: &dyn Fn(&Path) -> String, utf8: bool, mark: usize) -> BTreeMap<PathBuf, Said> {
    let path = |uri: &str| PathBuf::from(uri.strip_prefix("file://").unwrap().replace("%C3%A9", "é"));
    let place = |uri: &str, range: &Json| {
        let path = path(uri);
        let ends = ["start", "end"].map(|end| compilers(&text(&path), range.get(end).unwrap(), utf8, mark));
        (path, ends)
    };
    let mut found = BTreeMap::new();
    for (uri, diagnostics) in client.wrong() {
        let diagnostics = parse(&diagnostics).unwrap();
        let error = |d: &Json| {
            let said = |json: &Json, field: &str| json.get(field).unwrap().as_str().unwrap().to_string();
            let (_, [start, end]) = place(&uri, d.get("range").unwrap());
            let related = d.get("relatedInformation").and_then(Json::as_array).unwrap_or_default().iter().map(|r| {
                let location = r.get("location").unwrap();
                let (file, [start, end]) = place(&said(location, "uri"), location.get("range").unwrap());
                format!("{} {start} {end} {}\n", file.display(), said(r, "message"))
            });
            [said(d, "code"), start, end, said(d, "message"), related.collect()]
        };
        found.insert(path(&uri), diagnostics.as_array().unwrap().iter().map(error).collect());
    }
    found
}

#[test]
fn diagnostics_are_the_compilers_byte_for_byte() {
    for (i, text) in WRONG.iter().enumerate() {
        for mark in ["", "\u{FEFF}"] {
            let dir = dir(&format!("lsp-same-{i}"), &[]);
            let path = dir.join("a.rok");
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
                    assert_eq!(told(&client, &|_| (*text).into(), utf8, mark.len()), expected, "{text}");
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
            let told = &told(&client, &|_| before.into(), utf8, mark.len())[&path];
            let expected = &expected[&path];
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
    fs::write(d.join("a.rok"), b"fn a() {}\n").unwrap();
    fs::remove_file(d.join("sub/deep/b.rok")).unwrap();
    fs::write(d.join("latin.rok"), b"fn latin() {}\n").unwrap();
    write(&d.join("new/e.rok"), b"fn e( {\n");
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
    // For as long as one wasn't UTF-8.
    assert_eq!((c.log.len(), c.log[0].contains("not every file of the program can be read")), (1, true), "{:?}", c.log);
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

#[cfg(unix)]
fn link(to: &Path, at: &Path) {
    let _ = fs::remove_file(at);
    std::os::unix::fs::symlink(to, at).unwrap();
}

/// Two texts, of which one is wrong: the document's, as it was behind the link, and that of the file that takes the link's place.
#[cfg(unix)]
#[test]
fn a_symlink_that_becomes_a_file_while_it_is_open_is_a_file_of_the_folder() {
    const BAD: &str = "fn f() { x; }\n";
    const GOOD: &str = "fn f() {}\n";
    let outside = dir("lsp-link-outside", &[]);
    // Whether the client reports the change, whether the link is the folder above, and the texts.
    for (reported, above, [before, after]) in [
        (true, false, [BAD, GOOD]),
        (true, false, [GOOD, BAD]),
        (true, true, [BAD, GOOD]),
        (true, true, [GOOD, BAD]),
        (false, false, [BAD, GOOD]),
        (false, false, [GOOD, BAD]),
    ] {
        // Another file uses the name, so it has an error while `l.rok` isn't in the program.
        let d = dir("lsp-link", &[("user.rok", b"fn user() { f(); }\n")]);
        let (path, user) = (d.join("sub/l.rok"), uri(&d.join("user.rok")));
        write(&outside.join("l.rok"), before.as_bytes());
        if above {
            link(&outside, &d.join("sub"));
        } else {
            fs::create_dir(d.join("sub")).unwrap();
            link(&outside.join("l.rok"), &path);
        }
        let mut c = Client::new(&[&d], true);
        c.open(&uri(&path), before);
        c.settle();
        assert_eq!((c.wrong().contains_key(&uri(&path)), c.wrong().contains_key(&user)), (before == BAD, true));

        fs::remove_file(if above { d.join("sub") } else { path.clone() }).unwrap();
        write(&path, after.as_bytes());
        if reported {
            c.tell("workspace/didChangeWatchedFiles", &format!(r#"{{"changes":[{{"uri":"{}","type":2}}]}}"#, uri(&path)));
            c.settle();
            // As the editor has it, and in the program now.
            assert_eq!((c.wrong().contains_key(&uri(&path)), c.wrong().contains_key(&user)), (before == BAD, false));
        }
        c.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{}"}}}}"#, uri(&path)));
        c.settle();
        assert_eq!(told(&c, &|p| fs::read_to_string(p).unwrap(), true, 0), checked(&d), "{reported} {above} {before}");
        assert_eq!(c.leave().unwrap(), End::Gone);
    }
}

/// The other way round: what it defines isn't there for the other files, as `rok check` says.
#[cfg(unix)]
#[test]
fn a_file_that_becomes_a_symlink_while_it_is_open_leaves_the_folder() {
    let d = dir("lsp-unlink", &[("a.rok", b"fn f() {}\n"), ("user.rok", b"fn user() { f(); }\n"), ("elsewhere.txt", b"fn f() {}\n")]);
    let a = uri(&d.join("a.rok"));
    let mut c = Client::new(&[&d], true);
    c.open(&a, "fn f() {}\n");
    c.settle();
    assert_eq!(c.wrong(), BTreeMap::new());
    link(&d.join("elsewhere.txt"), &d.join("a.rok"));
    c.tell("workspace/didChangeWatchedFiles", &format!(r#"{{"changes":[{{"uri":"{a}","type":2}}]}}"#));
    c.settle();
    let expected = checked(&d);
    assert_eq!(expected.len(), 1);
    assert_eq!(told(&c, &|p| fs::read_to_string(p).unwrap(), true, 0), expected);
    // The link goes, so the document is one that may be saved there.
    fs::remove_file(d.join("a.rok")).unwrap();
    c.tell("workspace/didChangeWatchedFiles", &format!(r#"{{"changes":[{{"uri":"{a}","type":3}}]}}"#));
    c.settle();
    assert_eq!(c.wrong(), BTreeMap::new());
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

/// Opens, edits, closes, writes and deletes files at random, some under two names, and puts symlinks in their place and in that of
/// a folder. In the end every file's
/// problems are those a new server finds with the same documents open.
#[test]
fn model_a_workspace_is_as_a_server_that_starts_fresh_sees_it() {
    const NAMES: &[&str] = &["a.rok", "sub/a.rok", "sub/%61.rok", "b.rok", ".x/a.rok"];
    const TEXTS: &[&str] = &["fn f() {}\n", "fn f( {\n", "fn g() { 1 2 }\r\n", "struct S { x }\n", "", "😀"];
    for seed in 0..std::env::var("ROK_LSP_CASES").map_or(40, |n| n.parse().unwrap()) {
        let mut rng = Rng(seed);
        let d = dir(&format!("lsp-model-{seed}"), &[("a.rok", TEXTS[1].as_bytes()), ("sub/a.rok", TEXTS[2].as_bytes())]);
        #[cfg(unix)]
        let outside = dir(&format!("lsp-model-{seed}-outside"), &[("a.rok", TEXTS[2].as_bytes())]);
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
                    let _ = fs::remove_file(&path);
                    match rng.below(4) {
                        _ if which == 1 => {}
                        #[cfg(unix)]
                        0 if path.parent().unwrap().is_dir() => link(&outside.join("a.rok"), &path),
                        #[cfg(unix)]
                        1 if name.starts_with("sub/") => {
                            let (sub, real) = (d.join("sub"), outside.join("sub"));
                            if sub.is_symlink() {
                                fs::remove_file(&sub).unwrap();
                                fs::rename(real, sub).unwrap();
                            } else if sub.is_dir() {
                                fs::rename(&sub, &real).unwrap();
                                link(&real, &sub);
                            }
                        }
                        _ => write(&path, text.as_bytes()),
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

/// Functions and structs with every kind of error that has a test, and some with none.
fn items() -> Vec<String> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/check/err");
    let mut files: Vec<PathBuf> = fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    let mut items = vec!["fn main() {}\n".to_string()];
    for file in files {
        for line in fs::read_to_string(file).unwrap().split_inclusive('\n') {
            if line.starts_with("fn ") || line.starts_with("struct ") {
                items.push(String::new());
            }
            if !line.starts_with("//") {
                items.last_mut().unwrap().push_str(line);
            }
        }
    }
    items
}

/// The goal of #27: whatever was opened, edited, closed, written and deleted, the editor shows what `rok check` says of the same
/// texts on disk, in every file.
#[test]
fn model_the_editor_shows_what_check_says() {
    const NAMES: &[&str] = &["a.rok", "b.rok", "sub/a.rok", "sub/é.rok"];
    let items = items();
    let (mut errors, mut elsewhere, mut codes) = (0, 0, std::collections::BTreeSet::new());
    for seed in 0..std::env::var("ROK_LSP_CASES").map_or(30, |n| n.parse().unwrap()) {
        let mut rng = Rng(seed);
        let d = dir(&format!("lsp-check-{seed}"), &[]);
        // What the server should see, as files.
        let same = dir(&format!("lsp-check-{seed}-same"), &[]);
        // Of few items, so that the files use and define the same names.
        let few: Vec<&String> = (0..12).map(|_| &items[rng.below(items.len())]).collect();
        let utf8 = seed % 2 == 0;
        let mut client = Client::new(&[&d], utf8);
        let mut open: BTreeMap<&str, String> = BTreeMap::new();
        for step in 0..40 {
            let name = NAMES[rng.below(NAMES.len())];
            let at = uri(&d.join(name)).replace('é', "%C3%A9");
            let mut text: String = (0..rng.below(5)).map(|_| few[rng.below(few.len())].as_str()).collect();
            if rng.below(6) == 0 {
                // One item is broken, or a part of it gone.
                let cut = text.floor_char_boundary(rng.below(text.len() + 1));
                text.insert_str(cut, ["{", "}", "😀", "\r\n", "/*", "let x = 1;", "é"][rng.below(7)]);
            }
            if rng.below(40) == 0 {
                text.push_str("enum E { A }\n");
            }
            match (rng.below(6), open.contains_key(name)) {
                (0..=2, true) => {
                    client.tell(
                        "textDocument/didChange",
                        &format!(
                            r#"{{"textDocument":{{"uri":"{at}","version":{step}}},"contentChanges":[{{"text":{}}}]}}"#,
                            Json::from(text.as_str())
                        ),
                    );
                    open.insert(name, text);
                }
                (0 | 1, false) => {
                    client.open(&at, &text);
                    open.insert(name, text);
                }
                (3, true) => {
                    client.tell("textDocument/didClose", &format!(r#"{{"textDocument":{{"uri":"{at}"}}}}"#));
                    open.remove(name);
                }
                (which, _) => {
                    if which == 4 {
                        let _ = fs::remove_file(d.join(name));
                    } else {
                        write(&d.join(name), text.as_bytes());
                    }
                    client.tell("workspace/didChangeWatchedFiles", &format!(r#"{{"changes":[{{"uri":"{at}","type":2}}]}}"#));
                }
            }
            if rng.below(4) != 0 && step != 39 {
                continue;
            }
            client.settle();
            let _ = fs::remove_dir_all(&same);
            fs::create_dir_all(&same).unwrap();
            let mut texts = BTreeMap::new();
            for name in NAMES {
                if let Some(text) = open.get(name).cloned().or_else(|| fs::read_to_string(d.join(name)).ok()) {
                    write(&same.join(name), text.as_bytes());
                    texts.insert(d.join(name), text);
                }
            }
            if texts.is_empty() {
                assert_eq!(client.wrong(), BTreeMap::new());
                continue;
            }
            let here = |path: &Path| d.join(path.strip_prefix(&same).unwrap());
            let (from, to) = (format!("{}/", same.display()), format!("{}/", d.display()));
            let expected: BTreeMap<PathBuf, Said> = checked(&same)
                .into_iter()
                .map(|(path, said)| (here(&path), said.into_iter().map(|s| s.map(|part| part.replace(&from, &to))).collect()))
                .collect();
            assert_eq!(told(&client, &|path| texts[path].clone(), utf8, 0), expected, "seed {seed}, step {step}");
            for (path, said) in &expected {
                errors += said.len();
                codes.extend(said.iter().map(|s| s[0].clone()));
                elsewhere += usize::from(!open.keys().any(|name| d.join(name) == *path));
            }
        }
        client.log.retain(|line| !line.contains("isn't built yet"));
        assert_eq!(client.log, Vec::<String>::new());
        assert_eq!(client.leave().unwrap(), End::Gone);
        let _ = fs::remove_dir_all(&same);
    }
    println!("{errors} errors, {elsewhere} files with some that aren't open, {} codes", codes.len());
    assert!(errors > 1000 && elsewhere > 100 && codes.len() > 25, "{errors}, {elsewhere}, {codes:?}");
}

/// What one file defines, another uses.
#[test]
fn an_edit_ends_and_causes_errors_in_other_files() {
    let d = dir("lsp-others", &[("a.rok", b"fn f() -> i64 { 1 }\n"), ("b.rok", b"fn g() -> i64 { f() }\n"), ("c.rok", b"fn h() { x }\n")]);
    let [a, b, c] = ["a.rok", "b.rok", "c.rok"].map(|name| uri(&d.join(name)));
    let mut client = Client::new(&[&d], true);
    client.open(&a, "fn f() -> i64 { 1 }\n");
    client.settle();
    assert_eq!(client.wrong().into_keys().collect::<Vec<_>>(), [c.as_str()], "none for `main`: this is a library");
    let change = |client: &mut Client, text: &str| {
        client.diagnostics.clear();
        client.tell(
            "textDocument/didChange",
            &format!(r#"{{"textDocument":{{"uri":"{a}","version":2}},"contentChanges":[{{"text":"{text}"}}]}}"#),
        );
        client.settle();
    };
    change(&mut client, "fn f() -> u64 { 1 }");
    assert_eq!(client.diagnostics.keys().collect::<Vec<_>>(), [&a, &b], "nothing about a file that has the same errors");
    assert!(client.wrong()[&b].contains("R0201"));
    change(&mut client, "");
    assert!(client.wrong()[&b].contains("R0101"));
    change(&mut client, "fn f() -> i64 { 2 }");
    assert_eq!(client.diagnostics[&b].1, "[]");

    // Without all files, a name that seems to be missing may not be.
    fs::write(d.join("z.rok"), b"\xE9").unwrap();
    client.tell("workspace/didChangeWatchedFiles", &format!(r#"{{"changes":[{{"uri":"{}","type":1}}]}}"#, uri(&d.join("z.rok"))));
    change(&mut client, "");
    assert_eq!(client.wrong().into_keys().collect::<Vec<_>>(), [uri(&d.join("z.rok"))]);
    assert_eq!(client.log.len(), 1);
    assert!(client.log[0].contains("names and types were not checked: not every file of the program can be read"));
    assert_eq!(client.leave().unwrap(), End::Gone);
}

/// The command, as an editor starts it.
#[test]
fn rok_lsp_is_the_server() {
    let serve = |args: &[&str], input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rok"))
            .arg("lsp")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    let start = frame(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#);
    let shutdown = frame(r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#);
    let exit = frame(r#"{"jsonrpc":"2.0","method":"exit"}"#);
    let (code, out, err) = serve(&["--stdio"], &format!("{start}{shutdown}{exit}"));
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert!(out.starts_with("Content-Length: ") && out.contains(r#""serverInfo":{"name":"rok""#), "{out}");
    assert_eq!(serve(&[], &format!("{start}{exit}")).0, Some(1));
    assert_eq!(serve(&[], &start).0, Some(0));
    let (code, _, err) = serve(&[], "GET / HTTP/1.1\r\n\r\n");
    assert_eq!(code, Some(4));
    assert!(err.starts_with("rok lsp: "), "{err}");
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
