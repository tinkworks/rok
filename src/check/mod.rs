//! Types (#5). The rest of resolution and type checking is written apart; this holds what `src/mir/` needs.

mod made;
#[expect(dead_code, reason = "the type checker uses the rest")]
mod types;

pub use types::{Layout, Marks, Scalar, ScalarKind, Space, Target, Ty, TypeData, TypeKind, Types};
