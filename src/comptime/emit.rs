//! A value in MIR: a constant, or a local that is made of constants.

use super::value::{Kind, Part, Shape, Value};
use crate::check::{Ty, TypeKind, Types};
use crate::mir::{Arg, Builder, Defs, LocalId};

impl Value {
    /// The value as an operand of the next operation. `ty` is its type in `from`, and `defs` knows the structs in it. A
    /// struct or an array is made in a new local, which `b` has begun and which ends with the region.
    ///
    /// `None` if the type isn't the value's. Each element that differs from another is an operand, so this is for small
    /// values: a table should be data (docs/comptime.md).
    pub fn emit(&self, b: &mut Builder, from: &Types, ty: Ty, defs: &dyn Defs) -> Option<Arg> {
        // Before anything is made of it.
        fits(self.shape(), from, ty, defs).then(|| emit(self.whole(), b, from, ty, defs))?
    }
}

fn fits(shape: &Shape, from: &Types, ty: Ty, defs: &dyn Defs) -> bool {
    match (shape, from.kind(ty)) {
        (Shape::Scalar(a), TypeKind::Scalar(b)) => *a == b,
        (Shape::Text, TypeKind::Str) => true,
        (Shape::Array { elem, len }, TypeKind::Array { elem: ty, len: n }) => *len == n && fits(elem, from, ty, defs),
        (Shape::Struct { def, fields }, TypeKind::Struct(d)) => {
            let Some(types) = defs.types(d).filter(|_| *def == d) else { return false };
            let field = |i: usize| defs.part(d, i);
            fields.iter().enumerate().all(|(i, f)| field(i).is_some_and(|ty| fits(f, types, ty, defs))) && field(fields.len()).is_none()
        }
        _ => false,
    }
}

fn emit(part: Part<'_>, b: &mut Builder, from: &Types, ty: Ty, defs: &dyn Defs) -> Option<Arg> {
    let local = match part.kind() {
        Kind::Int(_) | Kind::Bool(_) => return Some(Arg::Bits(b.ty(from, ty, defs), part.bits())),
        Kind::Text(s) => return Some(b.text(s)),
        Kind::Array(_) | Kind::Struct(..) => {
            let ty = b.ty(from, ty, defs);
            b.local(ty)
        }
    };
    // What the parts need begins after it and ends before it.
    let mut begun = Vec::new();
    let mut operand = |b: &mut Builder, part: Part<'_>, from: &Types, ty: Ty| {
        let arg = emit(part, b, from, ty, defs)?;
        Some(if let Arg::Copy(l) = arg {
            begun.push(l);
            Arg::Move(l)
        } else {
            arg
        })
    };
    match from.kind(ty) {
        TypeKind::Array { elem, .. } => match part.same() {
            Some(first) => {
                let first = operand(b, first, from, elem)?;
                b.fill(local, first);
            }
            None => {
                let parts = part.parts().map(|p| operand(b, p, from, elem)).collect::<Option<Vec<_>>>()?;
                b.make(local, &parts);
            }
        },
        TypeKind::Struct(def) => {
            let types = defs.types(def)?;
            let parts = part.parts().enumerate().map(|(i, p)| operand(b, p, types, defs.part(def, i)?));
            let parts = parts.collect::<Option<Vec<_>>>()?;
            b.make(local, &parts);
        }
        _ => return None,
    }
    begun.into_iter().rev().for_each(|l: LocalId| b.dead(l));
    Some(Arg::Copy(local))
}
