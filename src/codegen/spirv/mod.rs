//! SPIR-V modules for Vulkan compute (#47): a typed writer that a back end calls, and a reader, a validator and a
//! text form of our own. No kernel reaches it yet: rok can't write one. See docs/spirv.md, which also lists what
//! SPIR-V asks of rok's MIR.
//!
//! ```
//! use rok::codegen::spirv::{Access, Module, Num, Op, Step, validate};
//!
//! let mut m = Module::new([]);
//! let word = m.num(Num::I32)?;
//! let buffer = m.buffer(0, 0, word, 4, Access::ReadWrite)?;
//! let mut f = m.kernel("double", [64, 1, 1])?;
//! let id = f.builtin(rok::codegen::spirv::BuiltIn::GlobalInvocationId)?;
//! let i = f.lane(id, 0)?;
//! let place = f.access(buffer, &[Step::Field(0), Step::Index(i)])?;
//! let old = f.load(place)?;
//! let new = f.binary(Op::IAdd, old, old)?;
//! f.store(place, new)?;
//! f.finish()?;
//! assert_eq!(validate(&m.finish()?.words), Ok(()));
//! # Ok::<(), rok::codegen::spirv::Error>(())
//! ```

mod blocks;
mod function;
mod module;
mod op;
mod read;
mod text;
mod types;
mod validate;

pub use function::{Fence, Function, Step};
pub use module::{Access, Error, FunctionId, Mark, Module, Spirv, Ty, Value};
pub use op::{BuiltIn, Capability, FloatRule, Kind, Num, Op, Storage};
pub use read::Invalid;
pub use text::text;
pub use validate::validate;

/// The first word of every module.
const MAGIC: u32 = 0x0723_0203;
/// SPIR-V 1.3, which every device with Vulkan 1.1 takes, and the first with storage buffers of their own.
const VERSION: u32 = 0x0001_0300;
/// Words before the first instruction.
const HEADER: usize = 5;
