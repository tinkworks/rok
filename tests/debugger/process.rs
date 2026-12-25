//! A process for the debugger's tests: `tests/emulator`, with threads, breakpoints, single steps, pauses, an address
//! the system slid the program to, and every instruction `source` uses. It fails the test when the controller breaks
//! a rule of `Process`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rok::debug::{Exit, Pause, Process, ProcessError, Registers, Space, Stop, ThreadId};

pub(crate) const BASE: u64 = 1 << 32;
/// The first thread's stack. The next one's is twice its size on.
const STACK: u64 = 0x10_0000;
const STACK_SIZE: usize = 1 << 20;
/// Where the system's functions are: the first import bound is here, the next one instruction on.
const SYSTEM: u64 = 0x10;

fn u32_at(b: &[u8], at: u64) -> u32 {
    let at = usize::try_from(at).unwrap();
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: u64) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

fn text(b: &[u8], at: u64) -> String {
    let rest = &b[usize::try_from(at).unwrap()..];
    String::from_utf8(rest[..rest.iter().position(|c| *c == 0).unwrap()].to_vec()).unwrap()
}

/// The file with its pointers bound.
struct Loaded {
    file: Vec<u8>,
    /// Start, end, file offset, protection. Before the slide.
    segments: Vec<(u64, u64, u64, u32)>,
    entry: u64,
    bound: Vec<String>,
}

fn load(b: &[u8]) -> Loaded {
    let (mut segments, mut entry, mut fixups) = (Vec::new(), None, None);
    let mut at = 32;
    for _ in 0..u32_at(b, 16) {
        match u32_at(b, at) {
            0x19 => {
                let start = u64_at(b, at + 24);
                segments.push((start, start + u64_at(b, at + 32), u64_at(b, at + 40), u32_at(b, at + 60)));
            }
            0x8000_0028 => entry = Some(BASE + u64_at(b, at + 8)),
            0x8000_0034 => fixups = Some(u64::from(u32_at(b, at + 8))),
            _ => {}
        }
        at += u64::from(u32_at(b, at + 4));
    }
    let fixups = fixups.expect("the file has fixups");
    let part = |i| fixups + u64::from(u32_at(b, fixups + i));
    let (starts, imports, names) = (part(4), part(8), part(12));
    let (mut file, mut bound) = (b.to_vec(), Vec::new());
    for segment in 0..segments.len() as u64 {
        let info = match u32_at(b, starts + 4 + 4 * segment) {
            0 => continue,
            offset => starts + u64::from(offset),
        };
        let page_size = u64::from(u32_at(b, info + 4) & 0xffff);
        let start = u64_at(b, info + 8);
        for page in 0..u64::from(u32_at(b, info + 20) & 0xffff) {
            let first = u32_at(b, info + 22 + 2 * page) & 0xffff;
            if first == 0xffff {
                continue;
            }
            let mut pointer = start + page * page_size + u64::from(first);
            loop {
                let value = u64_at(b, pointer);
                let import = u32_at(b, imports + 4 * (value & 0xff_ffff));
                let at = usize::try_from(pointer).unwrap();
                file[at..at + 8].copy_from_slice(&(SYSTEM + 4 * bound.len() as u64).to_le_bytes());
                bound.push(text(b, names + u64::from(import >> 9)));
                match (value >> 51) & 0xfff {
                    0 => break,
                    next => pointer += 4 * next,
                }
            }
        }
    }
    Loaded { file, segments, entry: entry.expect("the file has an entry"), bound }
}

struct Thread {
    pc: u64,
    /// x0 to x30, and the stack pointer.
    x: [u64; 32],
    stack: Vec<u8>,
    done: bool,
    /// It has stopped at a `brk`, which ends the program if it goes on.
    trapped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Stopped,
    Run(Option<ThreadId>),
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
    image: Loaded,
    slide: u64,
    threads: Vec<Thread>,
    /// Whose turn it is.
    turn: usize,
    mode: Mode,
    breakpoints: BTreeSet<u64>,
    paused: Arc<Flag>,
    output: Sink,
    /// Instructions the first thread has done. A call of the system is one.
    pub(crate) executed: u64,
    /// Pauses once the first thread has done so many.
    pub(crate) pause_at: Option<u64>,
    /// How often it was let go.
    pub(crate) resumed: usize,
}

/// Takes what the program writes.
type Sink = Box<dyn FnMut(&[u8])>;

/// What an instruction did.
enum Did {
    Next,
    Trap,
    Exit(i32),
}

impl Fake {
    /// The linked file, loaded `slide` bytes from where it asks to be, and run by so many threads, each from its entry.
    pub(crate) fn new(file: &[u8], slide: u64, threads: usize, output: impl FnMut(&[u8]) + 'static) -> Self {
        let image = load(file);
        let threads = (0..threads as u64).map(|i| {
            let mut x = [0; 32];
            x[31] = STACK + 2 * i * STACK_SIZE as u64 + STACK_SIZE as u64;
            Thread { pc: image.entry + slide, x, stack: vec![0; STACK_SIZE], done: false, trapped: false }
        });
        Self {
            threads: threads.collect(),
            image,
            slide,
            turn: 0,
            mode: Mode::Stopped,
            breakpoints: BTreeSet::new(),
            paused: Arc::default(),
            output: Box::new(output),
            executed: 0,
            pause_at: None,
            resumed: 0,
        }
    }

    /// Makes the first thread's frame pointer lead nowhere.
    pub(crate) fn lose_frame(&mut self) {
        self.threads[0].x[29] = 8;
    }

    pub(crate) fn planted(&self) -> usize {
        self.breakpoints.len()
    }

    /// The bytes at an address in a segment with this protection, or on a stack.
    fn memory(&self, at: u64, need: u32) -> Option<&[u8]> {
        for (i, thread) in (0..).zip(&self.threads) {
            let start = STACK + 2 * i * STACK_SIZE as u64;
            if (start..start + STACK_SIZE as u64).contains(&at) {
                return Some(&thread.stack[usize::try_from(at - start).unwrap()..]);
            }
        }
        let at = at.checked_sub(self.slide)?;
        let segment = self.image.segments.iter().find(|(start, end, _, protection)| (*start..*end).contains(&at) && protection & need != 0);
        let (start, end, file, _) = segment?;
        let from = usize::try_from(at - start + file).unwrap();
        self.image.file.get(from..(from + usize::try_from(end - at).unwrap()).min(self.image.file.len()))
    }

    fn load(&self, at: u64) -> u64 {
        u64_at(self.memory(at, 1).unwrap_or_else(|| panic!("{at:#x} is not mapped")), 0)
    }

    fn store(&mut self, thread: usize, at: u64, value: u64) {
        let at = usize::try_from(at - STACK - 2 * thread as u64 * STACK_SIZE as u64).unwrap();
        self.threads[thread].stack[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// The instruction a thread is at. `None` in the system.
    pub(crate) fn word(&self, thread: usize) -> Option<u32> {
        let pc = self.threads[thread].pc;
        (pc >= STACK).then(|| u32_at(self.memory(pc, 4).unwrap_or_else(|| panic!("{pc:#x} is not code")), 0))
    }

    /// Runs one instruction of a thread, or one function of the system.
    #[expect(clippy::many_single_char_names, reason = "the names of the instruction's fields")]
    fn execute(&mut self, t: usize) -> Did {
        let pc = self.threads[t].pc;
        let mut x = self.threads[t].x;
        assert_eq!(x[31] % 16, 0, "the stack pointer is aligned");
        let Some(w) = self.word(t) else {
            match self.image.bound[usize::try_from((pc - SYSTEM) / 4).unwrap()].as_str() {
                "_write" => {
                    let bytes = self.memory(x[1], 1).unwrap()[..usize::try_from(x[2]).unwrap()].to_vec();
                    (self.output)(&bytes);
                    x[0] = x[2];
                }
                "_exit" if t > 0 => self.threads[t].done = true,
                "_exit" => return Did::Exit(i32::try_from(x[0]).unwrap()),
                name => panic!("a call of {name}"),
            }
            // What a system function may do to the registers it needn't keep.
            x[1..=17].fill(0xdead);
            self.threads[t].x = x;
            self.threads[t].pc = x[30];
            self.executed += u64::from(t == 0);
            return Did::Next;
        };
        let (d, n, k, a) = ((w & 31) as usize, ((w >> 5) & 31) as usize, ((w >> 16) & 31) as usize, ((w >> 10) & 31) as usize);
        // Register 31 is zero where it isn't the stack pointer.
        let get = |r: usize| if r == 31 { 0 } else { x[r] };
        let unsigned = u64::from((w >> 10) & 0xfff);
        let near = |shift: u32, bits: u32| i64::from((w << (32 - shift - bits)).cast_signed() >> (32 - bits)) * 4;
        let mut next = pc + 4;
        match w {
            0xd503_201f => {}
            _ if w >> 21 == 0b110_1010_0001 => {
                self.threads[t].trapped = true;
                return Did::Trap;
            }
            // stp and ldp of 64-bit registers: after, at an offset, before.
            _ if w >> 25 == 0b101_0100 && (w >> 23) & 3 != 0 => {
                let by = i64::from((w << 10).cast_signed() >> 25) * 8;
                let moved = x[n].wrapping_add_signed(by);
                let at = if (w >> 23) & 3 == 1 { x[n] } else { moved };
                if (w >> 22) & 1 == 1 {
                    (x[d], x[a]) = (self.load(at), self.load(at + 8));
                } else {
                    let (first, second) = (get(d), get(a));
                    self.store(t, at, first);
                    self.store(t, at + 8, second);
                }
                if (w >> 23) & 3 != 2 {
                    x[n] = moved;
                }
            }
            0x9240_1e60 => x[0] = x[19] & 0xff,
            // and x20, x0, #3
            0x9240_0414 => x[20] = x[0] & 3,
            _ if w >> 21 == 0xd280_0000 >> 21 => x[d] = u64::from((w >> 5) & 0xffff),
            _ if w & 0xffe0_ffe0 == 0xaa00_03e0 => x[d] = get(k),
            _ if w & 0xffe0_fc00 == 0x8b00_0000 => x[d] = get(n).wrapping_add(get(k)),
            _ if w & 0xffe0_fc00 == 0xca00_0000 => x[d] = get(n) ^ get(k),
            _ if w & 0xffe0_fc00 == 0x9b00_7c00 => x[d] = get(n).wrapping_mul(get(k)),
            _ if w >> 22 == 0x9100_0000 >> 22 => x[d] = x[n].wrapping_add(unsigned),
            _ if w >> 22 == 0xd100_0000 >> 22 => x[d] = x[n].wrapping_sub(unsigned),
            _ if w >> 22 == 0xf940_0000 >> 22 => x[d] = self.load(x[n] + 8 * unsigned),
            _ if w >> 22 == 0xf900_0000 >> 22 => self.store(t, x[n] + 8 * unsigned, get(d)),
            // adr and adrp.
            _ if (w >> 24) & 0x1f == 0b1_0000 => {
                let by = i64::from((((w >> 5) & 0x7_ffff) << 13).cast_signed() >> 11) | i64::from((w >> 29) & 3);
                x[d] = if w >> 31 == 1 { (pc & !0xfff).wrapping_add_signed(by << 12) } else { pc.wrapping_add_signed(by) };
            }
            // cbz and cbnz of 64-bit registers, tbz of a low bit.
            _ if w >> 25 == 0b101_1010 && (get(d) == 0) == ((w >> 24) & 1 == 0) => next = pc.wrapping_add_signed(near(5, 19)),
            _ if w >> 25 == 0b101_1010 => {}
            _ if w >> 24 == 0b011_0110 && (get(d) >> ((w >> 19) & 31)) & 1 == 0 => next = pc.wrapping_add_signed(near(5, 14)),
            _ if w >> 24 == 0b011_0110 => {}
            _ if w >> 26 == 0b10_0101 => {
                x[30] = next;
                next = pc.wrapping_add_signed(near(0, 26));
            }
            _ if w >> 26 == 0b00_0101 => next = pc.wrapping_add_signed(near(0, 26)),
            _ if w & 0xffff_fc1f == 0xd61f_0000 => next = x[n],
            _ if w & 0xffff_fc1f == 0xd63f_0000 => (x[30], next) = (next, x[n]),
            0xd65f_03c0 => next = x[30],
            _ => panic!("{w:#010x} at {pc:#x} is not an instruction of the test programs"),
        }
        self.threads[t].x = x;
        self.threads[t].pc = next;
        self.executed += u64::from(t == 0);
        Did::Next
    }

    fn index(&self, thread: ThreadId) -> Result<usize, ProcessError> {
        let i = usize::try_from(thread.0).unwrap().checked_sub(100).filter(|i| self.threads.get(*i).is_some_and(|t| !t.done));
        i.ok_or(ProcessError::NoThread(thread))
    }

    /// Runs one instruction, and says why `wait` returns, if it does.
    fn turn(&mut self, t: usize) -> Option<Stop> {
        let went_on = self.threads[t].trapped;
        match self.execute(t) {
            Did::Next => None,
            Did::Trap if went_on => Some(self.exited(Exit::Signal(5))),
            Did::Trap => Some(Stop::Trap(id(t))),
            Did::Exit(code) => Some(self.exited(Exit::Code(code))),
        }
    }

    fn exited(&mut self, exit: Exit) -> Stop {
        self.mode = Mode::Over;
        Stop::Exited(exit)
    }

    fn stopped(&self) {
        assert_eq!(self.mode, Mode::Stopped, "a call while the process runs");
    }

    fn until_stop(&mut self) -> Stop {
        match self.mode {
            Mode::Stopped | Mode::Over => panic!("wait, but nothing runs"),
            Mode::Step(thread) => {
                let t = self.index(thread).unwrap();
                return self.turn(t).unwrap_or(Stop::Stepped(thread));
            }
            Mode::Run(None) => {}
            Mode::Run(Some(thread)) => {
                let t = self.index(thread).unwrap();
                if let Some(stop) = self.turn(t) {
                    return stop;
                }
            }
        }
        loop {
            if self.pause_at.is_some_and(|at| self.executed >= at) {
                self.pause_at = None;
                return Stop::Paused;
            }
            if self.paused.0.swap(false, Ordering::SeqCst) {
                return Stop::Paused;
            }
            // Turns end where the program's values say, so the threads get out of step.
            if self.threads[self.turn].done || self.threads[self.turn].x[19].is_multiple_of(3) {
                self.turn = (self.turn + 1) % self.threads.len();
            }
            if self.threads[self.turn].done {
                continue;
            }
            if self.breakpoints.contains(&self.threads[self.turn].pc) {
                return Stop::Breakpoint(id(self.turn));
            }
            if let Some(stop) = self.turn(self.turn) {
                return stop;
            }
        }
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
        Ok(Registers { pc: t.pc, sp: t.x[31], x: *t.x.first_chunk().unwrap() })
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
        self.image.file[from..from + code.len()].copy_from_slice(code);
        Ok(())
    }

    fn set_breakpoint(&mut self, at: u64) -> Result<(), ProcessError> {
        self.stopped();
        self.memory(at, 4).ok_or(ProcessError::Memory(at))?;
        assert!(self.breakpoints.insert(at), "{at:#x} is set already");
        Ok(())
    }

    fn clear_breakpoint(&mut self, at: u64) -> Result<(), ProcessError> {
        self.stopped();
        assert!(self.breakpoints.remove(&at), "{at:#x} isn't set");
        Ok(())
    }

    fn run(&mut self, pass: Option<ThreadId>) -> Result<(), ProcessError> {
        self.stopped();
        pass.map(|t| self.index(t)).transpose()?;
        self.resumed += 1;
        self.mode = Mode::Run(pass);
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
        self.mode = Mode::Over;
        Ok(())
    }

    fn kill(&mut self) -> Result<(), ProcessError> {
        self.mode = Mode::Over;
        Ok(())
    }
}
