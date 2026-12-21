//! Runs one command to its end, times it, and stops it when it takes too long.

use std::io::Read as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) struct Done {
    /// From before the process is started until it has ended.
    pub(crate) elapsed: Duration,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
}

/// How long a killed command may take to be gone.
const GONE: Duration = Duration::from_secs(10);

/// Runs `command`. An exit status other than 0, and one that hangs for `limit`, are errors.
pub(crate) fn run(command: &[String], limit: Duration) -> Result<Done, String> {
    let (program, args) = command.split_first().ok_or("an empty command")?;
    let start = Instant::now();
    // Its own process group, so that what it started can be stopped with it.
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let group = child.id();
    let (mut out, mut err) = (child.stdout.take().ok_or("no stdout")?, child.stderr.take().ok_or("no stderr")?);
    let (send, ended) = channel();
    // The thread waits for the end, so the time is taken there and not after a poll.
    thread::spawn(move || {
        let errors = thread::spawn(move || {
            let mut text = Vec::new();
            err.read_to_end(&mut text).map(|_| text)
        });
        let mut stdout = Vec::new();
        let read = out.read_to_end(&mut stdout);
        let status = child.wait();
        let elapsed = start.elapsed();
        let stderr = errors.join().unwrap_or_else(|_| Ok(Vec::new()));
        let result = read.and(status).and_then(|status| Ok((status, elapsed, stdout, stderr?)));
        // Nobody listens any more if even the kill took too long.
        let _ = send.send(result);
    });
    let result = match ended.recv_timeout(limit) {
        Ok(result) => result,
        Err(RecvTimeoutError::Disconnected) => return Err(format!("{program}: lost")),
        Err(RecvTimeoutError::Timeout) => {
            // std can only kill the process itself, and a group only through `unsafe`.
            let killed = Command::new("/bin/kill").args(["-KILL", "--", &format!("-{group}")]).stderr(Stdio::null()).status();
            let gone = ended.recv_timeout(GONE).is_ok();
            let left = if gone { String::new() } else { format!(", and could not be stopped ({killed:?})") };
            return Err(format!("still running after {limit:?}{left}"));
        }
    };
    let (status, elapsed, stdout, stderr) = result.map_err(|e| format!("{program}: {e}"))?;
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    if status.success() { Ok(Done { elapsed, stdout, stderr }) } else { Err(failure(status, &stderr)) }
}

/// Why a command failed, in one line: its status and the first error it printed.
fn failure(status: ExitStatus, stderr: &str) -> String {
    let status = match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit status {code}"),
        (None, signal) => format!("signal {}", signal.unwrap_or_default()),
    };
    let line = stderr.lines().find(|l| l.contains("error")).or_else(|| stderr.lines().find(|l| !l.trim().is_empty()));
    line.map_or(status.clone(), |line| format!("{status}: {}", line.trim()))
}

/// What a command prints, trimmed, if it works. For facts about the machine, not for timing.
pub(crate) fn answer(argv: &[&str]) -> Option<String> {
    let argv: Vec<String> = argv.iter().map(|&a| a.to_owned()).collect();
    let done = run(&argv, Duration::from_secs(30)).ok()?;
    let text = String::from_utf8(done.stdout).ok()?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Bytes of peak memory, from what `/usr/bin/time` printed: `-l` on macOS, `-v` elsewhere (GNU time).
pub(crate) fn peak_memory(stderr: &str) -> Option<u32> {
    stderr.lines().rev().find_map(|line| {
        let line = line.trim();
        if let Some(bytes) = line.strip_suffix("maximum resident set size") {
            return bytes.trim().parse().ok();
        }
        let kib: u32 = line.strip_prefix("Maximum resident set size (kbytes):")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    })
}
