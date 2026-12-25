//! rok's debugger (#14): a controller that knows source lines, frames and steps, and a server that speaks the
//! Debug Adapter Protocol with an editor. The process under it is behind the trait [`Process`], so it can be a
//! local one, a remote one or a test's (docs/design.md, choice 11). There is no real one yet. See docs/debug.md.

mod arm64;
mod controller;
mod dap;
mod json;
mod map;
mod process;

pub use controller::{Action, BreakpointId, Controller, Event, Frame, Known, Reason, Resolved, Stack};
pub use dap::{Connect, Launch, Output, ServeError, Started, run};
pub use map::{Definition, File, Line, MapError, Place, Program};
pub use process::{Exit, Pause, Process, ProcessError, Registers, Space, Stop, ThreadId};
