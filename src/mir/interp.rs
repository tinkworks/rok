//! Runs MIR inside the compiler, for plugins and compile-time functions (#16, #31), and to test the back ends
//! against. It has no `unsafe`, and what a program does depends on nothing but the program, its arguments
//! and the target: the same steps, output and end every time.
//!
//! Values have the bytes they have on the target (docs/mir.md). A local is kept in registers or in a buffer by the
//! same rule a back end may use. A program can't take more time or memory than its [`Limits`]: a step
//! is a bounded amount of work, and what it holds counts by the room it takes (`memory.rs`).
#![expect(clippy::many_single_char_names, reason = "a body, a frame, a scalar and two operands")]

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use super::memory::{Addr, BufId, Memory, MemoryError, Val, size};
use super::number::{Int, from_words, words};
use super::{
    ArgsId, BinOp, Body, Builtin, Called, CalleeId, Fit, Inst, Instance, Key, Layouts, LocalId, Op, Operand, Overflow, PlaceId, PlaceInfo,
    Step, Use, is_value,
};
use crate::check::{Scalar, ScalarKind, Space, Ty, TypeKind};
use crate::query::DefId;
use crate::syntax::NodeId;
use crate::target::Target;

/// Where the interpreter finds what is called.
pub trait Code {
    /// A function's body, which has to be valid. `None` if it has none.
    fn body(&self, def: DefId) -> Option<&Body>;

    /// The body of a function that is given types, with these filled in ([`super::fill`]), for one that is called so.
    /// `None` if there is none.
    fn instance(&self, _of: &Key) -> Option<&Body> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub steps: u64,
    /// In bytes, of everything that is held at once: buffers, frames, what was printed and what is worked out about
    /// each function that was called.
    pub memory: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { steps: 100_000_000, memory: 64 << 20 }
    }
}

/// Why a program stopped itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// A result that doesn't fit its type, which a release build may wrap instead (docs/mir.md).
    Overflow,
    DivideByZero,
    /// The smallest number of a signed type divided by -1, by `div` or `rem`. Unlike [`Why::Overflow`], it stops in
    /// every build.
    DivideOverflow,
    /// A shift by less than nothing, or by as many bits as there are or more.
    Shift,
    Conversion,
    Bounds {
        index: u64,
        len: u64,
    },
    /// An array of a negative length, or too long for the address space.
    ArrayLength,
}

impl Why {
    /// What the program says, the same for every back end.
    pub fn message(self) -> &'static str {
        match self {
            Why::Overflow => "a number doesn't fit its type",
            Why::DivideByZero => "a number is divided by zero",
            Why::DivideOverflow => "the smallest number of its type is divided by -1",
            Why::Shift => "a number is shifted by more bits than it has",
            Why::Conversion => "a number doesn't fit the type it is converted to",
            Why::Bounds { .. } => "an index is out of bounds",
            Why::ArrayLength => "an array can't have this length",
        }
    }
}

/// How a run ended, if not by returning. The place is a node of a definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The program stopped itself.
    Panic { why: Why, def: DefId, node: NodeId },
    /// The first function left by an exit.
    Exit(u16),
    /// It took more steps than it may.
    Steps { def: DefId, node: NodeId },
    /// It took more memory than it may.
    Memory { def: DefId, node: NodeId },
    /// It called more functions inside each other than it may.
    Depth { def: DefId, node: NodeId },
    /// A function is called that has no body.
    NoBody(DefId),
    /// It did what no MIR may do: a bug in what made it, not in the program.
    Wrong { what: &'static str, def: DefId, node: NodeId },
}

/// What a run did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// The bytes of what the function returned.
    pub result: Result<Vec<u8>, Stop>,
    /// The bytes of what it carried, if it left by an exit.
    pub carried: Vec<u8>,
    pub output: Vec<u8>,
    /// What `debug` showed, which is no part of the output.
    pub debugged: Debugged,
    pub steps: u64,
    /// If it stopped itself or was stopped, the calls that it was in the middle of, the first first. Of more than
    /// [`MAX_CALLS`], only the first and the last ones.
    pub calls: Vec<CallSite>,
    /// How many calls are left out in the middle of those.
    pub calls_left_out: u64,
}

/// What each `debug` showed, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Debugged {
    text: Vec<u8>,
    /// Where each is, and where its text ends.
    places: Vec<(DefId, NodeId, usize)>,
}

impl Debugged {
    /// The lines that a compiled program writes to its error output for them. `name` is a definition's symbol.
    pub fn lines<N: std::fmt::Display>(&self, name: impl Fn(DefId) -> N) -> Vec<u8> {
        let (mut out, mut start) = (Vec::new(), 0);
        for &(def, node, end) in &self.places {
            out.extend_from_slice(format!("debug at node {} of {}: ", node.0, name(def)).as_bytes());
            out.extend_from_slice(self.text.get(start..end).unwrap_or_default());
            out.push(b'\n');
            start = end;
        }
        out
    }
}

/// A call that hasn't returned: a node of a definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CallSite {
    pub def: DefId,
    pub node: NodeId,
    /// How many times in a row, each inside the one before: a function that calls itself.
    pub times: u64,
}

/// How many entries [`Run::calls`] has at most.
pub const MAX_CALLS: usize = 16;

/// Runs a function on arguments, each the bytes of a value in the target's layout. None can hold a reference,
/// since there is nothing outside to refer to.
pub fn run(code: &dyn Code, target: &Target, limits: Limits, def: DefId, args: &[&[u8]]) -> Run {
    run_within(code, target, limits, u64::MAX, def, args)
}

/// [`run`], with at most `depth` functions inside each other, the first included.
pub fn run_within(code: &dyn Code, target: &Target, limits: Limits, depth: u64, def: DefId, args: &[&[u8]]) -> Run {
    let mut it = Interp::new(code, target, limits);
    it.depth = depth;
    let mut carried = Vec::new();
    let (mut calls, mut calls_left_out) = (Vec::new(), 0);
    let result = match it.start(def, args).and_then(|()| it.run()) {
        Ok(None) => Ok(std::mem::take(&mut it.result)),
        Ok(Some(exit)) => {
            carried = std::mem::take(&mut it.result);
            Err(Stop::Exit(exit))
        }
        Err(halt) => {
            (calls, calls_left_out) = it.calls(matches!(halt, Halt::NoBody(_)));
            let at = it.frames.last().map(|f| (&it.loaded[f.code as usize], f.pc as usize));
            let (def, node) = at.map_or((def, NodeId(0)), |(l, pc)| (l.def, l.body.insts.get(pc).map_or(NodeId(0), |i| i.node)));
            Err(match halt {
                Halt::Panic(why) => Stop::Panic { why, def, node },
                Halt::Steps => Stop::Steps { def, node },
                Halt::Memory => Stop::Memory { def, node },
                Halt::Depth => Stop::Depth { def, node },
                Halt::NoBody(def) => Stop::NoBody(def),
                Halt::Wrong(what) => Stop::Wrong { what, def, node },
            })
        }
    };
    Run { result, carried, output: it.output, debugged: it.debugged, steps: limits.steps - it.steps, calls, calls_left_out }
}

/// More than each entry of a body's tables takes in [`Loaded`].
const PER_ENTRY: u64 = 64;

/// A [`Stop`] without its place.
#[derive(Debug)]
enum Halt {
    Panic(Why),
    Steps,
    Memory,
    Depth,
    NoBody(DefId),
    Wrong(&'static str),
}

impl From<MemoryError> for Halt {
    fn from(e: MemoryError) -> Halt {
        match e {
            MemoryError::Limit => Halt::Memory,
            MemoryError::Outside => Halt::Wrong("it uses memory that isn't there"),
        }
    }
}

type Do<T = ()> = Result<T, Halt>;

/// Whatever [`super::validate`] rules out.
const INVALID: Halt = Halt::Wrong("the MIR isn't valid");

/// A body and what is worked out about it once.
struct Loaded<'c> {
    def: DefId,
    body: &'c Body,
    layouts: Layouts,
    locals: Vec<Home>,
    consts: Vec<Val>,
    /// Where each callee is in [`Interp::loaded`], once it was called.
    callees: Vec<Cell<Option<u32>>>,
}

/// How a local is kept.
#[derive(Clone, Copy)]
struct Home {
    size: u64,
    /// In a buffer, and not as a value.
    memory: bool,
}

#[derive(Clone, Copy)]
struct Frame {
    code: u32,
    /// The operation that runs; a call's, until it returns.
    pc: u32,
    vals: usize,
    slots: usize,
}

/// Something to be written: a value, or bytes in a buffer.
#[derive(Clone, Copy)]
enum Source {
    Val(Val),
    Bytes(Addr),
}

/// A place that was followed to where it is.
struct Spot {
    ty: Ty,
    /// `None` for a whole local that is kept as a value.
    at: Option<Addr>,
    /// Of a slice.
    len: u64,
}

enum Next {
    /// Go on in this frame.
    At(u32),
    /// Another frame is the last now.
    Frame,
    /// The first function is done, by an exit or by returning.
    Done(Option<u16>),
}

struct Interp<'c> {
    code: &'c dyn Code,
    target: &'c Target,
    loaded: Vec<Rc<Loaded<'c>>>,
    by_def: HashMap<DefId, u32>,
    by_key: HashMap<Key, u32>,
    frames: Vec<Frame>,
    /// A place for the value of every operation of each frame.
    vals: Vec<Val>,
    /// The value of each local of each frame, or its buffer.
    slots: Vec<Val>,
    memory: Memory,
    steps: u64,
    /// The most frames there may be.
    depth: u64,
    output: Vec<u8>,
    debugged: Debugged,
    result: Vec<u8>,
}

impl<'c> Interp<'c> {
    fn new(code: &'c dyn Code, target: &'c Target, limits: Limits) -> Self {
        Interp {
            code,
            target,
            loaded: Vec::new(),
            by_def: HashMap::new(),
            by_key: HashMap::new(),
            frames: Vec::new(),
            vals: Vec::new(),
            slots: Vec::new(),
            memory: Memory::new(limits.memory),
            steps: limits.steps,
            depth: u64::MAX,
            output: Vec::new(),
            debugged: Debugged::default(),
            result: Vec::new(),
        }
    }

    /// The calls that haven't returned, and how many of them are left out. Where it stopped is no call, unless what is
    /// called there isn't (`last`).
    fn calls(&self, last: bool) -> (Vec<CallSite>, u64) {
        let (mut first, mut rest) = (Vec::<CallSite>::new(), VecDeque::<CallSite>::new());
        let mut left_out = 0;
        for f in &self.frames[..self.frames.len().saturating_sub(usize::from(!last))] {
            let l = &self.loaded[f.code as usize];
            let node = l.body.insts.get(f.pc as usize).map_or(NodeId(0), |i| i.node);
            match rest.back_mut().or(first.last_mut()) {
                Some(c) if (c.def, c.node) == (l.def, node) => c.times += 1,
                _ => {
                    let call = CallSite { def: l.def, node, times: 1 };
                    if first.len() < MAX_CALLS / 2 {
                        first.push(call);
                        continue;
                    }
                    if rest.len() == MAX_CALLS / 2 {
                        left_out += rest.pop_front().map_or(0, |c| c.times);
                    }
                    rest.push_back(call);
                }
            }
        }
        first.extend(rest);
        (first, left_out)
    }

    /// Pays for some steps.
    fn tick(&mut self, steps: u64) -> Do {
        self.steps = self.steps.checked_sub(steps).ok_or(Halt::Steps)?;
        Ok(())
    }

    /// Pays for work on this many bytes.
    fn work(&mut self, bytes: u64) -> Do {
        self.tick(bytes / 64)
    }

    fn load(&mut self, def: DefId) -> Do<u32> {
        if let Some(&i) = self.by_def.get(&def) {
            return Ok(i);
        }
        let i = self.load_body(def, self.code.body(def).ok_or(Halt::NoBody(def))?)?;
        self.by_def.insert(def, i);
        Ok(i)
    }

    /// The same for a function that `body` gives types.
    fn load_instance(&mut self, body: &Body, of: Instance) -> Do<u32> {
        self.work(body.structs.len() as u64 * 16)?;
        let key = Key::of(body, of).map_err(|_| Halt::Wrong("a function is given types that it can't have"))?;
        self.work(key.entries() as u64 * 16)?;
        if let Some(&i) = self.by_key.get(&key) {
            return Ok(i);
        }
        let i = self.load_body(of.def, self.code.instance(&key).ok_or(Halt::NoBody(of.def))?)?;
        self.memory.charge(256 + key.entries() as u64 * PER_ENTRY)?;
        self.by_key.insert(key, i);
        Ok(i)
    }

    fn load_body(&mut self, def: DefId, body: &'c Body) -> Do<u32> {
        if body.type_params > 0 {
            return Err(Halt::Wrong("a function runs before its type parameters are filled in"));
        }
        self.work(body.insts.len() as u64 * 16)?;
        let types = body.structs.len() + body.types.made().len() + body.tys.len();
        let entries = body.locals.len() + body.consts.len() + body.callees.len() + types;
        self.memory.charge(256 + entries as u64 * PER_ENTRY)?;
        let layouts = Layouts::new(body, self.target).ok_or(Halt::Memory)?;
        let home = |l: &super::Local| Ok(Home { size: size(layouts.of(body, l.ty))?, memory: l.addressed || !is_value(&body.types, l.ty) });
        let locals = body.locals.iter().map(home).collect::<Do<_>>()?;
        let mut consts = Vec::with_capacity(body.consts.len());
        for c in &body.consts {
            consts.push(match body.types.kind(c.ty) {
                TypeKind::Scalar(s) => Val { bits: Lanes::of(s).map(|_| Ok(c.bits))?, buf: None },
                TypeKind::Str => {
                    let text = usize::try_from(c.bits).ok().and_then(|i| body.strings.get(i)).ok_or(INVALID)?.as_bytes();
                    let len = text.len() as u64;
                    self.work(len)?;
                    let buf = self.memory.alloc(len)?;
                    self.memory.write(Addr { buf, at: 0 }, text)?;
                    Val { bits: from_words(0, len), buf: Some(buf) }
                }
                _ => return Err(INVALID),
            });
        }
        let i = super::index(self.loaded.len());
        let callees = vec![Cell::new(None); body.callees.len()];
        self.loaded.push(Rc::new(Loaded { def, body, layouts, locals, consts, callees }));
        Ok(i)
    }

    /// Begins the first function.
    fn start(&mut self, def: DefId, args: &[&[u8]]) -> Do {
        let code = self.load(def)?;
        let l = Rc::clone(&self.loaded[code as usize]);
        let params = &l.locals[..(l.body.params as usize).min(l.locals.len())];
        if params.len() != args.len() || params.iter().zip(args).any(|(p, a)| p.size != a.len() as u64) {
            return Err(Halt::Wrong("the arguments aren't those the function takes"));
        }
        if l.body.locals[..params.len()].iter().any(|p| matches!(l.body.types.kind(p.ty), TypeKind::Ref { .. } | TypeKind::Str)) {
            return Err(Halt::Wrong("a reference comes from outside"));
        }
        self.push_frame(code)?;
        for (i, a) in args.iter().enumerate() {
            let buf = self.memory.alloc(a.len() as u64)?;
            let at = Addr { buf, at: 0 };
            self.argument(&l, l.body.locals[i].ty, a, buf)?;
            if l.locals[i].memory {
                self.slots[i].buf = Some(buf);
            } else {
                self.slots[i] = self.memory.load(at, l.locals[i].size)?;
                self.memory.free(buf);
            }
        }
        Ok(())
    }

    /// Writes an argument to a buffer of zeros, but not what is between its fields.
    fn argument(&mut self, c: &Loaded<'_>, ty: Ty, given: &[u8], buf: BufId) -> Do {
        // So many of a type, one after the other.
        let mut todo = vec![(ty, 0, 1)];
        while let Some((ty, at, n)) = todo.pop() {
            let size = size(c.layouts.of(c.body, ty))?;
            self.tick(1)?;
            if size == 0 || n == 0 {
                continue;
            }
            if n > 1 && !matches!(c.body.types.kind(ty), TypeKind::Scalar(_)) {
                todo.push((ty, at + size, n - 1));
            }
            match c.body.types.kind(ty) {
                TypeKind::Scalar(s) => {
                    let range = usize::try_from(at).ok().zip(usize::try_from(at + size * n).ok()).ok_or(INVALID)?;
                    let bytes = given.get(range.0..range.1).ok_or(INVALID)?;
                    if s.kind == ScalarKind::Bool && bytes.iter().any(|&b| b > 1) {
                        return Err(Halt::Wrong("an argument is a `bool` that is neither true nor false"));
                    }
                    self.work(size * n)?;
                    self.memory.write(Addr { buf, at }, bytes)?;
                }
                TypeKind::Array { elem, len } => todo.push((elem, at, len)),
                TypeKind::Struct(_) => {
                    for (i, &f) in c.layouts.fields(c.body, ty).ok_or(INVALID)?.iter().enumerate() {
                        todo.push((f, at + c.layouts.field(c.body, ty, super::index(i)).ok_or(INVALID)?, 1));
                    }
                }
                _ => return Err(INVALID),
            }
        }
        Ok(())
    }

    /// Runs until the first function is left: by which exit, or by returning.
    fn run(&mut self) -> Do<Option<u16>> {
        loop {
            let frame = *self.frames.last().ok_or(INVALID)?;
            let code = Rc::clone(&self.loaded[frame.code as usize]);
            let mut pc = frame.pc;
            loop {
                let step = self.tick(1).and_then(|()| {
                    let inst = code.body.insts.get(pc as usize).ok_or(INVALID)?;
                    self.step(&code, frame, pc, inst)
                });
                match step {
                    Ok(Next::At(to)) => pc = to,
                    Ok(Next::Frame) => break,
                    Ok(Next::Done(exit)) => return Ok(exit),
                    Err(halt) => {
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        return Err(halt);
                    }
                }
            }
        }
    }

    // Values.

    fn slot(&mut self, f: Frame, l: LocalId) -> Do<&mut Val> {
        self.slots.get_mut(f.slots + l.index()).ok_or(INVALID)
    }

    /// Where a local's buffer starts, if it has one.
    fn buffer(&self, c: &Loaded<'_>, f: Frame, l: LocalId) -> Do<Option<Addr>> {
        if !c.locals.get(l.index()).ok_or(INVALID)?.memory {
            return Ok(None);
        }
        let buf = self.slots.get(f.slots + l.index()).and_then(|v| v.buf);
        buf.map(|buf| Some(Addr { buf, at: 0 })).ok_or(Halt::Wrong("a local is used outside its storage"))
    }

    fn source(&self, c: &Loaded<'_>, f: Frame, o: Operand) -> Do<Source> {
        Ok(match o.get() {
            Use::Value(v) => Source::Val(*self.vals.get(f.vals + v.index()).ok_or(INVALID)?),
            Use::Const(i) => Source::Val(*c.consts.get(i.index()).ok_or(INVALID)?),
            Use::Copy(l) | Use::Move(l) => match self.buffer(c, f, l)? {
                Some(at) => Source::Bytes(at),
                None => Source::Val(*self.slots.get(f.slots + l.index()).ok_or(INVALID)?),
            },
        })
    }

    /// An operand that is a value.
    fn val(&self, c: &Loaded<'_>, f: Frame, o: Operand) -> Do<Val> {
        match self.source(c, f, o)? {
            Source::Val(v) => Ok(v),
            Source::Bytes(at) => {
                let ty = c.body.operand_ty(o).ok_or(INVALID)?;
                Ok(self.memory.load(at, size(c.layouts.of(c.body, ty))?)?)
            }
        }
    }

    fn write(&mut self, to: Addr, size: u64, from: Source) -> Do {
        self.work(size)?;
        match from {
            Source::Val(v) => self.memory.store(to, size, v)?,
            Source::Bytes(at) => self.memory.copy(to, at, size)?,
        }
        Ok(())
    }

    /// Writes a whole local.
    fn set(&mut self, c: &Loaded<'_>, f: Frame, to: LocalId, from: Source) -> Do {
        let size = c.locals.get(to.index()).ok_or(INVALID)?.size;
        if let Some(at) = self.buffer(c, f, to)? {
            return self.write(at, size, from);
        }
        *self.slot(f, to)? = match from {
            Source::Val(v) => v,
            Source::Bytes(at) => self.memory.load(at, size)?,
        };
        Ok(())
    }

    fn place(&self, c: &Loaded<'_>, f: Frame, id: PlaceId) -> Do<Spot> {
        let place = *c.body.places.get(id.index()).ok_or(INVALID)?;
        let mut info = PlaceInfo { ty: c.body.local_ty(place.local).ok_or(INVALID)?, space: Space::Host, mutable: true, indirect: false };
        let mut at = self.buffer(c, f, place.local)?;
        let mut len = 0;
        for &step in c.body.steps(place).ok_or(INVALID)? {
            match step {
                Step::Deref => {
                    let pointer = match at {
                        Some(at) => self.memory.load(at, size(c.layouts.of(c.body, info.ty))?)?,
                        None => *self.slots.get(f.slots + place.local.index()).ok_or(INVALID)?,
                    };
                    let (offset, n) = words(pointer.bits);
                    at = Some(Addr { buf: pointer.buf.ok_or(Halt::Wrong("a reference refers to nothing"))?, at: offset });
                    len = n;
                }
                Step::Field(i) => {
                    let offset = c.layouts.field(c.body, info.ty, i).ok_or(INVALID)?;
                    at = at.and_then(|a| forward(a, offset));
                }
                Step::Index(o) => {
                    let i = words(self.val(c, f, o)?.bits).0;
                    let (elem, n) = match c.body.types.kind(info.ty) {
                        TypeKind::Array { elem, len } => (elem, len),
                        TypeKind::Slice { elem } => (elem, len),
                        _ => return Err(INVALID),
                    };
                    if i >= n {
                        return Err(Halt::Wrong("an index out of bounds wasn't checked"));
                    }
                    let offset = size(c.layouts.of(c.body, elem))?.checked_mul(i).ok_or(INVALID)?;
                    at = at.and_then(|a| forward(a, offset));
                }
            }
            info = c.body.step(info, step, |ty| c.layouts.fields(c.body, ty)).ok_or(INVALID)?;
        }
        Ok(Spot { ty: info.ty, at, len })
    }

    /// Where a place is that can't be a local kept as a value.
    fn place_at(&self, c: &Loaded<'_>, f: Frame, id: PlaceId) -> Do<(Addr, u64)> {
        let spot = self.place(c, f, id)?;
        Ok((spot.at.ok_or(INVALID)?, size(c.layouts.of(c.body, spot.ty))?))
    }

    // Operations.

    fn step(&mut self, c: &Rc<Loaded<'c>>, f: Frame, pc: u32, inst: &Inst) -> Do<Next> {
        let next = Next::At(pc + 1);
        let value = match inst.op {
            Op::Live(l) => {
                self.live(c, f, l)?;
                return Ok(next);
            }
            Op::Dead(l) => {
                if c.locals.get(l.index()).ok_or(INVALID)?.memory {
                    self.release(f, l)?;
                }
                return Ok(next);
            }
            Op::Set { to, value } => {
                let from = self.source(c, f, value)?;
                self.set(c, f, to, from)?;
                return Ok(next);
            }
            Op::Store { to, value } => {
                let (at, size) = self.place_at(c, f, to)?;
                let from = self.source(c, f, value)?;
                self.write(at, size, from)?;
                return Ok(next);
            }
            Op::Copy { to, from } => {
                // Either may be a whole local that is kept as a value.
                let (target, source) = (self.place(c, f, to)?, self.place(c, f, from)?);
                let source = match source.at {
                    Some(at) => Source::Bytes(at),
                    None => Source::Val(*self.slot(f, c.body.places[from.index()].local)?),
                };
                match target.at {
                    Some(at) => self.write(at, size(c.layouts.of(c.body, target.ty))?, source)?,
                    None => self.set(c, f, c.body.places[to.index()].local, source)?,
                }
                return Ok(next);
            }
            Op::Make { to, parts } => {
                self.make(c, f, to, parts)?;
                return Ok(next);
            }
            Op::Fill { to, value } => {
                self.fill(c, f, to, value)?;
                return Ok(next);
            }
            Op::Discard { .. } => return Ok(next),
            Op::Call { callee, args } | Op::CallInto { callee, args, .. } => return self.call(c, f, pc, callee, args),
            Op::CallBuiltin { which, ty, args } => match self.builtin(c, f, inst.node, which, ty, args)? {
                Some(v) => v,
                None => return Ok(next),
            },
            Op::Load { ty, from } => match self.place(c, f, from)?.at {
                Some(at) => self.memory.load(at, size(c.layouts.of(c.body, ty))?)?,
                None => *self.slot(f, c.body.places[from.index()].local)?,
            },
            Op::Ref { place, .. } => {
                let spot = self.place(c, f, place)?;
                let at = spot.at.ok_or(INVALID)?;
                Val { bits: from_words(at.at, if super::is_slice(&c.body.types, spot.ty) { spot.len } else { 0 }), buf: Some(at.buf) }
            }
            Op::Coerce { ty, value } => self.coerce(c, f, ty, value)?,
            Op::Len { of } => Val { bits: words(self.val(c, f, of)?.bits).1.into(), buf: None },
            Op::Bounds { .. } | Op::Binary { .. } | Op::Compare { .. } | Op::Neg { .. } | Op::Not { .. } | Op::Convert { .. } => {
                Val { bits: self.arithmetic(c, f, inst.op)?, buf: None }
            }
            _ => return self.control(c, f, pc, inst.op),
        };
        *self.vals.get_mut(f.vals + pc as usize).ok_or(INVALID)? = value;
        Ok(next)
    }

    /// Begins a local.
    fn live(&mut self, c: &Loaded<'_>, f: Frame, l: LocalId) -> Do {
        let home = *c.locals.get(l.index()).ok_or(INVALID)?;
        if home.memory {
            // A turn of a loop that was left early didn't end it.
            self.release(f, l)?;
            self.work(home.size)?;
            let buf = self.memory.alloc(home.size)?;
            self.slot(f, l)?.buf = Some(buf);
        }
        Ok(())
    }

    /// Gives back a local's buffer, if it has one.
    fn release(&mut self, f: Frame, l: LocalId) -> Do {
        if let Some(buf) = self.slot(f, l)?.buf.take() {
            self.memory.free(buf);
        }
        Ok(())
    }

    fn make(&mut self, c: &Loaded<'_>, f: Frame, to: LocalId, parts: ArgsId) -> Do {
        let ty = c.body.local_ty(to).ok_or(INVALID)?;
        // Written to a buffer of its own first, because a part may be what the local held.
        let size_of = |ty| size(c.layouts.of(c.body, ty));
        let whole = size_of(ty)?;
        self.work(whole)?;
        let new = self.memory.alloc(whole)?;
        let (elem, count) = match c.body.types.kind(ty) {
            TypeKind::Struct(_) => (None, c.layouts.fields(c.body, ty).ok_or(INVALID)?.len()),
            TypeKind::Array { elem, len } => (Some(elem), usize::try_from(len).map_err(|_| INVALID)?),
            _ => return Err(INVALID),
        };
        let mut offset = 0;
        for (i, &part) in c.body.args(parts, count).ok_or(INVALID)?.iter().enumerate() {
            let part_ty = c.body.operand_ty(part).ok_or(INVALID)?;
            if elem.is_none() {
                offset = c.layouts.field(c.body, ty, super::index(i)).ok_or(INVALID)?;
            }
            let from = self.source(c, f, part)?;
            self.tick(1)?;
            self.write(Addr { buf: new, at: offset }, size_of(part_ty)?, from)?;
            offset += size_of(part_ty)?;
        }
        self.set(c, f, to, Source::Bytes(Addr { buf: new, at: 0 }))?;
        self.memory.free(new);
        Ok(())
    }

    fn fill(&mut self, c: &Loaded<'_>, f: Frame, to: LocalId, value: Operand) -> Do {
        let at = self.buffer(c, f, to)?.ok_or(INVALID)?;
        let TypeKind::Array { elem, len } = c.body.types.kind(c.body.local_ty(to).ok_or(INVALID)?) else { return Err(INVALID) };
        let from = self.source(c, f, value)?;
        if len > 0 {
            let size = size(c.layouts.of(c.body, elem))?;
            self.work(size.saturating_mul(len))?;
            self.write(at, size, from)?;
            self.memory.repeat(at.buf, size)?;
        }
        Ok(())
    }

    fn coerce(&mut self, c: &Loaded<'_>, f: Frame, ty: Ty, value: Operand) -> Do<Val> {
        let v = self.val(c, f, value)?;
        let types = &c.body.types;
        let to = |ty: Ty| if let TypeKind::Ref { to, .. } = types.kind(ty) { types.kind(to) } else { TypeKind::Error };
        Ok(match (to(c.body.operand_ty(value).ok_or(INVALID)?), to(ty)) {
            (TypeKind::Array { len, .. }, TypeKind::Slice { .. }) => Val { bits: from_words(words(v.bits).0, len), ..v },
            _ => v,
        })
    }

    fn arithmetic(&self, c: &Loaded<'_>, f: Frame, op: Op) -> Do<u128> {
        let scalar = |ty: Ty| if let TypeKind::Scalar(s) = c.body.types.kind(ty) { Ok(s) } else { Err(INVALID) };
        let operand = |o: Operand| Do::Ok((self.val(c, f, o)?.bits, scalar(c.body.operand_ty(o).ok_or(INVALID)?)?));
        let fits = |overflow: Overflow, (bits, fits): (u64, bool), why: Why| {
            if fits || overflow == Overflow::Wraps { Ok(bits) } else { Err(Halt::Panic(why)) }
        };
        match op {
            Op::Bounds { index, len } => {
                let (i, s) = operand(index)?;
                let index = Int { signed: false, bits: 64 }.write(int(s).read(words(i).0)).0;
                let len = words(self.val(c, f, len)?.bits).0;
                if index < len { Ok(index.into()) } else { Err(Halt::Panic(Why::Bounds { index, len })) }
            }
            Op::Binary { op, overflow, ty, left, right } => {
                let ((a, s), (b, by)) = (operand(left)?, operand(right)?);
                let (of, amounts) = (int(scalar(ty)?), Lanes::of(by));
                Lanes::of(s).map(|lane| {
                    let (x, y) = (Lanes::of(s).get(a, lane), amounts.get(b, lane));
                    if op.is_shift() {
                        return fits(overflow, of.shift(op, x, int(by).read(y)), Why::Shift);
                    }
                    let result = of.binary(op, x, y).ok_or(Halt::Panic(Why::DivideByZero))?;
                    let why = if matches!(op, BinOp::Div | BinOp::Rem) { Why::DivideOverflow } else { Why::Overflow };
                    fits(overflow, result, why)
                })
            }
            Op::Compare { op, left, right, .. } => {
                let ((a, s), (b, _)) = (operand(left)?, operand(right)?);
                Ok(int(s).compare(op, words(a).0, words(b).0).into())
            }
            Op::Neg { overflow, of, .. } => {
                let (a, s) = operand(of)?;
                Lanes::of(s).map(|lane| {
                    let result = int(s).binary(BinOp::Sub, 0, Lanes::of(s).get(a, lane)).ok_or(INVALID)?;
                    fits(overflow, result, Why::Overflow)
                })
            }
            Op::Not { of, .. } => {
                let (a, s) = operand(of)?;
                Lanes::of(s).map(|lane| Ok(!Lanes::of(s).get(a, lane) & super::number::mask(s.bits)))
            }
            Op::Convert { fit, ty, of } => {
                let ((a, s), to) = (operand(of)?, scalar(ty)?);
                Lanes::of(to).map(|lane| {
                    let x = int(s).read(Lanes::of(s).get(a, lane));
                    match (fit, int(to).write(x)) {
                        (Fit::Stops, (_, false)) => Err(Halt::Panic(Why::Conversion)),
                        (Fit::Clamps, _) => Ok(int(to).clamp(x)),
                        (_, (bits, _)) => Ok(bits),
                    }
                })
            }
            _ => Err(INVALID),
        }
    }

    fn builtin(&mut self, c: &Loaded<'_>, f: Frame, node: NodeId, which: Builtin, ty: Ty, args: ArgsId) -> Do<Option<Val>> {
        let arg = *c.body.args(args, which.arity()).and_then(|a| a.first()).ok_or(INVALID)?;
        let v = self.val(c, f, arg)?;
        let (low, high) = words(v.bits);
        match which {
            Builtin::Print => {
                self.work(high)?;
                let room = usize::try_from(high).ok().and_then(|n| n.checked_add(1)).ok_or(Halt::Memory)?;
                self.memory.reserve(&mut self.output, room)?;
                let at = Addr { buf: v.buf.ok_or(INVALID)?, at: low };
                self.output.extend_from_slice(self.memory.bytes(at, high)?);
                self.output.push(b'\n');
                Ok(None)
            }
            Builtin::PrintI64 => {
                let text = format!("{}\n", low.cast_signed());
                self.memory.reserve(&mut self.output, text.len())?;
                self.output.extend_from_slice(text.as_bytes());
                Ok(None)
            }
            Builtin::Debug => {
                let ty = c.body.operand_ty(arg).ok_or(INVALID)?;
                if ty == Ty::STR {
                    self.work(high)?;
                    let text = &mut self.debugged.text;
                    self.memory.reserve(text, usize::try_from(high).map_err(|_| Halt::Memory)?)?;
                    text.extend_from_slice(self.memory.bytes(Addr { buf: v.buf.ok_or(INVALID)?, at: low }, high)?);
                } else {
                    let shown = match ty {
                        Ty::I64 => low.cast_signed().to_string(),
                        Ty::BOOL => (low != 0).to_string(),
                        _ => low.to_string(),
                    };
                    let text = &mut self.debugged.text;
                    self.memory.reserve(text, shown.len())?;
                    text.extend_from_slice(shown.as_bytes());
                }
                let end = self.debugged.text.len();
                self.memory.reserve(&mut self.debugged.places, 1)?;
                self.debugged.places.push((c.def, node, end));
                Ok(None)
            }
            Builtin::AllocArray => {
                let TypeKind::Scalar(s) = c.body.types.kind(c.body.operand_ty(arg).ok_or(INVALID)?) else { return Err(INVALID) };
                let TypeKind::Ref { to, .. } = c.body.types.kind(ty) else { return Err(INVALID) };
                let TypeKind::Slice { elem } = c.body.types.kind(to) else { return Err(INVALID) };
                let len = u64::try_from(int(s).read(low)).map_err(|_| Halt::Panic(Why::ArrayLength))?;
                let bytes = size(c.layouts.of(c.body, elem))?.checked_mul(len).filter(|&n| i64::try_from(n).is_ok());
                let bytes = bytes.ok_or(Halt::Panic(Why::ArrayLength))?;
                self.work(bytes)?;
                Ok(Some(Val { bits: from_words(0, len), buf: Some(self.memory.alloc(bytes)?) }))
            }
        }
    }

    // Calls and regions.

    fn push_frame(&mut self, code: u32) -> Do {
        if self.frames.len() as u64 >= self.depth {
            return Err(Halt::Depth);
        }
        let l = &self.loaded[code as usize];
        let (vals, slots) = (l.body.insts.len(), l.locals.len());
        self.work(64 + ((vals + slots) * size_of::<Val>()) as u64)?;
        self.memory.reserve(&mut self.vals, vals)?;
        self.memory.reserve(&mut self.slots, slots)?;
        self.memory.reserve(&mut self.frames, 1)?;
        self.frames.push(Frame { code, pc: 0, vals: self.vals.len(), slots: self.slots.len() });
        self.vals.resize(self.vals.len() + vals, Val::default());
        self.slots.resize(self.slots.len() + slots, Val::default());
        Ok(())
    }

    /// Ends the last frame, and gives what is around it: `None` for the first.
    fn pop_frame(&mut self) -> Do<Option<Frame>> {
        let f = self.frames.pop().ok_or(INVALID)?;
        let l = Rc::clone(&self.loaded[f.code as usize]);
        for (slot, home) in self.slots[f.slots..].iter().zip(&l.locals) {
            if let Some(buf) = slot.buf.filter(|_| home.memory) {
                self.memory.free(buf);
            }
        }
        self.slots.truncate(f.slots);
        self.vals.truncate(f.vals);
        self.memory.trim(&mut self.slots);
        self.memory.trim(&mut self.vals);
        self.memory.trim(&mut self.frames);
        Ok(self.frames.last().copied())
    }

    fn call(&mut self, c: &Loaded<'_>, f: Frame, pc: u32, callee: CalleeId, args: ArgsId) -> Do<Next> {
        let it = *c.body.callees.get(callee.index()).ok_or(INVALID)?;
        let known = &c.callees[callee.index()];
        let code = match known.get() {
            Some(i) => i,
            None => match it.of {
                Called::Fn(of) if of.args.is_none() => self.load(of.def)?,
                Called::Fn(of) => self.load_instance(c.body, of)?,
            },
        };
        known.set(Some(code));
        let l = Rc::clone(&self.loaded[code as usize]);
        let args = c.body.args(args, it.params.len as usize).ok_or(INVALID)?;
        if l.body.params != it.params.len || l.locals.len() < args.len() {
            return Err(Halt::Wrong("a function is called as something it isn't"));
        }
        self.push_frame(code)?;
        if let Err(halt) = self.pass(c, f, &l, args) {
            // It stops at the call.
            self.pop_frame()?;
            return Err(halt);
        }
        let around = self.frames.len() - 2;
        self.frames[around].pc = pc;
        Ok(Next::Frame)
    }

    /// Gives the last frame its arguments, from the one before.
    fn pass(&mut self, c: &Loaded<'_>, f: Frame, callee: &Loaded<'_>, args: &[Operand]) -> Do {
        let new = *self.frames.last().ok_or(INVALID)?;
        for (i, &a) in args.iter().enumerate() {
            let param = LocalId(super::index(i));
            if callee.locals[i].memory {
                let buf = self.memory.alloc(callee.locals[i].size)?;
                self.slot(new, param)?.buf = Some(buf);
            }
            let from = self.source(c, f, a)?;
            self.set(callee, new, param, from)?;
        }
        Ok(())
    }

    /// Returns from the last frame.
    fn ret(&mut self, c: &Loaded<'_>, f: Frame, value: Option<Operand>) -> Do<Next> {
        let from = value.map(|v| self.source(c, f, v)).transpose()?;
        let around = self.frames.len().checked_sub(2).map(|i| self.frames[i]);
        if let Some(from) = from {
            let Some(to) = around else {
                self.result = self.take_result(c, c.body.ret, from)?;
                return Ok(Next::Done(None));
            };
            let caller = Rc::clone(&self.loaded[to.code as usize]);
            match caller.body.insts.get(to.pc as usize).map(|i| i.op) {
                Some(Op::CallInto { to: local, .. }) => self.set(&caller, to, local, from)?,
                Some(Op::Call { .. }) => {
                    let v = match from {
                        Source::Val(v) => v,
                        Source::Bytes(at) => self.memory.load(at, size(c.layouts.of(c.body, c.body.ret))?)?,
                    };
                    *self.vals.get_mut(to.vals + to.pc as usize).ok_or(INVALID)? = v;
                }
                _ => return Err(INVALID),
            }
        }
        if self.pop_frame()?.is_none() {
            return Ok(Next::Done(None));
        }
        self.frames.last_mut().ok_or(INVALID)?.pc += 1;
        Ok(Next::Frame)
    }

    /// The bytes of what the first function returns, or its exit carries.
    fn take_result(&mut self, c: &Loaded<'_>, ty: Ty, from: Source) -> Do<Vec<u8>> {
        let size = size(c.layouts.of(c.body, ty))?;
        let buf = self.memory.alloc(size)?;
        let at = Addr { buf, at: 0 };
        self.write(at, size, from)?;
        if self.memory.has_pointer(at, size) {
            return Err(Halt::Wrong("a reference is returned to outside"));
        }
        Ok(self.memory.take(buf)?)
    }

    /// Leaves the last frame by an exit, to the region of the caller that handles it, with what it carries.
    fn exit(&mut self, c: &Loaded<'_>, f: Frame, exit: u16, value: Option<Operand>) -> Do<Next> {
        self.tick(exit.into())?;
        let from = value.map(|v| self.source(c, f, v)).transpose()?;
        let Some(around) = self.frames.len().checked_sub(2).map(|i| self.frames[i]) else {
            if let Some(from) = from {
                let ty = c.body.exit_ty(c.body.exits, exit).ok_or(INVALID)?;
                self.result = self.take_result(c, ty, from)?;
            }
            self.pop_frame()?;
            return Ok(Next::Done(Some(exit)));
        };
        let caller = Rc::clone(&self.loaded[around.code as usize]);
        let mut at = around.pc + 1;
        let to = loop {
            match caller.body.insts.get(at as usize).map(|i| i.op) {
                Some(Op::OnExit { exit: e, to, .. }) if e == exit => break to,
                Some(Op::OnExit { end, .. }) => at = end.0 + 1,
                _ => return Err(Halt::Wrong("a call is left by an exit that nothing handles")),
            }
        };
        if let Some((to, from)) = to.zip(from) {
            self.live(&caller, around, to)?;
            self.set(&caller, around, to, from)?;
        }
        self.pop_frame()?;
        self.frames.last_mut().ok_or(INVALID)?.pc = at + 1;
        Ok(Next::Frame)
    }

    fn control(&mut self, c: &Loaded<'_>, f: Frame, pc: u32, op: Op) -> Do<Next> {
        let holds = |it: &Self, cond: Operand| Do::Ok(it.val(c, f, cond)?.bits != 0);
        let after = |of: super::InstId| match c.body.op(of) {
            Some(Op::Loop { end } | Op::If { end, .. }) => Ok(end.0 + 1),
            _ => Err(INVALID),
        };
        Ok(Next::At(match op {
            Op::If { cond, other, .. } => {
                if holds(self, cond)? {
                    pc + 1
                } else {
                    other.0 + 1
                }
            }
            // The first region of an `if` is done.
            Op::Else { of } | Op::Break { of } => after(of)?,
            // The call returned.
            Op::OnExit { end, .. } => end.0 + 1,
            Op::End { of } if matches!(c.body.op(of), Some(Op::Loop { .. })) => of.0 + 1,
            Op::Loop { .. } | Op::End { .. } => pc + 1,
            Op::BreakUnless { cond, of } => {
                if holds(self, cond)? {
                    pc + 1
                } else {
                    after(of)?
                }
            }
            Op::Continue { of } => of.0 + 1,
            Op::Return { value } => return self.ret(c, f, value),
            Op::Exit { exit, value } => return self.exit(c, f, exit, value),
            _ => return Err(INVALID),
        }))
    }
}

fn forward(a: Addr, by: u64) -> Option<Addr> {
    Some(Addr { at: a.at.checked_add(by)?, ..a })
}

fn int(s: Scalar) -> Int {
    Int { signed: s.kind == ScalarKind::Signed, bits: s.bits }
}

/// How the lanes of a scalar or a vector lie in its bits, as in memory.
#[derive(Clone, Copy)]
struct Lanes {
    count: u32,
    /// Bits from one to the next.
    width: u32,
    mask: u64,
}

impl Lanes {
    fn of(s: Scalar) -> Lanes {
        Lanes { count: s.lanes.into(), width: u32::from(s.bits).next_power_of_two().max(8), mask: super::number::mask(s.bits) }
    }

    fn get(self, bits: u128, lane: u32) -> u64 {
        words(bits >> (lane * self.width)).0 & self.mask
    }

    /// A vector of what each lane is.
    fn map(self, mut lane: impl FnMut(u32) -> Do<u64>) -> Do<u128> {
        (0..self.count).try_fold(0, |all, i| Ok(all | u128::from(lane(i)?) << (i * self.width)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Program, parse};
    use super::*;

    /// Runs `main`, and gives how it ended and what is held then, by the room it takes.
    fn held(text: &str, limits: Limits) -> (Do<Option<u16>>, u64) {
        fn of<T>(v: &Vec<T>) -> u64 {
            (v.capacity() * size_of::<T>()) as u64
        }
        let p: Program = parse(text).unwrap();
        let mut it = Interp::new(&p, &Target::AARCH64_MACOS, limits);
        let end = it.start(p.def("main").unwrap(), &[]).and_then(|()| it.run());
        let held = of(&it.frames)
            + of(&it.vals)
            + of(&it.slots)
            + of(&it.output)
            + of(&it.debugged.text)
            + of(&it.debugged.places)
            + it.memory.held();
        (end, held)
    }

    /// Programs that take memory in one shape and then in another. Each shape used to be forgotten once it was freed.
    #[test]
    fn what_was_freed_is_not_held_beside_what_is_live() {
        let limits = Limits { steps: 3_000_000, memory: 1 << 20 };
        let turns = |n: u32, lines: &str| {
            format!("loop '0 {{\n%0 = lt _0, {n}i64\nbreak '0 unless %0\n%1 = checked_add _0, 1i64\n_0 = %1\n{lines}\n}}\n")
        };
        let main = |code: &str| {
            format!(
                "fn main() {{\nlive _0: i64\n_0 = 0i64\n{code}return\n}}\nfn deep(_0: i64) {{\n%0 = gt _0, 0i64\nif %0 {{\n%1 = checked_sub _0, 1i64\ncall deep(%1)\n}}\nreturn\n}}\n"
            )
        };
        // A small local is freed, and an empty array that stays takes its place.
        let places = "live _1: [i64; 512]\n_1 = fill 1i64\ndead _1\n%2 = alloc_array 0i64 to &mut [i64]\ndiscard %2";
        // Then a stack that was deep, before a big array; and what is printed.
        let deep = "call deep(2000i64)\n%9 = alloc_array 60000i64 to &mut [i64]\ndiscard %9\n";
        let programs = [
            (main(&turns(5000, places)), true),
            (main(&turns(1_000_000, places)), false),
            (main(deep), true),
            (main(&turns(5000, "print \"0123456789012345678901234567890123456789\"")), true),
            (main(&turns(1_000_000, "print \"0123456789012345678901234567890123456789\"")), false),
            (main(&turns(5000, "debug \"0123456789012345678901234567890123456789\"")), true),
            (main(&turns(1_000_000, "debug true")), false),
        ];
        for (text, returns) in programs {
            let (end, held) = held(&text, limits);
            assert!(if returns { matches!(end, Ok(None)) } else { matches!(end, Err(Halt::Memory)) }, "{end:?}\n{text}");
            assert!(held <= limits.memory + (32 << 10), "{held} bytes\n{text}");
        }
    }
}
