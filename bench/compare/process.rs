//! Runs one command to its end, times it, and stops it when it takes too long.

use std::cell::RefCell;
use std::io::{Read as _, Write as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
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

/// All that a timed command sees of the environment. Cargo, make and a build queue put more there, and some of it
/// changes a time: through `MAKEFLAGS` or `CARGO_MAKEFLAGS`, rustc starts only as many threads as they allow.
pub(crate) const ENVIRONMENT: &[&str] = &["DEVELOPER_DIR", "HOME", "PATH", "TMPDIR"];

/// Cleans up when the harness ends, however it ends: Ctrl-C reaches the harness, but not a command in a group of its
/// own, and without `unsafe` or a dependency the harness can't handle a signal. Each line it reads is the group that
/// runs now, or empty. The input ends with the harness. `kill -s`, because dash takes no `kill -KILL -- -1`.
pub(crate) const GUARD: &str = r#"trap '' HUP INT TERM
group=
while read -r line; do group=$line; done
if [ -n "$group" ]; then
    kill -s KILL -- "-$group"
    tries=0
    while [ "$tries" -lt 100 ] && kill -s 0 -- "-$group"; do
        sleep 0.1
        tries=$((tries + 1))
    done
fi
exec /bin/rm -rf -- "$1""#;

/// Runs the commands that are timed, one at a time. When it goes, or the harness is stopped, the command that still
/// runs is stopped and the work folder removed.
pub(crate) struct Runner {
    limit: Duration,
    guard: Child,
    /// `None` only while it is dropped.
    groups: RefCell<Option<ChildStdin>>,
}

impl Runner {
    pub(crate) fn new(limit: Duration, work: &Path) -> Result<Self, String> {
        let mut guard = Command::new("/bin/sh")
            .args(["-c", GUARD, "sh"])
            .arg(work)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("/bin/sh: {e}"))?;
        let groups = RefCell::new(guard.stdin.take());
        Ok(Self { limit, guard, groups })
    }

    /// Runs `command` with `ENVIRONMENT` and `more` only. An exit status other than 0, and one that hangs for the limit, are errors.
    pub(crate) fn run(&self, command: &[String], more: &[(String, String)]) -> Result<Done, String> {
        let (program, args) = command.split_first().ok_or("an empty command")?;
        let mut command = Command::new(program);
        command.args(args).env_clear();
        command.envs(ENVIRONMENT.iter().filter_map(|name| Some((name, std::env::var_os(name)?))));
        command.envs(more.iter().map(|(name, value)| (name, value)));
        let done = run(program, &mut command, self.limit, |group| self.tell(&group.to_string()));
        self.tell("");
        done
    }

    /// Without its guard a command is timed all the same, so an error is no reason to stop.
    fn tell(&self, group: &str) {
        if let Some(groups) = self.groups.borrow_mut().as_mut() {
            let _ = groups.write_all(format!("{group}\n").as_bytes());
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        drop(self.groups.take());
        let _ = self.guard.wait();
    }
}

/// Runs `command` and tells `started` its process group.
fn run(program: &str, command: &mut Command, limit: Duration, started: impl FnOnce(u32)) -> Result<Done, String> {
    let start = Instant::now();
    // Its own process group, so that what it started can be stopped with it.
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let group = child.id();
    started(group);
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

/// What a command prints, trimmed, if it works. For facts about the machine, not for timing: it gets the whole
/// environment, which rustup and git may need.
pub(crate) fn output(command: &[&str]) -> Option<String> {
    let (program, args) = command.split_first()?;
    let done = run(program, Command::new(program).args(args), Duration::from_secs(30), |_| {}).ok()?;
    Some(String::from_utf8(done.stdout).ok()?.trim().to_owned())
}

/// The same, for a command that has to print something.
pub(crate) fn answer(command: &[&str]) -> Option<String> {
    output(command).filter(|text| !text.is_empty())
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
