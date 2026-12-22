//! What the MIR needs of a type table: to add to it, to write it down and to read it back.

use super::types::{Marks, Ty, TypeData, TypeKind, Types};

/// How many types are the same in every table, and so in none of them.
const BUILT_IN: u32 = Ty::STR.0 + 1;

impl Ty {
    /// The place in [`Types::made`]; `None` for a type that every table has.
    pub(crate) fn made_index(self) -> Option<usize> {
        self.0.checked_sub(BUILT_IN).map(|i| i as usize)
    }

    /// The type at a place of [`Types::made`].
    pub(crate) fn made(i: usize) -> Ty {
        Ty(BUILT_IN.saturating_add(super::types::index(i)))
    }

    pub(crate) fn number(self) -> u32 {
        self.0
    }

    /// The type of this number, which may be in no table.
    pub(crate) fn from_number(n: u32) -> Ty {
        Ty(n)
    }
}

impl Marks {
    pub(crate) fn bits(self) -> u8 {
        self.0
    }

    pub(crate) fn from_bits(bits: u8) -> Marks {
        Marks(bits)
    }
}

impl Types {
    /// Those beyond the built-in ones, in order.
    pub(crate) fn made(&self) -> &[TypeData] {
        &self.more
    }

    pub(crate) fn from_made(more: Vec<TypeData>) -> Types {
        Types { more }
    }

    pub(crate) fn clear(&mut self) {
        self.more.clear();
    }

    pub(crate) fn has(&self, ty: Ty) -> bool {
        ty.made_index().is_none_or(|i| i < self.more.len())
    }

    /// The type of this shape and these marks, which is at `found` in [`Types::made`] if it is there.
    pub(crate) fn add(&mut self, data: TypeData, found: Option<usize>) -> Ty {
        // What is made of an error is one.
        if let TypeKind::Array { elem: of, .. } | TypeKind::Slice { elem: of } | TypeKind::Ref { to: of, .. } = data.kind
            && of == Ty::ERROR
        {
            return Ty::ERROR;
        }
        Ty::made(found.unwrap_or_else(|| {
            self.more.push(data);
            self.more.len() - 1
        }))
    }

    pub(crate) fn add_kind(&mut self, kind: TypeKind) -> Ty {
        self.intern(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_types_start_after_the_built_in_ones() {
        let mut t = Types::default();
        let slice = TypeKind::Slice { elem: Ty::I64 };
        assert_eq!(t.add_kind(slice).made_index(), Some(0));
        let marked = TypeData { kind: slice, marks: Marks::from_bits(1) };
        let m = t.add(marked, None);
        assert_eq!((m.made_index(), t.add(marked, Some(1)), t.get(m)), (Some(1), m, marked));
        assert_eq!(Ty::STR.made_index(), None);
    }
}
