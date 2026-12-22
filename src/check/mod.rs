//! Name resolution and type checking (#5), one definition at a time: pure functions of a definition's tree
//! and of what an [`Env`] says of the others. `src/query/` runs them as queries. The rules are in docs/types.md.

mod ast;
mod body;
mod checker;
mod code;
mod cover;
mod flaw;
mod infer;
mod literal;
mod made;
mod names;
mod persist;
mod resolve;
mod signature;
mod structs;
#[cfg(test)]
mod tests;
mod types;
mod unread;

use crate::query::{Cycle, DefId, Namespace};

pub use body::{BinOp, Body, Builtin, Checked, Expr, ExprId, ExprKind, Init, List, Local, LocalId, Lossy, UnOp};
pub use code::{Code, Diagnostic, Edit, Fix, Part, Place, Related, Suggestion, Unknown};
pub use resolve::{Res, Resolved};
pub use signature::{Field, Param, Sig, SigKind};
pub use types::{Args, Instance, Layout, Marks, Scalar, ScalarKind, Space, Target, Ty, TypeData, TypeKind, Types};

pub(crate) use ast::Ast;
pub(crate) use checker::check;
pub(crate) use names::{NameHasher, closest};
pub(crate) use persist::{decode_checked, decode_resolved, encode_checked, encode_resolved, encode_sig};
pub(crate) use resolve::resolve;
pub(crate) use signature::signature;

/// What a definition's check may ask about the others: what their names are and what their users see of
/// them, never their bodies. Whoever implements it records what was asked.
pub(crate) trait Env<'a> {
    /// The definition's name, which it keeps for ever.
    fn name(&self, def: DefId) -> &'a str;

    /// The definition that has a name: the first by path and then by order, if there are several.
    fn lookup(&mut self, ns: Namespace, name: &str) -> Option<DefId>;

    /// The definition that has this one's name: itself, unless it is a second one.
    fn first_named_as(&mut self, def: DefId) -> Option<DefId>;

    fn signature(&mut self, def: DefId) -> Result<&'a Sig, Cycle>;
}

/// Names that a user's definition can't have, and that a misspelt one may mean.
pub(crate) fn builtin_names<'n>(ns: Namespace) -> impl Iterator<Item = &'n str> {
    let values = Builtin::ALL.iter().filter(move |b| ns == Namespace::Value && !b.is_method()).map(|b| b.name());
    values.chain(types::BUILTIN_TYPES.iter().copied().filter(move |_| ns == Namespace::Type))
}
