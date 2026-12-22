//! Types that aren't settled yet: an integer literal's until something says which integer it is, and the
//! elements' of `alloc_array(n)` and `[]`. Each such type has one unknown in it. It is settled by the first place
//! that needs a type, by the other operand, or at the end of the statement. Nothing is unknown after that,
//! so there is nothing to solve.

use super::types::{Ty, TypeKind, Types, index};

/// Types from here on have an unknown in them, and live in [`Unsettled`]: none is left in a checked body.
const OPEN: u32 = 1 << 31;

/// An integer literal's: `i64` if nothing says otherwise.
pub(super) const INT: Ty = Ty(OPEN);
/// An element of `alloc_array`: `i64` too.
pub(super) const ALLOC: Ty = Ty(OPEN + 1);
/// An element of `[]`: an error if nothing says.
pub(super) const EMPTY: Ty = Ty(OPEN + 2);
const SHAPES: u32 = OPEN + 3;

pub(super) fn open(ty: Ty) -> bool {
    ty.0 >= OPEN
}

/// Arrays, slices and references with an unknown inside.
#[derive(Default)]
pub(super) struct Unsettled(Vec<TypeKind>);

/// The types of a body while it is checked.
#[derive(Default)]
pub(super) struct Table {
    pub(super) settled: Types,
    unsettled: Unsettled,
}

impl Table {
    pub(super) fn new(settled: Types) -> Self {
        Table { settled, unsettled: Unsettled::default() }
    }

    /// A type's shape. An unknown's own is an integer's or an error's, since it has none.
    pub(super) fn kind(&self, ty: Ty) -> TypeKind {
        match ty {
            INT => self.settled.kind(Ty::I64),
            ALLOC | EMPTY => TypeKind::Error,
            Ty(i) if i >= SHAPES => self.unsettled.0[(i - SHAPES) as usize],
            _ => self.settled.kind(ty),
        }
    }

    pub(super) fn intern(&mut self, kind: TypeKind) -> Ty {
        match kind {
            TypeKind::Array { elem: x, .. } | TypeKind::Slice { elem: x } | TypeKind::Ref { to: x, .. } if open(x) => {
                let shapes = &mut self.unsettled.0;
                let i = shapes.iter().position(|k| *k == kind).unwrap_or_else(|| {
                    shapes.push(kind);
                    shapes.len() - 1
                });
                Ty(SHAPES + index(i))
            }
            _ => self.settled.intern(kind),
        }
    }

    /// The unknown in an open type.
    pub(super) fn unknown(&self, mut ty: Ty) -> Ty {
        while let Ty(SHAPES..) = ty {
            ty = match self.kind(ty) {
                TypeKind::Array { elem, .. } | TypeKind::Slice { elem } => elem,
                TypeKind::Ref { to, .. } => to,
                _ => return Ty::ERROR,
            };
        }
        ty
    }

    /// The type with its unknown known to be `to`.
    pub(super) fn close(&mut self, ty: Ty, to: Ty) -> Ty {
        if !open(ty) {
            return ty;
        }
        if ty.0 < SHAPES {
            return to;
        }
        let kind = match self.kind(ty) {
            TypeKind::Array { elem, len } => TypeKind::Array { elem: self.close(elem, to), len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: self.close(elem, to) },
            TypeKind::Ref { space, mutable, to: at } => TypeKind::Ref { space, mutable, to: self.close(at, to) },
            kind => kind,
        };
        self.intern(kind)
    }

    /// What the unknown in `ty` must be to make it `want`; `ty` itself if it is `want` already. `None` if
    /// nothing does. `want` may be open too: the elements of `[]` can be integers, whichever these turn out to be.
    pub(super) fn fit(&self, ty: Ty, want: Ty) -> Option<Ty> {
        if ty == want {
            return (!open(ty)).then_some(ty);
        }
        if !open(ty) {
            return None;
        }
        match ty {
            INT => return want.is_int().then_some(want),
            // What says nothing is no answer.
            ALLOC | EMPTY => return (want != EMPTY && self.kind(want).storable()).then_some(want),
            _ => {}
        }
        match (self.kind(ty), self.kind(want)) {
            (TypeKind::Array { elem: a, len: n }, TypeKind::Array { elem: b, len: m }) if n == m => self.fit(a, b),
            (TypeKind::Slice { elem: a }, TypeKind::Slice { elem: b }) => self.fit(a, b),
            (TypeKind::Ref { mutable: m, to: a, .. }, TypeKind::Ref { mutable: n, to: b, .. }) if m == n => self.fit(a, b),
            _ => None,
        }
    }

    /// The same for a reference used where one that allows less is wanted: `&mut T` as `&T`, and one to an
    /// array as one to a slice.
    pub(super) fn fit_weaker(&self, ty: Ty, want: Ty) -> Option<Ty> {
        let (TypeKind::Ref { mutable: has, to: a, .. }, TypeKind::Ref { mutable: needs, to: b, .. }) = (self.kind(ty), self.kind(want))
        else {
            return None;
        };
        if needs && !has {
            return None;
        }
        self.fit(a, b).or_else(|| match (self.kind(a), self.kind(b)) {
            (TypeKind::Array { elem: a, .. }, TypeKind::Slice { elem: b }) => self.fit(a, b),
            _ => None,
        })
    }
}
