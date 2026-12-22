//! The engine under `rok test`: finds a failing case of a property or a model, shrinks it and saves it
//! (docs/testing.md). It runs no rok code itself: a [`Test`] says what one case did.
//!
//! Every generated value comes from a [`tape::Source`], which records the choices it was made from. Shrinking
//! and replaying change or read that tape, never the value, so a shrunk value is always one that could have been
//! generated.

pub mod model;
pub mod run;
pub mod saved;
#[cfg(test)]
mod saved_model;
pub mod shape;
mod shrink;
pub mod tape;

#[cfg(test)]
mod planted;

use shape::{Param, Value};
use tape::Source;

/// What one case did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    /// `requires` doesn't hold: the case says nothing about the code.
    Skip,
    Fail(Failure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Which check failed, such as `bank.rok:12`, without the case's values: shrinking stays at one place, so it
    /// can't end at another bug than the one it started from.
    pub place: String,
    pub message: String,
}

/// Why a type gave no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undrawable {
    /// It takes more than [`tape::LIMIT`] entries, such as an array of a million integers.
    TooLarge,
    /// The type has no value: an enum without variants.
    NoValue,
}

/// FNV-1a: the same on every machine and in every version, which seeds and saved failures need.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3))
}

/// Something to test, driven by choices.
pub trait Test {
    /// Draws a case from `source` and runs it. The same choices must give the same case and the same outcome.
    fn run(&mut self, source: &mut Source<'_>) -> Result<Outcome, Undrawable>;

    /// The case that `run` draws from the same choices, as text on one line. It runs nothing.
    fn show(&self, source: &mut Source<'_>) -> Result<String, Undrawable>;
}

/// A `property`: parameters, and what runs it on one value for each.
pub struct Property<F> {
    pub params: Vec<Param>,
    pub body: F,
}

impl<F: FnMut(&[Value]) -> Outcome> Test for Property<F> {
    fn run(&mut self, source: &mut Source<'_>) -> Result<Outcome, Undrawable> {
        let values = shape::draw_all(&self.params, source)?;
        Ok((self.body)(&values))
    }

    fn show(&self, source: &mut Source<'_>) -> Result<String, Undrawable> {
        let values = shape::draw_all(&self.params, source)?;
        Ok(shape::join(self.params.iter().zip(&values).map(|(p, v)| format!("{} = {}", p.name, p.shape.show(v)))))
    }
}
