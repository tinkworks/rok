//! MIR: a function between the type checker (#5) and what runs it, a back end (#6) or the interpreter
//! (#16, #31). docs/mir.md has the rules, the text form and how a back end walks it.
//!
//! A [`Body`] is flat arrays. Its operations are in the order they happen, with `if` and `loop` as nested
//! regions between an opening operation and its [`Op::End`]. A **value** is what one operation gives; it fits
//! in registers and is used exactly once, in the region it was made in. Everything else is in a **local**.

mod builder;
mod fill;
mod interp;
mod layout;
mod memory;
mod number;
mod parse;
mod persist;
mod print;
#[cfg(test)]
mod sample;
mod seen;
#[cfg(test)]
mod tests;
mod validate;

use std::fmt;

pub use crate::check::{Args, Instance};
use crate::check::{ScalarKind, Space, Ty, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::NodeId;

pub use builder::{Arg, Builder, Defs, Label, Proj};
pub use fill::{Bounds, Endless, Filled, Instances, Key, Made, Site, Unfit, fill};
pub use interp::{CallSite, Code, Debugged, Limits, MAX_CALLS, Run, Stop, Why, run, run_within};
pub use layout::Layouts;
pub use parse::{ParseError, Program, parse};
pub use persist::{decode, encode};
pub use print::print;
pub use validate::{Invalid, validate, validate_calls};

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident)*) => {
        $($(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        })*
    };
}
ids! {
    /// An operation of [`Body::insts`]; also the value it gives.
    InstId
    /// A local of [`Body::locals`]. The parameters come first, then the others in the order they begin.
    LocalId
    /// A place of [`Body::places`].
    PlaceId
    /// A constant of [`Body::consts`].
    ConstId
    /// A function that is called, of [`Body::callees`].
    CalleeId
    /// The first of an operation's operands in [`Body::args`]. What is called or made says how many there are.
    ArgsId
}

/// What an operand is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Use {
    /// The value of an operation, which this uses up.
    Value(InstId),
    /// What a local holds when the operation runs.
    Copy(LocalId),
    /// The same, after which the local holds nothing.
    Move(LocalId),
    Const(ConstId),
}

/// A [`Use`] in four bytes: two bits say which, thirty are the index.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Operand(u32);

const INDEX_BITS: u32 = 30;

impl Operand {
    /// # Panics
    /// If the index is 2^30 or more. No definition is that long.
    pub fn new(of: Use) -> Operand {
        let (tag, i) = match of {
            Use::Value(InstId(i)) => (0, i),
            Use::Copy(LocalId(i)) => (1, i),
            Use::Move(LocalId(i)) => (2, i),
            Use::Const(ConstId(i)) => (3, i),
        };
        assert!(i >> INDEX_BITS == 0, "a definition has fewer than 2^30 of anything");
        Operand(tag << INDEX_BITS | i)
    }

    pub fn get(self) -> Use {
        let i = self.0 & ((1 << INDEX_BITS) - 1);
        match self.0 >> INDEX_BITS {
            0 => Use::Value(InstId(i)),
            1 => Use::Copy(LocalId(i)),
            2 => Use::Move(LocalId(i)),
            _ => Use::Const(ConstId(i)),
        }
    }
}

impl fmt::Debug for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

/// An enum whose variants are listed, each with its name in the text form.
macro_rules! named {
    ($($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident = $text:literal,)* })*) => {
        $($(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum $name {
            $($(#[$vdoc])* $variant,)*
        }

        impl $name {
            pub const ALL: &[$name] = &[$($name::$variant,)*];

            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)*
                }
            }
        })*
    };
}
named! {
    /// What happens when a result doesn't fit its type. Neither is ever undefined.
    Overflow {
        /// The program stops there, in the interpreter and in dev builds. A release build may wrap, as
        /// [`BinOp::in_release`] says (docs/mir.md).
        Stops = "checked",
        /// The bits that fit are kept.
        Wraps = "wrapping",
    }
    /// The last three can't overflow, and always say [`Overflow::Wraps`].
    BinOp {
        Add = "add",
        Sub = "sub",
        Mul = "mul",
        /// Towards zero. Dividing by zero stops the program in either form: no bits would be right.
        Div = "div",
        /// With the sign of the left operand. By zero as [`BinOp::Div`].
        Rem = "rem",
        /// The amount may be of any integer type. One that isn't in `0..bits` overflows, and wraps to its
        /// remainder by the number of bits.
        Shl = "shl",
        /// Keeps the sign of a signed number.
        Shr = "shr",
        And = "and",
        Or = "or",
        Xor = "xor",
    }
    /// What a conversion does with a number that doesn't fit.
    Fit {
        /// The program stops there.
        Stops = "checked",
        /// The bits that fit are kept.
        Wraps = "wrapping",
        /// It becomes the nearest number that fits.
        Clamps = "clamping",
    }
    CmpOp {
        Eq = "eq",
        Ne = "ne",
        Lt = "lt",
        Le = "le",
        Gt = "gt",
        Ge = "ge",
    }
    /// A function of the runtime.
    Builtin {
        /// A string and a newline.
        Print = "print",
        /// An `i64` in decimal and a newline.
        PrintI64 = "print_i64",
        /// A new slice of this many elements, all bytes zero. A length that is negative, or whose elements
        /// don't fit in the address space, stops the program.
        AllocArray = "alloc_array",
        /// Shows an `i64`, a `u64`, a `bool` or a string on the error output, with its place (docs/codegen.md). In dev builds only.
        Debug = "debug",
    }
}

impl BinOp {
    pub fn can_overflow(self) -> bool {
        !matches!(self, BinOp::And | BinOp::Or | BinOp::Xor)
    }

    /// What the back end of a release build makes of the operation with `overflow`. Overflow is checked in dev builds
    /// only, but `div` and `rem` stay checked: the smallest number divided by -1 stops in every build, as dividing by
    /// zero does (the owner's decision, docs/design.md). `neg` may always wrap.
    pub fn in_release(self, overflow: Overflow) -> Overflow {
        if matches!(self, BinOp::Div | BinOp::Rem) { overflow } else { Overflow::Wraps }
    }

    pub fn is_shift(self) -> bool {
        matches!(self, BinOp::Shl | BinOp::Shr)
    }
}

impl Builtin {
    /// How many operands it takes.
    pub fn arity(self) -> usize {
        1
    }
}

/// An operation. What it reads, it reads before it writes anything, its operands in the order given here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// The local's storage begins. It holds nothing yet.
    Live(LocalId),
    /// It ends. Leaving a region by `break`, `continue`, `return` or `exit` ends what began in it without this.
    Dead(LocalId),
    /// The whole of a local, of any type.
    Set {
        to: LocalId,
        value: Operand,
    },
    /// The value in a place, copied.
    Load {
        ty: Ty,
        from: PlaceId,
    },
    /// Into a part of a local, or through a reference.
    Store {
        to: PlaceId,
        value: Operand,
    },
    /// From place to place, for a type that can be a field: mostly one that is no value, or a type parameter. What is
    /// given for that may be a value.
    Copy {
        to: PlaceId,
        from: PlaceId,
    },
    /// A struct of its fields, or an array of its elements, in order.
    Make {
        to: LocalId,
        parts: ArgsId,
    },
    /// An array of the same element.
    Fill {
        to: LocalId,
        value: Operand,
    },
    /// A reference to a place. `ty` says whether it is a `&mut`.
    Ref {
        ty: Ty,
        place: PlaceId,
    },
    /// A reference as one that allows less: `&mut T` as `&T`, or to an array as to a slice.
    Coerce {
        ty: Ty,
        value: Operand,
    },
    /// The length of a slice or a string, a `u64`.
    Len {
        of: Operand,
    },
    /// Stops the program unless `index`, read as an unsigned number, is below `len`. Its value is the index as
    /// a `u64`, for a [`Step::Index`].
    Bounds {
        index: Operand,
        len: Operand,
    },
    /// On two of `ty`, but for a shift's amount.
    Binary {
        op: BinOp,
        overflow: Overflow,
        ty: Ty,
        left: Operand,
        right: Operand,
    },
    /// Of two of `ty`, to a `bool`.
    Compare {
        op: CmpOp,
        ty: Ty,
        left: Operand,
        right: Operand,
    },
    Neg {
        overflow: Overflow,
        ty: Ty,
        of: Operand,
    },
    /// Every bit of an integer, or a `bool`.
    Not {
        ty: Ty,
        of: Operand,
    },
    /// An integer as one of another type.
    Convert {
        fit: Fit,
        ty: Ty,
        of: Operand,
    },
    /// Calls a function that returns nothing or a value. If it has exits, an [`Op::OnExit`] for each follows.
    Call {
        callee: CalleeId,
        args: ArgsId,
    },
    /// Calls one whose result can be a field: mostly no value, as for [`Op::Copy`]. It is written when the function returns.
    CallInto {
        callee: CalleeId,
        args: ArgsId,
        to: LocalId,
    },
    /// `ty` is what it gives, or [`Ty::UNIT`].
    CallBuiltin {
        which: Builtin,
        ty: Ty,
        args: ArgsId,
    },
    /// Uses up a value for nothing.
    Discard {
        value: Operand,
    },

    /// Opens a region that runs if `cond`, and up to its `Else`, if `other` is one and not its `End`.
    If {
        cond: Operand,
        other: InstId,
        end: InstId,
    },
    /// Ends the region of the `If` at `of` and opens the other one.
    Else {
        of: InstId,
    },
    /// Opens a region that runs until something leaves it.
    Loop {
        end: InstId,
    },
    /// Opens the region that runs if the call before it leaves by this exit. Its end is never reached. Where the
    /// exit carries a value, `to` begins here, as by [`Op::Live`], and holds it.
    OnExit {
        exit: u16,
        end: InstId,
        to: Option<LocalId>,
    },
    /// Closes the region opened at `of`. In a loop, goes back to its start.
    End {
        of: InstId,
    },

    /// Leaves the loop opened at `of`, which may be any around it. Ends the region it is in, as do the rest.
    Break {
        of: InstId,
    },
    /// Goes back to the start of a loop.
    Continue {
        of: InstId,
    },
    Return {
        value: Option<Operand>,
    },
    /// Leaves the call by another way than returning: a closure's `break`, or its `return` from the function
    /// around it, or a failure. `value` is what the exit carries, if it has a type.
    Exit {
        exit: u16,
        value: Option<Operand>,
    },

    /// Leaves the loop if not `cond`, and goes on if so. The one jump that doesn't end its region.
    BreakUnless {
        cond: Operand,
        of: InstId,
    },
}

/// An operation and where it comes from: a node of the definition's own tree, never an offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Inst {
    pub op: Op,
    pub node: NodeId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Local {
    pub ty: Ty,
    /// What declares it, for the debugger.
    pub node: NodeId,
    /// A [`Op::Ref`] takes its address, so it must be in memory.
    pub addressed: bool,
    /// Something is called between its beginning and its end, so a register that a call may lose can't keep it.
    pub crosses_call: bool,
}

/// A place: a local, and the way from it to a part or to what it refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub local: LocalId,
    pub steps: List,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// To what a reference refers to.
    Deref,
    Field(u32),
    /// To an element of an array or slice. The index is a `u64` that is known to be in bounds, because it is a
    /// [`Op::Bounds`]' or because the compiler proved it.
    Index(Operand),
}

/// A constant. Of a vector, every lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Const {
    pub ty: Ty,
    /// The bits, those above the type's zero; for a string, its place in [`Body::strings`].
    pub bits: u64,
}

/// What a call calls. A function that is only known when the program runs will be another case here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Called {
    Fn(Instance),
}

/// A struct that is used: what its layout is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Struct {
    pub of: Instance,
    /// In [`Body::tys`].
    pub fields: List,
}

/// A function that is called, as its users see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Callee {
    pub of: Called,
    /// In [`Body::tys`].
    pub params: List,
    pub ret: Ty,
    /// In [`Body::tys`]: what each way to leave but returning carries, [`Ty::UNIT`] for nothing. Exit 1 is the first.
    pub exits: List,
}

impl Callee {
    /// The definition that is called, if that alone says what runs: `None` for one that is given types, which a back end
    /// has no code for yet, and later for what is only known when the program runs.
    pub fn def(&self) -> Option<DefId> {
        let Called::Fn(of) = self.of;
        of.args.is_none().then_some(of.def)
    }
}

/// A part of one of the arrays. An empty one starts at 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct List {
    pub start: u32,
    pub len: u32,
}

/// The `len` of them from `start` on, if they are all there.
fn part<T>(all: &[T], start: u32, len: usize) -> Option<&[T]> {
    all.get(start as usize..)?.get(..len)
}

/// A function. It says everything a reader needs: the layout of the structs it uses follows from
/// [`Body::structs`] and the target, and what it calls is in [`Body::callees`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    pub types: Types,
    pub structs: Vec<Struct>,
    pub callees: Vec<Callee>,
    pub tys: Vec<Ty>,
    /// How many type parameters the function has. If any, [`fill`] makes what can run from it.
    pub type_params: u32,
    /// How many of the locals are parameters.
    pub params: u32,
    pub ret: Ty,
    /// As [`Callee::exits`].
    pub exits: List,
    pub locals: Vec<Local>,
    pub insts: Vec<Inst>,
    pub places: Vec<Place>,
    pub steps: Vec<Step>,
    pub args: Vec<Operand>,
    pub consts: Vec<Const>,
    pub strings: Vec<Box<str>>,
}

/// What a place is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceInfo {
    pub ty: Ty,
    pub space: Space,
    /// It can be written to: no `&` is on the way.
    pub mutable: bool,
    /// It is reached through a reference, so it is not in the local.
    pub indirect: bool,
}

/// Whether a type's values fit in registers: a scalar, a vector, a reference or a string.
pub fn is_value(types: &Types, ty: Ty) -> bool {
    matches!(types.kind(ty), TypeKind::Scalar(_) | TypeKind::Str | TypeKind::Ref { .. })
}

/// Whether it is a type that a field, an element, or a type parameter can have.
fn is_storable(types: &Types, ty: Ty) -> bool {
    types.has(ty) && matches!(types.kind(ty), TypeKind::Scalar(_) | TypeKind::Struct(_) | TypeKind::Array { .. } | TypeKind::Param(_))
}

/// Whether it is an integer, or a vector of them.
fn is_int(types: &Types, ty: Ty) -> bool {
    matches!(types.kind(ty), TypeKind::Scalar(s) if s.kind != ScalarKind::Bool)
}

/// Whether a reference to it has two words: an address and a length.
fn is_slice(types: &Types, ty: Ty) -> bool {
    matches!(types.kind(ty), TypeKind::Slice { .. })
}

/// Each lookup is `None` for an index that isn't in its table, which no valid body has.
impl Body {
    pub fn op(&self, id: InstId) -> Option<Op> {
        self.insts.get(id.index()).map(|i| i.op)
    }

    pub fn local_ty(&self, id: LocalId) -> Option<Ty> {
        self.locals.get(id.index()).map(|l| l.ty)
    }

    /// The type of the value an operation gives; `None` if it gives none.
    pub fn value_ty(&self, id: InstId) -> Option<Ty> {
        match self.op(id)? {
            Op::Load { ty, .. }
            | Op::Ref { ty, .. }
            | Op::Coerce { ty, .. }
            | Op::Binary { ty, .. }
            | Op::Neg { ty, .. }
            | Op::Not { ty, .. }
            | Op::Convert { ty, .. } => Some(ty),
            Op::Len { .. } | Op::Bounds { .. } => Some(Ty::U64),
            Op::Compare { .. } => Some(Ty::BOOL),
            Op::Call { callee, .. } => self.callees.get(callee.index()).map(|c| c.ret).filter(|&t| t != Ty::UNIT),
            Op::CallBuiltin { ty, .. } => Some(ty).filter(|&t| t != Ty::UNIT),
            _ => None,
        }
    }

    pub fn operand_ty(&self, operand: Operand) -> Option<Ty> {
        match operand.get() {
            Use::Value(id) => self.value_ty(id),
            Use::Copy(l) | Use::Move(l) => self.local_ty(l),
            Use::Const(c) => self.consts.get(c.index()).map(|c| c.ty),
        }
    }

    pub fn steps(&self, place: Place) -> Option<&[Step]> {
        part(&self.steps, place.steps.start, place.steps.len as usize)
    }

    pub fn args(&self, first: ArgsId, len: usize) -> Option<&[Operand]> {
        part(&self.args, first.0, len)
    }

    pub fn ty_list(&self, list: List) -> Option<&[Ty]> {
        part(&self.tys, list.start, list.len as usize)
    }

    /// The struct that a type is. Ask by type and not by definition: two instances of one have two entries.
    pub fn struct_of(&self, ty: Ty) -> Option<&Struct> {
        let TypeKind::Struct(of) = self.types.kind(ty) else { return None };
        self.structs.iter().find(|s| s.of == of)
    }

    /// The types of a struct's fields.
    pub fn fields(&self, ty: Ty) -> Option<&[Ty]> {
        self.ty_list(self.struct_of(ty)?.fields)
    }

    /// What an exit carries, [`Ty::UNIT`] for nothing; `None` if there is no such exit.
    pub fn exit_ty(&self, exits: List, exit: u16) -> Option<Ty> {
        self.ty_list(exits)?.get(usize::from(exit).checked_sub(1)?).copied()
    }

    /// Where one step from a place leads. `fields` gives a struct's.
    fn step<'b>(&'b self, from: PlaceInfo, step: Step, fields: impl Fn(Ty) -> Option<&'b [Ty]>) -> Option<PlaceInfo> {
        match (step, self.types.kind(from.ty)) {
            (Step::Deref, TypeKind::Ref { space, mutable, to }) => {
                Some(PlaceInfo { ty: to, space, mutable: mutable && from.mutable, indirect: true })
            }
            (Step::Field(i), TypeKind::Struct(_)) => Some(PlaceInfo { ty: *fields(from.ty)?.get(i as usize)?, ..from }),
            (Step::Index(_), TypeKind::Array { elem, .. } | TypeKind::Slice { elem }) => Some(PlaceInfo { ty: elem, ..from }),
            _ => None,
        }
    }

    pub fn place(&self, id: PlaceId) -> Option<PlaceInfo> {
        let place = *self.places.get(id.index())?;
        let start = self.start(place.local)?;
        self.steps(place)?.iter().try_fold(start, |at, &s| self.step(at, s, |ty| self.fields(ty)))
    }

    /// A local as a place.
    fn start(&self, local: LocalId) -> Option<PlaceInfo> {
        Some(PlaceInfo { ty: self.local_ty(local)?, space: Space::Host, mutable: true, indirect: false })
    }

    /// The bytes it takes, on the heap and off it.
    pub fn bytes(&self) -> usize {
        fn of<T>(v: &Vec<T>) -> usize {
            v.capacity() * size_of::<T>()
        }
        size_of::<Body>()
            + size_of_val(self.types.made())
            + self.types.arg_lists().iter().map(|a| size_of_val(a) + size_of_val(&**a)).sum::<usize>()
            + of(&self.structs)
            + of(&self.callees)
            + of(&self.tys)
            + of(&self.locals)
            + of(&self.insts)
            + of(&self.places)
            + of(&self.steps)
            + of(&self.args)
            + of(&self.consts)
            + of(&self.strings)
            + self.strings.iter().map(|s| s.len()).sum::<usize>()
    }
}

/// The most type parameters a function has, and so the most types that a definition is given.
const MAX_TYPE_PARAMS: usize = 256;

/// What an instance is given nests at most this deep, and names at most this many types in all (docs/generics.md): what
/// needs more would mostly need more for ever.
const MAX_GIVEN_DEPTH: u32 = 32;
const MAX_GIVEN_NAMES: u32 = 256;

/// How deep any type nests at most, as deep as the parser lets anyone write one, so that a reader may recurse. How many
/// types one names is then limited too: only what a struct is given is more than one.
const MAX_TYPE_DEPTH: u32 = 256;

/// How deep a type nests, counting the arrays, references and structs, and how many types it names, itself included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Extent {
    depth: u32,
    names: u32,
}

impl Extent {
    /// Of a type that is made of no other.
    const LEAF: Extent = Extent { depth: 0, names: 1 };

    /// Of a type made of these.
    fn around(self) -> Extent {
        Extent { depth: self.depth.saturating_add(1), names: self.names.saturating_add(1) }
    }

    /// Of types beside each other.
    fn beside(self, other: Extent) -> Extent {
        Extent { depth: self.depth.max(other.depth), names: self.names.saturating_add(other.names) }
    }

    fn can_be_given(self) -> bool {
        self.depth <= MAX_GIVEN_DEPTH && self.names <= MAX_GIVEN_NAMES
    }
}

/// Whether what a definition is given still has a type parameter in it; `None` if it nests too deep or names too many
/// types. It stops there, so it takes no longer for a type that is made of itself many times.
fn can_be_given(types: &Types, given: &[Ty]) -> Option<bool> {
    fn look(types: &Types, ty: Ty, above: u32, names: &mut u32) -> Option<bool> {
        *names += 1;
        if *names > MAX_GIVEN_NAMES {
            return None;
        }
        let kind = types.kind(ty);
        if above == MAX_GIVEN_DEPTH
            && match kind {
                TypeKind::Struct(of) => !of.args.is_none(),
                kind => matches!(kind, TypeKind::Array { .. } | TypeKind::Slice { .. } | TypeKind::Ref { .. }),
            }
        {
            return None;
        }
        match kind {
            TypeKind::Array { elem: to, .. } | TypeKind::Slice { elem: to } | TypeKind::Ref { to, .. } => look(types, to, above + 1, names),
            TypeKind::Struct(of) => all(types, types.args(of.args), above + 1, names),
            kind => Some(matches!(kind, TypeKind::Param(_))),
        }
    }
    fn all(types: &Types, given: &[Ty], above: u32, names: &mut u32) -> Option<bool> {
        given.iter().try_fold(false, |open, &ty| Some(open | look(types, ty, above, names)?))
    }
    all(types, given, 0, &mut 0)
}

/// The extent of a type, from those of the types that the table made before it. `None` if it is made of any other.
fn extent(types: &Types, before: &[Extent], kind: TypeKind) -> Option<Extent> {
    let of = |ty: Ty| ty.made_index().map_or(Some(Extent::LEAF), |i| before.get(i).copied());
    Some(match kind {
        TypeKind::Array { elem: to, .. } | TypeKind::Slice { elem: to } | TypeKind::Ref { to, .. } => of(to)?.around(),
        TypeKind::Struct(given) if !given.args.is_none() => {
            types.args(given.args).iter().try_fold(Extent::default(), |all, &ty| Some(all.beside(of(ty)?)))?.around()
        }
        _ => Extent::LEAF,
    })
}

/// An index as it is stored.
fn index(i: usize) -> u32 {
    u32::try_from(i).expect("a definition has fewer than 2^32 of anything")
}
