//! Results as bytes, to hash and to keep in a store shared between worktrees (docs/query.md). The bytes say
//! what a result says and nothing of the database it was made in: a definition is written by the name of its
//! key, once, and types by their shapes, in the order the result needed them.

use std::num::NonZeroU32;

use super::body::{BinOp, Body, Builtin, Checked, Expr, ExprId, ExprKind, Init, List, Local, LocalId, Lossy, UnOp};
use super::code::{Code, Diagnostic, Edit, Fix, Part, Place, Related, Unknown};
use super::resolve::{Res, Resolved};
use super::signature::{Sig, SigKind};
use super::types::{Args, Instance, Marks, Scalar, ScalarKind, Space, Ty, TypeData, TypeKind, Types, index};
use crate::query::{DefId, Namespace};
use crate::syntax::NodeId;

/// Writes a value's bytes, and reads them back. Lengths come first, and nothing is left out.
trait Bytes: Sized {
    fn put(&self, w: &mut Writer);
    /// `None` for bytes that no value has.
    fn take(r: &mut Reader<'_>) -> Option<Self>;
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    /// The definitions written so far; one is written as its place here.
    defs: Vec<DefId>,
}

struct Reader<'b> {
    rest: &'b [u8],
    defs: Vec<DefId>,
}

impl Reader<'_> {
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.rest.split_first_chunk()?;
        self.rest = rest;
        Some(*head)
    }
}

macro_rules! numbers {
    ($($int:ty),*) => {
        $(impl Bytes for $int {
            fn put(&self, w: &mut Writer) {
                w.out.extend_from_slice(&self.to_le_bytes());
            }

            fn take(r: &mut Reader<'_>) -> Option<Self> {
                r.array().map(<$int>::from_le_bytes)
            }
        })*
    };
}
numbers!(u8, u16, u32, u64);

/// A struct as its fields, in order.
macro_rules! fields {
    ($($name:ident { $($field:tt),* })*) => {
        $(impl Bytes for $name {
            fn put(&self, w: &mut Writer) {
                $(self.$field.put(w);)*
            }

            fn take(r: &mut Reader<'_>) -> Option<Self> {
                Some($name { $($field: Bytes::take(r)?),* })
            }
        })*
    };
}
fields! {
    Ty { 0 }
    NodeId { 0 }
    LocalId { 0 }
    Marks { 0 }
    Scalar { kind, bits, lanes }
    TypeData { kind, marks }
    Args { 0 }
    Instance { def, args }
    Place { node, part }
    Related { def, at, message }
    Unknown { ns, name, near }
    Edit { at, with }
    Fix { message, edits }
    Diagnostic { code, at, message, related, unknown, fix }
    Local { node, ty, mutable }
    Expr { node, ty, kind }
    List { start, len }
    Init { field, value }
    Body { types, locals, params, exprs, lists, inits, strings, root }
    Checked { body, diagnostics, broken }
    Resolved { refs, diagnostics }
}

/// An enum as the number of its variant here, then the variant's fields. A new variant goes last.
macro_rules! variants {
    ($name:ident { $($tag:literal => $variant:ident $(($($tuple:ident),*))? $({$($field:ident),*})?,)* }) => {
        impl Bytes for $name {
            fn put(&self, w: &mut Writer) {
                match self {
                    $($name::$variant $(($($tuple),*))? $({$($field),*})? => {
                        w.out.push($tag);
                        $($($tuple.put(w);)*)?
                        $($($field.put(w);)*)?
                    })*
                }
            }

            fn take(r: &mut Reader<'_>) -> Option<Self> {
                Some(match u8::take(r)? {
                    $($tag => {
                        $($(let $tuple = Bytes::take(r)?;)*)?
                        $($(let $field = Bytes::take(r)?;)*)?
                        $name::$variant $(($($tuple),*))? $({$($field),*})?
                    })*
                    _ => return None,
                })
            }
        }
    };
}
variants!(ScalarKind { 0 => Bool, 1 => Signed, 2 => Unsigned, });
variants!(Space { 0 => Host, });
variants!(Namespace { 0 => Value, 1 => Type, });
variants!(Part { 0 => Whole, 1 => Name, 2 => End, 3 => Item, 4 => Before, 5 => Binding, });
variants!(Res { 0 => Error, 1 => Local(i), 2 => Def(def), 3 => Builtin(which), });
variants!(TypeKind {
    0 => Error,
    1 => Never,
    2 => Unit,
    3 => Scalar(scalar),
    4 => Str,
    5 => Struct(of),
    6 => Array { elem, len },
    7 => Slice { elem },
    8 => Ref { space, mutable, to },
    9 => Param(n),
});
variants!(ExprKind {
    0 => Error,
    1 => Int { value, negative },
    2 => Bool(value),
    3 => Str(i),
    4 => Local(local),
    5 => Field { base, index },
    6 => Index { base, index },
    7 => Deref(of),
    8 => Ref { mutable, to },
    9 => Coerce(of),
    10 => Unary { op, of },
    11 => Binary { op, left, right },
    12 => Assign { to, value },
    13 => AssignOp { op, to, value },
    14 => Call { def, args },
    15 => CallBuiltin { which, args },
    16 => Struct { inits },
    17 => Array { elems },
    18 => Repeat { value },
    19 => Block { stmts, value },
    20 => Let { local, init },
    21 => If { cond, then, other },
    22 => While { cond, body },
    23 => Loop { body, breaks },
    24 => Break(value),
    25 => Continue,
    26 => Return(value),
    27 => Convert { how, of },
});

/// An enum with a list of its variants, as the place in it.
macro_rules! listed {
    ($($name:ident),*) => {
        $(impl Bytes for $name {
            fn put(&self, w: &mut Writer) {
                w.out.push(*self as u8);
            }

            fn take(r: &mut Reader<'_>) -> Option<Self> {
                let i = u8::take(r)?;
                $name::ALL.get(usize::from(i)).copied()
            }
        })*
    };
}
listed!(BinOp, UnOp, Builtin, Lossy, Code);

impl Bytes for bool {
    fn put(&self, w: &mut Writer) {
        w.out.push(u8::from(*self));
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        match u8::take(r)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Bytes for ExprId {
    fn put(&self, w: &mut Writer) {
        self.0.get().put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        NonZeroU32::new(u32::take(r)?).map(ExprId)
    }
}

impl Bytes for DefId {
    fn put(&self, w: &mut Writer) {
        let i = w.defs.iter().position(|d| d == self).unwrap_or_else(|| {
            w.defs.push(*self);
            w.defs.len() - 1
        });
        index(i).put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let i = u32::take(r)?;
        r.defs.get(i as usize).copied()
    }
}

impl Bytes for Box<str> {
    fn put(&self, w: &mut Writer) {
        (self.len() as u64).put(w);
        w.out.extend_from_slice(self.as_bytes());
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let n = usize::try_from(u64::take(r)?).ok()?;
        let (head, rest) = r.rest.split_at_checked(n)?;
        r.rest = rest;
        std::str::from_utf8(head).ok().map(Into::into)
    }
}

impl Bytes for Types {
    fn put(&self, w: &mut Writer) {
        self.more.put(w);
        (self.arg_lists().len() as u64).put(w);
        self.arg_lists().iter().for_each(|args| args.put(w));
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let more = Vec::take(r)?;
        Some(Types::from_made(more, Vec::take(r)?))
    }
}

impl Bytes for Box<[Ty]> {
    fn put(&self, w: &mut Writer) {
        (self.len() as u64).put(w);
        self.iter().for_each(|ty| ty.put(w));
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        Vec::take(r).map(Into::into)
    }
}

impl Bytes for String {
    fn put(&self, w: &mut Writer) {
        Box::<str>::from(self.as_str()).put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        Box::<str>::take(r).map(Into::into)
    }
}

impl<T: Bytes> Bytes for Option<T> {
    fn put(&self, w: &mut Writer) {
        self.is_some().put(w);
        if let Some(x) = self {
            x.put(w);
        }
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        if bool::take(r)? { T::take(r).map(Some) } else { Some(None) }
    }
}

impl<T: Bytes> Bytes for Vec<T> {
    fn put(&self, w: &mut Writer) {
        (self.len() as u64).put(w);
        for x in self {
            x.put(w);
        }
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let n = u64::take(r)?;
        // Not reserved: a length that lies ends with the bytes.
        (0..n).map(|_| T::take(r)).collect()
    }
}

impl Bytes for (NodeId, Res) {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
        self.1.put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        Some((NodeId::take(r)?, Res::take(r)?))
    }
}

/// The bytes of a value: the definitions in it, each as `def` writes it, and then the rest.
fn encode(value: &impl Bytes, def: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
    let mut w = Writer::default();
    value.put(&mut w);
    finish(w, def)
}

fn finish(w: Writer, def: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
    let mut out = (w.defs.len() as u64).to_le_bytes().to_vec();
    w.defs.iter().for_each(|&d| def(d, &mut out));
    out.extend_from_slice(&w.out);
    out
}

/// The value whose bytes these are, `def` reading a definition off their front.
fn decode<T: Bytes>(mut bytes: &[u8], def: &dyn Fn(&mut &[u8]) -> Option<DefId>) -> Option<T> {
    let (n, rest) = bytes.split_first_chunk()?;
    bytes = rest;
    let defs = (0..u64::from_le_bytes(*n)).map(|_| def(&mut bytes)).collect::<Option<Vec<_>>>()?;
    let mut r = Reader { rest: bytes, defs };
    T::take(&mut r).filter(|_| r.rest.is_empty())
}

pub(crate) fn encode_resolved(value: &Resolved, def: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
    encode(value, def)
}

pub(crate) fn decode_resolved(bytes: &[u8], def: &dyn Fn(&mut &[u8]) -> Option<DefId>) -> Option<Resolved> {
    decode(bytes, def)
}

pub(crate) fn encode_checked(value: &Checked, def: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
    encode(value, def)
}

pub(crate) fn decode_checked(bytes: &[u8], def: &dyn Fn(&mut &[u8]) -> Option<DefId>) -> Option<Checked> {
    decode(bytes, def)
}

/// A signature's bytes, only ever hashed: making one again costs less than reading it.
pub(crate) fn encode_sig(sig: &Sig, def: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
    let mut w = Writer::default();
    sig.types.put(&mut w);
    sig.broken.put(&mut w);
    match &sig.kind {
        SigKind::Gone => 0u8.put(&mut w),
        SigKind::Fn { params, ret } => {
            1u8.put(&mut w);
            ret.put(&mut w);
            (params.len() as u64).put(&mut w);
            params.iter().for_each(|p| (p.ty.put(&mut w), p.node.put(&mut w)).1);
        }
        SigKind::Struct { fields } => {
            2u8.put(&mut w);
            (fields.len() as u64).put(&mut w);
            for f in fields {
                f.name.put(&mut w);
                f.ty.put(&mut w);
                f.node.put(&mut w);
            }
        }
    }
    finish(w, def)
}
