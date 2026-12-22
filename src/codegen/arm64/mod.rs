//! arm64: `reg` and `encode` turn operands into instructions, `constant` a number into the fewest of them, `asm`
//! builds a function from them, and `runtime` is written with `asm`.

pub mod asm;
pub mod constant;
pub mod encode;
mod frame;
pub mod reg;
pub mod runtime;
