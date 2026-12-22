//! A process for the debugger's tests: the machine of `tests/emulator`, with threads, breakpoints, single steps, pauses, and
//! an address the system slid the program to. It fails the test when the controller breaks a rule of `Process`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rok::debug::{Exit, Pause, Process, ProcessError, Registers, Space, Stop, ThreadId};

pub(crate) use crate::emulator::BASE;
use crate::emulator::{Machine, STACK, STACK_SIZE, SYSTEM, load};
use crate::program::Rng;

/// Fewer than this many instructions run between a late pause and its stop.
const LATEST: usize = 40;

/// The most turns of one `wait`: some seconds of them, far more than any test needs. So a pause that got lost fails the test,
/// where it would go on for ever.
const MOST: u64 = 1 << 26;

struct Thread {
    pc: u64,
    cpu: Machine,
    done: bool,
    /// The signal it has been stopped by, which ends the program if the thread goes on.
    signal: Option<i32>,
    /// Instructions it has done. A call of the system is one.
    executed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    Stopped,
    Run(Vec<ThreadId>),
    Step(ThreadId),
    Over,
}

/// Set by `Pause`, taken by `wait`.
#[derive(Default)]
struct Flag(AtomicBool);

impl Pause for Flag {
    fn pause(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

pub(crate) struct Fake {
    slide: u64,
    threads: Vec<Thread>,
    /// Whose turn it is.
    turn: usize,
    mode: Mode,
    breakpoints: BTreeSet<u64>,
    /// Stops that `wait` hasn't returned yet.
    stops: VecDeque<Stop>,
    paused: Arc<Flag>,
    output: Sink,
    /// Pauses once the first thread has done so many instructions.
    pub(crate) pause_at: Option<u64>,
    /// Makes each `Pause` wait for some more instructions of the first thread, as many as this says.
    pub(crate) late: Option<Rng>,
    /// How often it was let go.
    pub(crate) resumed: usize,
    /// How many breakpoints there is room for.
    pub(crate) room: usize,
    /// How many times `clear_breakpoint` still fails.
    pub(crate) stuck: usize,
    /// The most breakpoints there were at once.
    pub(crate) most: usize,
    /// Threads, by index, that wait in the system: they run no instruction.
    pub(crate) blocked: Vec<usize>,
    /// How often `run` was called.
    pub(crate) runs: usize,
    /// Set when it is let go.
    pub(crate) let_go: Arc<AtomicBool>,
}

/// Takes what the program writes.
type Sink = Box<dyn FnMut(&[u8])>;

impl Fake {
    /// The linked file, loaded `slide` bytes from where it asks to be, and run by so many threads, each from its entry.
    pub(crate) fn new(file: &[u8], slide: u64, threads: usize, output: impl FnMut(&[u8]) + 'static) -> Self {
        let threads = (0..threads as u64).map(|i| {
            // The next one's stack is twice its size on.
            let cpu = Machine::new(load(file, slide), STACK + 2 * i * STACK_SIZE as u64);
            Thread { pc: cpu.image.entry, cpu, done: false, signal: None, executed: 0 }
        });
        Self {
            threads: threads.collect(),
            slide,
            turn: 0,
            mode: Mode::Stopped,
            breakpoints: BTreeSet::new(),
            stops: VecDeque::new(),
            paused: Arc::default(),
            output: Box::new(output),
            pause_at: None,
            late: None,
            resumed: 0,
            room: usize::MAX,
            stuck: 0,
            most: 0,
            blocked: Vec::new(),
            runs: 0,
            let_go: Arc::default(),
        }
    }

    /// Makes the first thread's frame pointer lead nowhere.
    pub(crate) fn lose_frame(&mut self) {
        self.threads[0].cpu.x[29] = 8;
    }

    /// Lets one thread get to a stop at the moment another one's is shown: a later `wait` has to tell it.
    pub(crate) fn stops_too(&mut self, i: usize) {
        let stop = loop {
            if self.breakpoints.contains(&self.threads[i].pc) {
                break Stop::Breakpoint(id(i));
            }
            if let Some(stop) = self.execute(i) {
                break stop;
            }
        };
        self.stops.push_back(stop);
    }

    pub(crate) fn planted(&self) -> usize {
        self.breakpoints.len()
    }

    pub(crate) fn executed(&self, thread: usize) -> u64 {
        self.threads[thread].executed
    }

    /// The bytes at an address with this protection, or on a stack.
    fn memory(&self, at: u64, need: u32) -> Option<&[u8]> {
        self.threads.iter().find_map(|t| t.cpu.find(at, need))
    }

    /// The instruction a thread is at. `None` in the system.
    pub(crate) fn word(&self, thread: usize) -> Option<u32> {
        let t = &self.threads[thread];
        (t.pc >= STACK).then(|| u32::from_le_bytes(*t.cpu.memory(t.pc, 4).first_chunk().unwrap()))
    }

    /// Runs one instruction of a thread, or one function of the system, and says why `wait` returns, if it does.
    fn execute(&mut self, i: usize) -> Option<Stop> {
        assert!(!self.blocked.contains(&i), "thread {i} waits in the system, so this would hang");
        let word = self.word(i);
        let t = &mut self.threads[i];
        if let Some(signal) = t.signal {
            return Some(self.exited(Exit::Signal(signal)));
        }
        assert_eq!(t.cpu.x[31] % 16, 0, "the stack pointer is aligned");
        match word {
            Some(w) if w & 0xffe0_001f == 0xd420_0000 => {
                t.signal = Some(5);
                return Some(Stop::Trap(id(i)));
            }
            Some(0) => {
                t.signal = Some(4);
                return Some(Stop::Fault(id(i), "undefined instruction".into()));
            }
            Some(w) => t.pc = t.cpu.instruction(t.pc, w),
            None => {
                // The entry returned, and the system exits with what it gave, or a function of the system.
                let name = t.pc.checked_sub(SYSTEM).map_or("_exit", |at| t.cpu.image.bound[usize::try_from(at / 4).unwrap()].as_str());
                match name {
                    "_exit" if i > 0 => {
                        t.done = true;
                        return None;
                    }
                    "_exit" => {
                        let code = i32::try_from(t.cpu.x[0] & 0xff).unwrap();
                        return Some(self.exited(Exit::Code(code)));
                    }
                    "_write" => {
                        let bytes = &t.cpu.memory(t.cpu.x[1], 1)[..usize::try_from(t.cpu.x[2]).unwrap()];
                        (self.output)(bytes);
                        t.cpu.x[0] = t.cpu.x[2];
                    }
                    name => panic!("a call of {name}"),
                }
                // What a system function may do to the registers it needn't keep.
                t.cpu.x[1..=17].fill(0xdead);
                t.pc = t.cpu.x[30];
            }
        }
        t.executed += 1;
        None
    }

    fn index(&self, thread: ThreadId) -> Result<usize, ProcessError> {
        let i = usize::try_from(thread.0).unwrap().checked_sub(100).filter(|i| self.threads.get(*i).is_some_and(|t| !t.done));
        i.ok_or(ProcessError::NoThread(thread))
    }

    fn exited(&mut self, exit: Exit) -> Stop {
        self.mode = Mode::Over;
        Stop::Exited(exit)
    }

    fn stopped(&self) {
        assert_eq!(self.mode, Mode::Stopped, "a call while the process runs");
    }

    fn drop_breakpoints(&mut self, of: &[ThreadId]) {
        self.stops.retain(|stop| !matches!(stop, Stop::Breakpoint(t) if of.contains(t)));
    }

    fn until_stop(&mut self) -> Stop {
        match self.mode.clone() {
            Mode::Stopped | Mode::Over => panic!("wait, but nothing runs"),
            Mode::Step(thread) => {
                self.drop_breakpoints(&[thread]);
                let own = |stop: &Stop| matches!(stop, Stop::Trap(t) | Stop::Fault(t, _) if *t == thread);
                if let Some(at) = self.stops.iter().position(own) {
                    return self.stops.remove(at).unwrap();
                }
                let i = self.index(thread).unwrap();
                return self.execute(i).unwrap_or(Stop::Stepped(thread));
            }
            Mode::Run(pass) => {
                self.drop_breakpoints(&pass);
                for thread in pass {
                    let i = self.index(thread).unwrap();
                    let waits = self.stops.iter().any(|stop| matches!(stop, Stop::Trap(t) | Stop::Fault(t, _) if *t == thread));
                    if waits || !self.breakpoints.contains(&self.threads[i].pc) {
                        continue;
                    }
                    match self.execute(i) {
                        Some(stop @ Stop::Exited(_)) => return stop,
                        stop => self.stops.extend(stop),
                    }
                }
            }
        }
        for _ in 0..MOST {
            if let Some(stop) = self.stops.pop_front() {
                return stop;
            }
            if self.pause_at.is_some_and(|at| self.threads[0].executed >= at) {
                self.pause_at = None;
                return Stop::Paused;
            }
            if self.paused.0.swap(false, Ordering::SeqCst) {
                let Some(late) = &mut self.late else { return Stop::Paused };
                self.pause_at = Some(self.threads[0].executed + late.below(LATEST) as u64);
                continue;
            }
            // Turns end where the program's values say, so the threads get out of step.
            let i = self.turn;
            if self.threads[i].done || self.blocked.contains(&i) || self.threads[i].cpu.x[19].is_multiple_of(3) {
                self.turn = (i + 1) % self.threads.len();
            }
            let i = self.turn;
            if self.threads[i].done || self.blocked.contains(&i) {
                std::thread::yield_now();
                continue;
            }
            if self.breakpoints.contains(&self.threads[i].pc) {
                return Stop::Breakpoint(id(i));
            }
            if let Some(stop) = self.execute(i) {
                return stop;
            }
        }
        panic!("nothing stopped the program in {MOST} turns");
    }
}

fn id(t: usize) -> ThreadId {
    ThreadId(100 + t as u64)
}

pub(crate) const FIRST: ThreadId = ThreadId(100);

impl Process for Fake {
    fn slide(&self) -> u64 {
        self.slide
    }

    fn threads(&mut self) -> Result<Vec<ThreadId>, ProcessError> {
        self.stopped();
        Ok((0..self.threads.len()).filter(|t| !self.threads[*t].done).map(id).collect())
    }

    fn registers(&mut self, thread: ThreadId) -> Result<Registers, ProcessError> {
        self.stopped();
        let t = &self.threads[self.index(thread)?];
        Ok(Registers { pc: t.pc, sp: t.cpu.x[31], x: *t.cpu.x.first_chunk().unwrap() })
    }

    fn read(&mut self, space: Space, at: u64, to: &mut [u8]) -> Result<(), ProcessError> {
        self.stopped();
        assert_eq!(space, Space::Host);
        let from = self.memory(at, 5).and_then(|m| m.get(..to.len())).ok_or(ProcessError::Memory(at))?;
        to.copy_from_slice(from);
        Ok(())
    }

    fn write_code(&mut self, at: u64, code: &[u8]) -> Result<(), ProcessError> {
        self.stopped();
        self.memory(at, 4).filter(|m| m.len() >= code.len()).ok_or(ProcessError::Memory(at))?;
        let from = usize::try_from(at - self.slide - BASE).unwrap();
        for t in &mut self.threads {
            t.cpu.image.file[from..from + code.len()].copy_from_slice(code);
        }
        Ok(())
    }

    fn set_breakpoint(&mut self, at: u64) -> Result<(), ProcessError> {
        self.stopped();
        self.memory(at, 4).ok_or(ProcessError::Memory(at))?;
        if self.breakpoints.len() >= self.room {
            return Err(ProcessError::Unsupported("set more breakpoints"));
        }
        assert!(self.breakpoints.insert(at), "{at:#x} is set already");
        self.most = self.most.max(self.breakpoints.len());
        Ok(())
    }

    fn clear_breakpoint(&mut self, at: u64) -> Result<(), ProcessError> {
        self.stopped();
        if self.stuck > 0 {
            self.stuck -= 1;
            return Err(ProcessError::Failed("it is stuck".into()));
        }
        assert!(self.breakpoints.remove(&at), "{at:#x} isn't set");
        Ok(())
    }

    fn run(&mut self, pass: &[ThreadId]) -> Result<(), ProcessError> {
        self.stopped();
        for (i, thread) in pass.iter().enumerate() {
            self.index(*thread)?;
            assert!(!pass[..i].contains(thread), "{thread:?} is named twice");
        }
        self.resumed += 1;
        self.runs += 1;
        self.mode = Mode::Run(pass.to_vec());
        Ok(())
    }

    fn step(&mut self, thread: ThreadId) -> Result<(), ProcessError> {
        self.stopped();
        self.index(thread)?;
        self.resumed += 1;
        self.mode = Mode::Step(thread);
        Ok(())
    }

    fn wait(&mut self) -> Result<Stop, ProcessError> {
        let stop = self.until_stop();
        if self.mode != Mode::Over {
            self.mode = Mode::Stopped;
        }
        Ok(stop)
    }

    fn pauser(&self) -> Arc<dyn Pause> {
        Arc::clone(&self.paused) as Arc<dyn Pause>
    }

    fn detach(&mut self) -> Result<(), ProcessError> {
        self.stopped();
        assert_eq!(self.breakpoints.len(), 0, "breakpoints are left behind");
        self.let_go.store(true, Ordering::SeqCst);
        self.mode = Mode::Over;
        Ok(())
    }

    fn kill(&mut self) -> Result<(), ProcessError> {
        self.stopped();
        self.mode = Mode::Over;
        Ok(())
    }
}
