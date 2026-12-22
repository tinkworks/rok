//! MIR as bytes, to hash and to keep in a store shared between worktrees (docs/query.md). The bytes say what the
//! body says and nothing of the database it was made in: a definition is written by its key, once, and is a
//! place in that list from there on.
//!
//! Numbers are written seven bits to a byte, the last byte below 128, and never longer than they need to
//! be, so a body has one form. What is read back is checked as any MIR is.

use super::{
    ArgsId, BinOp, Body, Builtin, Called, Callee, CalleeId, CmpOp, Const, ConstId, Fit, Inst, InstId, Instance, List, Local, LocalId, Op,
    Operand, Overflow, Place, PlaceId, Step, Struct, Use, index, seen::Seen, validate,
};
use crate::check::{Args, Marks, Scalar, ScalarKind, Space, Ty, TypeData, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::NodeId;

trait Bytes: Sized {
    fn put(&self, w: &mut Writer);
    /// `None` for bytes that no value has.
    fn take(r: &mut Reader<'_>) -> Option<Self>;
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    /// The definitions written so far.
    defs: Vec<DefId>,
    seen: Seen<DefId>,
}

struct Reader<'b> {
    rest: &'b [u8],
    defs: Vec<DefId>,
    /// How many of them were named so far: each is named first in its turn.
    named: usize,
}

fn put_number(out: &mut Vec<u8>, mut x: u64) {
    while x >= 128 {
        out.push(x.to_le_bytes()[0] | 128);
        x >>= 7;
    }
    out.push(x.to_le_bytes()[0]);
}

fn take_number(from: &mut &[u8]) -> Option<u64> {
    let mut x = 0;
    for i in 0..10 {
        let (&b, rest) = from.split_first()?;
        *from = rest;
        let bits = u64::from(b & 127);
        if i == 9 && bits > 1 {
            return None;
        }
        x |= bits << (7 * i);
        if b < 128 {
            // A zero at the end would be a second form of the same number.
            return (b != 0 || i == 0).then_some(x);
        }
    }
    None
}

macro_rules! numbers {
    ($($int:ty),*) => {
        $(impl Bytes for $int {
            fn put(&self, w: &mut Writer) {
                put_number(&mut w.out, u64::from(*self));
            }

            fn take(r: &mut Reader<'_>) -> Option<Self> {
                take_number(&mut r.rest)?.try_into().ok()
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
    NodeId { 0 }
    InstId { 0 }
    LocalId { 0 }
    PlaceId { 0 }
    ConstId { 0 }
    CalleeId { 0 }
    ArgsId { 0 }
    Scalar { kind, bits, lanes }
    TypeData { kind, marks }
    List { start, len }
    Instance { def, args }
    Struct { of, fields }
    Callee { of, params, ret, exits }
    Local { ty, node, addressed, crosses_call }
    Inst { op, node }
    Place { local, steps }
    Const { ty, bits }
    Body { types, structs, callees, tys, type_params, params, ret, exits, locals, insts, places, steps, args, consts, strings }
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
variants!(Called { 0 => Fn(of), });
variants!(Use { 0 => Value(v), 1 => Copy(l), 2 => Move(l), 3 => Const(c), });
variants!(Step { 0 => Deref, 1 => Field(i), 2 => Index(i), });
variants!(Op {
    0 => Live(l),
    1 => Dead(l),
    2 => Set { to, value },
    3 => Load { ty, from },
    4 => Store { to, value },
    5 => Copy { to, from },
    6 => Make { to, parts },
    7 => Fill { to, value },
    8 => Ref { ty, place },
    9 => Coerce { ty, value },
    10 => Len { of },
    11 => Bounds { index, len },
    12 => Binary { op, overflow, ty, left, right },
    13 => Compare { op, ty, left, right },
    14 => Neg { overflow, ty, of },
    15 => Not { ty, of },
    16 => Convert { fit, ty, of },
    17 => Call { callee, args },
    18 => CallInto { callee, args, to },
    19 => CallBuiltin { which, ty, args },
    20 => Discard { value },
    21 => If { cond, other, end },
    22 => Else { of },
    23 => Loop { end },
    24 => OnExit { exit, end, to },
    25 => End { of },
    26 => Break { of },
    27 => Continue { of },
    28 => Return { value },
    29 => Exit { exit, value },
    30 => BreakUnless { cond, of },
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
listed!(Overflow, Fit, BinOp, CmpOp, Builtin);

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

impl Bytes for Ty {
    fn put(&self, w: &mut Writer) {
        self.number().put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        u32::take(r).map(Ty::from_number)
    }
}

impl Bytes for Args {
    fn put(&self, w: &mut Writer) {
        self.number().put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        u32::take(r).map(Args::from_number)
    }
}

impl Bytes for Box<[Ty]> {
    fn put(&self, w: &mut Writer) {
        put_all(self, w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        Vec::take(r).map(Into::into)
    }
}

impl Bytes for Marks {
    fn put(&self, w: &mut Writer) {
        self.bits().put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        u8::take(r).map(Marks::from_bits)
    }
}

impl Bytes for Types {
    fn put(&self, w: &mut Writer) {
        put_all(self.made(), w);
        put_all(self.arg_lists(), w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let made = Vec::take(r)?;
        Some(Types::from_made(made, Vec::take(r)?))
    }
}

impl Bytes for Operand {
    fn put(&self, w: &mut Writer) {
        self.get().put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let of = Use::take(r)?;
        let (Use::Value(InstId(i)) | Use::Copy(LocalId(i)) | Use::Move(LocalId(i)) | Use::Const(ConstId(i))) = of;
        (i >> super::INDEX_BITS == 0).then(|| Operand::new(of))
    }
}

impl Bytes for DefId {
    fn put(&self, w: &mut Writer) {
        let defs = &w.defs;
        let i = w.seen.find(*self, defs.len(), |i| defs[i]).unwrap_or_else(|| {
            w.defs.push(*self);
            w.defs.len() - 1
        });
        index(i).put(w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let i = u32::take(r)? as usize;
        r.named += usize::from(i == r.named);
        r.defs.get(i).copied().filter(|_| i < r.named)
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

fn put_all<T: Bytes>(all: &[T], w: &mut Writer) {
    (all.len() as u64).put(w);
    for x in all {
        x.put(w);
    }
}

impl<T: Bytes> Bytes for Vec<T> {
    fn put(&self, w: &mut Writer) {
        put_all(self, w);
    }

    fn take(r: &mut Reader<'_>) -> Option<Self> {
        let n = u64::take(r)?;
        // Everything takes a byte at least, so a length that lies is found before anything is made for it.
        let n = usize::try_from(n).ok().filter(|&n| n <= r.rest.len())?;
        let mut all = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            all.push(T::take(r)?);
        }
        Some(all)
    }
}

/// The bytes of a body: the definitions in it, each as `def` writes it, and then the rest.
pub fn encode(body: &Body, def: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
    let mut w = Writer { out: Vec::with_capacity(body.insts.len() * 8), ..Writer::default() };
    body.put(&mut w);
    let mut out = Vec::with_capacity(w.out.len() + 64);
    put_number(&mut out, w.defs.len() as u64);
    w.defs.iter().for_each(|&d| def(d, &mut out));
    out.extend_from_slice(&w.out);
    out
}

/// The body whose bytes these are, `def` reading a definition off their front. `None` for any other bytes, and for
/// those of a body that isn't valid.
pub fn decode(mut bytes: &[u8], def: &dyn Fn(&mut &[u8]) -> Option<DefId>) -> Option<Body> {
    let n = take_number(&mut bytes)?;
    let defs = (0..n).map(|_| def(&mut bytes)).collect::<Option<Vec<_>>>()?;
    let (mut distinct, count) = (defs.clone(), defs.len());
    distinct.sort_unstable();
    distinct.dedup();
    let mut r = Reader { rest: bytes, defs, named: 0 };
    let body = Body::take(&mut r)?;
    (r.rest.is_empty() && distinct.len() == count && r.named == count && validate(&body).is_ok()).then_some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_has_one_form() {
        for x in [0, 1, 127, 128, 300, 1 << 35, u64::MAX - 1, u64::MAX] {
            let mut out = Vec::new();
            put_number(&mut out, x);
            let mut from = &out[..];
            assert_eq!((take_number(&mut from), from.len()), (Some(x), 0));
        }
        for bytes in [&[][..], &[128], &[128, 0], &[255, 128, 0], &[255; 10], &[255, 255, 255, 255, 255, 255, 255, 255, 255, 2]] {
            assert_eq!(take_number(&mut &bytes[..]), None, "{bytes:?}");
        }
    }
}
