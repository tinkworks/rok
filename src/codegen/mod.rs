//! Machine code (#6). `arm64` is the layer that the `quick` back end's emitter calls: instructions, a function
//! assembler, and the functions the compiler adds to a program. It knows nothing of MIR. See docs/codegen.md.

pub mod arm64;
