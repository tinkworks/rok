//! Running a program that was just made: from a file that is gone as soon as it has started.

use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use std::{env, fs};

use super::json::Json;
use super::program::{PANIC, Program, Stop};
use super::{Context, Exit};
use crate::link::{Image, write};

/// How much of what a program writes to each of its outputs goes into the JSON answer, in bytes: the first of it.
const KEPT: usize = 64 << 10;

/// How often a cancelled call is looked for while a program runs.
const CANCELLED: Duration = Duration::from_millis(50);

/// How a program ended.
pub(super) struct Ended {
    /// Its own exit code, or 128 and the signal's number.
    pub(super) code: u8,
    signal: Option<i32>,
    /// The line about why it stopped, if that was the last thing it wrote to its error output. Not printed yet.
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
        fields
    }
}

/// Runs the image in the current folder and waits for its end. As text it has the terminal: rok only reads its error
/// output on the way. Else nobody could tell its output from rok's, so both are kept, and it reads nothing.
pub(super) fn launch(image: &Image, name: &Path, args: &[std::ffi::OsString], context: &mut Context) -> Result<Ended, Exit> {
    let folder = folder().map_err(|e| context.failed_at_all(format!("no folder for the program: {e}"), Exit::Input))?;
    let path = folder.join(name);
    let mut command = Command::new(&path);
    command.args(args).stderr(Stdio::piped());
    if !context.text {
        command.stdin(Stdio::null()).stdout(Stdio::piped());
    }
    // Once this returns, the program has started and doesn't need the file. So whatever ends rok, nothing is left.
    let child = write(&path, image).and_then(|()| command.spawn());
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&folder);
    let ended = child.and_then(|child| if context.text { relay(child) } else { keep(child, context) });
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
    Ended { code: code.to_le_bytes()[0], signal, last, stdout, stderr }
}

/// Passes on what the program writes to its error output, at once, but for a last line that says why it stopped.
fn relay(mut child: Child) -> io::Result<Ended> {
    let mut held = Held::default();
    if let Some(mut stderr) = child.stderr.take() {
        let mut bytes = [0; 4096];
        loop {
            match stderr.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => print(held.pass(&bytes[..n])),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(ended(child.wait()?, held.line, Kept::default(), Kept::default()))
}

/// To the error output. If that is closed, there is nobody to tell.
fn print(bytes: Vec<u8>) {
    let _ = io::stderr().lock().write_all(&bytes);
}

/// The longest line that is held back, in bytes.
const LONGEST: usize = 4096;

/// Holds back a line that says why a program stopped, for as long as nothing comes after it.
#[derive(Default)]
struct Held {
    line: Vec<u8>,
    /// In the middle of another line.
    passing: bool,
}

impl Held {
    /// What of all that came so far can be passed on now.
    fn pass(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = std::mem::take(&mut self.line);
        rest.extend_from_slice(bytes);
        while !rest.is_empty() {
            let end = rest.iter().position(|&b| b == b'\n').map(|i| i + 1);
            let start = &rest[..rest.len().min(PANIC.len())];
            let stop = !self.passing && PANIC.as_bytes().starts_with(start) && end.unwrap_or(rest.len()) <= LONGEST;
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

/// The first bytes of an output, and how many more there were.
#[derive(Default)]
struct Kept {
    first: Vec<u8>,
    omitted: usize,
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
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return kept,
            }
        }
    }
}

/// Keeps what the program writes. A cancelled call kills it.
fn keep(mut child: Child, context: &Context) -> io::Result<Ended> {
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (done, wait) = mpsc::channel::<()>();
    let (stdout, stderr) = std::thread::scope(|scope| {
        let also = done.clone();
        let stdout = scope.spawn(move || {
            let kept = stdout.map(Kept::read);
            drop(also);
            kept
        });
        let stderr = scope.spawn(move || {
            let kept = stderr.map(Kept::read);
            drop(done);
            kept
        });
        // Until both have dropped their ends.
        while wait.recv_timeout(CANCELLED) == Err(RecvTimeoutError::Timeout) {
            if context.cancelled() {
                let _ = child.kill();
            }
        }
        (stdout.join().ok().flatten().unwrap_or_default(), stderr.join().ok().flatten().unwrap_or_default())
    });
    let last = stderr.first.split_inclusive(|&b| b == b'\n').next_back().unwrap_or_default().to_vec();
    Ok(ended(child.wait()?, last, stdout, stderr))
}

/// Says why a program was stopped, unless whoever stopped it knows: at which line, if it stopped itself.
pub(super) fn explain(ended: &Ended, program: &mut Program, context: &mut Context) {
    if ended.signal.is_some() && Stop::read(&ended.last).is_some_and(|stop| program.stopped(&stop, context)) {
        return;
    }
    if context.text {
        print(ended.last.clone());
    }
    // The user's own Ctrl-C, and a reader that has gone, as in `rok run a.rok | head`.
    let known = [2, 13];
    if let Some(signal) = ended.signal.filter(|signal| !known.contains(signal)) {
        let name = match signal {
            4 => " (SIGILL)",
            5 => " (SIGTRAP)",
            6 => " (SIGABRT)",
            9 => " (SIGKILL)",
            10 | 11 => " (memory it may not use: calls that nest without end do this)",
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
                let mut state = Held::default();
                let passed: Vec<u8> = all.as_bytes().chunks(cut).flat_map(|part| state.pass(part)).collect();
                assert_eq!(
                    (passed.as_slice(), state.line.as_slice()),
                    (&all.as_bytes()[..all.len() - held.len()], held.as_bytes()),
                    "{cut}"
                );
            }
        }
    }

    #[test]
    fn a_long_output_is_cut_and_counted() {
        let kept = Kept::read(io::repeat(b'x').take(KEPT as u64 + 5000));
        assert_eq!((kept.first.len(), kept.omitted), (KEPT, 5000));
    }
}
