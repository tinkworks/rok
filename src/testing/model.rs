//! A `model` test: a list of operations, each run on the real thing and on a simple reference.

use super::shape::{Value, Variant, draw_variant};
use super::tape::Source;
use super::{Outcome, Test, Undrawable};

/// The real thing and its reference, side by side.
pub trait Machine {
    /// Both as new: called before the first operation of every case.
    fn start(&mut self);

    /// Runs one operation on both and compares them. `Skip` if its `requires` doesn't hold now: then it must have
    /// changed nothing, and the case goes on without it.
    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome;
}

pub struct Model<M> {
    pub operations: Vec<Variant>,
    pub machine: M,
}

impl<M: Machine> Test for Model<M> {
    /// Skips the case if every operation was skipped.
    fn run(&mut self, source: &mut Source<'_>) -> Result<Outcome, Undrawable> {
        self.machine.start();
        let mut outcome = Outcome::Skip;
        let drawn = source.list(|s| {
            let (operation, args) = draw_variant(&self.operations, s)?;
            match self.machine.step(operation, &args) {
                Outcome::Skip => {}
                step => outcome = step,
            }
            Ok(!matches!(outcome, Outcome::Fail(_)))
        });
        // A step that failed counts, whatever became of the tape after it.
        if !matches!(outcome, Outcome::Fail(_)) {
            drawn?;
        }
        Ok(outcome)
    }

    fn show(&self, source: &mut Source<'_>) -> Result<String, Undrawable> {
        let mut steps = Vec::new();
        source.list(|s| {
            let (operation, args) = draw_variant(&self.operations, s)?;
            steps.push(self.operations[operation].show_call(&args));
            Ok(true)
        })?;
        Ok(steps.join("; "))
    }
}
