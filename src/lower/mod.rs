//! Typed bodies to MIR (#5): a pure function of a checked body and of the signatures it uses, which
//! `src/query/mir.rs` runs as a query. The rules it keeps are in docs/mir.md, "Lowering".

#[cfg(test)]
mod eval;
mod function;
mod scan;
#[cfg(test)]
mod tests;
mod uses;

use crate::check::{self, Sig};
use crate::mir;
use crate::query::{Cycle, DefId};
use crate::syntax::NodeId;

/// Why a definition has no MIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is no function with a body, or type checking found an error in it.
    NoBody,
    /// It uses this definition, which has an error where its users see it: a type that isn't known, or a
    /// struct that has no size.
    Uses(DefId),
    /// This struct holds others deeper than [`MAX_NESTING`].
    TooDeep(DefId),
    /// An expression has no type although nothing is reported, such as `(return).x`.
    NoType(NodeId),
    /// A variable is read here and may have no value yet. Borrow checking will report it.
    Unset(NodeId),
    /// What is behind a `&` is written to here, or borrowed as `&mut`. Borrow checking will report it.
    Shared(NodeId),
}

/// How deep structs may hold each other, since types are made by recursion. As deep as the parser lets types nest.
pub const MAX_NESTING: u32 = 256;

/// What lowering a definition gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered(pub Result<mir::Body, Refused>);

impl Lowered {
    pub fn body(&self) -> Option<&mir::Body> {
        self.0.as_ref().ok()
    }
}

/// Lowers a function that has no error. `sig` is its own signature, and `signature` gives another's.
pub(crate) fn lower<'a>(
    body: &check::Body,
    def: DefId,
    signature: &mut dyn FnMut(DefId) -> Result<&'a Sig, Cycle>,
) -> Result<Lowered, Cycle> {
    Ok(Lowered(match uses::collect(body, def, signature)? {
        Ok(sigs) => function::lower(body, def, &sigs),
        Err(refused) => Err(refused),
    }))
}
