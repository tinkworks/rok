//! Where a body's types and fields lie in memory on a target. The MIR itself holds no size and no offset, so it is
//! the same for every target.

use super::{Body, index};
use crate::check::{Layout, Target as Sizes, Ty, TypeKind};
use crate::query::DefId;
use crate::target::{Arch, Target};

/// The layouts of the structs a body uses.
#[derive(Clone, Debug)]
pub struct Layouts {
    sizes: Sizes,
    /// Each with where its offsets start, in the order of [`Body::structs`].
    structs: Vec<(DefId, Layout, u32)>,
    offsets: Vec<u64>,
}

impl Layouts {
    /// `None` if a struct doesn't fit in the address space.
    pub fn new(body: &Body, target: &Target) -> Option<Layouts> {
        let pointer_bytes = match target.arch {
            Arch::Aarch64 | Arch::X86_64 => 8,
        };
        let mut all = Layouts { sizes: Sizes { pointer_bytes }, structs: Vec::new(), offsets: Vec::new() };
        for s in &body.structs {
            let start = index(all.offsets.len());
            // Those of the structs it holds are known: they come first.
            let fields = body.ty_list(s.fields)?.iter().map(|&f| all.of(body, f)).collect::<Option<Vec<_>>>()?;
            let layout = Layout::fields(fields, |at| all.offsets.push(at))?;
            all.structs.push((s.of.def, layout, start));
        }
        Some(all)
    }

    /// A type's size and alignment. `None` for one with no size, or that doesn't fit in the address space.
    pub fn of(&self, body: &Body, ty: Ty) -> Option<Layout> {
        Layout::of(&body.types, ty, &self.sizes, &mut |def| self.structs.iter().find(|s| s.0 == def).map(|s| s.1))
            .filter(|l| i64::try_from(l.size).is_ok())
    }

    /// How far a struct's field is from its start.
    pub fn field(&self, body: &Body, of: Ty, field: u32) -> Option<u64> {
        let TypeKind::Struct(def) = body.types.kind(of) else { return None };
        let start = self.structs.iter().find(|s| s.0 == def)?.2;
        self.offsets.get(start.checked_add(field)? as usize).copied()
    }
}
