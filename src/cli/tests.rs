//! The table against what is made from it, and `rok mcp` without a process. tests/cli.rs runs the binary.

use std::io::{BufRead, BufReader, Cursor, Read};
use std::sync::mpsc;

use super::json::tests::random;
use super::json::{Json, parse};
use super::*;
use crate::fixes::Options;
use crate::testgen::{Rng, unread};

const META: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;

/// A session with these messages, one a line, in the crate's own folder.
fn session(input: impl Into<Vec<u8>>) -> Vec<Json> {
    let root = std::env::current_dir().unwrap().canonicalize().unwrap();
    let mut output = Vec::new();
    mcp::serve(Cursor::new(input.into()), &mut output, &root).unwrap();
    String::from_utf8(output).unwrap().lines().map(|line| parse(line).unwrap()).collect()
}

fn call(id: usize, tool: &str, arguments: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments},{META}}}}}"#) + "\n"
}

fn names(fields: &Json) -> Vec<&str> {
    let Json::Object(fields) = fields else { panic!("{fields} is no object") };
    fields.iter().map(|(name, _)| name.as_str()).collect()
}

/// The two are made from one table. This compares what came out: what clap takes, and what the server lists.
#[test]
fn the_command_line_and_the_tools_have_the_same_commands_and_arguments() {
    let list = session(format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{{{META}}}}}"));
    let tools = list[0].get("result").unwrap().get("tools").unwrap().as_array().unwrap();
    let clap = clap();
    let mut commands: Vec<&clap::Command> = clap.get_subcommands().collect();
    let servers: Vec<_> = commands.extract_if(.., |c| matches!(find(c.get_name()).unwrap().run, Run::Server(_))).collect();
    assert_eq!(servers.iter().map(|c| c.get_name()).collect::<Vec<_>>(), ["lsp", "mcp"], "a server is no tool: add one here knowingly");
    let listed: Vec<_> = tools.iter().map(|tool| tool.get("name").unwrap().as_str().unwrap()).collect();
    assert_eq!(listed, commands.iter().map(|c| c.get_name()).collect::<Vec<_>>());
    for (tool, command) in tools.iter().zip(commands) {
        let schema = tool.get("inputSchema").unwrap();
        let args: Vec<&clap::Arg> = command.get_arguments().filter(|arg| arg.get_id() != JSON).collect();
        assert_eq!(args.len() + 1, command.get_arguments().count(), "{}: every tool has --json", command.get_name());
        let properties = schema.get("properties").unwrap();
        assert_eq!(names(properties), args.iter().map(|arg| arg.get_id().as_str()).collect::<Vec<_>>());
        for arg in args {
            let property = properties.get(arg.get_id().as_str()).unwrap();
            let expected = match arg.get_action() {
                clap::ArgAction::SetTrue => "boolean",
                _ if arg.get_num_args().is_some_and(|n| n.max_values() > 1) => "array",
                _ if arg.get_id() == "timeout" => "integer",
                _ => "string",
            };
            assert_eq!(property.get("type"), Some(&expected.into()), "{arg}");
            assert_eq!(property.get("description"), Some(&arg.get_help().unwrap().to_string().into()));
            let required = schema.get("required").unwrap().as_array().unwrap().contains(&arg.get_id().as_str().into());
            assert_eq!(required, arg.is_required_set(), "{arg}");
        }
    }
}

#[test]
fn an_argument_means_the_same_on_the_command_line_and_in_a_call() {
    for (line, json) in [
        ("fmt a b", r#"{"paths":["a","b"],"check":false}"#),
        ("fmt --check a", r#"{"check":true,"paths":["a"]}"#),
        ("build a -o out", r#"{"paths":["a"],"output":"out"}"#),
        ("build --output out a b", r#"{"paths":["a","b"],"output":"out"}"#),
        ("run a -- --check -- b", r#"{"paths":["a"],"args":["--check","--","b"]}"#),
        ("run --timeout 5 a", r#"{"paths":["a"],"timeout":5}"#),
        ("help fmt", r#"{"command":"fmt"}"#),
        ("explain R0306", r#"{"code":"R0306"}"#),
        ("fix --diff a b", r#"{"diff":true,"paths":["a","b"]}"#),
        ("version", "{}"),
    ] {
        let mut matches = clap().try_get_matches_from(["rok"].into_iter().chain(line.split(' '))).unwrap();
        let (name, mut matches) = matches.remove_subcommand().unwrap();
        let args = find(&name).unwrap().args;
        assert_eq!(Args::from_matches(args, &mut matches), Args::from_json(args, &parse(json).unwrap()).unwrap(), "{line}");
    }
}

#[test]
fn the_command_line_is_well_formed() {
    clap().debug_assert();
}

#[test]
fn a_malformed_message_gets_its_error_and_the_next_one_is_answered() {
    let long = format!("{{\"a\":\"{}\"}}", "x".repeat(1 << 20));
    let request = |rest: &str| format!(r#"{{"jsonrpc":"2.0","id":1,{rest}}}"#);
    let old = request(r#""method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2025-11-25"}}"#);
    for (message, code) in [
        ("{", -32700),
        ("\u{0}", -32700),
        (r#"{"id":1,"id":2}"#, -32700),
        (long.as_str(), -32600),
        ("[]", -32600),
        ("1", -32600),
        (r#"{"jsonrpc":"1.0","id":1,"method":"tools/list"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":1.5,"method":"tools/list"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":1,"result":{}}"#, -32600),
        (&request(r#""method":7"#), -32600),
        (&request(r#""method":"nope""#), -32601),
        (&request(r#""method":"ping""#), -32601),
        (&request(r#""method":"tools/list","params":[]"#), -32602),
        (&request(r#""method":"tools/list""#), -32602),
        (&old, -32022),
        (&request(&format!(r#""method":"tools/list","params":{{"cursor":"x",{META}}}"#)), -32602),
        (&request(&format!(r#""method":"tools/call","params":{{{META}}}"#)), -32602),
        (&request(&format!(r#""method":"tools/call","params":{{"name":"mcp",{META}}}"#)), -32602),
        (&request(&format!(r#""method":"tools/call","params":{{"name":"fmt","arguments":[],{META}}}"#)), -32602),
    ] {
        let answers = session(format!("{message}\n\n{}", call(2, "version", "{}")));
        let shown = &message[..message.len().min(80)];
        assert_eq!(answers.len(), 2, "{shown}");
        assert_eq!(answers[0].get("error").unwrap().get("code").unwrap().to_string(), code.to_string(), "{shown}");
        assert_eq!(answers[0].get("id").is_some(), message.contains(r#""id":1,"#) && code != -32700, "{shown}");
        assert!(answers[1].get("result").is_some(), "{shown}");
    }
    // A notification is never answered, whatever is wrong with it.
    assert_eq!(session(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":[]}"#), []);
    assert_eq!(session(b"\xff\n".to_vec()).len(), 1);
}

#[test]
fn wrong_arguments_are_a_result_that_says_so() {
    for (tool, arguments, says) in [
        ("fmt", "{}", "`paths` is missing"),
        ("fmt", r#"{"paths":[]}"#, "one or more paths"),
        ("fmt", r#"{"paths":[""]}"#, "each of 1 to 4096 characters"),
        ("fmt", r#"{"paths":"a"}"#, "an array of paths"),
        ("fmt", r#"{"paths":["a",1]}"#, "an array of paths"),
        ("fmt", r#"{"paths":["a"],"check":1}"#, "true or false"),
        ("fmt", r#"{"paths":["a"],"json":true}"#, "no argument `json`"),
        ("build", r#"{"paths":["a"],"output":"../x"}"#, "outside"),
        ("build", r#"{"paths":["a"],"output":""}"#, "of 1 to 4096 characters"),
        ("run", r#"{"paths":["a"],"args":[1]}"#, "an array of strings"),
        ("run", r#"{"paths":["../a"]}"#, "outside"),
        ("run", r#"{"paths":["a"],"timeout":0}"#, "a whole number from 1 to 86400"),
        ("run", r#"{"paths":["a"],"timeout":86401}"#, "a whole number from 1 to 86400"),
        ("run", r#"{"paths":["a"],"timeout":"5"}"#, "a whole number from 1 to 86400"),
        ("check", &format!(r#"{{"paths":["{}"]}}"#, "a/".repeat(480_000)), "each of 1 to 4096 characters"),
    ] {
        let answer = &session(call(1, tool, arguments))[0];
        let result = answer.get("result").unwrap();
        assert_eq!(result.get("isError"), Some(&true.into()), "{arguments}");
        assert!(result.to_string().contains(says), "{result}");
    }
}

/// An `Input` that says when it has been read to its end.
struct Told(BufReader<Cursor<Vec<u8>>>, mpsc::Sender<()>);

impl Read for Told {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.0.read(out)
    }
}

impl BufRead for Told {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let bytes = self.0.fill_buf()?;
        if bytes.is_empty() {
            let _ = self.1.send(());
        }
        Ok(bytes)
    }

    fn consume(&mut self, n: usize) {
        self.0.consume(n);
    }
}

/// Its first write waits until the input was read to its end.
struct Waits(Vec<u8>, mpsc::Receiver<()>);

impl io::Write for Waits {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.is_empty() {
            self.1.recv().unwrap();
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_cancelled_request_is_not_answered() {
    let cancel = r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}"#;
    let input = format!("{}{}{}{cancel}\n", call(1, "version", "{}"), call(2, "version", "{}"), call(3, "version", "{}"));
    let (told, wait) = mpsc::channel();
    let mut output = Waits(Vec::new(), wait);
    mcp::serve(Told(BufReader::new(Cursor::new(input.into_bytes())), told), &mut output, Path::new("/")).unwrap();
    let ids: Vec<_> = str::from_utf8(&output.0).unwrap().lines().map(|line| parse(line).unwrap().get("id").unwrap().to_string()).collect();
    assert_eq!(ids, ["1", "3"]);
}

/// Every file with errors is named, and what is left out is counted.
#[test]
fn the_errors_of_an_answer_are_limited() {
    let caller = Caller::default();
    let mut context = Context::new("check", false, &caller);
    let rooms: Vec<usize> = [1, 100, 101, 1_000_000].into_iter().chain([PER_FILE; 9]).map(|errors| context.room(errors)).collect();
    assert_eq!(rooms, [1, 100, 100, 100, 100, 100, 100, 100, 100, 100, 99, 1, 1]);
    assert_eq!((context.reported, context.omitted), (1002, 1 + 999_900 + 1 + 99 + 99));
    context.all = true;
    assert_eq!(context.room(5000), 5000);
}

/// What the last line promises is what `--all-errors` does.
#[test]
fn what_is_left_out_says_whether_it_can_be_shown() {
    let caller = Caller::default();
    for (all, errors, unkept, omitted, line) in [
        (false, 100, 0, 0, None),
        (false, 150, 0, 50, Some("rok check: 50 more not shown: `--all-errors` shows every one")),
        (false, 10_000, 2345, 12_245, Some("rok check: 12245 more not shown: `--all-errors` shows 9900 of them")),
        (true, 10_000, 2345, 2345, Some("rok check: 2345 more not shown: rok keeps only the first 10000 syntax errors of a file")),
        (true, 10_000, 0, 0, None),
    ] {
        let mut context = Context::new("check", true, &caller);
        context.all = all;
        context.room(errors);
        context.unkept(unkept);
        assert_eq!((context.omitted, context.more().as_deref()), (omitted, line), "{errors} and {unkept}");
    }
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "declares no argument `nope`")]
fn a_misspelled_argument_is_found_in_tests() {
    Args::from_json(fmt::COMMAND.args, &parse(r#"{"paths":["a"]}"#).unwrap()).unwrap().flag("nope");
}

#[test]
fn a_cancelled_command_stops_before_the_next_file() {
    let Run::Tool { run, .. } = check::COMMAND.run else { panic!("a tool") };
    // Not rok code, so each has errors.
    let args = Args::from_json(check::COMMAND.args, &parse(r#"{"paths":["Cargo.toml","clippy.toml"]}"#).unwrap()).unwrap();
    for (cancelled, exit) in [(false, Exit::Source), (true, Exit::Done)] {
        let caller = Caller { cancelled: AtomicBool::new(cancelled), ..Caller::default() };
        assert_eq!(answer_json(run, &check::COMMAND, &args, &caller).0, exit);
    }
}

/// Neither `build` nor `run`: with a random path for the output they could replace any file here.
const WORDS: &[&str] = &[
    "jsonrpc",
    "2.0",
    "id",
    "method",
    "params",
    "name",
    "arguments",
    "_meta",
    "tools/call",
    "tools/list",
    "server/discover",
    "initialize",
    "ping",
    "notifications/cancelled",
    "requestId",
    "check",
    "fmt",
    "help",
    "version",
    "mcp",
    "paths",
    "output",
    "args",
    "command",
    "cursor",
    "tests/fixtures/hello.rok",
    "Cargo.toml",
    "/",
    "2026-07-28",
    "io.modelcontextprotocol/protocolVersion",
    "io.modelcontextprotocol/clientCapabilities",
];

/// Whatever comes, the server answers the proper request after it. The only file here that `fmt` could
/// write is formatted already, and so it isn't written.
#[test]
fn random_messages_never_stop_the_server() {
    let mut rng = Rng(0x0028_3C93);
    let (mut errors, mut results) = (0, 0);
    for _ in 0..200 {
        let mut input = Vec::new();
        for _ in 0..50 {
            let value = random(&mut rng, WORDS, 4);
            match rng.below(5) {
                0 => input.extend((0..rng.below(200)).map(|_| rng.next().to_le_bytes()[0])),
                1 => input.extend(value.to_string().bytes()),
                2 => input.extend(call(1, rng.pick(WORDS), &value.to_string()).bytes()),
                3 => {
                    let method = Json::from(rng.pick(WORDS));
                    input.extend(format!(r#"{{"jsonrpc":"2.0","id":{value},"method":{method},"params":{{{META}}}}}"#).bytes());
                }
                _ => {
                    // A proper call, damaged in one byte.
                    let mut line = call(1, "check", r#"{"paths":["tests/fixtures/hello.rok"]}"#).into_bytes();
                    let at = rng.below(line.len());
                    line[at] = rng.next().to_le_bytes()[0];
                    input.extend(line);
                }
            }
            input.push(b'\n');
        }
        input.extend(call(99, "version", "{}").bytes());
        let answers = session(input);
        assert_eq!(answers.last().unwrap().get("id"), Some(&99.into()));
        for answer in &answers {
            assert_eq!(answer.get("jsonrpc"), Some(&"2.0".into()));
            errors += usize::from(answer.get("error").is_some());
            results += usize::from(answer.get("result").is_some());
        }
    }
    assert!(errors > 1000 && results > 300, "{errors} errors, {results} results: too few to mean much");
}

/// Random programs with variables that nothing reads, a statement a line. The interpreter says what each does.
#[test]
fn fix_removes_unused_variables_and_changes_nothing_that_a_program_does() {
    let caller = Caller::default();
    let (mut made, mut same, mut stopped, mut kept) = (0, 0, 0, 0);
    for seed in 0..1_200 {
        // In every third there are comments, some of them inside a statement.
        let (end, block) = if seed % 3 == 0 { (";// why\n", "({ /* how */ ") } else { (";\n", "({ ") };
        let text = unread(seed).replace("; ", end).replace("({ ", block);
        let Some(before) = crate::lower::fixes::does(&text) else { continue };
        let mut program = Program::new();
        program.add(Path::new("a.rok"), text.clone());
        let mut context = Context::new("fix", false, &caller);
        let mended = program.fix(Options::default(), &context);
        let Some(program::Mended { fixed, .. }) = mended.first() else { continue };
        let after = &fixed.text;
        assert_eq!(crate::lower::fixes::does(after), Some(before.clone()), "seed {seed}:\n{text}\n{after}");
        for comment in ["// why", "/* how */"] {
            assert_eq!(after.matches(comment).count(), text.matches(comment).count(), "seed {seed}:\n{text}\n{after}");
        }
        // What is left would only get a name, or lose a comment.
        program.report(true, &mut context);
        for d in &context.diagnostics {
            // There is no `_v1` to suggest where one is.
            let Some(fix) = &d.fix else { continue };
            let comment = fix.not_applied.as_deref() == Some("it would remove a comment");
            assert!(comment || fix.message.starts_with("name it `_"), "seed {seed}: {d:?}\n{after}");
            kept += usize::from(comment);
        }
        let calls = |text: &str| text.matches("p(").count() + text.matches("set(").count() + text.matches("print_i64(").count();
        assert_eq!(calls(after), calls(&text), "seed {seed}:\n{text}\n{after}");
        made += fixed.applied.len();
        same += 1;
        stopped += usize::from(before.1.is_some());
    }
    println!("{made} fixes in {same} programs, {stopped} stopped, {kept} kept for a comment");
    assert!(made > 1_000 && same > 500 && stopped > 50 && kept > 10, "{made}, {same}, {stopped}, {kept}");
}
