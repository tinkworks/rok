//! Where an action has to stop, found the slow way: it runs one instruction at a time, and keeps its own list of
//! calls by watching calls and returns. It uses no breakpoint, no frame pointer and nothing of the controller.

use rok::debug::{Action, Exit, Process as _, Stop};

use super::process::{FIRST, Fake};
use super::source::{At, Linked};

/// A function that has been called and hasn't returned.
#[derive(Clone, Copy, Debug)]
struct Activation {
    /// `None` in code that isn't of a function: the system's, a stub, or the branch at a moved function's address.
    function: Option<usize>,
    /// Where its last call returns to, and x19 to x28 and the stack pointer when it made that.
    back: u64,
    kept: [u64; 10],
    sp: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    Step,
    Breakpoint,
    Trap,
    Exited(Exit),
    /// It has run as many instructions as it was allowed to.
    Limit,
}

/// What a frame has to look like: its function, its line, and what is known of x19 to x28 and the stack pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) function: Option<usize>,
    pub(crate) line: Option<At>,
    pub(crate) kept: [u64; 10],
    pub(crate) sp: u64,
}

/// An action that isn't done.
#[derive(Clone, Copy, Debug)]
#[expect(clippy::struct_excessive_bools, reason = "each is a fact of its own")]
struct Goal {
    action: Action,
    /// How many calls were open, and the one of the nearest caller with source.
    depth: usize,
    caller: Option<usize>,
    /// The line it started on. `None` in code without one.
    line: Option<At>,
    /// It started in the prologue, so the body's start is what it wants.
    prologue: bool,
    /// Nothing here has source, so it wants to get out.
    out: bool,
    /// The function it started in hasn't returned or gone to another by a tail call.
    here: bool,
    /// A call or tail call was made from there, and is not in a function yet.
    called: bool,
    /// The function that call went to, if it has source.
    entered: Option<usize>,
    /// Something has run.
    moved: bool,
}

pub(crate) struct Reference<'a> {
    linked: &'a Linked,
    pub(crate) fake: Fake,
    slide: u64,
    calls: Vec<Activation>,
    goal: Option<Goal>,
    /// Addresses, before the slide.
    pub(crate) breakpoints: Vec<u64>,
}

impl<'a> Reference<'a> {
    pub(crate) fn new(linked: &'a Linked, slide: u64) -> Self {
        let fake = Fake::new(&linked.image, slide, 1, |_| {});
        let mut new = Self { linked, fake, slide, calls: Vec::new(), goal: None, breakpoints: Vec::new() };
        let function = new.here().map(|(i, _)| i);
        new.calls.push(Activation { function, back: 0, kept: [0; 10], sp: 0 });
        new
    }

    pub(crate) fn pc(&mut self) -> u64 {
        self.fake.registers(FIRST).unwrap().pc
    }

    fn here(&mut self) -> Option<(usize, u32)> {
        let pc = self.pc();
        self.linked.find(pc.wrapping_sub(self.slide))
    }

    fn has_source(&self, function: Option<usize>) -> bool {
        function.is_some_and(|f| self.linked.functions[f].file.is_some())
    }

    pub(crate) fn stack(&mut self) -> Vec<Shown> {
        let now = self.fake.registers(FIRST).unwrap();
        let here = self.here();
        let top = Shown {
            function: here.map(|(f, _)| f),
            line: here.and_then(|(f, offset)| self.linked.line(f, offset)),
            kept: *now.x[19..].first_chunk().unwrap(),
            sp: now.sp,
        };
        let callers = self.calls.iter().rev().skip(1).map(|c| {
            let line = self.linked.find(c.back - self.slide - 4).and_then(|(f, offset)| self.linked.line(f, offset));
            Shown { function: c.function, line, kept: c.kept, sp: c.sp }
        });
        [top].into_iter().chain(callers).collect()
    }

    /// Runs one instruction. What it is tells what it did to the calls.
    fn tick(&mut self) -> Option<Found> {
        let word = self.fake.word(0);
        let before = self.fake.registers(FIRST).unwrap();
        self.fake.step(FIRST).unwrap();
        match self.fake.wait().unwrap() {
            Stop::Stepped(_) => {}
            Stop::Trap(_) => return Some(Found::Trap),
            Stop::Exited(exit) => return Some(Found::Exited(exit)),
            other => panic!("{other:?}"),
        }
        let landed = self.here();
        let function = landed.map(|(i, _)| i);
        let is_call = word.is_some_and(|w| w >> 26 == 0b10_0101 || w & 0xffff_fc1f == 0xd63f_0000);
        let returns = word.is_none_or(|w| w == 0xd65f_03c0);
        let depth = self.calls.len();
        let top = self.calls.last_mut().unwrap();
        // A jump to a function's first instruction is a tail call, even to itself.
        let left = is_call || !returns && (function != top.function || landed.is_some_and(|(_, offset)| offset == 0));
        if is_call {
            (top.back, top.kept, top.sp) = (before.pc + 4, *before.x[19..].first_chunk().unwrap(), before.sp);
            self.calls.push(Activation { function, back: 0, kept: [0; 10], sp: 0 });
        } else if returns {
            self.calls.pop();
        } else {
            top.function = function;
        }
        if let Some(goal) = &mut self.goal {
            goal.moved = true;
            if goal.here && depth == goal.depth && left {
                (goal.called, goal.entered) = (true, None);
                goal.here = is_call;
            }
            goal.here &= self.calls.len() >= goal.depth;
            if goal.called && function.is_some() {
                goal.called = false;
                goal.entered = function.filter(|f| self.linked.functions[*f].file.is_some());
            }
        }
        None
    }

    fn done(&mut self) -> Option<Found> {
        let goal = self.goal.unwrap();
        if !goal.moved {
            return None;
        }
        let here = self.here();
        if here.is_some_and(|(f, offset)| self.breakpoints.contains(&(self.linked.functions[f].at + u64::from(offset)))) {
            return Some(Found::Breakpoint);
        }
        if goal.action == Action::Continue {
            return None;
        }
        let depth = self.calls.len();
        let at_body = here.is_some_and(|(f, offset)| offset == self.linked.functions[f].body());
        let line = here.and_then(|(f, offset)| self.linked.stops(f, offset));
        let returned = goal.caller == Some(depth);
        let stepped =
            !goal.out && goal.here && depth == goal.depth && if goal.prologue { at_body } else { line.is_some() && line != goal.line };
        let entered = goal.action == Action::In && !goal.out && at_body && goal.entered.is_some_and(|f| here.unwrap().0 == f)
            // A call opened one more, a tail call none.
            && depth == goal.depth + usize::from(goal.here);
        if !(returned || stepped || entered) {
            return None;
        }
        if line.is_none() {
            // Inlined code without source is here: on to a line, or out.
            self.start(Action::Over);
            self.goal.as_mut().unwrap().moved = true;
            return None;
        }
        Some(Found::Step)
    }

    /// The process ran, whether or not this thread got anywhere: a breakpoint set where it stands counts from now on.
    pub(crate) fn ran(&mut self) {
        self.goal.as_mut().unwrap().moved = true;
    }

    /// Forgets the action. The program goes on until something else stops it.
    pub(crate) fn forget(&mut self) {
        self.goal.as_mut().unwrap().action = Action::Continue;
    }

    pub(crate) fn start(&mut self, action: Action) {
        let here = self.here();
        let depth = self.calls.len();
        let caller = (1..depth).rev().find(|d| self.has_source(self.calls[d - 1].function));
        let source = self.has_source(here.map(|(f, _)| f));
        let line = here.and_then(|(f, offset)| self.linked.stops(f, offset));
        self.goal = Some(Goal {
            action,
            depth,
            caller,
            line,
            prologue: source && here.is_some_and(|(f, offset)| offset < self.linked.functions[f].body()),
            out: action == Action::Out || !source && line.is_none(),
            here: true,
            called: false,
            entered: None,
            moved: false,
        });
    }

    /// Goes on until the action is done, or `limit` instructions have run since the program's start.
    pub(crate) fn finish(&mut self, limit: Option<u64>) -> Found {
        loop {
            if limit.is_some_and(|limit| self.fake.executed(0) >= limit) {
                return Found::Limit;
            }
            if let Some(found) = self.done().or_else(|| self.tick()) {
                return found;
            }
        }
    }
}
