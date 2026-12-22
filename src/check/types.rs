//! Types, interned per result, and how large a value of one is on a target. See docs/types.md.

use crate::query::DefId;

/// A type: an index into the [`Types`] of the result it came with. The first few are the same in all of
/// them, so a scalar means the same everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ty(pub(super) u32);

impl Ty {
    /// What is wrong was reported where it is: this fits everywhere, so that it is reported once.
    pub const ERROR: Ty = Ty(0);
    /// Of an expression that never gives a value, such as `return`. It fits everywhere.
    pub const NEVER: Ty = Ty(1);
    pub const UNIT: Ty = Ty(2);
    pub const BOOL: Ty = Ty(3);
    pub const I64: Ty = Ty(4);
    pub const U64: Ty = Ty(5);
    /// A string literal's: an address and a length. It has no name in the language yet.
    pub const STR: Ty = Ty(6);

    pub(super) fn is_int(self) -> bool {
        self == Ty::I64 || self == Ty::U64
    }
}

/// What a scalar's bits mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ScalarKind {
    Bool,
    Signed,
    Unsigned,
}

/// A scalar, or a vector of `lanes` of them. Data, so that `u8` or four `f32` will be other values here
/// and not other cases in every stage: read the size from `bits` and `lanes`, and assume none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Scalar {
    pub kind: ScalarKind,
    pub bits: u16,
    pub lanes: u16,
}

/// Which memory a reference points into. There is one until GPU kernels exist, and users don't write it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Space {
    #[default]
    Host,
}

/// Room for what a type will say beside its shape: that its values are `secret`, and who may log them
/// (docs/design.md, goals 17 and 18). It is part of a type's identity, and nothing sets it yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Marks(pub(super) u8);

/// A definition as it is used: with the types it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Instance {
    pub def: DefId,
    pub args: Args,
}

impl From<DefId> for Instance {
    fn from(def: DefId) -> Instance {
        Instance { def, args: Args::NONE }
    }
}

/// The types that a definition is given: a list of the [`Types`] it came with, which holds each list once. So two
/// instances of one table are the same exactly if they are equal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Args(pub(super) u32);

impl Args {
    pub const NONE: Args = Args(0);

    pub fn is_none(self) -> bool {
        self == Args::NONE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeKind {
    Error,
    Never,
    Unit,
    Scalar(Scalar),
    /// A string literal.
    Str,
    Struct(Instance),
    Array {
        elem: Ty,
        len: u64,
    },
    /// Only ever behind a reference: it has no size of its own.
    Slice {
        elem: Ty,
    },
    Ref {
        space: Space,
        mutable: bool,
        to: Ty,
    },
    /// A type parameter of the definition that the table belongs to, by position.
    Param(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeData {
    pub kind: TypeKind,
    pub marks: Marks,
}

const fn fixed(kind: TypeKind) -> TypeData {
    TypeData { kind, marks: Marks(0) }
}

const fn scalar(kind: ScalarKind, bits: u16) -> TypeData {
    fixed(TypeKind::Scalar(Scalar { kind, bits, lanes: 1 }))
}

/// In the order of the constants of [`Ty`].
const FIXED: &[TypeData] = &[
    fixed(TypeKind::Error),
    fixed(TypeKind::Never),
    fixed(TypeKind::Unit),
    scalar(ScalarKind::Bool, 1),
    scalar(ScalarKind::Signed, 64),
    scalar(ScalarKind::Unsigned, 64),
    fixed(TypeKind::Str),
];

/// The types of one result, each once, in the order they were first needed. That order follows from what
/// was checked and nothing else, so a type has the same index on every thread and in every run, and no
/// table is shared between threads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Types {
    /// Those after [`FIXED`].
    pub(super) more: Vec<TypeData>,
    /// What [`Args`] are: the list `i` is that of `Args(i + 1)`.
    /// None for no list, which is most tables: so these are no larger for it than a pointer.
    pub(super) args: Option<Box<ArgLists>>,
}

/// Never empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ArgLists(pub(super) Vec<Box<[Ty]>>);

impl TypeKind {
    /// Whether a value of this type can be a field or an element: it has a size, and holds no reference.
    /// So can an error, which was reported, and a type parameter, which is only given such a type.
    pub(super) fn storable(self) -> bool {
        matches!(self, TypeKind::Error | TypeKind::Scalar(_) | TypeKind::Struct(_) | TypeKind::Array { .. } | TypeKind::Param(_))
    }
}

impl Types {
    pub fn get(&self, ty: Ty) -> TypeData {
        let i = ty.0 as usize;
        FIXED.get(i).or_else(|| self.more.get(i - FIXED.len())).copied().unwrap_or(FIXED[0])
    }

    pub fn kind(&self, ty: Ty) -> TypeKind {
        self.get(ty).kind
    }

    /// The types that `args` are; none for a list that isn't in the table.
    pub fn args(&self, args: Args) -> &[Ty] {
        (args.0 as usize).checked_sub(1).and_then(|i| self.arg_lists().get(i)).map_or(&[], |a| a)
    }

    /// The type of this shape. One made of an error is that error, so none is reported twice.
    pub(super) fn intern(&mut self, kind: TypeKind) -> Ty {
        if let TypeKind::Array { elem: Ty::ERROR, .. } | TypeKind::Slice { elem: Ty::ERROR } | TypeKind::Ref { to: Ty::ERROR, .. } = kind {
            return Ty::ERROR;
        }
        if let TypeKind::Struct(of) = kind
            && self.args(of.args).contains(&Ty::ERROR)
        {
            return Ty::ERROR;
        }
        let data = fixed(kind);
        let i = self.more.iter().position(|t| *t == data).unwrap_or_else(|| {
            self.more.push(data);
            self.more.len() - 1
        });
        Ty(index(FIXED.len() + i))
    }

    /// The type here that is `ty` of another result.
    pub(super) fn import(&mut self, from: &Types, ty: Ty) -> Ty {
        if (ty.0 as usize) < FIXED.len() {
            return ty;
        }
        let kind = match from.kind(ty) {
            TypeKind::Array { elem, len } => TypeKind::Array { elem: self.import(from, elem), len },
            TypeKind::Slice { elem } => TypeKind::Slice { elem: self.import(from, elem) },
            TypeKind::Ref { space, mutable, to } => TypeKind::Ref { space, mutable, to: self.import(from, to) },
            TypeKind::Struct(of) if !of.args.is_none() => {
                let args: Vec<Ty> = from.args(of.args).iter().map(|&ty| self.import(from, ty)).collect();
                TypeKind::Struct(Instance { args: self.add_args(&args), ..of })
            }
            kind => kind,
        };
        self.intern(kind)
    }

    /// The type as it is written, `name` giving a struct's.
    pub fn show<'n>(&self, ty: Ty, name: &dyn Fn(DefId) -> &'n str) -> String {
        match self.kind(ty) {
            TypeKind::Error => "?".into(),
            TypeKind::Never => "!".into(),
            TypeKind::Unit => "()".into(),
            TypeKind::Scalar(s) => match s.kind {
                ScalarKind::Bool => "bool".into(),
                ScalarKind::Signed => format!("i{}", s.bits),
                ScalarKind::Unsigned => format!("u{}", s.bits),
            },
            TypeKind::Str => "a string literal".into(),
            TypeKind::Struct(of) if of.args.is_none() => name(of.def).into(),
            TypeKind::Struct(of) => {
                let args: Vec<String> = self.args(of.args).iter().map(|&ty| self.show(ty, name)).collect();
                format!("{}<{}>", name(of.def), args.join(", "))
            }
            TypeKind::Param(n) => format!("T{n}"),
            TypeKind::Array { elem, len } => format!("[{}; {len}]", self.show(elem, name)),
            TypeKind::Slice { elem } => format!("[{}]", self.show(elem, name)),
            TypeKind::Ref { mutable, to, .. } => format!("&{}{}", if mutable { "mut " } else { "" }, self.show(to, name)),
        }
    }
}

/// An index as it is stored. A definition is shorter than its file, whose offsets fit.
pub(super) fn index(i: usize) -> u32 {
    u32::try_from(i).expect("fewer than 2^32 of anything in one definition")
}

/// The built-in type with this name.
pub(super) fn builtin_type(name: &str) -> Option<Ty> {
    match name {
        "i64" => Some(Ty::I64),
        "u64" => Some(Ty::U64),
        "bool" => Some(Ty::BOOL),
        _ => None,
    }
}

pub(super) const BUILTIN_TYPES: &[&str] = &["i64", "u64", "bool"];

/// What a type's size depends on besides the type. The start of the one record of docs/design.md, which
/// #13 completes. Nothing in the front end asks for it, so its results are shared between targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub pointer_bytes: u64,
}

impl Target {
    pub const AARCH64_DARWIN: Target = Target { pointer_bytes: 8 };
}

/// How many bytes a value takes and what its address is a multiple of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Layout {
    pub size: u64,
    pub align: u64,
}

impl Layout {
    const EMPTY: Layout = Layout { size: 0, align: 1 };

    /// A type's layout on `target`; `of` gives a struct's, from [`Layout::fields`]. `None` for what has
    /// no size, such as a type parameter, or one that doesn't fit in 64 bits.
    pub fn of(types: &Types, ty: Ty, target: &Target, of: &mut dyn FnMut(Instance) -> Option<Layout>) -> Option<Layout> {
        let pointer = target.pointer_bytes;
        match types.kind(ty) {
            TypeKind::Error | TypeKind::Slice { .. } | TypeKind::Param(_) => None,
            TypeKind::Never | TypeKind::Unit => Some(Layout::EMPTY),
            TypeKind::Scalar(s) => {
                let lane = u64::from(s.bits).div_ceil(8).next_power_of_two();
                let size = lane.checked_mul(u64::from(s.lanes))?.checked_next_power_of_two()?;
                Some(Layout { size, align: size })
            }
            TypeKind::Str => Some(Layout { size: pointer.checked_mul(2)?, align: pointer }),
            TypeKind::Struct(instance) => of(instance),
            TypeKind::Array { elem, len } => {
                let elem = Layout::of(types, elem, target, of)?;
                Some(Layout { size: elem.size.checked_mul(len)?, align: elem.align })
            }
            TypeKind::Ref { to, .. } => {
                let words = if matches!(types.kind(to), TypeKind::Slice { .. }) { 2 } else { 1 };
                Some(Layout { size: pointer.checked_mul(words)?, align: pointer })
            }
        }
    }

    /// A struct of these fields in the order they are written: its layout, and calls `at` with each offset.
    pub fn fields(fields: impl IntoIterator<Item = Layout>, mut at: impl FnMut(u64)) -> Option<Layout> {
        let mut all = Layout::EMPTY;
        for f in fields {
            let start = all.size.checked_next_multiple_of(f.align)?;
            at(start);
            all = Layout { size: start.checked_add(f.size)?, align: all.align.max(f.align) };
        }
        Some(Layout { size: all.size.checked_next_multiple_of(all.align)?, align: all.align })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(types: &Types, ty: Ty) -> Option<(u64, u64)> {
        Layout::of(types, ty, &Target::AARCH64_DARWIN, &mut |_| None).map(|l| (l.size, l.align))
    }

    #[test]
    fn a_size_comes_from_the_type_and_the_target() {
        let mut t = Types::default();
        assert_eq!(
            [Ty::BOOL, Ty::I64, Ty::U64, Ty::UNIT, Ty::STR].map(|ty| layout(&t, ty).unwrap()),
            [(1, 1), (8, 8), (8, 8), (0, 1), (16, 8)]
        );
        let bools = t.intern(TypeKind::Array { elem: Ty::BOOL, len: 3 });
        let slice = t.intern(TypeKind::Slice { elem: Ty::I64 });
        let [thin, fat] = [bools, slice].map(|to| t.intern(TypeKind::Ref { space: Space::Host, mutable: false, to }));
        assert_eq!([bools, thin, fat].map(|ty| layout(&t, ty).unwrap()), [(3, 1), (8, 8), (16, 8)]);
        let small = Target { pointer_bytes: 4 };
        assert_eq!(Layout::of(&t, fat, &small, &mut |_| None), Some(Layout { size: 8, align: 4 }));
        assert_eq!(layout(&t, slice), None);
        let huge = t.intern(TypeKind::Array { elem: Ty::I64, len: u64::MAX });
        assert_eq!(layout(&t, huge), None);
        // Four 32-bit lanes: no new case anywhere.
        let v = t.intern(TypeKind::Scalar(Scalar { kind: ScalarKind::Signed, bits: 32, lanes: 4 }));
        assert_eq!(layout(&t, v), Some((16, 16)));
    }

    #[test]
    fn fields_are_aligned_in_order() {
        let [one, eight] = [1, 8].map(|n| Layout { size: n, align: n });
        let mut at = Vec::new();
        assert_eq!(Layout::fields([one, eight, one], |x| at.push(x)), Some(Layout { size: 24, align: 8 }));
        assert_eq!(at, [0, 8, 16]);
        assert_eq!(Layout::fields([], |_| ()), Some(Layout::EMPTY));
    }

    #[test]
    fn a_type_is_interned_once_and_its_marks_are_part_of_it() {
        let mut t = Types::default();
        let a = t.intern(TypeKind::Array { elem: Ty::I64, len: 3 });
        assert_eq!(t.intern(TypeKind::Array { elem: Ty::I64, len: 3 }), a);
        assert_ne!(t.intern(TypeKind::Array { elem: Ty::I64, len: 4 }), a);
        let plain = t.get(a);
        assert_ne!(TypeData { marks: Marks(1), ..plain }, plain);
        assert_eq!(t.intern(TypeKind::Slice { elem: Ty::ERROR }), Ty::ERROR);
        let mut other = Types::default();
        let r = t.intern(TypeKind::Ref { space: Space::Host, mutable: true, to: a });
        let there = other.import(&t, r);
        assert_eq!((other.show(there, &|_| ""), other.more.len()), ("&mut [i64; 3]".into(), 2));
    }
}
