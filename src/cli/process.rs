//! The one program that rok runs at a time, and what ends it with rok: a signal that ends rok ends the program too.

use std::io;
use std::process::{Child, Command, ExitStatus};

#[cfg(unix)]
pub(super) use unix::{end, kill, start};

#[cfg(unix)]
mod unix {
    use std::os::unix::process::CommandExt as _;
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, kill_process_group, waitid};
    use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    use signal_hook::iterator::Signals;
    use signal_hook::low_level::emulate_default_handler;

    use super::{Child, Command, ExitStatus, io};

    /// The program that runs, for the thread that waits for signals.
    static STATE: Mutex<State> = Mutex::new(State { running: None, ended_by: None });

    struct State {
        running: Option<Running>,
        /// The signal that ends rok, once the program has ended.
        ended_by: Option<i32>,
    }

    #[derive(Clone, Copy)]
    struct Running {
        pid: Pid,
        /// Whether it leads a process group of its own, and nobody but rok sees how it ends.
        own_group: bool,
    }

    fn state() -> MutexGuard<'static, State> {
        STATE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a program. In a group of its own, all that it starts can be killed with it; but the terminal's Ctrl-C and its
    /// input are for rok's group, so a program that has the terminal stays in that.
    pub(in super::super) fn start(command: &mut Command, own_group: bool) -> io::Result<Child> {
        watch()?;
        if own_group {
            command.process_group(0);
        }
        // Held until the program is known, so that no signal falls between.
        let mut state = state();
        let child = command.spawn()?;
        state.running = Some(Running { pid: Pid::from_child(&child), own_group });
        Ok(child)
    }

    /// Kills a program that `start` started, and all in its group if it has one of its own. It must not have been waited for.
    pub(in super::super) fn kill(child: &mut Child, own_group: bool) {
        let pid = Pid::from_child(child);
        // An error means that there is nobody left.
        let _ = if own_group { kill_process_group(pid, Signal::KILL) } else { kill_process(pid, Signal::KILL) };
    }

    /// Waits for the program's end. If rok got a signal meanwhile, that ends rok here, as if it had never been caught.
    pub(in super::super) fn end(child: &mut Child) -> io::Result<ExitStatus> {
        // Its number stays its own until it is waited for, so first only look: a signal passed on must not reach another.
        let id = Pid::from_child(child);
        while let Err(e) = waitid(WaitId::Pid(id), WaitIdOptions::EXITED | WaitIdOptions::NOWAIT) {
            if e != rustix::io::Errno::INTR {
                return Err(e.into());
            }
        }
        let mut state = state();
        state.running = None;
        let status = child.wait();
        if let Some(signal) = state.ended_by {
            emulate_default_handler(signal)?;
        }
        status
    }

    /// Starts the thread that waits for signals, once.
    fn watch() -> io::Result<()> {
        static WATCHES: OnceLock<Result<(), String>> = OnceLock::new();
        let start = || {
            let mut signals = Signals::new([SIGHUP, SIGINT, SIGQUIT, SIGTERM])?;
            std::thread::Builder::new().spawn(move || signals.forever().for_each(caught)).map(|_| ())
        };
        WATCHES.get_or_init(|| start().map_err(|e: io::Error| e.to_string())).clone().map_err(io::Error::other)
    }

    fn caught(signal: i32) {
        let mut state = state();
        let Some(Running { pid, own_group }) = state.running else {
            // Between two calls of `rok mcp`.
            let _ = emulate_default_handler(signal);
            return;
        };
        state.ended_by = Some(signal);
        let _ = match Signal::from_named_raw(signal) {
            Some(signal) if !own_group => kill_process(pid, signal),
            _ => kill_process_group(pid, Signal::KILL),
        };
    }
}

#[cfg(not(unix))]
pub(super) fn start(command: &mut Command, _: bool) -> io::Result<Child> {
    command.spawn()
}

#[cfg(not(unix))]
pub(super) fn kill(child: &mut Child, _: bool) {
    // An error means that it has ended.
    let _ = child.kill();
}

#[cfg(not(unix))]
pub(super) fn end(child: &mut Child) -> io::Result<ExitStatus> {
    child.wait()
}
