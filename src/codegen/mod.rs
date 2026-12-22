//! Machine code: what turns rok's MIR into an artifact for one target (docs/design.md, choice 5). `arm64` (#6) is the
//! layer that the `quick` back end's emitter calls: instructions, a function assembler, and the functions the compiler
//! adds to a program. It knows nothing of MIR. `quick` makes a function from its MIR with it. See docs/codegen.md.
//! `spirv` (#47) is the writer for GPU kernels: docs/spirv.md.

pub mod arm64;
#[cfg(feature = "cranelift")]
pub mod cranelift;
pub mod quick;
pub mod spirv;
