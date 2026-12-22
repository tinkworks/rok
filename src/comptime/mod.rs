//! Runs a rok function while the program is built, and gives what it returns as a value (#31, docs/comptime.md).
//!
//! What it gives follows from the function, its arguments, the target and the limits, and from nothing else: no file, no
//! clock, no address and no thread. `src/query/comptime.rs` makes a query of it.

mod persist;
#[cfg(test)]
mod tests;
mod value;

use std::cell::Cell;

use crate::mir::{self, Body, Builtin, CallSite, Code, Op, Stop, Why, run_within};
use crate::query::DefId;
use crate::syntax::NodeId;
use crate::target::Target;

pub(crate) use persist::{decode, encode, encode_call};
use value::MAX_PARTS;
pub use value::{Kind, Part, Shape, Value};

/// What a call may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub steps: u64,
    /// In bytes, of everything that it holds at once.
    pub memory: u64,
    /// How many functions may be inside each other, the first included.
    pub depth: u64,
}

/// What a call may use unless something else is asked for. docs/comptime.md has the measurements it comes from.
pub const LIMITS: Limits = Limits { steps: 20_000_000, memory: 64 << 20, depth: 10_000 };

/// A function and what it is given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub def: DefId,
    pub args: Vec<Value>,
    pub target: Target,
    pub limits: Limits,
}

/// Why a call has no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The function stopped itself.
    Stopped(Why),
    /// It took this many steps and wasn't done.
    Steps(u64),
    /// It needs more memory than this many bytes.
    Memory(u64),
    /// It called more than this many functions inside each other.
    Depth(u64),
    /// This function prints or has a `debug`, which reaches outside. It is refused before it runs.
    Prints(DefId),
    /// This function can't be compiled.
    NoBody(DefId),
    /// It takes so many arguments and not as many as it was given.
    Arguments { takes: u64 },
    /// The argument with this number, from 0, isn't of the type it takes.
    Argument(u64),
    /// It returns nothing, a reference, or something else that is no value.
    NoValue,
    /// It takes or returns a type of more parts than a value may have.
    TooManyParts,
    /// The compiler is wrong, and not the program.
    Internal(&'static str),
}

/// A call without a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub why: Cause,
    /// Where it stopped, or what in it is refused; `None` if it never began.
    pub at: Option<(DefId, NodeId)>,
    /// The calls that led there, the first first, with some of a long list left out after its first half.
    pub calls: Vec<CallSite>,
    pub calls_left_out: u64,
}

impl Failure {
    fn early(why: Cause) -> Failure {
        Failure { why, at: None, calls: Vec::new(), calls_left_out: 0 }
    }

    /// What is wrong, for whoever wrote the call.
    pub fn message<'n>(&self, name: &dyn Fn(DefId) -> &'n str) -> String {
        match &self.why {
            Cause::Stopped(Why::Bounds { index, len }) => {
                format!("this can't be computed while compiling: index {} is out of bounds, the length is {len}", index.cast_signed())
            }
            Cause::Stopped(why) => format!("this can't be computed while compiling: {}", why.message()),
            Cause::Steps(n) => format!("this isn't done after {n} steps, the most that a call may take while compiling"),
            Cause::Memory(n) => format!("this needs more than {n} bytes, the most that a call may hold while compiling"),
            Cause::Depth(n) => {
                format!("this needs more than {n} functions that call each other, the most that a call may be in at once while compiling")
            }
            Cause::Prints(def) => format!("this can't run while compiling: `{}` prints", name(*def)),
            Cause::NoBody(def) => format!("this can't run while compiling: `{}` has an error or isn't there", name(*def)),
            Cause::Arguments { takes } => format!("this function takes {takes} arguments"),
            Cause::Argument(i) => format!("argument {} isn't of the type that the function takes", i + 1),
            Cause::NoValue => {
                "this function returns nothing that can be kept: it has to be a number, a `bool`, or a struct or array of them".into()
            }
            Cause::TooManyParts => format!(
                "this function takes or returns a type of more than {MAX_PARTS} parts, the most that a value may have while compiling: \
                 each field is one, and so is each field of that"
            ),
            Cause::Internal(what) => format!("the compiler made a mistake while it computed this: {what}"),
        }
    }

    /// The way from the call to where it stopped, a line for each place.
    pub fn notes<'n>(&self, name: &dyn Fn(DefId) -> &'n str) -> Vec<(DefId, NodeId, String)> {
        let mut notes = Vec::with_capacity(self.calls.len() + 1);
        for (i, call) in self.calls.iter().enumerate() {
            let what = match self.next(i) {
                Some(def) if def == call.def => "itself ".into(),
                Some(def) => format!("`{}` ", name(def)),
                None => String::new(),
            };
            let mut said = format!("`{}` calls {what}here", name(call.def));
            if call.times > 1 {
                said.push_str(&format!(", {} times inside each other", call.times));
            }
            if self.is_cut_after(i) {
                said.push_str(&format!("; {} calls after it are left out", self.calls_left_out));
            }
            notes.push((call.def, call.node, said));
        }
        if let Some((def, node)) = self.at {
            let what = match self.why {
                Cause::Prints(_) => "it prints here",
                Cause::Steps(_) | Cause::Memory(_) | Cause::Depth(_) => "it was here when it was stopped",
                _ => "it stops here",
            };
            notes.push((def, node, what.into()));
        }
        notes
    }

    fn is_cut_after(&self, i: usize) -> bool {
        self.calls_left_out > 0 && i + 1 == mir::MAX_CALLS / 2
    }

    /// The function that the call with this number is in the middle of, if it is known.
    fn next(&self, i: usize) -> Option<DefId> {
        if self.is_cut_after(i) {
            return None;
        }
        let inner = self.calls.get(i + 1).map(|c| c.def);
        inner.or(if let Cause::NoBody(def) = self.why { Some(def) } else { self.at.map(|a| a.0) })
    }
}

/// What a call did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub result: Result<Value, Failure>,
    pub steps: u64,
}

/// The functions that a call may use: no function that prints or has a `debug`.
struct Pure<'c> {
    code: &'c dyn Code,
    /// The function refused, and where it prints.
    refused: Cell<Option<(DefId, NodeId)>>,
}

impl Code for Pure<'_> {
    fn body(&self, def: DefId) -> Option<&Body> {
        let body = self.code.body(def)?;
        // By what is in it and not by what runs, as its signature will say it (`needs Out`).
        // Every built-in is named, so that a new one has to say which it is.
        let prints = |op: &Op| match op {
            Op::CallBuiltin { which, .. } => match which {
                Builtin::Print | Builtin::PrintI64 | Builtin::Debug => true,
                Builtin::AllocArray => false,
            },
            _ => false,
        };
        if let Some(inst) = body.insts.iter().find(|i| prints(&i.op)) {
            self.refused.set(Some((def, inst.node)));
            return None;
        }
        Some(body)
    }
}

/// Runs a function. `code` is asked for each function that is called, once, when it is first called, and for no other.
pub fn run(code: &dyn Code, call: &Call) -> Ran {
    let early = |why| Ran { result: Err(Failure::early(why)), steps: 0 };
    let pure = Pure { code, refused: Cell::new(None) };
    let Some(body) = pure.body(call.def) else {
        return match pure.refused.get() {
            Some(at) => Ran { result: Err(Failure { at: Some(at), ..Failure::early(Cause::Prints(at.0)) }), steps: 0 },
            None => early(Cause::NoBody(call.def)),
        };
    };
    if call.args.len() != body.params as usize {
        return early(Cause::Arguments { takes: body.params.into() });
    }
    for (i, (arg, param)) in call.args.iter().zip(&body.locals).enumerate() {
        match Shape::of(body, param.ty) {
            Ok(shape) if shape == *arg.shape() => {}
            Err(Cause::TooManyParts) => return early(Cause::TooManyParts),
            _ => return early(Cause::Argument(i as u64)),
        }
    }
    let shape = match Shape::of(body, body.ret) {
        Ok(shape) => shape,
        Err(why) => return early(why),
    };
    let args: Vec<_> = call.args.iter().map(Value::bytes).collect();
    let Limits { steps: most, memory, depth } = call.limits;
    let ran = run_within(&pure, &call.target, mir::Limits { steps: most, memory }, depth, call.def, &args);
    let mut steps = ran.steps;
    let (why, at) = match ran.result {
        // Looking at each part of the value is work too: a small struct can have thousands of parts without a size.
        Ok(_) if shape.work() > most - steps => {
            steps = most;
            (Cause::Steps(most), None)
        }
        Ok(bytes) => {
            steps += shape.work();
            match Value::new(shape, bytes) {
                Some(value) => return Ran { result: Ok(value), steps },
                None => (Cause::Internal("it returned what isn't a value of its type"), None),
            }
        }
        Err(Stop::Panic { why, def, node }) => (Cause::Stopped(why), Some((def, node))),
        Err(Stop::Steps { def, node }) => (Cause::Steps(most), Some((def, node))),
        Err(Stop::Memory { def, node }) => (Cause::Memory(memory), Some((def, node))),
        Err(Stop::Depth { def, node }) => (Cause::Depth(depth), Some((def, node))),
        Err(Stop::NoBody(def)) => match pure.refused.get() {
            Some(at) => (Cause::Prints(at.0), Some(at)),
            None => (Cause::NoBody(def), None),
        },
        Err(Stop::Exit(_)) => (Cause::Internal("it left in another way than returning"), None),
        Err(Stop::Wrong { what, def, node }) => (Cause::Internal(what), Some((def, node))),
    };
    Ran { result: Err(Failure { why, at, calls: ran.calls, calls_left_out: ran.calls_left_out }), steps }
}
