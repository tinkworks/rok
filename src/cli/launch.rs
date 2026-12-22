//! Running a program that was just made: from a file that is gone as soon as it has started.

use std::collections::HashMap;
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError::Disconnected};
use std::time::{Duration, Instant};
use std::{env, fs};

use super::json::Json;
use super::program::{DEBUG, PANIC, Program, Stop, debugged};
use super::{Context, Exit, process};
use crate::link::write_bytes;

/// How much of what a program writes to each of its outputs goes into the JSON answer, in bytes: the first of it.
const KEPT: usize = 64 << 10;

/// How long a program may run if its output is kept and the caller doesn't say. An agent's program that never ends must end, and
/// before the agent's own patience does: a minute in common clients.
const LIMIT: Duration = Duration::from_secs(30);

fn limit_of(asked: Option<Duration>, text: bool) -> Option<Duration> {
    asked.or((!text).then_some(LIMIT))
}

/// How often rok looks whether anyone still waits for a program that runs.
const LOOK: Duration = Duration::from_millis(50);

/// Why rok ended a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stopped {
    Limit(Duration),
    /// The client closed the server's input.
    Gone,
    Cancelled,
}

/// How a program ended.
pub(super) struct Ended {
    /// Its own exit code, or 128 and the signal's number.
    pub(super) code: u8,
    signal: Option<i32>,
    stopped: Option<Stopped>,
    /// As text, the last line of its error output if that says why it stopped, not printed yet. Else its last line, cut if it is longer
    /// than [`LONGEST`].
    last: Vec<u8>,
    stdout: Kept,
    stderr: Kept,
}

impl Ended {
    /// Its fields of the JSON answer.
    pub(super) fn fields(&self, context: &Context) -> Vec<(&'static str, Json)> {
        let mut fields = vec![("program_exit", usize::from(self.code).into())];
        if !context.text {
            let text = |kept: &Kept| Json::from(&*String::from_utf8_lossy(&kept.first));
            fields.extend([("stdout", text(&self.stdout)), ("stderr", text(&self.stderr))]);
            fields.push(("output_omitted", self.stdout.omitted.saturating_add(self.stderr.omitted).into()));
        }
        fields.push(("timed_out", matches!(self.stopped, Some(Stopped::Limit(_))).into()));
        fields
    }

    /// Why it stopped itself, if it did. A trap ends it then: before another signal, such as that of a full stack, the last line may be
    /// one that the program wrote with `debug`.
    fn stop(&self) -> Option<Stop<'_>> {
        /// `SIGILL` and `SIGTRAP`.
        const TRAPS: [i32; 2] = [4, 5];
        self.signal.filter(|signal| TRAPS.contains(signal)).and_then(|_| Stop::read(&self.last))
    }
}

/// Runs the image in the current folder and waits for its end. As text it has the terminal: rok only reads its error
/// output on the way. Else nobody could tell its output from rok's, so both are kept, and it reads nothing.
pub(super) fn launch(
    image: &[u8],
    name: &Path,
    args: &[std::ffi::OsString],
    limit: Option<Duration>,
    program: &mut Program,
    context: &mut Context,
) -> Result<Ended, Exit> {
    if context.cancelled() || context.caller.gone() {
        return Err(context.failed_at_all("the client has gone, so the program isn't started".into(), Exit::Input));
    }
    let limit = limit_of(limit, context.text);
    let folder = folder().map_err(|e| context.failed_at_all(format!("no folder for the program: {e}"), Exit::Input))?;
    let path = folder.join(name);
    let mut command = Command::new(&path);
    command.args(args).stderr(Stdio::piped());
    if !context.text {
        command.stdin(Stdio::null()).stdout(Stdio::piped());
    }
    // Once this returns, the program has started and doesn't need the file. So whatever ends rok, nothing is left.
    let child = write_bytes(&path, image).and_then(|()| process::start(&mut command, !context.text));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&folder);
    let ended = child.and_then(|child| watch(child, limit, &program.places(), context));
    ended.map_err(|e| context.failed_at_all(format!("the program can't be run: {e}"), Exit::Input))
}

/// A new folder that nobody else may enter, so nobody can put another program in its place.
fn folder() -> io::Result<PathBuf> {
    #[expect(clippy::disallowed_methods, reason = "no test's file: `rok run` leaves nothing in the user's folders")]
    let all = env::temp_dir();
    #[cfg(unix)]
    let builder = {
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    // One rok serves several calls, and a killed one may have left its folder.
    for n in 0..1000 {
        let folder = all.join(format!("rok-run-{}-{n}", std::process::id()));
        match builder.create(&folder) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            made => return made.map(|()| folder).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", all.display()))),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{}: every name is taken", all.display())))
}

fn ended(status: ExitStatus, last: Vec<u8>, stdout: Kept, stderr: Kept) -> Ended {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(not(unix))]
    let signal = None;
    let code = signal.map_or_else(|| status.code().unwrap_or(1), |signal| 128 + signal);
    // As the system does: the low 8 bits.
    Ended { code: code.to_le_bytes()[0], signal, stopped: None, last, stdout, stderr }
}

/// Of a function's symbol and a node of its tree, the place as `path:line:column`.
type Places<'a> = &'a (dyn Fn(&str, u32) -> Option<String> + Sync);

/// Passes on what the program writes to its error output, at once, but for a last line that says why it stopped. A line
/// of `debug` begins with its place in the source.
fn relay(mut from: impl Read, places: Places<'_>) -> Vec<u8> {
    let mut held = Held::new(places);
    let mut bytes = [0; 4096];
    loop {
        match from.read(&mut bytes) {
            Ok(0) => return held.line,
            Ok(n) => print(held.pass(&bytes[..n])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return held.line,
        }
    }
}

/// To the error output. If that is closed, there is nobody to tell.
fn print(bytes: Vec<u8>) {
    let _ = io::stderr().lock().write_all(&bytes);
}

/// The longest line that is held back, or kept as the last one, in bytes. A panic is far shorter, unless its function's name is that long.
const LONGEST: usize = 4096;

/// Holds back a line that says why a program stopped, for as long as nothing comes after it, and the start of one that
/// `debug` writes until its place is there, which comes in pieces.
struct Held<'a> {
    line: Vec<u8>,
    /// In the middle of another line.
    passing: bool,
    places: Places<'a>,
    /// The start of the lines of each `debug` that has a place, and what is shown for it: one may write very many.
    known: HashMap<Vec<u8>, Vec<u8>>,
}

impl<'a> Held<'a> {
    fn new(places: Places<'a>) -> Self {
        Held { line: Vec::new(), passing: false, places, known: HashMap::new() }
    }

    /// The start of a line of `debug`, with its place in the source if that is known.
    fn placed(&mut self, start: &[u8]) -> Vec<u8> {
        if let Some(shown) = self.known.get(start) {
            return shown.clone();
        }
        let Some(place) = debugged(start).and_then(|(symbol, node)| (self.places)(symbol, node)) else { return start.to_vec() };
        let shown = format!("{place}: debug: ").into_bytes();
        self.known.insert(start.to_vec(), shown.clone());
        shown
    }

    /// What of all that came so far can be passed on now.
    fn pass(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = std::mem::take(&mut self.line);
        rest.extend_from_slice(bytes);
        while !rest.is_empty() {
            let end = rest.iter().position(|&b| b == b'\n').map(|i| i + 1);
            let line = &rest[..end.unwrap_or(rest.len())];
            let begins = |with: &str| !self.passing && with.as_bytes().starts_with(&line[..line.len().min(with.len())]);
            if begins(DEBUG) {
                if let Some(value) = line.windows(2).position(|w| w == b": ").map(|i| i + 2) {
                    out.append(&mut self.placed(&rest[..value]));
                    rest.drain(..value);
                    self.passing = true;
                    continue;
                }
                if end.is_none() && rest.len() <= LONGEST {
                    self.line = rest;
                    break;
                }
            }
            let stop = begins(PANIC) && line.len() <= LONGEST;
            if stop && end.is_none_or(|end| end == rest.len()) {
                self.line = rest;
                break;
            }
            let after = rest.split_off(end.unwrap_or(rest.len()));
            out.append(&mut rest);
            self.passing = end.is_none();
            rest = after;
        }
        out
    }
}

/// The first bytes of an output, how many more there were, and its last line: that says why a program stopped, however much
/// it wrote before.
#[derive(Default)]
struct Kept {
    first: Vec<u8>,
    omitted: usize,
    /// With its line break if that came. Of a line longer than [`LONGEST`], only so much, and never the break.
    last: Vec<u8>,
    /// Whether that line is over, so that the next byte begins another.
    over: bool,
}

impl Kept {
    /// Reads to the end, so that the program never waits for a reader. An error ends it too: what came is kept.
    fn read(mut from: impl Read) -> Kept {
        let mut kept = Kept::default();
        let mut bytes = [0; 4096];
        loop {
            match from.read(&mut bytes) {
                Ok(0) => return kept,
                Ok(n) => {
                    let room = n.min(KEPT - kept.first.len());
                    kept.first.extend_from_slice(&bytes[..room]);
                    kept.omitted = kept.omitted.saturating_add(n - room);
                    kept.end_with(&bytes[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return kept,
            }
        }
    }

    /// Takes the next bytes, at least one, into the last line.
    fn end_with(&mut self, bytes: &[u8]) {
        let (&end, before) = bytes.split_last().expect("a read of nothing is the end");
        let start = before.iter().rposition(|&b| b == b'\n').map(|i| i + 1);
        if start.is_some() || self.over {
            self.last.clear();
        }
        let line = &before[start.unwrap_or(0)..];
        self.last.extend_from_slice(&line[..line.len().min(LONGEST - self.last.len())]);
        if self.last.len() < LONGEST {
            self.last.push(end);
        }
        self.over = end == b'\n';
    }
}

/// Reads what the program writes until it ends, or until it is to be stopped.
fn watch(mut child: Child, limit: Option<Duration>, places: Places<'_>, context: &Context) -> io::Result<Ended> {
    let until = limit.map(|limit| Instant::now() + limit);
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (done, wait) = mpsc::channel::<()>();
    let mut stopped = None;
    let text = context.text;
    let (stdout, stderr, line) = std::thread::scope(|scope| {
        let also = done.clone();
        let stdout = scope.spawn(move || {
            let kept = stdout.map(Kept::read);
            drop(also);
            kept.unwrap_or_default()
        });
        let stderr = scope.spawn(move || {
            let (mut kept, mut line) = (Kept::default(), Vec::new());
            match stderr {
                Some(stderr) if text => line = relay(stderr, places),
                Some(stderr) => kept = Kept::read(stderr),
                None => {}
            }
            drop(done);
            (kept, line)
        });
        // Until both have dropped their ends.
        while stopped.is_none() {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            // As text nobody can go or cancel, so without a limit nothing wakes up.
            let next = if text { left } else { Some(left.map_or(LOOK, |left| left.min(LOOK))) };
            let ended = next.map_or_else(|| wait.recv().map_err(|_| Disconnected), |next| wait.recv_timeout(next));
            if ended == Err(Disconnected) {
                break;
            }
            stopped = if context.cancelled() {
                Some(Stopped::Cancelled)
            } else if context.caller.gone() {
                Some(Stopped::Gone)
            } else {
                limit.filter(|_| left.is_some_and(|left| left.is_zero())).map(Stopped::Limit)
            };
        }
        if stopped.is_some() {
            process::kill(&mut child, !text);
        }
        let (stderr, line) = stderr.join().unwrap_or_default();
        (stdout.join().unwrap_or_default(), stderr, line)
    });
    let last = if text { line } else { stderr.last.clone() };
    let mut held = Held::new(places);
    let mut first = held.pass(&stderr.first);
    first.append(&mut held.line);
    let stderr = Kept { first, ..stderr };
    Ok(Ended { stopped, ..ended(process::end(&mut child)?, last, stdout, stderr) })
}

/// Says why a program was stopped, unless whoever stopped it knows: at which line, if it stopped itself.
pub(super) fn explain(ended: &Ended, program: &mut Program, context: &mut Context) {
    if ended.stop().is_some_and(|stop| program.stopped(&stop, context)) {
        return;
    }
    if context.text {
        print(ended.last.clone());
    }
    match ended.stopped {
        Some(Stopped::Limit(limit)) => {
            let seconds = limit.as_secs();
            let message = format!("the program was stopped, as it still ran after {seconds} s: `timeout` gives it longer");
            context.failed_at_all(message, Exit::Done);
            return;
        }
        Some(Stopped::Gone) => {
            context.failed_at_all("the program was stopped, as the client has gone".into(), Exit::Done);
            return;
        }
        // Nobody reads the answer.
        Some(Stopped::Cancelled) => return,
        None => {}
    }
    // The user's own Ctrl-C, and a reader that has gone, as in `rok run a.rok | head`.
    let known = [2, 13];
    if let Some(signal) = ended.signal.filter(|signal| !known.contains(signal)) {
        let name = match signal {
            4 => " (SIGILL)",
            5 => " (SIGTRAP)",
            6 => " (SIGABRT)",
            9 => " (SIGKILL)",
            10 | 11 => {
                " (it ran out of stack, most likely: calls that nest too deep do that, and so does a value too large for it, such as a long array)"
            }
            15 => " (SIGTERM)",
            _ => "",
        };
        context.failed_at_all(format!("the program was ended by signal {signal}{name}"), Exit::Done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// However the bytes are cut, all come out in order, and only a last line that says why is held.
    #[test]
    fn only_a_last_line_that_says_why_is_held_back() {
        let long = format!("panic: {}\n", "x".repeat(LONGEST));
        for (all, held) in [
            ("a\npanic: x\n", "panic: x\n"),
            ("panic: x\nb\n", ""),
            ("panic: x\npanic: y\n", "panic: y\n"),
            ("a panic: x\n", ""),
            ("a\npan", "pan"),
            ("\n\npanic: ", "panic: "),
            ("pants\n", ""),
            (&long, ""),
            ("", ""),
        ] {
            for cut in 1..=all.len().clamp(1, 20) {
                let mut state = Held::new(&|_, _| None);
                let passed: Vec<u8> = all.as_bytes().chunks(cut).flat_map(|part| state.pass(part)).collect();
                assert_eq!(
                    (passed.as_slice(), state.line.as_slice()),
                    (&all.as_bytes()[..all.len() - held.len()], held.as_bytes()),
                    "{cut}"
                );
            }
        }
    }

    /// However the bytes are cut, the start of each line of `debug` is replaced, and nothing else is.
    #[test]
    fn a_line_of_debug_gets_its_place() {
        let places = |symbol: &str, node: u32| (symbol == "f").then(|| format!("a.rok:{node}:1"));
        let long = format!("debug at node {}\n", "1".repeat(LONGEST));
        for (all, shown, held) in [
            ("debug at node 3 of f: 12\n", "a.rok:3:1: debug: 12\n", ""),
            ("debug at node 3 of f: a: b\nx\n", "a.rok:3:1: debug: a: b\nx\n", ""),
            ("debug at node 3 of f: \ndebug at node 4 of f: 1\n", "a.rok:3:1: debug: \na.rok:4:1: debug: 1\n", ""),
            ("debug at node 3 of f: 1\npanic: x\n", "a.rok:3:1: debug: 1\n", "panic: x\n"),
            ("panic: x\ndebug at node 3 of f: 1\n", "panic: x\na.rok:3:1: debug: 1\n", ""),
            // A value that begins like a line of its own.
            ("debug at node 3 of f: panic: x\n", "a.rok:3:1: debug: panic: x\n", ""),
            ("debug at node 3 of f: debug at node 4 of f: 1\n", "a.rok:3:1: debug: debug at node 4 of f: 1\n", ""),
            // Of a function that isn't there, in the middle of a line, or cut off.
            ("debug at node 3 of g: 1\n", "debug at node 3 of g: 1\n", ""),
            ("a debug at node 3 of f: 1\n", "a debug at node 3 of f: 1\n", ""),
            ("debug at node x of f: 1\n", "debug at node x of f: 1\n", ""),
            ("debug at node 3\nb", "debug at node 3\nb", ""),
            ("debug at node 3 of f:", "", "debug at node 3 of f:"),
            (&long, &long, ""),
        ] {
            for cut in 1..=all.len().min(30) {
                let mut state = Held::new(&places);
                let passed: Vec<u8> = all.as_bytes().chunks(cut).flat_map(|part| state.pass(part)).collect();
                assert_eq!((passed.as_slice(), state.line.as_slice()), (shown.as_bytes(), held.as_bytes()), "{cut}: {all}");
            }
        }
    }

    /// Rok programs can't start others yet, so this is a shell's. The other one holds the outputs open until it is killed too.
    #[cfg(unix)]
    #[test]
    fn whatever_the_program_started_is_stopped_with_it() {
        let caller = super::super::Caller::default();
        let context = Context::new("run", false, &caller);
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 60 & wait"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Time for the shell to start the other one. If it takes longer, this only sees less.
        let limit = Duration::from_millis(500);
        let start = Instant::now();
        let ended = watch(process::start(&mut command, true).unwrap(), Some(limit), &|_, _| None, &context).unwrap();
        assert_eq!((ended.code, ended.stopped), (128 + 9, Some(Stopped::Limit(limit))));
        assert!(start.elapsed() < Duration::from_secs(20), "it waited for the other one");
    }

    #[test]
    fn where_nobody_can_press_ctrl_c_there_is_a_time_limit() {
        let asked = Some(Duration::from_secs(5));
        assert_eq!([limit_of(None, true), limit_of(None, false)], [None, Some(LIMIT)]);
        assert_eq!([limit_of(asked, true), limit_of(asked, false)], [asked; 2]);
        assert!(super::super::build::RUN.args.iter().any(|a| a.help.contains(&format!("By default {} with `--json`", LIMIT.as_secs()))));
    }

    #[test]
    fn a_long_output_is_cut_and_counted() {
        let kept = Kept::read(io::repeat(b'x').take(KEPT as u64 + 5000));
        assert_eq!((kept.first.len(), kept.omitted, kept.last.len()), (KEPT, 5000, LONGEST));
    }

    /// Gives at most so many bytes at once.
    struct Pieces<'a>(&'a [u8], usize);

    impl Read for Pieces<'_> {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            let n = self.1.min(to.len());
            self.0.read(&mut to[..n])
        }
    }

    /// However the bytes are cut, and however many came before.
    #[test]
    fn the_last_line_is_kept_whatever_came_before() {
        let (flood, long) = ("debug at node 3 of f: 1\n".repeat(KEPT / 10), "x".repeat(LONGEST - 1));
        for (before, last) in [
            ("", ""),
            ("", "a"),
            ("", "a\n"),
            ("a\n", "\n"),
            ("a\n", "b"),
            ("a\n\n", "panic: x\n"),
            ("a\n", &format!("{long}\n")),
            (&format!("{long}yy\n"), "panic: x\n"),
            (&flood, "panic: x\n"),
        ] {
            let all = format!("{before}{last}");
            for cut in [1, 2, 3, 7, 4096] {
                let kept = Kept::read(Pieces(all.as_bytes(), cut));
                let same = (kept.last == last.as_bytes(), kept.first.len() + kept.omitted == all.len());
                assert_eq!(same, (true, true), "{cut}: {}", String::from_utf8_lossy(&kept.last));
            }
        }
        // One that is too long is never taken for a whole one.
        for cut in [1, 7, 4096] {
            let kept = Kept::read(Pieces(format!("a\n{long}yy\n").as_bytes(), cut));
            assert!(kept.last == format!("{long}y").as_bytes(), "{cut}");
        }
    }

    /// A text shown by `debug` can look like a panic. Only what traps has written one.
    #[test]
    fn only_a_trap_has_a_reason() {
        let of = |signal| {
            let last = b"panic: integer overflow at node 5 of main\n".to_vec();
            Ended { code: 1, signal, stopped: None, last, stdout: Kept::default(), stderr: Kept::default() }
        };
        for (signal, stopped) in [(None, false), (Some(4), true), (Some(5), true), (Some(9), false), (Some(10), false), (Some(11), false)] {
            assert_eq!(of(signal).stop().is_some(), stopped, "{signal:?}");
        }
    }
}
