//! What the controller needs of the process it controls. docs/debug.md says how macOS, Linux and a remote stub
//! do each part.

use std::fmt;
use std::sync::Arc;

/// A thread, by the number the system gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThreadId(pub u64);

/// The general registers of an aarch64 thread. Vector registers get a method of their own once a local variable
/// can be in one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registers {
    pub pc: u64,
    pub sp: u64,
    /// x0 to x30.
    pub x: [u64; 31],
}

impl Registers {
    /// x29.
    pub fn frame_pointer(&self) -> u64 {
        self.x[29]
    }

    /// x30: the return address, until a function makes a call of its own.
    pub fn link(&self) -> u64 {
        self.x[30]
    }
}

/// Which memory an address is in, as MIR's pointers say (docs/design.md, choice 3). A GPU adds more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Space {
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    /// Ended by the system, by this signal.
    Signal(i32),
    /// The system doesn't say how. macOS tells only a process's parent, so not a debugger that attached.
    Unknown,
}

/// Why `wait` returned. Every thread is stopped then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The thread is about to run the instruction at a breakpoint: its pc is the breakpoint's address.
    Breakpoint(ThreadId),
    /// `step` is done.
    Stepped(ThreadId),
    /// The program's own `brk`, at the thread's pc: how a rok program panics.
    Trap(ThreadId),
    /// Another exception, such as a bad address, and what the system calls it. A signal that is no fault of the
    /// thread's, such as `SIGCHLD`, is no stop: the implementation passes it on and goes on waiting.
    Fault(ThreadId, String),
    /// `Pause::pause` was called.
    Paused,
    Exited(Exit),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessError {
    /// Nothing can be read, or written, at this address.
    Memory(u64),
    NoThread(ThreadId),
    /// What this kind of process can't do.
    Unsupported(&'static str),
    /// The system's or the connection's own error.
    Failed(String),
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory(at) => write!(f, "no memory at {at:#x}"),
            Self::NoThread(t) => write!(f, "there is no thread {}", t.0),
            Self::Unsupported(what) => write!(f, "this process can't {what}"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ProcessError {}

/// Stops a running process from another thread than the one in `wait`.
pub trait Pause: Send + Sync {
    /// Makes `wait` return `Stop::Paused` soon, or, if the process is stopped, the `wait` after the next `run`. Any number
    /// of calls before that `wait` returns are one. It works too when every thread waits in the system.
    fn pause(&self);
}

/// A process under control. One thread makes every call, because Linux's ptrace demands it; only `Pause` is for
/// others. It is stopped when it is handed over. Between `run` or `step` and the return of `wait`, only `wait` and
/// `Pause` may be called. After `Stop::Exited`, nothing may.
pub trait Process {
    /// What the system added to every address of the executable when it loaded it.
    fn slide(&self) -> u64;

    fn threads(&mut self) -> Result<Vec<ThreadId>, ProcessError>;

    /// Asked for more than once at the same stop, so an implementation keeps what the system told it.
    fn registers(&mut self, thread: ThreadId) -> Result<Registers, ProcessError>;

    /// Fills `to` from memory, or fails. Where a breakpoint is, it gives the program's own bytes.
    fn read(&mut self, space: Space, at: u64, to: &mut [u8]) -> Result<(), ProcessError>;

    /// Replaces machine code, for an edit while the program runs. The code isn't what a thread stands in, and
    /// breakpoints in it stay.
    fn write_code(&mut self, at: u64, code: &[u8]) -> Result<(), ProcessError>;

    /// Stops every thread that gets to `at`. How is the implementation's choice: a trap instruction or a
    /// breakpoint register. The controller sets an address once, and clears only what it set.
    fn set_breakpoint(&mut self, at: u64) -> Result<(), ProcessError>;

    /// A stop at `at` that another thread has reached and `wait` hasn't returned yet is dropped.
    fn clear_breakpoint(&mut self, at: u64) -> Result<(), ProcessError>;

    /// Lets every thread run. Any that gets to a breakpoint, or stands at one, stops there, except those in `pass`: the
    /// user has seen them where they stand. docs/debug.md has the reasons for each of these rules.
    ///
    /// - A thread in `pass` that stands at a breakpoint which is set goes past it: it runs the instruction there first,
    ///   and has done so when `wait` returns, even if another thread stops or a pause comes. Only the program's end
    ///   comes before that.
    /// - Any other thread in `pass` just runs, with no promise that it gets anywhere: it may be waiting in the system.
    /// - A `Breakpoint` of a thread in `pass` that `wait` hasn't returned yet is dropped.
    /// - A `Trap` or `Fault` that `wait` hasn't returned yet is never dropped, whether or not its thread is in `pass`. The
    ///   thread stays where it is, and this `wait` or a later one returns it.
    /// - A `Trap` or `Fault` that `wait` has returned is passed on to the program, as if there were no debugger: its own
    ///   handler gets it, or it ends the program.
    fn run(&mut self, pass: &[ThreadId]) -> Result<(), ProcessError>;

    /// Lets one thread run the one instruction at its pc, whatever is set there. The others stay as they are. `wait` then
    /// gives `Stepped`, `Trap`, `Fault` or `Exited`; a pause waits for a `wait` after a later `run`. Stops that `wait` hasn't
    /// returned yet, and those it has, are treated as by `run` with this thread in `pass`. The controller asks for it only in
    /// rok's own code, where no instruction waits.
    fn step(&mut self, thread: ThreadId) -> Result<(), ProcessError>;

    /// Blocks until something happens. Called only after `run` or `step`, once for each. When several threads stop at once, the others' stops come from later calls,
    /// each after another `run`. The program's end is one of the things: on macOS that is no exception, so it has to be
    /// asked for beside them.
    fn wait(&mut self) -> Result<Stop, ProcessError>;

    fn pauser(&self) -> Arc<dyn Pause>;

    /// Lets the process go on by itself. The controller has cleared its breakpoints, or tried to: those that are left
    /// are the implementation's to try again, as each would end the program.
    fn detach(&mut self) -> Result<(), ProcessError>;

    fn kill(&mut self) -> Result<(), ProcessError>;
}
