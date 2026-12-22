//! Time from an edit to its diagnostics in the generated 100k-line program, as a client of the language server
//! sees it over pipes (#27): `cargo bench --bench lsp`. See bench/README.md.
//!
//! The clock runs from before the client writes `didChange` until it has read the `publishDiagnostics` for that
//! version, or for another file that the edit changes something in. Prints the minimum, the median and the 99th percentile,
//! and the process's memory.

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod program;

use program::program;
use rok::cli::json::{Json, parse};
use rok::lsp::run;

const RUNS: usize = 500;
const MANY: usize = 10_000;
const URI: &str = "untitled:main.rok";

struct Client {
    uri: String,
    input: PipeWriter,
    output: BufReader<PipeReader>,
    version: usize,
}

impl Client {
    /// Of a workspace of one folder, or of none.
    fn new(uri: &str, folder: Option<&Path>) -> Client {
        let (theirs, input) = io::pipe().expect("a pipe");
        let (output, out) = io::pipe().expect("a pipe");
        std::thread::spawn(move || run(theirs, out));
        let mut client = Client { uri: uri.into(), input, output: BufReader::new(output), version: 0 };
        let capabilities = r#"{"general":{"positionEncodings":["utf-16"]},"textDocument":{"publishDiagnostics":{"versionSupport":true}}}"#;
        let folder = folder.map_or("null".into(), |f| format!(r#""file://{}""#, f.display()));
        client.ask("initialize", &format!(r#"{{"rootUri":{folder},"capabilities":{capabilities}}}"#));
        client
    }

    fn send(&mut self, body: &str) {
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("the server reads");
    }

    fn receive(&mut self) -> Json {
        let mut header = String::new();
        self.output.read_line(&mut header).expect("the server writes");
        let length = header.trim().strip_prefix("Content-Length: ").and_then(|n| n.parse().ok()).expect("a length");
        self.output.read_line(&mut header).expect("the server writes");
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).expect("the server writes");
        parse(std::str::from_utf8(&body).expect("UTF-8")).expect("JSON")
    }

    fn ask(&mut self, method: &str, params: &str) -> Json {
        self.send(&format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#));
        loop {
            let message = self.receive();
            if message.get("id").is_some() {
                return message.get("result").expect("no error").clone();
            }
        }
    }

    /// Sends a document's next version and waits for what is wrong with it: how many problems.
    fn next(&mut self, method: &str, field: &str) -> usize {
        self.send_next(method, field);
        self.told(None)
    }

    fn send_next(&mut self, method: &str, field: &str) {
        self.version += 1;
        let version = self.version;
        let document =
            if method == "didOpen" { format!(r#""version":{version},{field}}}"#) } else { format!(r#""version":{version}}},{field}"#) };
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/{method}","params":{{"textDocument":{{"uri":"{}",{document}}}}}"#,
            self.uri
        ));
    }

    /// Waits for the problems of the last version, or of another file: how many.
    fn told(&mut self, other: Option<&str>) -> usize {
        loop {
            let message = self.receive();
            let params = message.get("params").expect("diagnostics");
            let is_it = match other {
                Some(uri) => params.get("uri").and_then(Json::as_str) == Some(uri),
                None => params.get("version").map(Json::to_string) == Some(self.version.to_string()),
            };
            if is_it {
                return params.get("diagnostics").and_then(Json::as_array).expect("diagnostics").len();
            }
        }
    }

    /// Puts `text` in place of `length` characters.
    fn edit(&mut self, line: usize, column: usize, length: usize, text: &str) -> usize {
        self.send_edit(line, column, length, text);
        self.told(None)
    }

    fn send_edit(&mut self, line: usize, column: usize, length: usize, text: &str) {
        let end = column + length;
        self.send_next(
            "didChange",
            &format!(
                r#""contentChanges":[{{"range":{{"start":{{"line":{line},"character":{column}}},"end":{{"line":{line},"character":{end}}}}},"text":"{text}"}}]"#
            ),
        );
    }
}

/// The program as files of about 200 lines in a folder. `f5000` and `f5001`, which calls it, are in two of them.
fn in_files(text: &str) {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bench-lsp");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("a folder");
    let (mut files, mut lines) = (vec![String::new()], 0);
    for item in text.split_inclusive("}\n\n") {
        if lines > 200 || item.contains("fn f5001(") {
            files.push(String::new());
            lines = 0;
        }
        lines += item.lines().count();
        files.last_mut().expect("one").push_str(item);
    }
    let path = |i: usize| folder.join(format!("m{i:04}.rok"));
    for (i, file) in files.iter().enumerate() {
        std::fs::write(path(i), file).expect("a file");
    }
    let at = files.iter().position(|f| f.contains("fn f5000(")).expect("f5000");
    let (own, other) = (format!("file://{}", path(at).display()), format!("file://{}", path(at + 1).display()));
    let mut client = Client::new(&own, Some(&folder));
    client.next("didOpen", &format!(r#""text":{}"#, Json::from(files[at].as_str())));
    let line = files[at].lines().position(|l| l.starts_with("fn f5000(")).expect("f5000");
    let mut samples = Vec::new();
    for i in 0..RUNS + 10 {
        let t = Instant::now();
        // The caller's error comes and goes. Until every file is read the first one has to wait.
        client.send_edit(line, "fn f5000".len(), i % 2, if i % 2 == 0 { "x" } else { "" });
        assert_eq!(client.told(Some(&other)) > 0, i % 2 == 0);
        if i >= 10 {
            samples.push(t.elapsed());
        }
    }
    print(&format!("{} files: errors in another file", files.len()), samples);
    let _ = std::fs::remove_dir_all(&folder);
}

/// 10,000 functions that call one, whose parameter gets another type: all are checked again, and are wrong every other time.
fn popular() {
    let mut text = "fn popular(n: i64) -> i64 { n }\n".to_string();
    for i in 0..10_000 {
        let _ = writeln!(text, "fn f{i}(n: i64) -> i64 {{ popular(n) }}");
    }
    let mut client = Client::new(URI, None);
    client.next("didOpen", &format!(r#""text":{}"#, Json::from(text.as_str())));
    let mut time = |what: &str, column: usize, one: &str, two: &str| {
        let mut samples = Vec::new();
        for i in 0..100 {
            let t = Instant::now();
            let problems = if i % 2 == 0 { client.edit(0, column, one.len(), two) } else { client.edit(0, column, two.len(), one) };
            samples.push(t.elapsed());
            assert_eq!(problems > 1000, i % 2 == 0);
        }
        print(what, samples);
    };
    time("a type that 10,000 functions rely on", "fn popular(n: ".len(), "i64", "u64");
    time("a name that 10,000 functions use", "fn ".len(), "popular", "popularx");
}

/// 1,000 names that nobody defines, among 20,000 that are.
fn unknown() {
    let mut text = "fn a() -> i64 { 1 }\n".to_string();
    for i in 0..20_000 {
        let _ = writeln!(text, "fn some_name_{i}() {{}}");
    }
    for i in 0..1000 {
        let _ = writeln!(text, "fn user_{i}() {{ same_game_{i}(); }}");
    }
    let mut client = Client::new(URI, None);
    client.next("didOpen", &format!(r#""text":{}"#, Json::from(text.as_str())));
    let mut samples = Vec::new();
    for i in 0..100 {
        let t = Instant::now();
        assert_eq!(client.edit(0, "fn a() -> i64 { 1".len(), i % 2, if i % 2 == 0 { "0" } else { "" }), 1000);
        samples.push(t.elapsed());
    }
    print("an edit beside 1,000 unknown names", samples);
}

fn print(what: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |percent: usize| samples[(samples.len() - 1) * percent / 100];
    println!("{what:<44} min {:>9.3?}  median {:>9.3?}  99% {:>9.3?}", at(0), at(50), at(99));
}

/// The memory this process has in use now, in MiB, as `ps` reports it.
fn memory() -> usize {
    let out = Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().expect("run ps");
    String::from_utf8_lossy(&out.stdout).trim().parse::<usize>().expect("a number") / 1024
}

fn main() {
    let text = program();
    let wanted = "let mut x = a * 3 + 5000;";
    let line = text.lines().position(|l| l.trim() == wanted).expect("f5000 is in the program");
    let column = 4 + wanted.len() - 1;
    println!("{} lines, {} bytes", text.lines().count(), text.len());
    let empty = memory();
    let mut client = Client::new(URI, None);
    let t = Instant::now();
    assert_eq!(client.next("didOpen", &format!(r#""text":{}"#, Json::from(text.as_str()))), 0);
    println!("open: {:.3?}", t.elapsed());
    println!("memory: {empty} MiB with the program's text, {} MiB with the server and the program open", memory());

    let mut time = |what: &str, text: &str, wrong: bool| {
        let mut samples = Vec::new();
        for i in 0..RUNS + 10 {
            let t = Instant::now();
            let problems = if i % 2 == 0 { client.edit(line, column, 0, text) } else { client.edit(line, column, text.len(), "") };
            if i >= 10 {
                samples.push(t.elapsed());
            }
            assert_eq!(problems > 0, wrong && i % 2 == 0);
        }
        print(what, samples);
    };
    time("a digit more or less in f5000", "0", false);
    time("a `{` more or less in f5000", "{", true);
    time("an unknown name more or less in f5000", "mane;", true);
    println!("memory after {} edits: {} MiB", 3 * RUNS, memory());

    let (mut samples, mut count) = (Vec::new(), 0);
    for _ in 0..50 {
        let t = Instant::now();
        let edits = client.ask("textDocument/formatting", &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#));
        samples.push(t.elapsed());
        count = edits.as_array().expect("edits").len();
    }
    print(&format!("format, {count} edits read and parsed"), samples);
    println!("memory after formatting: {} MiB", memory());

    // A name of its own for each: what a day of typing leaves behind (docs/query.md, "What goes away").
    let name = text.lines().position(|l| l.starts_with("fn f5000(")).expect("f5000 is in the program");
    let mut old = "f5000".len();
    for i in 0..MANY {
        let new = format!("g{i}");
        client.edit(name, 3, old, &new);
        old = new.len();
    }
    println!("memory after {MANY} new names: {} MiB", memory());
    for i in MANY..3 * MANY {
        let new = format!("g{i}");
        client.edit(name, 3, old, &new);
        old = new.len();
    }
    println!("memory after {} new names: {} MiB", 3 * MANY, memory());
    drop(client);

    in_files(&text);
    popular();
    unknown();
}
