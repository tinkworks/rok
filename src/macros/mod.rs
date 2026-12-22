//! Typed syntax macros: a pattern over rok's syntax tree, and a template that is filled in with what the
//! pattern's holes took. The design, and what is still open in it, is in docs/macros.md. The grammar has no
//! macros yet: a macro is made from two pieces of ordinary rok ([`Macro::new`]), a call looks like a call of
//! a function, and nothing in the compiler uses this.
//!
//! - `define` reads a macro and finds what is wrong with it by itself.
//! - `matching` fits a call to a pattern, and `build` fills in a template.
//! - `expand` finds calls and replaces them until none is left, within limits.
//! - `finish` gives names that would clash new ones, puts parentheses where the tree needs them, and makes
//!   a text and an ordinary [`Tree`](crate::syntax::Tree) of it, with a map to where everything was written.

// Offsets and lengths come from the text: checked math only.
#![deny(clippy::arithmetic_side_effects)]

mod build;
mod define;
mod expand;
mod finish;
mod flat;
mod matching;
#[cfg(test)]
#[expect(clippy::arithmetic_side_effects, reason = "small numbers of the tests' own, and an overflow fails the test")]
mod tests;

pub use build::Recipe;
pub use define::{DefineError, EACH, Hole, HoleKind, Macro, Makes, RuleText};
pub use expand::{Cache, Error, File, MAX_BYTES, MAX_DEPTH, MAX_WORK, Macros, Place, Step};
pub use finish::Expanded;
pub use flat::{Mark, Origin};
