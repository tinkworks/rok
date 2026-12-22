//! What the debugger's tests run on: a fake process, programs with their source, a reference that says where each
//! action has to stop, and a check against DAP's schema.

pub(crate) mod process;
pub(crate) mod reference;
pub(crate) mod schema;
pub(crate) mod source;
