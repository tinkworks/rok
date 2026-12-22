//! Typed bodies to MIR (#5): a pure function of a checked body and of the signatures it uses, which
//! `src/query/mir.rs` runs as a query. The rules it keeps are in docs/mir.md, "Lowering".

#[cfg(test)]
mod eval;
#[cfg(test)]
pub(crate) mod fixes;
mod function;
mod scan;
mod storage;
#[cfg(test)]
pub(crate) mod tests;
mod uses;

use crate::check::{self, Sig};
use crate::mir;
use crate::query::{Cycle, DefId};
use crate::syntax::NodeId;

/// Why a definition has no MIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is no function with a body, or it or something it uses has an error, of types or of borrows.
    NoBody,
    /// A type is deeper than [`MAX_NESTING`]: this struct's, or one that this definition writes.
    TooDeep(DefId),
    /// So is the type that this expression or variable has.
    TooDeepHere(NodeId),
    /// The body has more in it than a debug build can check. Only debug builds say so.
    TooLarge,
    /// A variable is read here that may have no value, or something behind a `&` is written to, and borrow checking
    /// didn't say so: a mistake in the compiler, not in the program (`R0901`). Debug builds stop there.
    Mistake(NodeId),
}

/// How deep a type may be, counting arrays, references and the structs in structs, so that a later stage may recurse
/// over one. As deep as the parser lets a written type nest.
pub const MAX_NESTING: u32 = 256;

/// What lowering a definition gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered(pub Result<mir::Body, Refused>);

impl Lowered {
    pub fn body(&self) -> Option<&mir::Body> {
        self.0.as_ref().ok()
    }
}

/// Lowers a function that neither type checking nor borrow checking found anything wrong with. `signature` gives a
/// definition's, its own too.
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
