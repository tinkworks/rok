//! Where a body's types and fields lie in memory on a target. The MIR itself holds no size and no offset, so it is
//! the same for every target.

use std::collections::HashMap;

use super::{Body, index};
use crate::check::{Layout, Target as Sizes, Ty, TypeKind};
use crate::target::{Arch, Target};

/// The layouts of the types a body uses. Each is looked up in the same time, however many there are.
#[derive(Clone, Debug)]
pub struct Layouts {
    sizes: Sizes,
    /// Of each type of the body's own table: its layout, and the place of a struct in [`Body::structs`].
    types: Vec<(Option<Layout>, Option<u32>)>,
    /// Where the offsets of each struct's fields start.
    structs: Vec<u32>,
    offsets: Vec<u64>,
}

impl Layouts {
    /// `None` if a struct doesn't fit in the address space, or has a type parameter in it.
    pub fn new(body: &Body, target: &Target) -> Option<Layouts> {
        let pointer_bytes = match target.arch {
            Arch::Aarch64 | Arch::X86_64 => 8,
        };
        let sizes = Sizes { pointer_bytes };
        let (mut by_instance, mut structs, mut offsets) = (HashMap::new(), Vec::new(), Vec::new());
        for (i, s) in body.structs.iter().enumerate() {
            structs.push(index(offsets.len()));
            // Those of the structs it holds are known: they come first.
            let of = |ty| Layout::of(&body.types, ty, &sizes, &mut |of| by_instance.get(&of).map(|&(l, _)| l)).filter(fits);
            let fields = body.ty_list(s.fields)?.iter().map(|&f| of(f)).collect::<Option<Vec<_>>>()?;
            let layout = Layout::fields(fields, |at| offsets.push(at))?;
            by_instance.insert(s.of, (layout, index(i)));
        }
        let types = body.types.made().iter().enumerate().map(|(i, t)| {
            let ty = Ty::made(i);
            let layout = Layout::of(&body.types, ty, &sizes, &mut |of| by_instance.get(&of).map(|&(l, _)| l)).filter(fits);
            let of = if let TypeKind::Struct(of) = t.kind { by_instance.get(&of).map(|&(_, i)| i) } else { None };
            (layout, of)
        });
        let types = types.collect();
        Some(Layouts { sizes, types, structs, offsets })
    }

    /// A type's size and alignment. `None` for one with no size, or that doesn't fit in the address space.
    pub fn of(&self, body: &Body, ty: Ty) -> Option<Layout> {
        match ty.made_index() {
            Some(i) => self.types.get(i)?.0,
            None => Layout::of(&body.types, ty, &self.sizes, &mut |_| None),
        }
    }

    /// How far a struct's field is from its start.
    pub fn field(&self, _body: &Body, of: Ty, field: u32) -> Option<u64> {
        let start = *self.structs.get(self.struct_of(of)?)?;
        self.offsets.get(start.checked_add(field)? as usize).copied()
    }

    /// As [`Body::fields`].
    pub(super) fn fields<'b>(&self, body: &'b Body, of: Ty) -> Option<&'b [Ty]> {
        body.ty_list(body.structs.get(self.struct_of(of)?)?.fields)
    }

    fn struct_of(&self, ty: Ty) -> Option<usize> {
        self.types.get(ty.made_index()?)?.1.map(|i| i as usize)
    }
}

fn fits(l: &Layout) -> bool {
    i64::try_from(l.size).is_ok()
}
