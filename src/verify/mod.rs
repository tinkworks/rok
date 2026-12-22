//! The first part of `rok verify` (#19): complete MIR bodies as a pure model in Lean 4, so that people can prove
//! things about a program. docs/verify.md says what is covered, how a stop and a `&mut` are modeled, and what is
//! trusted.
//!
//! [`export`] writes one Lean file for a set of bodies. It starts with `import Rok`, the module [`PRELUDE`], which
//! holds what every model shares: rok's integers, why a program stops, arrays and loops. What the export doesn't
//! cover is an [`Unsupported`] that names it, never a model that does something else.

mod lean;
mod names;
#[cfg(test)]
mod tests;

use std::fmt;

use crate::mir::Body;
use crate::query::DefId;
use crate::syntax::NodeId;

pub use names::{Names, SourceNames};

/// The Lean module `Rok`, which every exported file imports: write it as `Rok.lean` beside them.
pub const PRELUDE: &str = include_str!("Rok.lean");

/// The namespace that holds every definition of an exported file, so that none is taken for one that Lean has: a
/// proof opens it, or writes `Model.fib`.
pub const NAMESPACE: &str = "Model";

/// The one Lean release the export is written for and tested with (docs/verify.md).
pub const LEAN_VERSION: &str = "4.37.1";

/// Something a body does that the export doesn't cover yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// The function, by its name in the source.
    pub function: String,
    /// Where in it; node 0 for the function as a whole.
    pub node: NodeId,
    pub what: String,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` can't be exported to Lean yet: {}", self.function, self.what)
    }
}

impl std::error::Error for Unsupported {}

/// A Lean file with a model of each function, and of each struct they use. Every function that one of them
/// calls has to be among them. The same bodies and names give the same text.
pub fn export(bodies: &[(DefId, &Body)], names: &dyn Names) -> Result<String, Unsupported> {
    lean::export(bodies, names)
}
