//! `quick`: machine code for arm64 from MIR (#6), in one pass forward and without any before it. docs/mir.md says how
//! the pass goes, and docs/codegen.md what it does with registers.
//!
//! - `convention` is where arguments and results are;
//! - `words` is where values and locals are, and the registers that are free;
//! - `place` turns places into addresses, and moves what is no value;
//! - `number` is arithmetic, `call` calls, and `region` whatever branches.
//!
//! What is made depends on the body, the names of the function and of what it calls, and the target.

mod call;
mod convention;
mod number;
mod object;
mod place;
mod region;
#[cfg(test)]
mod tests;
mod words;

use std::fmt;

use super::arm64::asm::{Asm, AsmError};
use super::arm64::runtime::{Rt, Used};
use crate::artifact::{ArtifactError, ArtifactId, Artifacts, SymbolId};
use crate::check::{Layout, ScalarKind, Ty, TypeKind};
use crate::mir::{Body, InstId, Layouts, LocalId, Op, Operand, Use};
use crate::query::DefId;
use crate::target::Arch;
use number::Num;
use words::State;

pub use object::{Object, Refers};
pub use words::{Base, Home};

/// Why a function has no code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The body has something this back end can't emit yet.
    Unsupported(&'static str),
    /// A type is larger than a frame can be.
    TooLarge,
    /// An operation holds more than there are registers: a mistake in this back end.
    Registers,
    Asm(AsmError),
}

impl From<AsmError> for Error {
    fn from(e: AsmError) -> Self {
        Self::Asm(e)
    }
}

impl From<ArtifactError> for Error {
    fn from(e: ArtifactError) -> Self {
        Self::Asm(e.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "the quick back end can't make code for {what} yet"),
            Self::TooLarge => f.write_str("a value is too large for the stack"),
            Self::Registers => f.write_str("the quick back end ran out of registers, which is a mistake in it"),
            Self::Asm(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Gives a definition's symbol in the store. It is asked once for the function and once for each call, so it should
/// remember them.
pub type Symbols<'s> = &'s mut dyn FnMut(&mut Artifacts, DefId) -> Result<SymbolId, ArtifactError>;

/// The back end for one store of artifacts. Each thread has its own. Its buffers grow to the largest function and stay.
#[derive(Debug)]
pub struct Quick {
    asm: Asm,
    state: State,
}

impl Quick {
    pub fn new(store: &mut Artifacts) -> Result<Self, Error> {
        if store.target().arch != Arch::Aarch64 {
            return Err(Error::Unsupported("this processor"));
        }
        Ok(Self { asm: Asm::new(store)?, state: State::default() })
    }

    /// Makes the code of `def`, whose body is valid, and adds it and its strings to the store.
    ///
    /// A source mark holds the number of a node of the definition's tree, as the MIR does: the code can't depend on
    /// offsets, which change with the formatting.
    pub fn function(&mut self, store: &mut Artifacts, symbols: Symbols<'_>, def: DefId, body: &Body) -> Result<ArtifactId, Error> {
        supported(body)?;
        let own = symbols(store, def)?;
        let (state, mut error) = (&mut self.state, None);
        let made = self.asm.function(store, own, |a, store| {
            state.clear();
            let mut e = Emit { a, store, symbols: &mut *symbols, body, layouts: None, own, s: &mut *state, error: None };
            e.body();
            error = e.error;
            if error.is_some() {
                // So that nothing is added.
                e.a.put_fitting(None);
            }
        });
        match error {
            Some(e) => Err(e),
            None => Ok(made?),
        }
    }

    /// The runtime's functions that were called so far: see `runtime::add_to`.
    pub fn used(&self) -> Used {
        self.asm.used()
    }

    /// Which of the runtime's functions a symbol of its store is.
    fn runtime(&self, symbol: SymbolId) -> Option<Rt> {
        self.asm.runtime(symbol)
    }

    /// Where each local of the last function was, from its `live` to its `dead`: one place all that time.
    pub fn homes(&self) -> &[Home] {
        &self.state.homes
    }
}

/// An error if a type is one there is no code for.
fn supported(body: &Body) -> Result<(), Error> {
    if body.type_params > 0 {
        return Err(Error::Unsupported("a function whose type parameters aren't filled in"));
    }
    for t in body.types.made() {
        if let TypeKind::Scalar(s) = t.kind {
            if s.lanes != 1 {
                return Err(Error::Unsupported("vectors"));
            }
            if s.kind == ScalarKind::Bool || !matches!(s.bits, 8 | 16 | 32 | 64) {
                return Err(Error::Unsupported("integers of this many bits"));
            }
        }
    }
    Ok(())
}

/// How a type's values are kept.
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// In one register, widened to all of it.
    One(Num),
    /// In two: an address and a length.
    Two,
    /// In memory.
    Memory,
}

/// The pass over one body.
struct Emit<'e, 's> {
    a: &'e mut Asm,
    store: &'e mut Artifacts,
    symbols: &'e mut (dyn FnMut(&mut Artifacts, DefId) -> Result<SymbolId, ArtifactError> + 's),
    body: &'e Body,
    /// Made when a type is first met that is in memory: most functions have none.
    layouts: Option<Layouts>,
    own: SymbolId,
    s: &'e mut State,
    error: Option<Error>,
}

impl Emit<'_, '_> {
    fn fail(&mut self, e: Error) {
        self.error.get_or_insert(e);
    }

    fn body(&mut self) {
        self.enter();
        let mut at = 0;
        while let Some(inst) = self.body.insts.get(at) {
            self.a.mark(inst.node.0, self.own);
            // An operation may do the next one too.
            self.s.next = at + 1;
            self.op(InstId(u32::try_from(at).unwrap_or(u32::MAX)), inst.op);
            self.done();
            at = self.s.next;
        }
    }

    fn op(&mut self, id: InstId, op: Op) {
        match op {
            Op::Live(l) => self.live(l),
            Op::Dead(l) => {
                self.detach(l);
                self.end_locals(self.s.locals.len().saturating_sub(1));
            }
            Op::Set { to, value } => self.set(to, value),
            Op::Load { ty, from } => self.load(id, ty, from),
            Op::Store { to, value } => self.store(to, value),
            Op::Copy { to, from } => self.copy(to, from),
            Op::Make { to, parts } => self.make(to, parts),
            Op::Fill { to, value } => self.fill(to, value),
            Op::Ref { place, .. } => self.reference(id, place),
            Op::Coerce { ty, value } => self.coerce(id, ty, value),
            Op::Len { of } => {
                let v = self.take(of);
                let len = v.second.map(|w| self.keep(w));
                self.give(id, len.unwrap_or(words::Word::Number(0)), None);
            }
            Op::Bounds { index, len } => self.bounds(id, index, len),
            Op::Binary { op, overflow, ty, left, right } => self.binary(id, op, overflow, ty, left, right),
            Op::Compare { op, ty, left, right } => self.compare(id, op, ty, left, right),
            Op::Neg { overflow, ty, of } => self.neg(id, overflow, ty, of),
            Op::Not { ty, of } => self.not(id, ty, of),
            Op::Convert { fit, ty, of } => self.convert(id, fit, ty, of),
            Op::Call { callee, args } => self.call(id, callee, args, None),
            Op::CallInto { callee, args, to } => self.call(id, callee, args, Some(to)),
            Op::CallBuiltin { which, ty, args } => self.builtin(id, which, ty, args),
            Op::Discard { value } => _ = self.take(value),
            _ => self.control(id, op),
        }
    }

    // Types.

    fn shape(&self, ty: Ty) -> Shape {
        match self.body.types.kind(ty) {
            TypeKind::Scalar(s) => Shape::One(Num::of(s)),
            TypeKind::Ref { to, .. } if !matches!(self.body.types.kind(to), TypeKind::Slice { .. }) => Shape::One(Num::ADDRESS),
            TypeKind::Ref { .. } | TypeKind::Str => Shape::Two,
            _ => Shape::Memory,
        }
    }

    fn size(&mut self, ty: Ty) -> u64 {
        self.shape_and_size(ty).1
    }

    fn shape_and_size(&mut self, ty: Ty) -> (Shape, u64) {
        let shape = self.shape(ty);
        let size = match shape {
            Shape::One(n) => n.bytes(),
            Shape::Two => 16,
            Shape::Memory => {
                let body = self.body;
                let layout = self.layouts().and_then(|l| l.of(body, ty));
                if layout.is_none() {
                    self.fail(Error::TooLarge);
                }
                layout.map_or(0, |Layout { size, .. }| size)
            }
        };
        (shape, size)
    }

    fn layouts(&mut self) -> Option<&Layouts> {
        if self.layouts.is_none() {
            self.layouts = Layouts::new(self.body, self.store.target());
        }
        self.layouts.as_ref()
    }

    /// How far a struct's field is from its start.
    fn field(&mut self, of: Ty, field: u32) -> u64 {
        let body = self.body;
        let offset = self.layouts().and_then(|l| l.field(body, of, field));
        if offset.is_none() {
            self.fail(Error::TooLarge);
        }
        offset.unwrap_or(0)
    }

    fn local_ty(&self, l: LocalId) -> Ty {
        self.body.locals[l.index()].ty
    }

    /// An operand's type.
    fn ty_of(&self, o: Operand) -> Ty {
        self.body.operand_ty(o).unwrap_or(Ty::ERROR)
    }

    /// The local an operand is, if it is one that is no value.
    fn whole(&self, o: Operand) -> Option<LocalId> {
        match o.get() {
            Use::Copy(l) | Use::Move(l) if matches!(self.shape(self.local_ty(l)), Shape::Memory) => Some(l),
            _ => None,
        }
    }
}
