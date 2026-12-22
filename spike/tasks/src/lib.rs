//! Tasks with their own stacks and plain blocking code, one scheduler per core. A prototype, to
//! measure the design against tokio (`docs/tasks.md`).
//!
//! A task never moves to another thread once it has started. That is what lets it keep values that
//! aren't `Send`, and what makes a thread-local address that the compiler keeps across a wait right.

pub mod arch;
pub mod echo;
pub mod net;
pub mod poll;
pub mod sched;
pub mod stack;
pub mod stats;

pub use sched::{Cancelled, Config, Scope, checkpoint, run, scope, yield_now};
