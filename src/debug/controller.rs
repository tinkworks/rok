//! Breakpoints, steps and the call stack, over any `Process`. It never looks at how the process works, and never
//! runs an instruction it doesn't have to: a step puts a breakpoint on every way out of the line and lets the program
//! run, so it takes one stop however many instructions, loops and calls the line has. See docs/debug.md.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::arm64::{Flow, flow, strip};
use super::map::{Function, Line, Place, Program};
use super::process::{Exit, Pause, Process, ProcessError, Registers, Space, Stop, ThreadId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Continue,
    /// To the next line, through any call.
    Over,
    /// To the next line, or to the start of the body of a function this line calls, if that has source.
    In,
    /// Out of the function, to where its caller goes on.
    Out,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BreakpointId(pub u32);

/// Where a breakpoint that was asked for is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub id: BreakpointId,
    /// The line it stops at, or `None` if there is no code from the asked line to the definition's end.
    pub line: Option<Line>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    Breakpoint(Vec<BreakpointId>),
    Step,
    /// The program's own `brk`: a panic.
    Trap,
    /// Another exception, as the system describes it.
    Fault(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Stopped(ThreadId, Reason),
    /// `Pause` stopped the process in the middle of the action. `go_on` finishes it, `stay` gives it up.
    Paused,
    Exited(Exit),
}

/// What is known of a frame's registers. A caller's x0 to x18 are lost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Known {
    pub pc: u64,
    pub sp: Option<u64>,
    /// x0 to x30.
    pub x: [Option<u64>; 31],
}

/// One activation of a function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The next instruction. In a caller, where the call returns to.
    pub pc: u64,
    /// The function's symbol, or `None` for code that rok didn't make.
    pub function: Option<String>,
    /// In a caller, the call's place.
    pub place: Option<Place>,
    pub registers: Known,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stack {
    /// The innermost first.
    pub frames: Vec<Frame>,
    /// Whether they are all there are: neither `limit` nor a broken chain of frame records cut them short.
    pub complete: bool,
}

/// What to do at a temporary breakpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// The step is done, once there is a line to show.
    Done,
    /// The instruction here goes to an address that only a register holds: run it and look.
    Follow,
    /// Look for the ways out of the line again, from here.
    Again,
    /// The step's activation is over: it has returned to a caller without source, or is about to become another function
    /// by a tail call. The breakpoints in it would count for a later activation in the same place, so they go, and the
    /// step is done in the nearest caller with source.
    Left,
}

/// A breakpoint of a step. It counts only in the activation it was meant for, which its frame pointer tells: other
/// activations and threads that get here run on. That takes no memory read. Two activations can have one frame pointer, but
/// not at once: `Then::Left` ends the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Temporary {
    at: u64,
    frame_pointer: u64,
    /// For the start of a function that the line calls: where that call returns to. Another function that the line calls
    /// may go to the same one by a tail call, in the same place of the stack. This takes one read.
    back: Option<u64>,
    then: Then,
}

/// A step under way.
#[derive(Clone, Copy, Debug)]
struct Step {
    thread: ThreadId,
    into: bool,
    /// `None` in code of a function without source that was inlined into one with it.
    line: Option<Line>,
}

/// Where a thread is, in terms of frames.
#[derive(Clone, Copy, Debug)]
struct Position {
    /// The function, by index, and the offset in it.
    code: Option<(usize, u32)>,
    /// The frame pointer of its own frame, if it is set up.
    own: Option<u64>,
    /// The caller's.
    caller: u64,
    /// Where it returns to. 0 in the outermost function.
    back: u64,
}

pub struct Controller<P> {
    process: P,
    program: Program,
    slide: u64,
    /// The user's, by address.
    breakpoints: BTreeMap<u64, Vec<BreakpointId>>,
    /// Each file's, as they were set.
    by_file: HashMap<usize, Vec<(BreakpointId, Vec<u64>)>>,
    next_id: u32,
    /// How many of ours need each address that is set in the process.
    planted: HashMap<u64, u32>,
    temporary: Vec<Temporary>,
    step: Option<Step>,
    /// The thread the last action was for.
    acting: Option<ThreadId>,
    /// The threads that haven't run since the user was shown where they stand, so a breakpoint there is no news.
    shown: Vec<ThreadId>,
    /// Something that happened before `wait` was called.
    ready: Option<Event>,
}

/// How many frames a walk looks at when it wants the nearest caller with source.
const DEEPEST: usize = 1 << 16;

/// The most stack read at once: a part of a page, so that what is beside it can't make the read fail.
const BLOCK: usize = 4096;

impl<P: Process> Controller<P> {
    pub fn new(process: P, program: Program) -> Self {
        let slide = process.slide();
        Self {
            process,
            program,
            slide,
            breakpoints: BTreeMap::new(),
            by_file: HashMap::new(),
            next_id: 1,
            planted: HashMap::new(),
            temporary: Vec::new(),
            step: None,
            acting: None,
            shown: Vec::new(),
            ready: None,
        }
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn process(&mut self) -> &mut P {
        &mut self.process
    }

    pub fn threads(&mut self) -> Result<Vec<ThreadId>, ProcessError> {
        self.process.threads()
    }

    pub fn pauser(&self) -> Arc<dyn Pause> {
        self.process.pauser()
    }

    /// Lets go of the process, which runs on without breakpoints. If one can't be taken out, the process is kept, since it
    /// would end there. Another call tries again.
    pub fn detach(&mut self) -> Result<(), ProcessError> {
        self.step = None;
        self.temporary.clear();
        self.breakpoints.clear();
        self.by_file.clear();
        let mut done = Ok(());
        let planted: Vec<u64> = self.planted.keys().copied().collect();
        for at in planted {
            match self.process.clear_breakpoint(at) {
                Ok(()) => drop(self.planted.remove(&at)),
                Err(e) => done = done.and(Err(e)),
            }
        }
        done?;
        self.process.detach()
    }

    /// Stops the process, whatever it was running for. False if it has ended.
    pub fn halt(&mut self) -> Result<bool, ProcessError> {
        let there = if let Some(event) = self.ready.take() {
            // The action was over before the process ran, so there is nothing to wait for.
            !matches!(event, Event::Exited(_))
        } else {
            self.process.pauser().pause();
            !matches!(self.process.wait()?, Stop::Exited(_))
        };
        if !there {
            self.ended();
        }
        Ok(there)
    }

    /// There is nothing left to take breakpoints out of.
    fn ended(&mut self) {
        self.temporary.clear();
        self.planted.clear();
    }

    pub fn kill(&mut self) -> Result<(), ProcessError> {
        self.process.kill()
    }

    fn plant(&mut self, at: u64) -> Result<(), ProcessError> {
        let count = self.planted.get(&at).copied().unwrap_or(0);
        if count == 0 {
            self.process.set_breakpoint(at)?;
        }
        self.planted.insert(at, count.saturating_add(1));
        Ok(())
    }

    fn unplant(&mut self, at: u64) -> Result<(), ProcessError> {
        match self.planted.get(&at).copied() {
            Some(count) if count > 1 => {
                self.planted.insert(at, count.saturating_sub(1));
                Ok(())
            }
            // If this fails, `planted` still has it: the program runs on when it gets there, and `detach` tries again.
            Some(_) => {
                self.process.clear_breakpoint(at)?;
                self.planted.remove(&at);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Replaces a file's breakpoints by one at each of `lines`, and says where they are, in the same order. An error
    /// leaves them as they were.
    pub fn set_breakpoints(&mut self, file: usize, lines: &[u32]) -> Result<Vec<Resolved>, ProcessError> {
        let mut new = Vec::new();
        let mut resolved = Vec::new();
        for line in lines {
            let id = BreakpointId(self.next_id);
            self.next_id = self.next_id.wrapping_add(1);
            let found = self.program.addresses(Line { file, line: *line });
            resolved.push(Resolved { id, line: found.as_ref().map(|(line, _)| *line) });
            let addresses = found.map_or_default(|(_, at)| at);
            new.push((id, addresses.iter().map(|at| at.wrapping_add(self.slide)).collect::<Vec<u64>>()));
        }
        // The new ones first, so that one that stays isn't taken out and put back.
        let mut set = Vec::new();
        for (id, at) in new.iter().flat_map(|(id, all)| all.iter().map(|at| (*id, *at))) {
            if let Err(e) = self.plant(at) {
                self.forget(set);
                return Err(e);
            }
            self.breakpoints.entry(at).or_default().push(id);
            set.push((id, at));
        }
        let old = self.by_file.insert(file, new).unwrap_or_default();
        self.forget(old.into_iter().flat_map(|(id, all)| all.into_iter().map(move |at| (id, at))));
        Ok(resolved)
    }

    /// Takes out breakpoints of the user's. One that the process won't take out is no longer the user's all the same, and
    /// the program runs on when it gets there.
    fn forget(&mut self, all: impl IntoIterator<Item = (BreakpointId, u64)>) {
        for (id, at) in all {
            if let Some(ids) = self.breakpoints.get_mut(&at) {
                ids.retain(|other| *other != id);
                if ids.is_empty() {
                    self.breakpoints.remove(&at);
                }
            }
            let _ = self.unplant(at);
        }
    }

    /// Lets the program run until `action` is done or something else stops it, which `wait` then tells.
    pub fn start(&mut self, thread: ThreadId, action: Action) -> Result<(), ProcessError> {
        let started = self.begin(thread, action);
        if started.is_err() {
            // Nothing runs, so nothing may be left of it.
            let _ = self.finish();
        }
        started
    }

    fn begin(&mut self, thread: ThreadId, action: Action) -> Result<(), ProcessError> {
        self.finish()?;
        self.ready = None;
        self.acting = Some(thread);
        if action != Action::Continue {
            let registers = self.process.registers(thread)?;
            let position = self.position(&registers)?;
            if action == Action::Out {
                self.plan_return(&position, &registers)?;
            } else if self.plan(thread, action == Action::In, position, registers)? {
                return Ok(());
            }
        }
        self.resume(Some(thread))
    }

    /// Lets every thread run: past a breakpoint those that the user was shown there, and `also`. One that doesn't stand at
    /// a breakpoint may not have moved when the next stop comes, and is forgotten all the same: if a breakpoint is set there
    /// later, it stops at it.
    fn resume(&mut self, also: Option<ThreadId>) -> Result<(), ProcessError> {
        let mut pass = std::mem::take(&mut self.shown);
        pass.extend(also.filter(|t| !pass.contains(t)));
        self.process.run(&pass)
    }

    fn show(&mut self, thread: ThreadId) {
        if !self.shown.contains(&thread) {
            self.shown.push(thread);
        }
    }

    /// Starts a step to another line. True if it is done already, or something else has happened.
    fn plan(&mut self, thread: ThreadId, into: bool, mut at: Position, mut registers: Registers) -> Result<bool, ProcessError> {
        // Without a frame of its own yet, the function gets one first.
        while let Some((index, offset)) = at.code {
            let Some(f) = self.program.function(index) else { break };
            let (body, has_source) = (f.body(), self.program.has_source(&f));
            if offset >= body || !has_source {
                break;
            }
            if let Some(own) = at.own {
                let body_at = f.body_at();
                self.temporary(body_at, own, None, Then::Done)?;
                return Ok(false);
            }
            if self.one(thread)? {
                return Ok(true);
            }
            registers = self.process.registers(thread)?;
            at = self.position(&registers)?;
            if at.code == Some((index, body)) {
                return self.arrive(thread, &registers);
            }
        }
        let here = at.code.and_then(|(index, offset)| Some((self.program.function(index)?, offset)));
        let line = here.map(|(f, offset)| (self.program.has_source(&f), self.program.line(&f, offset)));
        match line.filter(|(source, line)| *source || line.is_some()) {
            Some((_, line)) => {
                self.step = Some(Step { thread, into, line });
                return self.plan_line(&at, &registers);
            }
            // Nothing here to step through: on to where there is.
            None => self.plan_return(&at, &registers)?,
        }
        Ok(false)
    }

    /// Runs one instruction. True if that ended in something that `ready` now holds: a breakpoint on the next
    /// instruction counts as reached.
    fn one(&mut self, thread: ThreadId) -> Result<bool, ProcessError> {
        self.shown.retain(|t| *t != thread);
        self.process.step(thread)?;
        let event = match self.process.wait()? {
            Stop::Stepped(t) if t == thread => {
                let at = self.process.registers(thread)?.pc;
                self.breakpoints.get(&at).map(|ids| Event::Stopped(thread, Reason::Breakpoint(ids.clone())))
            }
            Stop::Trap(t) => Some(Event::Stopped(t, Reason::Trap)),
            Stop::Fault(t, why) => Some(Event::Stopped(t, Reason::Fault(why))),
            Stop::Exited(exit) => Some(Event::Exited(exit)),
            other => return Err(ProcessError::Failed(format!("one instruction ended in {other:?}"))),
        };
        let happened = event.is_some();
        self.ready = event;
        Ok(happened)
    }

    /// Plants a breakpoint on every way out of the step's line that can be reached from here. True if the step is over
    /// already.
    fn plan_line(&mut self, position: &Position, registers: &Registers) -> Result<bool, ProcessError> {
        let (Some(step), Some((index, start))) = (self.step, position.code) else { return Ok(false) };
        let mut found = Vec::new();
        let mut returns = false;
        if let Some(f) = self.program.function(index) {
            let line = Lines { program: &self.program, f: &f, step: &step, start, slide: self.slide };
            returns = line.exits(position, &mut found);
        }
        // The thread goes past the breakpoint it stands at, so what is to be done at this instruction can't wait for one.
        let here = registers.pc.wrapping_sub(self.slide);
        match found.iter().find(|t| t.at == here).map(|t| t.then) {
            Some(Then::Follow) => return self.follow(step.thread, registers),
            Some(Then::Left) => return self.leave(position, registers),
            _ => {}
        }
        for t in found {
            self.temporary(t.at, t.frame_pointer, t.back, t.then)?;
        }
        if returns {
            let then = if self.has_source_at(position.back) { Then::Done } else { Then::Left };
            if position.back != 0 {
                self.temporary(position.back.wrapping_sub(self.slide), position.caller, None, then)?;
            }
        }
        Ok(false)
    }

    /// The step's activation is over. False: the step isn't, until the nearest caller with source goes on.
    fn leave(&mut self, position: &Position, registers: &Registers) -> Result<bool, ProcessError> {
        self.finish()?;
        self.plan_return(position, registers)?;
        Ok(false)
    }

    /// The thread is where the step may end. It does if there is a line to show, which `ready` then says, with true. If
    /// not, inlined code without source is here, and the step goes on to the first line after it.
    fn arrive(&mut self, thread: ThreadId, registers: &Registers) -> Result<bool, ProcessError> {
        let here = self.program.find(registers.pc.wrapping_sub(self.slide));
        if here.is_none_or(|(f, offset)| self.program.line(&f, offset).is_some()) {
            self.ready = Some(Event::Stopped(thread, Reason::Step));
            return Ok(true);
        }
        self.finish()?;
        self.step = Some(Step { thread, into: false, line: None });
        let position = self.position(registers)?;
        self.plan_line(&position, registers)
    }

    /// Plants a breakpoint where the nearest caller with source goes on. Without one, the program just runs.
    fn plan_return(&mut self, position: &Position, registers: &Registers) -> Result<(), ProcessError> {
        let mut to = (position.back, position.caller);
        // The usual case, without another read.
        if !self.has_source_at(to.0) {
            let mut walk = Walk::new(registers, *position);
            to = (0, 0);
            for _ in 0..DEEPEST {
                if !walk.out(self)? {
                    break;
                }
                if self.has_source_at(walk.pc) {
                    to = (walk.pc, walk.position.own.unwrap_or(0));
                    break;
                }
            }
        }
        if to.0 == 0 {
            return Ok(());
        }
        self.temporary(to.0.wrapping_sub(self.slide), to.1, None, Then::Done)
    }

    /// Whether the call that returns to `back` is in a function with source.
    fn has_source_at(&self, back: u64) -> bool {
        let call = back.wrapping_sub(self.slide).checked_sub(4);
        call.and_then(|at| self.program.find(at)).is_some_and(|(f, _)| self.program.has_source(&f))
    }

    /// `at` is before the slide.
    fn temporary(&mut self, at: u64, frame_pointer: u64, back: Option<u64>, then: Then) -> Result<(), ProcessError> {
        let new = Temporary { at: at.wrapping_add(self.slide), frame_pointer, back, then };
        if !self.temporary.contains(&new) {
            self.plant(new.at)?;
            self.temporary.push(new);
        }
        Ok(())
    }

    /// Ends the step, if there is one.
    fn finish(&mut self) -> Result<(), ProcessError> {
        self.step = None;
        let mut done = Ok(());
        while let Some(t) = self.temporary.pop() {
            done = done.and(self.unplant(t.at));
        }
        done
    }

    /// Goes on after `Event::Paused`, as if nothing had happened.
    pub fn go_on(&mut self) -> Result<(), ProcessError> {
        self.resume(None)
    }

    /// Gives up the action after `Event::Paused`: the program stays stopped here. Gives the thread to show: the one the
    /// action was for, if it is still there.
    pub fn stay(&mut self) -> Result<Option<ThreadId>, ProcessError> {
        self.finish()?;
        let all = self.process.threads()?;
        let thread = self.acting.filter(|t| all.contains(t)).or(all.first().copied());
        if let Some(thread) = thread {
            self.show(thread);
        }
        Ok(thread)
    }

    /// Blocks until the program stops for a reason of the user's, or ends.
    pub fn wait(&mut self) -> Result<Event, ProcessError> {
        loop {
            let event = match self.ready.take() {
                Some(event) => event,
                None => match self.process.wait()? {
                    Stop::Paused => return Ok(Event::Paused),
                    Stop::Breakpoint(thread) => match self.reached(thread)? {
                        Some(event) => event,
                        None => continue,
                    },
                    Stop::Stepped(thread) => Event::Stopped(thread, Reason::Step),
                    Stop::Trap(thread) => Event::Stopped(thread, Reason::Trap),
                    Stop::Fault(thread, why) => Event::Stopped(thread, Reason::Fault(why)),
                    Stop::Exited(exit) => Event::Exited(exit),
                },
            };
            match event {
                Event::Exited(_) => self.ended(),
                Event::Stopped(thread, _) => self.show(thread),
                Event::Paused => {}
            }
            self.finish()?;
            return Ok(event);
        }
    }

    /// A thread is at a breakpoint. `None` if that isn't the end of the action, which then goes on.
    fn reached(&mut self, thread: ThreadId) -> Result<Option<Event>, ProcessError> {
        let registers = self.process.registers(thread)?;
        if let Some(ids) = self.breakpoints.get(&registers.pc) {
            return Ok(Some(Event::Stopped(thread, Reason::Breakpoint(ids.clone()))));
        }
        let mine = |t: &&Temporary| (t.at, t.frame_pointer) == (registers.pc, registers.frame_pointer());
        // Threads have stacks of their own, so another thread's frame pointer never fits.
        let mut hits: Vec<Temporary> = self.temporary.iter().filter(mine).copied().collect();
        if hits.iter().any(|t| t.back.is_some()) {
            let (_, back) = self.record(registers.frame_pointer())?;
            hits.retain(|t| t.back.is_none_or(|b| b == back));
        }
        let over = match hits.first().map(|t| t.then) {
            None => false,
            Some(Then::Done) => self.arrive(thread, &registers)?,
            Some(Then::Follow) => self.follow(thread, &registers)?,
            Some(Then::Again) => {
                self.unplant_all()?;
                let position = self.position(&registers)?;
                self.look_again(thread, &position, &registers)?
            }
            Some(Then::Left) => {
                let position = self.position(&registers)?;
                self.leave(&position, &registers)?
            }
        };
        if !over {
            self.resume(Some(thread))?;
        }
        Ok(None)
    }

    fn unplant_all(&mut self) -> Result<(), ProcessError> {
        let step = self.step;
        self.finish()?;
        self.step = step;
        Ok(())
    }

    /// The thread is back in the step's activation. True if it is on another line now, so the step is done.
    fn look_again(&mut self, thread: ThreadId, position: &Position, registers: &Registers) -> Result<bool, ProcessError> {
        let line = position.code.and_then(|(index, offset)| self.program.line(&self.program.function(index)?, offset));
        if line.is_some() && self.step.is_some_and(|s| s.line != line) {
            self.ready = Some(Event::Stopped(thread, Reason::Step));
            return Ok(true);
        }
        self.plan_line(position, registers)
    }

    /// Runs the `blr` or `br` the thread is at, and plans the rest of the step from where that leads. True if the step
    /// is over.
    fn follow(&mut self, thread: ThreadId, before: &Registers) -> Result<bool, ProcessError> {
        self.unplant_all()?;
        let from = self.position(before)?;
        let Some((index, offset)) = from.code else { return Ok(false) };
        let calls = self.program.function(index).and_then(|f| f.word(offset)).is_some_and(|w| flow(w) == Flow::CallRegister);
        if self.one(thread)? {
            return Ok(true);
        }
        let mut registers = self.process.registers(thread)?;
        // A function that a patch moved has only a branch to it at its address.
        if self.program.find(registers.pc.wrapping_sub(self.slide)).is_none() && self.is_moved(registers.pc)? {
            if self.one(thread)? {
                return Ok(true);
            }
            registers = self.process.registers(thread)?;
        }
        let position = self.position(&registers)?;
        // A jump table. At offset 0 it would be a tail call to itself.
        if !calls && position.code.is_some_and(|(now, offset)| now == index && offset != 0) {
            return self.look_again(thread, &position, &registers);
        }
        let entered = position.code.filter(|(_, offset)| *offset == 0).and_then(|(now, _)| self.program.function(now));
        let entered = entered.filter(|f| self.program.has_source(f)).map(|f| f.body_at());
        match entered.filter(|_| self.step.is_some_and(|s| s.into)) {
            // Its frame record will be right below the stack pointer it starts with.
            Some(body) => self.temporary(body, registers.sp.wrapping_sub(16), None, Then::Done)?,
            None if calls => {
                self.temporary(before.pc.wrapping_add(4).wrapping_sub(self.slide), before.frame_pointer(), None, Then::Again)?;
            }
            None => self.plan_return(&from, before)?,
        }
        Ok(false)
    }

    /// The frame record at `at`: the caller's frame pointer and the return address.
    fn record(&mut self, at: u64) -> Result<(u64, u64), ProcessError> {
        let mut bytes = [0; 16];
        self.process.read(Space::Host, at, &mut bytes)?;
        let whole = u128::from_le_bytes(bytes);
        let (low, high) = (whole & u128::from(u64::MAX), whole >> 64);
        Ok((u64::try_from(low).unwrap_or(0), strip(u64::try_from(high).unwrap_or(0))))
    }

    /// Whether a function was at `pc` before a patch moved it: only a branch to it is there now.
    fn is_moved(&mut self, pc: u64) -> Result<bool, ProcessError> {
        let mut word = [0; 4];
        self.process.read(Space::Host, pc, &mut word)?;
        Ok(matches!(flow(u32::from_le_bytes(word)), Flow::Jump(_)))
    }

    fn position(&mut self, registers: &Registers) -> Result<Position, ProcessError> {
        let found = self.program.find(registers.pc.wrapping_sub(self.slide));
        let code = found.map(|(f, offset)| (f.index, offset));
        let framed = found.map(|(f, offset)| f.has_frame(offset));
        let (now, link) = (registers.frame_pointer(), strip(registers.link()));
        let without = Position { code, own: None, caller: now, back: link };
        if framed == Some(false) {
            return Ok(without);
        }
        let record = self.record(now);
        if framed.is_none() {
            // Code we know nothing of. If x30 leads back to one of our functions, it has a frame only if its record
            // holds the same address: one call can't be both of this code and of ours. The branch at a moved function's old
            // address can, when that function called itself, and has no frame either.
            let ours = link.wrapping_sub(self.slide).checked_sub(4).is_some_and(|at| self.program.find(at).is_some());
            if ours && (record.as_ref().map(|(_, back)| *back) != Ok(link) || self.is_moved(registers.pc)?) {
                return Ok(without);
            }
        }
        let (caller, back) = record?;
        Ok(Position { code, own: Some(now), caller, back })
    }

    /// The call stack, the innermost `limit` frames of it.
    pub fn stack(&mut self, thread: ThreadId, limit: usize) -> Result<Stack, ProcessError> {
        let registers = self.process.registers(thread)?;
        let position = match self.position(&registers) {
            Ok(position) => position,
            // Its frame pointer leads nowhere, which may be why it stopped.
            Err(ProcessError::Memory(_)) => {
                let found = self.program.find(registers.pc.wrapping_sub(self.slide));
                Position { code: found.map(|(f, offset)| (f.index, offset)), own: None, caller: u64::MAX, back: 1 }
            }
            Err(e) => return Err(e),
        };
        let mut walk = Walk::new(&registers, position);
        let mut frames = Vec::new();
        while frames.len() < limit {
            let found = walk.position.code.and_then(|(index, offset)| Some((self.program.function(index)?, offset)));
            frames.push(Frame {
                pc: walk.pc,
                function: found.map(|(f, _)| f.name().to_string()),
                place: found.and_then(|(f, offset)| self.program.place(&f, offset)),
                registers: walk.known,
            });
            match walk.out(self) {
                Ok(true) => {}
                Ok(false) => return Ok(Stack { frames, complete: walk.position.back == 0 }),
                Err(ProcessError::Memory(_)) => return Ok(Stack { frames, complete: false }),
                Err(e) => return Err(e),
            }
        }
        Ok(Stack { frames, complete: walk.position.back == 0 })
    }
}

/// The step's line, in one activation of one function.
struct Lines<'a> {
    program: &'a Program,
    f: &'a Function<'a>,
    step: &'a Step,
    start: u32,
    slide: u64,
}

impl Lines<'_> {
    /// Finds every way out of the line by following the code from `start`. True if one is a return.
    fn exits(&self, position: &Position, found: &mut Vec<Temporary>) -> bool {
        let f = self.f;
        let mut seen = vec![false; f.code.bytes.len().div_ceil(4)];
        let mut todo = vec![self.start];
        let mut returns = false;
        let mut add = |at: u64, frame_pointer: Option<u64>, back, then| {
            found.extend(frame_pointer.map(|frame_pointer| Temporary { at, frame_pointer, back, then }));
        };
        while let Some(mut offset) = todo.pop() {
            let (mut line, mut end) = self.program.stretch(f, offset);
            loop {
                if offset >= end {
                    (line, end) = self.program.stretch(f, offset);
                }
                let here = f.at.wrapping_add(offset.into());
                let owner = if f.has_frame(offset) { position.own } else { Some(position.caller) };
                let Some(seen) = seen.get_mut(offset as usize / 4).filter(|seen| !**seen) else { break };
                *seen = true;
                if line.is_some() && line != self.step.line {
                    add(here, owner, None, Then::Done);
                    break;
                }
                let Some(word) = f.word(offset) else { break };
                let next = offset.saturating_add(4);
                let flow = flow(word);
                if flow == Flow::Next {
                    offset = next;
                    continue;
                }
                let to = |by: i64| u32::try_from(i64::from(offset).saturating_add(by)).ok();
                let callee =
                    f.callee(offset).and_then(|s| self.program.callee(f, s)).filter(|g| self.step.into && self.program.has_source(g));
                match flow {
                    Flow::Next => {}
                    Flow::Branch(by) => todo.extend(to(by)),
                    Flow::Jump(by) if f.callee(offset).is_none() => {
                        todo.extend(to(by));
                        break;
                    }
                    // A tail call: the callee's frame goes where this one was.
                    Flow::Jump(_) => {
                        match callee.zip(position.own) {
                            Some((g, own)) => add(g.body_at(), Some(own), Some(position.back), Then::Done),
                            None => add(here, owner, None, if self.step.into { Then::Follow } else { Then::Left }),
                        }
                        break;
                    }
                    // The callee's frame record goes right below this frame.
                    Flow::Call => {
                        if let Some(g) = callee {
                            let below = position.own.map(|own| own.wrapping_sub(f.code.frame_size.into()));
                            let back = f.at.wrapping_add(next.into()).wrapping_add(self.slide);
                            add(g.body_at(), below, Some(back), Then::Done);
                        }
                        if f.never_returns(offset) {
                            break;
                        }
                    }
                    Flow::CallRegister if !self.step.into => {}
                    Flow::CallRegister | Flow::JumpRegister => {
                        add(here, owner, None, Then::Follow);
                        break;
                    }
                    Flow::Return => {
                        returns = true;
                        break;
                    }
                    Flow::Trap => break,
                }
                offset = next;
            }
        }
        returns
    }
}

/// A walk from a frame to its callers.
struct Walk {
    pc: u64,
    position: Position,
    known: Known,
    /// The stack read last, and where it starts.
    block: (u64, Vec<u8>),
}

impl Walk {
    fn new(registers: &Registers, position: Position) -> Self {
        let known = Known { pc: registers.pc, sp: Some(registers.sp), x: registers.x.map(Some) };
        Self { pc: registers.pc, position, known, block: (0, Vec::new()) }
    }

    /// The 8 bytes at an address of the stack. It is read a block at a time: frames are close together.
    fn word<P: Process>(&mut self, c: &mut Controller<P>, at: u64) -> Result<u64, ProcessError> {
        for fresh in [false, true] {
            if fresh {
                let start = at & !(BLOCK as u64).wrapping_sub(1);
                let mut bytes = vec![0; BLOCK];
                c.process.read(Space::Host, start, &mut bytes)?;
                self.block = (start, bytes);
            }
            let from = at.checked_sub(self.block.0).and_then(|n| usize::try_from(n).ok());
            if let Some(bytes) = from.and_then(|n| self.block.1.get(n..)?.first_chunk()) {
                return Ok(u64::from_le_bytes(*bytes));
            }
        }
        Err(ProcessError::Memory(at))
    }

    /// Goes to the caller. False if there is none, or the frame pointer doesn't lead up the stack.
    fn out<P: Process>(&mut self, c: &mut Controller<P>) -> Result<bool, ProcessError> {
        let Position { code, own, caller, back } = self.position;
        if back == 0 || !caller.is_multiple_of(8) || own.is_some_and(|own| caller <= own) {
            return Ok(false);
        }
        // Nobody returns to an instruction: look the call up, which may be a function's last instruction.
        let found = c.program.find(back.wrapping_sub(c.slide).wrapping_sub(4)).map(|(f, offset)| (f.index, offset, f.code.frame_size));
        // A caller of ours is in its body, where the distance from its frame pointer to its stack pointer is fixed.
        let sp = own.filter(|_| code.is_some()).map(|own| own.wrapping_add(16));
        let sp = sp.or_else(|| found.map(|(.., size)| caller.wrapping_add(16).wrapping_sub(size.into())));
        self.restore(c, code, sp)?;
        self.known.x[..=18].fill(None);
        self.known.x[29] = Some(caller);
        self.known.x[30] = None;
        self.known.sp = sp;
        self.known.pc = back;
        self.pc = back;
        let (next, after) = (self.word(c, caller)?, self.word(c, caller.wrapping_add(8))?);
        let code = found.map(|(index, offset, _)| (index, offset));
        self.position = Position { code, own: Some(caller), caller: next, back: strip(after) };
        Ok(true)
    }

    /// Gives x19 to x28 the values the function saved. `sp` is what the stack pointer was at its start.
    fn restore<P: Process>(&mut self, c: &mut Controller<P>, code: Option<(usize, u32)>, sp: Option<u64>) -> Result<(), ProcessError> {
        let prologue = code.and_then(|(index, offset)| Some((c.program.function(index)?.code.prologue?, offset)));
        let Some((prologue, offset)) = prologue else {
            // Not ours, so what it saved where isn't known.
            self.known.x[19..=28].fill(None);
            return Ok(());
        };
        // The prologue only stores them.
        if offset < prologue.end {
            return Ok(());
        }
        // The record is right below `sp`, and the pairs below that, the lower-numbered register higher.
        let mut at = sp.map(|sp| sp.wrapping_sub(16));
        for (bit, first) in (19..=27_usize).step_by(2).enumerate() {
            if prologue.saved & (1 << bit) == 0 {
                continue;
            }
            for register in first..=first.saturating_add(1) {
                at = at.map(|at| at.wrapping_sub(8));
                let value = at.map(|at| self.word(c, at)).transpose()?;
                if let Some(x) = self.known.x.get_mut(register) {
                    *x = value;
                }
            }
        }
        Ok(())
    }
}
