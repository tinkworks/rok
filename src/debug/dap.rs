//! A Debug Adapter Protocol server over two streams, such as standard input and output. What the client sends may be
//! anything: a request that can't be answered gets an error, and nothing it sends makes the server panic. Checked
//! against the official schema by tests/debug.rs. docs/debug.md lists what is answered.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, Read as _, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use super::controller::{Action, BreakpointId, Controller, Event, Known, Reason};
use super::map::Program;
use super::process::{Exit, Pause, Process, ProcessError, ThreadId};
use crate::cli::json::{Json, parse};

/// The longest message taken. An editor's are a few kilobytes.
const LONGEST: usize = 1 << 20;

/// The longest line of a message's header, and the most lines.
const HEADER: u64 = 1 << 10;
const HEADERS: usize = 32;

/// The frames one `stackTrace` gives when it doesn't say how many. A client asks for more as it needs them.
const FRAMES: usize = 1000;

/// What `launch` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// The folder to run in.
    pub cwd: Option<String>,
}

/// A process to debug, stopped, and what it was built from.
pub struct Started<P> {
    pub process: P,
    pub program: Program,
}

/// Makes the processes: from `debug/os` for the `rok debug` command, once there is one, and a fake in tests. An
/// error is shown to the user.
pub trait Connect {
    type Process: Process;

    /// Starts a program, stopped before its first instruction. What it writes goes to `output`: standard output
    /// belongs to the protocol.
    fn launch(&mut self, request: &Launch, output: Output) -> Result<Started<Self::Process>, String>;

    /// Takes over a running process.
    fn attach(&mut self, process_id: u32) -> Result<Started<Self::Process>, String>;
}

/// Why the server ended without a `disconnect`. The program is ended, or let go if it was attached to.
#[derive(Debug)]
pub enum ServeError {
    Io(io::Error),
    /// Where the next message starts can't be known any more.
    Framing(&'static str),
    /// The input ended.
    Closed,
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "the connection to the editor failed: {e}"),
            Self::Framing(why) => write!(f, "the editor sent something that isn't a message: {why}"),
            Self::Closed => f.write_str("the editor went away without disconnecting"),
        }
    }
}

impl std::error::Error for ServeError {}

/// The way to the client, for every thread that has something to say.
struct Wire {
    out: Box<dyn Write + Send>,
    /// The number of the next message.
    next: usize,
}

#[derive(Clone)]
struct Client(Arc<Mutex<Wire>>);

impl Client {
    fn send(&self, kind: &str, fields: Vec<(&str, Json)>) -> io::Result<()> {
        let mut wire = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let head = [("seq", Json::from(wire.next)), ("type", kind.into())];
        wire.next += 1;
        let text = Json::object(head.into_iter().chain(fields)).to_string();
        write!(wire.out, "Content-Length: {}\r\n\r\n{text}", text.len())?;
        wire.out.flush()
    }

    fn event(&self, name: &str, body: Vec<(&str, Json)>) -> io::Result<()> {
        self.send("event", vec![("event", name.into()), ("body", Json::object(body))])
    }

    fn output(&self, category: &str, text: &str) -> io::Result<()> {
        self.event("output", vec![("category", category.into()), ("output", text.into())])
    }
}

/// Where the program's standard output goes: to the editor's console. One stream's, so that a character cut in two by
/// two writes is put together again.
pub struct Output {
    client: Client,
    /// The start of a character.
    rest: Vec<u8>,
}

impl Output {
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.rest.extend_from_slice(bytes);
        let whole = match self.rest.utf8_chunks().last() {
            // Only the end can be the start of a character that isn't all there yet.
            Some(last) if std::str::from_utf8(last.invalid()).is_err_and(|e| e.error_len().is_none()) => {
                self.rest.len() - last.invalid().len()
            }
            _ => self.rest.len(),
        };
        let text = String::from_utf8_lossy(self.rest.get(..whole).unwrap_or_default()).into_owned();
        self.rest.drain(..whole);
        if text.is_empty() { Ok(()) } else { self.client.output("stdout", &text) }
    }
}

type Message = Result<Json, ServeError>;

/// Reads one message. `None` at the end of the input. The inner error is a message that is whole but isn't JSON.
fn read(input: &mut impl BufRead) -> Result<Option<Result<Json, String>>, ServeError> {
    let mut length = None;
    let mut ended = false;
    for _ in 0..HEADERS {
        let mut line = Vec::new();
        input.by_ref().take(HEADER).read_until(b'\n', &mut line).map_err(ServeError::Io)?;
        if line.is_empty() && length.is_none() {
            return Ok(None);
        }
        let Some(line) = line.strip_suffix(b"\r\n") else { return Err(ServeError::Framing("a header line is cut off")) };
        if line.is_empty() {
            ended = true;
            break;
        }
        let line = std::str::from_utf8(line).map_err(|_| ServeError::Framing("a header isn't text"))?;
        let (name, value) = line.split_once(':').ok_or(ServeError::Framing("a header has no `:`"))?;
        if name.eq_ignore_ascii_case("content-length") {
            let n = value.trim().parse::<usize>().ok().filter(|n| *n <= LONGEST);
            length = Some(n.ok_or(ServeError::Framing("its length is no number, or over 1 MiB"))?);
        }
    }
    if !ended {
        return Err(ServeError::Framing("its header has too many lines"));
    }
    let mut body = vec![0; length.ok_or(ServeError::Framing("it doesn't give its length"))?];
    input.read_exact(&mut body).map_err(ServeError::Io)?;
    let text = std::str::from_utf8(&body).map_err(|e| e.to_string());
    Ok(Some(text.and_then(|text| parse(text).map_err(|e| e.to_string()))))
}

/// What the thread that reads shares with the one that answers.
#[derive(Default)]
struct Shared {
    /// The program is running, so a message has to pause it to be answered.
    running: AtomicBool,
    pauser: Mutex<Option<Arc<dyn Pause>>>,
}

impl Shared {
    fn pause(&self) {
        if let Some(pauser) = &*self.pauser.lock().unwrap_or_else(PoisonError::into_inner) {
            pauser.pause();
        }
    }
}

/// Reads messages until the input ends, or nobody wants them any more.
fn read_all(mut input: impl BufRead, to: Sender<Message>, client: &Client, shared: &Shared) {
    loop {
        let message = match read(&mut input) {
            Ok(Some(Ok(message))) => Ok(message),
            Ok(Some(Err(why))) => {
                if client.output("console", &format!("rok ignored a message that isn't JSON: {why}\n")).is_err() {
                    return;
                }
                continue;
            }
            Ok(None) => Err(ServeError::Closed),
            Err(e) => Err(e),
        };
        let last = message.is_err();
        if to.send(message).is_err() {
            return;
        }
        // Send, then look: the other thread says it is running, then looks for messages. So one of the two sees it.
        if shared.running.load(Ordering::SeqCst) {
            shared.pause();
        }
        if last {
            return;
        }
    }
}

/// Serves one client, until it disconnects.
pub fn run<C: Connect>(
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    connect: &mut C,
) -> Result<(), ServeError> {
    let client = Client(Arc::new(Mutex::new(Wire { out: Box::new(output), next: 1 })));
    let shared = Arc::new(Shared::default());
    let (to, messages) = mpsc::channel();
    // It may still wait for input when this returns, so nothing waits for it.
    let (theirs, theirs_shared) = (client.clone(), Arc::clone(&shared));
    std::thread::spawn(move || read_all(input, to, &theirs, &theirs_shared));
    let mut server = Server { client, connect, shared, messages, waiting: VecDeque::new(), session: None, lines_from: 1, columns_from: 1 };
    let done = server.serve();
    if let Some(mut session) = server.session.take() {
        session.give_up();
    }
    done
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Until `configurationDone`.
    Starting,
    Stopped,
    Running,
    /// Running, as far as the client knows, but stopped to answer a message.
    Held,
    Ended,
}

struct Session<P> {
    controller: Controller<P>,
    launched: bool,
    stop_on_entry: bool,
    state: State,
    /// Threads get small numbers for the client, whose integers have 32 bits: their places here, from 1.
    threads: Vec<ThreadId>,
    /// The frames shown at this stop, with the number of the first. Numbers aren't used again, so an old one is known
    /// to be old.
    frames: Vec<Known>,
    first_frame: usize,
}

impl<P: Process> Session<P> {
    /// Ends the program or lets it go. After an error it is still there, stopped or, if that is what failed, running.
    fn end(&mut self, kill: bool) -> Result<(), ProcessError> {
        if self.state == State::Running {
            self.state = if self.controller.halt()? { State::Held } else { State::Ended };
        }
        if self.state != State::Ended {
            if kill {
                self.controller.kill()?;
            } else {
                self.controller.detach()?;
            }
            self.state = State::Ended;
        }
        Ok(())
    }

    /// Ends the session with nobody left to answer: what fails is tried once more, and then without the breakpoints.
    fn give_up(&mut self) {
        if self.end(self.launched).or_else(|_| self.end(self.launched)).is_err() {
            let process = self.controller.process();
            // Nothing else is left to do about it.
            let _ = if self.launched { process.kill() } else { process.detach() };
            self.state = State::Ended;
        }
    }

    fn number(&mut self, thread: ThreadId) -> usize {
        let at = self.threads.iter().position(|t| *t == thread).unwrap_or_else(|| {
            self.threads.push(thread);
            self.threads.len() - 1
        });
        at + 1
    }

    fn thread(&self, arguments: &Json) -> Result<ThreadId, String> {
        let number = integer(arguments, "threadId")?.ok_or("`threadId` is missing")?;
        number.checked_sub(1).and_then(|i| self.threads.get(i)).copied().ok_or_else(|| format!("there is no thread {number}"))
    }

    fn frame(&self, number: usize) -> Result<&Known, String> {
        let at = number.checked_sub(self.first_frame).and_then(|i| self.frames.get(i));
        at.ok_or_else(|| "the program has run since that frame was shown".to_string())
    }
}

struct Server<'a, C: Connect> {
    client: Client,
    connect: &'a mut C,
    shared: Arc<Shared>,
    messages: Receiver<Message>,
    /// Messages that came while the program ran.
    waiting: VecDeque<Message>,
    session: Option<Session<C::Process>>,
    lines_from: u32,
    columns_from: u32,
}

type Body = Vec<(&'static str, Json)>;

/// A field that may be left out. `null` is as good as nothing.
fn given<'j>(object: &'j Json, name: &str) -> Option<&'j Json> {
    object.get(name).filter(|value| **value != Json::Null)
}

/// A field that may be left out, but not be something else than a number from 0 on.
fn integer(object: &Json, name: &str) -> Result<Option<usize>, String> {
    match given(object, name) {
        None => Ok(None),
        Some(Json::Number(n)) => n.parse().map(Some).map_err(|_| format!("`{name}` is {n}, not a number from 0 on")),
        Some(_) => Err(format!("`{name}` isn't a number")),
    }
}

fn flag(object: &Json, name: &str) -> Result<Option<bool>, String> {
    match given(object, name) {
        None => Ok(None),
        Some(Json::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("`{name}` isn't true or false")),
    }
}

fn text<'j>(object: &'j Json, name: &str) -> Result<Option<&'j str>, String> {
    match given(object, name) {
        None => Ok(None),
        Some(Json::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("`{name}` isn't text")),
    }
}

fn list<'j>(object: &'j Json, name: &str) -> Result<&'j [Json], String> {
    match given(object, name) {
        None => Ok(&[]),
        Some(Json::Array(items)) => Ok(items),
        Some(_) => Err(format!("`{name}` isn't a list")),
    }
}

impl<C: Connect> Server<'_, C> {
    fn state(&self) -> Option<State> {
        self.session.as_ref().map(|s| s.state)
    }

    fn serve(&mut self) -> Result<(), ServeError> {
        loop {
            if self.state() == Some(State::Running) {
                // Those that came before `running` was set haven't paused anything.
                self.waiting.extend(self.messages.try_iter());
                if !self.waiting.is_empty() {
                    self.shared.pause();
                }
                self.wait().map_err(ServeError::Io)?;
                self.waiting.extend(self.messages.try_iter());
            } else if self.waiting.is_empty() {
                self.waiting.push_back(self.messages.recv().unwrap_or(Err(ServeError::Closed)));
            }
            while self.state() != Some(State::Running) {
                let Some(message) = self.waiting.pop_front() else { break };
                if self.answer(&message?).map_err(ServeError::Io)? {
                    return Ok(());
                }
            }
            if let Some(session) = self.session.as_mut().filter(|s| s.state == State::Held) {
                session.state = State::Running;
                if let Err(e) = session.controller.go_on() {
                    self.lost(&e).map_err(ServeError::Io)?;
                }
            }
        }
    }

    /// Waits for the running program, and tells the client why it stopped.
    fn wait(&mut self) -> io::Result<()> {
        let Some(session) = &mut self.session else { return Ok(()) };
        let exception =
            |what: &str, text: String| vec![("reason", "exception".into()), ("description", what.into()), ("text", text.into())];
        match session.controller.wait() {
            Ok(Event::Paused) => {
                session.state = State::Held;
                Ok(())
            }
            Ok(Event::Stopped(thread, Reason::Step)) => self.stopped(thread, vec![("reason", "step".into())]),
            Ok(Event::Stopped(thread, Reason::Breakpoint(ids))) => {
                let ids = ids.iter().map(|BreakpointId(id)| Json::from(*id as usize)).collect();
                self.stopped(thread, vec![("reason", "breakpoint".into()), ("hitBreakpointIds", Json::Array(ids))])
            }
            Ok(Event::Stopped(thread, Reason::Trap)) => self.stopped(thread, exception("Stopped by a panic", "panic".into())),
            Ok(Event::Stopped(thread, Reason::Fault(why))) => self.stopped(thread, exception("Stopped by an exception", why)),
            Ok(Event::Exited(exit)) => {
                session.state = State::Ended;
                self.shared.running.store(false, Ordering::SeqCst);
                let code = match exit {
                    Exit::Code(code) => Some(code),
                    // As a shell shows it.
                    Exit::Signal(signal) => Some(signal.saturating_add(128)),
                    Exit::Unknown => None,
                };
                if let Some(code) = code {
                    self.client.event("exited", vec![("exitCode", Json::Number(code.to_string()))])?;
                }
                self.client.event("terminated", vec![])
            }
            Err(e) => self.lost(&e),
        }
    }

    fn stopped(&mut self, thread: ThreadId, why: Body) -> io::Result<()> {
        self.shared.running.store(false, Ordering::SeqCst);
        let Some(session) = &mut self.session else { return Ok(()) };
        session.state = State::Stopped;
        let number = session.number(thread);
        let mut body = why;
        body.extend([("threadId", Json::from(number)), ("allThreadsStopped", true.into())]);
        self.client.event("stopped", body)
    }

    /// The process can't be controlled any more.
    fn lost(&mut self, why: &ProcessError) -> io::Result<()> {
        self.shared.running.store(false, Ordering::SeqCst);
        if let Some(session) = &mut self.session {
            session.give_up();
        }
        self.client.output("important", &format!("rok lost the program: {why}\n"))?;
        self.client.event("terminated", vec![])
    }

    /// Answers one message. True after `disconnect`.
    fn answer(&mut self, message: &Json) -> io::Result<bool> {
        let request = (integer(message, "seq"), text(message, "command"), text(message, "type"));
        let (Ok(Some(seq)), Ok(Some(command)), Ok(Some("request"))) = request else {
            self.client.output("console", "rok ignored a message that isn't a request\n")?;
            return Ok(false);
        };
        let none = Json::Object(Vec::new());
        let answer = self.request(command, given(message, "arguments").unwrap_or(&none));
        let good = answer.is_ok();
        let head = [("request_seq", Json::from(seq)), ("command", command.into()), ("success", good.into())];
        let rest = match answer {
            Ok(body) => vec![("body", Json::object(body))],
            // The text goes in by a variable, as braces in `format` have a meaning.
            Err(why) => {
                let variables = Json::object([("why", why.as_str().into())]);
                let error = [("id", Json::from(1)), ("format", "{why}".into()), ("variables", variables), ("showUser", true.into())];
                vec![("message", why.into()), ("body", Json::object([("error", Json::object(error))]))]
            }
        };
        self.client.send("response", head.into_iter().chain(rest).collect())?;
        if good {
            self.after(command)?;
        }
        Ok(good && command == "disconnect")
    }

    /// What the client is told after an answer.
    fn after(&mut self, command: &str) -> io::Result<()> {
        let Some(session) = &mut self.session else { return Ok(()) };
        let (reason, thread) = match (command, session.state) {
            ("launch" | "attach", _) => return self.client.event("initialized", vec![]),
            ("pause", State::Held) => ("pause", session.controller.stay()),
            ("configurationDone", State::Stopped) => ("entry", session.controller.threads().map(|all| all.first().copied())),
            _ => return Ok(()),
        };
        match thread {
            Ok(Some(thread)) => self.stopped(thread, vec![("reason", reason.into())]),
            Ok(None) => self.lost(&ProcessError::Failed("it has no threads".into())),
            Err(e) => self.lost(&e),
        }
    }

    fn request(&mut self, command: &str, arguments: &Json) -> Result<Body, String> {
        if !arguments.is_object() {
            return Err("`arguments` isn't an object".into());
        }
        match command {
            "initialize" => {
                if text(arguments, "pathFormat")?.is_some_and(|format| format != "path") {
                    return Err("rok takes files by path only".into());
                }
                self.lines_from = u32::from(flag(arguments, "linesStartAt1")?.unwrap_or(true));
                self.columns_from = u32::from(flag(arguments, "columnsStartAt1")?.unwrap_or(true));
                let can = ["supportsConfigurationDoneRequest", "supportTerminateDebuggee", "supportsDelayedStackTraceLoading"];
                Ok(can.map(|name| (name, true.into())).to_vec())
            }
            "launch" => {
                let program = text(arguments, "program")?.ok_or("`program` is missing: the file to run")?.to_string();
                let args =
                    list(arguments, "args")?.iter().map(|a| a.as_str().map(String::from).ok_or("`args` holds something that isn't text"));
                let launch = Launch { program, args: args.collect::<Result<_, _>>()?, cwd: text(arguments, "cwd")?.map(String::from) };
                let stop = flag(arguments, "stopOnEntry")?.unwrap_or(false);
                self.no_session()?;
                let output = Output { client: self.client.clone(), rest: Vec::new() };
                let started = self.connect.launch(&launch, output)?;
                self.begin(started, true, stop);
                Ok(vec![])
            }
            "attach" => {
                let id =
                    integer(arguments, "pid")?.and_then(|id| u32::try_from(id).ok()).ok_or("`pid` is missing, or no process's number")?;
                let stop = flag(arguments, "stopOnEntry")?.unwrap_or(false);
                self.no_session()?;
                let started = self.connect.attach(id)?;
                self.begin(started, false, stop);
                Ok(vec![])
            }
            "disconnect" => {
                let kill = flag(arguments, "terminateDebuggee")?;
                if let Some(session) = &mut self.session {
                    session.end(kill.unwrap_or(session.launched)).map_err(|e| e.to_string())?;
                }
                Ok(vec![])
            }
            _ => self.request_program(command, arguments),
        }
    }

    fn no_session(&self) -> Result<(), String> {
        if self.session.is_some() { Err("there is a program already".into()) } else { Ok(()) }
    }

    fn begin(&mut self, started: Started<C::Process>, launched: bool, stop_on_entry: bool) {
        let controller = Controller::new(started.process, started.program);
        *self.shared.pauser.lock().unwrap_or_else(PoisonError::into_inner) = Some(controller.pauser());
        let (threads, frames) = (Vec::new(), Vec::new());
        self.session = Some(Session { controller, launched, stop_on_entry, state: State::Starting, threads, frames, first_frame: 1 });
    }

    /// The requests that need a program.
    fn request_program(&mut self, command: &str, arguments: &Json) -> Result<Body, String> {
        let known =
            ["configurationDone", "setBreakpoints", "setExceptionBreakpoints", "threads", "pause", "stackTrace", "scopes", "variables"];
        let action = match command {
            "continue" => Some(Action::Continue),
            "next" => Some(Action::Over),
            "stepIn" => Some(Action::In),
            "stepOut" => Some(Action::Out),
            _ if known.contains(&command) => None,
            _ => return Err(format!("rok's debugger doesn't know `{}`", command.escape_debug())),
        };
        let session = self.session.as_mut().ok_or("there is no program yet: `launch` or `attach` comes first")?;
        if session.state == State::Ended {
            return Err("the program has ended".into());
        }
        // These work while the program runs, too.
        match command {
            "setBreakpoints" => return self.set_breakpoints(arguments),
            "setExceptionBreakpoints" => {
                let none = list(arguments, "filters")?.is_empty();
                return if none { Ok(vec![]) } else { Err("rok has no exception filters: a panic always stops".into()) };
            }
            "threads" => {
                let all = session.controller.threads().map_err(|e| e.to_string())?;
                let threads = all.into_iter().map(|t| {
                    let number = session.number(t);
                    Json::object([("id", Json::from(number)), ("name", format!("thread {number}").into())])
                });
                return Ok(vec![("threads", Json::Array(threads.collect()))]);
            }
            "pause" if session.state != State::Starting => return Ok(vec![]),
            "configurationDone" => {
                if session.state != State::Starting {
                    return Err("the program has been started".into());
                }
                if session.stop_on_entry {
                    session.state = State::Stopped;
                    return Ok(vec![]);
                }
                let first = session.controller.threads().map_err(|e| e.to_string())?.first().copied();
                return self.resume(first.ok_or("the program has no threads")?, Action::Continue);
            }
            _ => {}
        }
        match session.state {
            State::Stopped => {}
            State::Starting => return Err("the program hasn't been started: `configurationDone` comes first".into()),
            _ => return Err("the program is running".into()),
        }
        if let Some(action) = action {
            let thread = session.thread(arguments)?;
            let mut body = self.resume(thread, action)?;
            if action == Action::Continue {
                body.push(("allThreadsContinued", true.into()));
            }
            return Ok(body);
        }
        match command {
            "stackTrace" => self.stack_trace(arguments),
            "scopes" => {
                let id = integer(arguments, "frameId")?.ok_or("`frameId` is missing")?;
                session.frame(id)?;
                let scope =
                    |name: &str, id| vec![("name", name.into()), ("variablesReference", Json::from(id)), ("expensive", false.into())];
                let mut registers = scope("Registers", id);
                registers.push(("presentationHint", "registers".into()));
                // Not an empty list, which would say that there are none.
                Ok(vec![("scopes", Json::Array(vec![Json::object(scope("Locals (not recorded yet)", 0)), Json::object(registers)]))])
            }
            _ => {
                let known = session.frame(integer(arguments, "variablesReference")?.ok_or("`variablesReference` is missing")?)?;
                let named = [("pc".to_string(), Some(known.pc)), ("sp".to_string(), known.sp)];
                let all = named.into_iter().chain(known.x.iter().enumerate().map(|(i, x)| (format!("x{i}"), *x)));
                let shown = all.filter_map(|(name, value)| {
                    let fields = [("name", name.into()), ("value", format!("{:#x}", value?).into()), ("variablesReference", Json::from(0))];
                    Some(Json::object(fields))
                });
                Ok(vec![("variables", Json::Array(shown.collect()))])
            }
        }
    }

    fn resume(&mut self, thread: ThreadId, action: Action) -> Result<Body, String> {
        let session = self.session.as_mut().ok_or("there is no program")?;
        session.controller.start(thread, action).map_err(|e| e.to_string())?;
        session.first_frame += session.frames.len();
        session.frames.clear();
        session.state = State::Running;
        self.shared.running.store(true, Ordering::SeqCst);
        Ok(vec![])
    }

    fn set_breakpoints(&mut self, arguments: &Json) -> Result<Body, String> {
        let session = self.session.as_mut().ok_or("there is no program")?;
        let source = given(arguments, "source").ok_or("`source` is missing")?;
        let path = text(source, "path")?.ok_or("the source has no `path`")?;
        let mut lines = Vec::new();
        for one in list(arguments, "breakpoints")? {
            if ["condition", "hitCondition", "logMessage"].iter().any(|name| given(one, name).is_some()) {
                return Err("rok's breakpoints can't have conditions or messages yet".into());
            }
            let line = integer(one, "line")?.ok_or("a breakpoint has no `line`")?;
            let line = u32::try_from(line).ok().and_then(|line| line.checked_add(1)?.checked_sub(self.lines_from));
            lines.push(line.ok_or("a breakpoint's `line` is too large")?);
        }
        let unverified = |why: &str| vec![("verified", Json::from(false)), ("message", why.into())];
        let Some(file) = session.controller.program().files().iter().position(|f| f.path == path) else {
            let all = lines.iter().map(|_| Json::object(unverified("This file isn't part of the program."))).collect();
            return Ok(vec![("breakpoints", Json::Array(all))]);
        };
        let resolved = session.controller.set_breakpoints(file, &lines).map_err(|e| e.to_string())?;
        let all = resolved.iter().map(|r| {
            let mut one = match r.line {
                Some(line) => vec![("verified", true.into()), ("line", Json::from((line.line - 1 + self.lines_from) as usize))],
                None => unverified("There is no code here."),
            };
            one.push(("id", Json::from(r.id.0 as usize)));
            Json::object(one)
        });
        Ok(vec![("breakpoints", Json::Array(all.collect()))])
    }

    fn stack_trace(&mut self, arguments: &Json) -> Result<Body, String> {
        let session = self.session.as_mut().ok_or("there is no program")?;
        let thread = session.thread(arguments)?;
        let start = integer(arguments, "startFrame")?.unwrap_or(0);
        let levels = integer(arguments, "levels")?.filter(|n| *n > 0).unwrap_or(FRAMES).min(FRAMES);
        let stack = session.controller.stack(thread, start.saturating_add(levels)).map_err(|e| e.to_string())?;
        let total = stack.frames.len();
        let mut shown = Vec::new();
        for frame in stack.frames.into_iter().skip(start) {
            let id = session.first_frame + session.frames.len();
            session.frames.push(frame.registers);
            let name = frame.function.unwrap_or_else(|| format!("{:#x}", frame.pc));
            let mut one = vec![("id", Json::from(id)), ("name", name.into())];
            let file = frame.place.and_then(|p| Some((p, session.controller.program().files().get(p.line.file)?)));
            let (line, column) = if let Some((place, file)) = file {
                let name = file.path.rsplit('/').next().unwrap_or(&file.path);
                one.push(("source", Json::object([("name", name.into()), ("path", file.path.as_str().into())])));
                (place.line.line - 1 + self.lines_from, place.column - 1 + self.columns_from)
            } else {
                one.push(("presentationHint", "subtle".into()));
                (0, 0)
            };
            one.extend([("line", Json::from(line as usize)), ("column", Json::from(column as usize))]);
            shown.push(Json::object(one));
        }
        let mut body = vec![("stackFrames", Json::Array(shown))];
        // Left out when there may be more, so that the client asks for them.
        if stack.complete {
            body.push(("totalFrames", Json::from(total)));
        }
        Ok(body)
    }
}
