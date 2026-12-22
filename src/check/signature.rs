//! What a definition's users see of it: the types of a function's parameters and result, or of a struct's
//! fields. Also how a written type becomes a [`Ty`], in signatures and bodies alike.

use super::ast::{Ast, NO_NAME, is_type};
use super::code::{Code, Diagnostic, Place};
use super::types::{BUILTIN_TYPES, Space, Ty, TypeKind, Types, builtin_type};
use super::{Env, literal};
use crate::query::{DefId, Namespace};
use crate::syntax::{Kind, NodeId};

/// A definition as its users see it. It holds no name of a parameter and nothing of a body, so an edit of
/// those changes no signature; its nodes are the header's, whose ids a body can't move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sig {
    pub types: Types,
    pub kind: SigKind,
    /// Something in it is wrong or missing: the definition's own check says what, and the bodies that use it
    /// aren't compiled either. That a struct contains itself can't be seen here.
    pub broken: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigKind {
    /// The definition is gone.
    Gone,
    Fn {
        params: Box<[Param]>,
        ret: Ty,
    },
    Struct {
        fields: Box<[Field]>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Param {
    pub ty: Ty,
    pub node: NodeId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: Box<str>,
    pub ty: Ty,
    pub node: NodeId,
}

impl Sig {
    pub(crate) fn gone() -> Sig {
        Sig { types: Types::default(), kind: SigKind::Gone, broken: true }
    }

    pub fn fields(&self) -> &[Field] {
        if let SigKind::Struct { fields } = &self.kind { fields } else { &[] }
    }
}

/// Reads types as they are written.
pub(super) struct Reader<'r, 'a> {
    pub(super) ast: Ast<'a>,
    pub(super) types: &'r mut Types,
    /// The struct a name means. Whoever answers `None` says so to the user.
    pub(super) named: &'r mut dyn FnMut(NodeId, &'a str) -> Option<DefId>,
    pub(super) wrong: &'r mut Vec<Diagnostic>,
}

impl Reader<'_, '_> {
    fn error(&mut self, code: Code, node: NodeId, message: &str) -> Ty {
        self.wrong.push(Diagnostic::new(code, Place::whole(node), message.into()));
        Ty::ERROR
    }

    /// The type a node writes. It nests as deep as the parser lets it.
    fn read(&mut self, node: NodeId) -> Ty {
        let kids = self.ast.kids(node);
        let first = kids.get(0).filter(|&n| is_type(self.ast.kind(n)));
        match self.ast.kind(node) {
            Kind::NameType => {
                let Some(name) = self.ast.name(node) else { return Ty::ERROR };
                builtin_type(name)
                    .or_else(|| (self.named)(node, name).map(|def| self.types.intern(TypeKind::Struct(def))))
                    .unwrap_or(Ty::ERROR)
            }
            Kind::ArrayType => {
                let elem = first.map_or(Ty::ERROR, |n| self.element(n));
                match kids.get(1).map(|n| (n, literal::length(self.ast, n))) {
                    Some((_, Some(len))) => self.types.intern(TypeKind::Array { elem, len }),
                    Some((n, None)) => self.error(Code::ArrayLength, n, literal::LENGTH),
                    None => Ty::ERROR,
                }
            }
            Kind::SliceType => {
                let elem = first.map_or(Ty::ERROR, |n| self.element(n));
                self.types.intern(TypeKind::Slice { elem })
            }
            Kind::RefType => {
                let Some(n) = first else { return Ty::ERROR };
                let to = self.read(n);
                let start = self.ast.first_token(node);
                if self.ast.token(start) == Kind::AmpAmp || matches!(self.types.kind(to), TypeKind::Ref { .. }) {
                    return if to == Ty::ERROR {
                        to
                    } else {
                        self.error(Code::TypeNotHere, node, "a reference can't point to a reference")
                    };
                }
                let mutable = self.ast.token(start + 1) == Kind::MutKw;
                self.types.intern(TypeKind::Ref { space: Space::Host, mutable, to })
            }
            _ => Ty::ERROR,
        }
    }

    /// The type of a variable, a parameter or a result: anything with a size.
    pub(super) fn sized(&mut self, node: NodeId) -> Ty {
        let ty = self.read(node);
        if matches!(self.types.kind(ty), TypeKind::Slice { .. }) {
            return self.error(Code::TypeNotHere, node, "a slice has no size of its own: put `&` or `&mut` before it");
        }
        ty
    }

    /// The type of a field or an element: a value, since a reference can't be stored.
    fn element(&mut self, node: NodeId) -> Ty {
        let ty = self.read(node);
        if matches!(self.types.kind(ty), TypeKind::Slice { .. }) {
            return self.error(Code::TypeNotHere, node, "a slice has no size of its own: use an array, `[T; n]`");
        }
        if self.types.kind(ty).storable() {
            ty
        } else {
            self.error(Code::TypeNotHere, node, "a reference can't be stored in a struct, an array or a slice")
        }
    }
}

/// Words for types that Rust has and rok doesn't yet, so that `i32` isn't answered with "did you mean".
fn not_yet(name: &str) -> bool {
    matches!(
        name,
        "i8" | "i16"
            | "i32"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "char"
            | "str"
            | "String"
            | "Vec"
    )
}

pub(super) fn unknown_type(node: NodeId, name: &str) -> Diagnostic {
    let at = Place::name(node);
    if not_yet(name) {
        let has = BUILTIN_TYPES.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ");
        return Diagnostic::new(Code::UnknownType, at, format!("there is no type `{name}` yet: the built-in types are {has}"));
    }
    if name == NO_NAME {
        return Diagnostic::new(Code::NoName, at, "`_` isn't a type: write the type, or leave it out if this is a `let`".into());
    }
    Diagnostic::new(Code::UnknownType, at, format!("unknown type `{name}`")).unknown(Namespace::Type, name, None)
}

/// A definition's signature, and what is wrong with it in `wrong`.
pub(crate) fn signature<'a>(ast: Ast<'a>, env: &mut impl Env<'a>, wrong: &mut Vec<Diagnostic>) -> Sig {
    let mut types = Types::default();
    let before = wrong.len();
    let mut unknown: Vec<(NodeId, &str)> = Vec::new();
    let mut named = |node, name: &'a str| {
        let def = if name == NO_NAME { None } else { env.lookup(Namespace::Type, name) };
        if def.is_none() && !unknown.iter().any(|u| u.1 == name) {
            unknown.push((node, name));
        }
        def
    };
    let mut reader = Reader { ast, types: &mut types, named: &mut named, wrong };
    // A part that isn't there was a syntax error.
    let mut whole = true;
    let is_fn = ast.item().is_some_and(|i| ast.kind(i) == Kind::Fn);
    let list = ast.part(if is_fn { Kind::ParamList } else { Kind::FieldList });
    let members = list.map_or(0, |l| ast.tree.children_rev(l).count());
    let mut type_of = |node: NodeId, field: bool| {
        let written = ast.kids(node).get(0).filter(|&n| is_type(ast.kind(n)));
        whole &= written.is_some();
        written.map_or(Ty::ERROR, |n| if field { reader.element(n) } else { reader.sized(n) })
    };
    let kind = if is_fn {
        let mut params = Vec::with_capacity(members);
        params.extend(ast.members(Kind::ParamList, Kind::Param).map(|node| Param { ty: type_of(node, false), node }));
        SigKind::Fn { params: params.into(), ret: ast.part(Kind::RetType).map_or(Ty::UNIT, |r| type_of(r, false)) }
    } else {
        let field = |node| Field { name: ast.name(node).unwrap_or_default().into(), ty: type_of(node, true), node };
        let mut fields = Vec::with_capacity(members);
        fields.extend(ast.members(Kind::FieldList, Kind::FieldDef).map(field));
        SigKind::Struct { fields: fields.into() }
    };
    wrong.extend(unknown.iter().map(|&(node, name)| unknown_type(node, name)));
    let mut broken = !whole || list.is_none() || wrong.len() > before || header_syntax(ast);
    if let SigKind::Struct { fields } = &kind {
        // Two of one name, which the struct's check reports: only the first can be given a value.
        let mut sorted: Vec<&str> = fields.iter().map(|f| &*f.name).collect();
        sorted.sort_unstable();
        broken = broken || sorted.windows(2).any(|w| w[0] == w[1]);
    }
    Sig { types, kind, broken }
}

/// Whether there is a syntax error before the body. One in a body changes no signature.
fn header_syntax(ast: Ast<'_>) -> bool {
    let errors = ast.tree.diagnostics();
    // What is missing before the body is missing at its `{`.
    !errors.is_empty() && ast.part(Kind::Block).is_none_or(|b| errors.iter().any(|d| d.span.start <= ast.span(Place::whole(b)).start))
}
