//! A checked body: what borrow checking and the MIR are made from. See docs/types.md.

use std::num::NonZeroU32;

use super::code::Diagnostic;
use super::types::{Ty, Types, index};
use crate::query::DefId;
use crate::syntax::NodeId;

/// An expression of a [`Body`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub(super) NonZeroU32);

impl ExprId {
    pub(super) fn new(i: usize) -> ExprId {
        ExprId(NonZeroU32::MIN.saturating_add(index(i)))
    }

    pub fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

/// A variable of a [`Body`]: its parameters come first, in order, then each `let`'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    /// The `Param` or `LetStmt` that made it. A `let _` makes one too, which nothing reads.
    pub node: NodeId,
    pub ty: Ty,
    pub mutable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expr {
    /// What it was written as, to show its place.
    pub node: NodeId,
    pub ty: Ty,
    pub kind: ExprKind,
}

/// Expressions in [`Body::list`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct List {
    pub(super) start: u32,
    pub(super) len: u32,
}

impl List {
    pub fn len(self) -> usize {
        self.len as usize
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

macro_rules! numbered {
    ($(#[$doc:meta])* $name:ident { $($variant:ident,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum $name {
            $($variant,)*
        }

        impl $name {
            pub(super) const ALL: &[$name] = &[$($name::$variant,)*];
        }
    };
}

numbered! {
    /// `And` and `Or` run their second operand only if the first doesn't decide. Both operands have one type,
    /// but for the shifts, whose second is any integer.
    BinOp {
        Add,
        Sub,
        Mul,
        Div,
        Rem,
        BitAnd,
        BitOr,
        BitXor,
        Shl,
        Shr,
        Eq,
        Ne,
        Lt,
        Le,
        Gt,
        Ge,
        And,
        Or,
    }
}

numbered! {
    UnOp {
        Neg,
        Not,
    }
}

numbered! {
    /// A function that the compiler knows. A call of `ToI64` or `ToU64` is a [`ExprKind::Convert`].
    /// `Len` is `x.len()`: its argument is a reference to a slice, whatever `x` is, and its result an `i64`.
    /// `Copy` is `x.copy()`: its argument is a `&T`, whether `x` is one or a `T`, and its result a `T`, which is a
    /// number, a `bool`, an array or a struct.
    /// `Debug` takes an `i64`, a `u64`, a `bool` or a string, and gives nothing.
    Builtin {
        Print,
        PrintI64,
        AllocArray,
        ToI64,
        ToU64,
        Len,
        Copy,
        Debug,
    }
}

numbered! {
    /// What a conversion does with a value that the other type doesn't have. One that can't lose any, and ones
    /// that wrap or clamp, will be others here (docs/types.md).
    Lossy {
        Stop,
    }
}

impl Builtin {
    pub fn name(self) -> &'static str {
        match self {
            Builtin::Print => "print",
            Builtin::PrintI64 => "print_i64",
            Builtin::AllocArray => "alloc_array",
            Builtin::ToI64 => "i64",
            Builtin::ToU64 => "u64",
            Builtin::Len => "len",
            Builtin::Copy => "copy",
            Builtin::Debug => "debug",
        }
    }

    /// Whether it is written after a `.`, so that its name alone means nothing.
    pub(super) fn is_method(self) -> bool {
        matches!(self, Builtin::Len | Builtin::Copy)
    }

    pub(super) fn named(name: &str) -> Option<Builtin> {
        Builtin::ALL.iter().copied().find(|b| b.name() == name && !b.is_method())
    }
}

/// What an expression does. Its parts run in the order they are written here, which is the order of the text,
/// left to right: `to` before `value`, a call's arguments and a struct literal's fields as they were given.
/// (`else` and the second operand of `And` and `Or` run or don't.) Everything the text leaves unsaid is said here: each step through a reference
/// is a `Deref`, each conversion of a reference a `Coerce`, and there are no parentheses.
///
/// `Local`, `Deref`, and a `Field` or `Index` of one of these are places; any other is a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExprKind {
    /// Wrong, and reported.
    Error,
    /// The number `value`, or minus it. It fits the expression's type.
    Int {
        value: u64,
        negative: bool,
    },
    Bool(bool),
    /// Of [`Body::string`].
    Str(u32),
    Local(LocalId),
    /// The `index`th field of a struct.
    Field {
        base: ExprId,
        index: u32,
    },
    /// Of an array or a slice, by an `i64` or a `u64`. The bounds are not checked here.
    Index {
        base: ExprId,
        index: ExprId,
    },
    Deref(ExprId),
    /// A reference to a place, or to a value that no variable holds. In `let r = &5;` it lives for as long as `r` is
    /// used, as in Rust; elsewhere, until the statement ends.
    Ref {
        mutable: bool,
        to: ExprId,
    },
    /// A reference as one that allows less: `&mut T` as `&T`, or to an array as to a slice.
    Coerce(ExprId),
    Unary {
        op: UnOp,
        of: ExprId,
    },
    Binary {
        op: BinOp,
        left: ExprId,
        right: ExprId,
    },
    Assign {
        to: ExprId,
        value: ExprId,
    },
    /// `to op= value`, `to` evaluated once.
    AssignOp {
        op: BinOp,
        to: ExprId,
        value: ExprId,
    },
    Call {
        def: DefId,
        args: List,
    },
    CallBuiltin {
        which: Builtin,
        args: List,
    },
    /// An integer as one of the expression's type.
    Convert {
        how: Lossy,
        of: ExprId,
    },
    /// Every field once, in the order written, of [`Body::inits`].
    Struct {
        inits: List,
    },
    Array {
        elems: List,
    },
    /// As many as the type says.
    Repeat {
        value: ExprId,
    },
    /// Its statements, and its value.
    Block {
        stmts: List,
        value: Option<ExprId>,
    },
    Let {
        local: LocalId,
        init: Option<ExprId>,
    },
    If {
        cond: ExprId,
        then: ExprId,
        other: Option<ExprId>,
    },
    While {
        cond: ExprId,
        body: ExprId,
    },
    /// `breaks` are the ones that leave it; without any it never ends.
    Loop {
        body: ExprId,
        breaks: List,
    },
    /// Leaves the innermost loop around it.
    Break(Option<ExprId>),
    Continue,
    Return(Option<ExprId>),
}

/// A field given a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Init {
    pub field: u32,
    pub value: ExprId,
}

/// A function's body: flat arrays, each expression after the ones it is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    pub types: Types,
    pub locals: Vec<Local>,
    /// How many of the locals are parameters.
    pub params: u32,
    pub(super) exprs: Vec<Expr>,
    pub(super) lists: Vec<ExprId>,
    pub(super) inits: Vec<Init>,
    pub(super) strings: Vec<Box<str>>,
    /// The function's block. Its value, if the end is reached, is what the function returns.
    pub root: ExprId,
}

impl Body {
    pub fn expr(&self, id: ExprId) -> Expr {
        self.exprs[id.index()]
    }

    /// Every expression, children before parents.
    pub fn exprs(&self) -> &[Expr] {
        &self.exprs
    }

    pub fn list(&self, list: List) -> &[ExprId] {
        &self.lists[list.start as usize..][..list.len()]
    }

    pub fn inits(&self, list: List) -> &[Init] {
        &self.inits[list.start as usize..][..list.len()]
    }

    /// What an expression is made of, in the order it runs. A loop's `breaks` are parts of its body.
    pub(crate) fn parts(&self, kind: ExprKind, mut part: impl FnMut(ExprId)) {
        match kind {
            ExprKind::Error
            | ExprKind::Int { .. }
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Local(_)
            | ExprKind::Continue
            | ExprKind::Break(None)
            | ExprKind::Return(None)
            | ExprKind::Let { init: None, .. } => {}
            ExprKind::Field { base: x, .. }
            | ExprKind::Deref(x)
            | ExprKind::Ref { to: x, .. }
            | ExprKind::Coerce(x)
            | ExprKind::Unary { of: x, .. }
            | ExprKind::Repeat { value: x }
            | ExprKind::Convert { of: x, .. }
            | ExprKind::Let { init: Some(x), .. }
            | ExprKind::Loop { body: x, .. }
            | ExprKind::Break(Some(x))
            | ExprKind::Return(Some(x)) => part(x),
            ExprKind::Index { base: a, index: b }
            | ExprKind::Binary { left: a, right: b, .. }
            | ExprKind::Assign { to: a, value: b }
            | ExprKind::AssignOp { to: a, value: b, .. }
            | ExprKind::While { cond: a, body: b } => [a, b].into_iter().for_each(part),
            ExprKind::Call { args, .. } | ExprKind::CallBuiltin { args, .. } | ExprKind::Array { elems: args } => {
                self.list(args).iter().copied().for_each(part);
            }
            ExprKind::Struct { inits } => self.inits(inits).iter().for_each(|i| part(i.value)),
            ExprKind::Block { stmts, value } => self.list(stmts).iter().copied().chain(value).for_each(part),
            ExprKind::If { cond, then, other } => [cond, then].into_iter().chain(other).for_each(part),
        }
    }

    /// The text of a string literal, its escapes read.
    pub fn string(&self, i: u32) -> &str {
        &self.strings[i as usize]
    }
}

/// What checking a definition says: everything that is wrong with it, and a function's typed body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    /// `None` for a struct, a definition that is gone, and a function with no body.
    pub(super) body: Option<Body>,
    /// In the order of their places.
    pub diagnostics: Vec<Diagnostic>,
    /// It must not be compiled: it has an error here, or a syntax error, which the file's parse reports (but not
    /// for one in a comment, which only the file has: whoever builds refuses a file with any syntax error), or
    /// something it uses has one that its users can see, which is reported there.
    pub broken: bool,
}

impl Checked {
    pub(crate) fn gone() -> Checked {
        Checked { body: None, diagnostics: Vec::new(), broken: true }
    }

    /// The body, for the stages that make code from it: none if anything is wrong. In this one every type is
    /// settled, there is no error, every value has a size, and the end isn't reached without the value that the
    /// function returns (`flaw.rs`).
    pub fn body(&self) -> Option<&Body> {
        self.body.as_ref().filter(|_| !self.broken)
    }

    /// The body with its errors, for tools: an expression that is wrong is [`ExprKind::Error`] or has
    /// the type [`Ty::ERROR`].
    pub fn body_with_errors(&self) -> Option<&Body> {
        self.body.as_ref()
    }
}
