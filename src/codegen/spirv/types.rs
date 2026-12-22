//! A module's types by id, with their layout in a buffer. The writer and the validator both build this table, so
//! they can't disagree about what a buffer may hold.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::op::{Kind, Num, Storage, limit};

/// A type. Ids name types declared before it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Type {
    Void,
    Num(Num),
    /// With a stride, it is laid out for a buffer. Without one, only the device knows its layout.
    Array {
        of: u32,
        len: u32,
        stride: Option<u32>,
    },
    /// An array whose length is known only when it runs.
    Slice {
        of: u32,
        stride: Option<u32>,
    },
    Struct {
        members: Vec<u32>,
        offsets: Option<Vec<u32>>,
        /// It is all of a buffer, or all push constants.
        block: bool,
    },
    Pointer {
        storage: Storage,
        to: u32,
    },
    Function {
        returns: u32,
        takes: Vec<u32>,
    },
}

/// Bytes in a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) size: u32,
    pub(super) align: u32,
}

#[derive(Clone, Debug)]
struct Row {
    ty: Type,
    /// `None` when it can't be in a buffer: a `bool`, or something without a layout, is in it.
    layout: Option<Layout>,
    /// It can be a variable of a function or a work group: no layout is in it, and its size is known.
    is_plain: bool,
    has_8_bits: bool,
    has_16_bits: bool,
    /// How many structs are in each other here.
    depth: u32,
}

/// The rows by id. An id that isn't a type has none.
#[derive(Debug, Default)]
pub(super) struct Types {
    rows: Vec<Option<Row>>,
}

impl Types {
    fn row(&self, id: u32) -> Option<&Row> {
        self.rows.get(id as usize)?.as_ref()
    }

    pub(super) fn get(&self, id: u32) -> Option<&Type> {
        self.row(id).map(|row| &row.ty)
    }

    pub(super) fn num(&self, id: u32) -> Option<Num> {
        match self.get(id)? {
            Type::Num(num) => Some(*num),
            _ => None,
        }
    }

    pub(super) fn layout(&self, id: u32) -> Option<Layout> {
        self.row(id)?.layout
    }

    pub(super) fn is_plain(&self, id: u32) -> bool {
        self.row(id).is_some_and(|row| row.is_plain)
    }

    /// Whether 8-bit and 16-bit numbers are in it.
    pub(super) fn small(&self, id: u32) -> (bool, bool) {
        self.row(id).map_or((false, false), |row| (row.has_8_bits, row.has_16_bits))
    }

    /// The type a pointer to `id` points to after a step into field or element `at`, if that is a constant. A struct
    /// needs one, and one past an array's end is refused, which SPIR-V itself doesn't do.
    pub(super) fn step(&self, id: u32, at: Option<u64>) -> Option<u32> {
        match self.get(id)? {
            Type::Array { of, len, .. } => at.is_none_or(|at| at < u64::from(*len)).then_some(*of),
            Type::Slice { of, .. } => Some(*of),
            Type::Struct { members, .. } => members.get(usize::try_from(at?).ok()?).copied(),
            _ => None,
        }
    }

    /// How many structs would be in each other in this type.
    fn depth(&self, ty: &Type) -> u32 {
        let deepest = parts(ty).iter().filter_map(|&part| self.row(part)).map(|row| row.depth).max().unwrap_or(0);
        deepest.saturating_add(u32::from(matches!(ty, Type::Struct { .. })))
    }

    /// It is more than SPIR-V's limits allow.
    pub(super) fn is_too_large(&self, ty: &Type) -> bool {
        let count = match ty {
            Type::Struct { members, .. } => members.len() > limit::FIELDS,
            Type::Function { takes, .. } => takes.len() > limit::PARAMETERS,
            _ => false,
        };
        count || self.depth(ty) > limit::STRUCT_DEPTH
    }

    pub(super) fn add(&mut self, id: u32, ty: Type) {
        let parts = parts(&ty);
        let num = if let Type::Num(num) = ty { Some(num.bits) } else { None };
        let small = parts.iter().map(|&part| self.small(part)).fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1));
        let without_layout = match &ty {
            Type::Num(_) => true,
            Type::Array { stride, .. } => stride.is_none(),
            Type::Struct { offsets, block, .. } => offsets.is_none() && !block,
            _ => false,
        };
        let row = Row {
            layout: self.lay_out(&ty),
            is_plain: without_layout && parts.iter().all(|&part| self.is_plain(part)),
            has_8_bits: small.0 || num == Some(8),
            has_16_bits: small.1 || num == Some(16),
            depth: self.depth(&ty),
            ty,
        };
        let at = id as usize;
        if self.rows.len() <= at {
            self.rows.resize(at.saturating_add(1), None);
        }
        if let Some(slot) = self.rows.get_mut(at) {
            *slot = Some(row);
        }
    }

    /// Vulkan's standard layout for storage buffers and push constants, which every device takes. An aggregate's
    /// size is rounded up to its alignment, since nothing may lie in what is left.
    pub(super) fn lay_out(&self, ty: &Type) -> Option<Layout> {
        match ty {
            Type::Num(num) if num.kind != Kind::Bool => {
                let bytes = u32::from(num.bits / 8);
                let lanes = u32::from(num.lanes);
                Some(Layout { size: bytes.checked_mul(lanes)?, align: bytes.checked_mul(lanes.checked_next_power_of_two()?)? })
            }
            Type::Array { of, len, stride } => {
                let align = self.element(*of, (*stride)?)?;
                Some(Layout { size: (*stride)?.checked_mul(*len)?, align })
            }
            // Of no size: it is last in its struct, and grows with the buffer.
            Type::Slice { of, stride } => Some(Layout { size: 0, align: self.element(*of, (*stride)?)? }),
            Type::Struct { members, offsets, block } => {
                let offsets = offsets.as_ref().filter(|offsets| offsets.len() == members.len())?;
                let (mut end, mut align) = (0u32, 1u32);
                for (i, (&member, &offset)) in members.iter().zip(offsets).enumerate() {
                    let layout = self.layout(member)?;
                    let can_be_here = match self.get(member) {
                        Some(Type::Slice { .. }) => *block && i.checked_add(1) == Some(members.len()),
                        Some(Type::Struct { block, .. }) => !block,
                        _ => true,
                    };
                    if offset < end || !offset.is_multiple_of(layout.align) || !can_be_here {
                        return None;
                    }
                    end = offset.checked_add(layout.size)?;
                    align = align.max(layout.align);
                }
                Some(Layout { size: end.checked_next_multiple_of(align)?, align })
            }
            _ => None,
        }
    }

    /// The alignment of elements `stride` bytes apart.
    fn element(&self, of: u32, stride: u32) -> Option<u32> {
        let Layout { size, align } = self.layout(of)?;
        // Only a block holds a slice, and a block is all of its buffer.
        let can_repeat = !matches!(self.get(of), Some(Type::Slice { .. } | Type::Struct { block: true, .. }));
        (can_repeat && stride >= size && stride > 0 && stride.is_multiple_of(align)).then_some(align)
    }

    /// A struct with a slice in it can only be a whole buffer.
    pub(super) fn holds_slice(&self, id: u32) -> bool {
        match self.get(id) {
            Some(Type::Slice { .. }) => true,
            Some(Type::Struct { members, .. }) => members.last().is_some_and(|&last| matches!(self.get(last), Some(Type::Slice { .. }))),
            _ => false,
        }
    }
}

/// The types an aggregate is made of.
fn parts(ty: &Type) -> &[u32] {
    match ty {
        Type::Array { of, .. } | Type::Slice { of, .. } => std::slice::from_ref(of),
        Type::Struct { members, .. } => members,
        Type::Void | Type::Num(_) | Type::Pointer { .. } | Type::Function { .. } => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(all: &[Type]) -> Types {
        let mut types = Types::default();
        for (id, ty) in (0u32..).zip(all) {
            types.add(id, ty.clone());
        }
        types
    }

    fn laid(members: Vec<u32>, offsets: Vec<u32>) -> Type {
        Type::Struct { members, offsets: Some(offsets), block: false }
    }

    #[test]
    fn a_struct_is_laid_out_only_as_vulkan_allows() {
        let base = [Type::Num(Num::I8), Type::Num(Num::I64), Type::Num(Num::F32.lanes(3)), Type::Num(Num::BOOL)];
        for (ty, layout) in [
            (laid(vec![0, 1], vec![0, 8]), Some(Layout { size: 16, align: 8 })),
            (laid(vec![1, 0], vec![0, 8]), Some(Layout { size: 16, align: 8 })),
            // A vector of three is aligned as one of four, and is 12 bytes.
            (laid(vec![2, 0], vec![0, 12]), Some(Layout { size: 16, align: 16 })),
            (laid(vec![0, 2], vec![0, 4]), None),
            (laid(vec![0, 1], vec![0, 4]), None),
            (laid(vec![1, 0], vec![0, 7]), None),
            (laid(vec![3], vec![0]), None),
            (laid(vec![0, 1], vec![0]), None),
            (Type::Array { of: 1, len: 3, stride: Some(8) }, Some(Layout { size: 24, align: 8 })),
            (Type::Array { of: 1, len: 3, stride: Some(4) }, None),
            (Type::Array { of: 1, len: u32::MAX, stride: Some(8) }, None),
            (Type::Array { of: 1, len: 3, stride: None }, None),
        ] {
            let mut all = base.to_vec();
            all.push(ty.clone());
            assert_eq!(types(&all).layout(4), layout, "{ty:?}");
        }
    }

    #[test]
    fn a_slice_is_the_last_field_of_a_block() {
        let slice = Type::Slice { of: 0, stride: Some(4) };
        let block = |members, offsets| Type::Struct { members, offsets: Some(offsets), block: true };
        let ok = types(&[Type::Num(Num::I32), slice.clone(), block(vec![0, 1], vec![0, 4])]);
        assert!(ok.layout(2).is_some() && ok.holds_slice(2) && !ok.is_plain(2));
        for not in [block(vec![1, 0], vec![0, 4]), laid(vec![0, 1], vec![0, 4])] {
            assert_eq!(types(&[Type::Num(Num::I32), slice.clone(), not]).layout(2), None);
        }
    }

    #[test]
    fn what_a_type_holds_is_known_at_any_depth() {
        let t = types(&[
            Type::Num(Num::I8),
            Type::Array { of: 0, len: 2, stride: None },
            Type::Struct { members: vec![1], offsets: None, block: false },
            Type::Array { of: 0, len: 2, stride: Some(1) },
            Type::Struct { members: vec![3], offsets: None, block: false },
        ]);
        assert_eq!(t.small(2), (true, false));
        assert!(t.is_plain(2) && !t.is_plain(3) && !t.is_plain(4));
        assert_eq!(t.layout(2), None);
    }
}
