//! How a type's values are kept, and how a function of rok takes and gives them. No other file knows the convention.

use cranelift_codegen::ir::types::{I8, I16, I32, I64};
use cranelift_codegen::ir::{AbiParam, Signature, Type};
use cranelift_codegen::isa::CallConv;

use super::Error;
use crate::check::{ScalarKind, Ty, TypeKind, Types};

/// How a type's values are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// In one register: a number, a `bool` as 0 or 1 in eight bits, or the address of what isn't a slice.
    One(Type),
    /// In two: an address and a length, for a slice or a string.
    Two,
    /// In memory: a struct or an array.
    Memory,
}

pub(super) fn shape(types: &Types, ty: Ty) -> Shape {
    match types.kind(ty) {
        TypeKind::Scalar(s) => Shape::One(scalar(s.kind, s.bits).unwrap_or(I64)),
        TypeKind::Ref { to, .. } if !matches!(types.kind(to), TypeKind::Slice { .. } | TypeKind::Str) => Shape::One(I64),
        TypeKind::Ref { .. } | TypeKind::Str => Shape::Two,
        _ => Shape::Memory,
    }
}

/// Cranelift's type for a scalar, if it has one.
pub(super) fn scalar(kind: ScalarKind, bits: u16) -> Option<Type> {
    match (kind, bits) {
        (ScalarKind::Bool, _) | (_, 8) => Some(I8),
        (_, 16) => Some(I16),
        (_, 32) => Some(I32),
        (_, 64) => Some(I64),
        _ => None,
    }
}

/// An error if the body has a type there is no code for.
pub(super) fn supported(types: &Types) -> Result<(), Error> {
    for t in types.made() {
        if let TypeKind::Scalar(s) = t.kind {
            if s.lanes != 1 {
                return Err(Error::Unsupported("vectors"));
            }
            if scalar(s.kind, s.bits).is_none() {
                return Err(Error::Unsupported("integers of this many bits"));
            }
        }
    }
    Ok(())
}

/// The words of a value of this shape, in registers.
pub(super) fn words(shape: Shape) -> &'static [Type] {
    match shape {
        Shape::One(I8) => &[I8],
        Shape::One(I16) => &[I16],
        Shape::One(I32) => &[I32],
        Shape::One(_) => &[I64],
        Shape::Two => &[I64, I64],
        Shape::Memory => &[],
    }
}

/// Where a function's result and exits go:
///
/// - a result in memory, or any result of a function with exits, is written where a hidden first argument points;
/// - then comes a hidden pointer for each exit that carries something, in order, where it is written;
/// - then the parameters: a value in its registers, and the address of a copy for one in memory, which the callee
///   may change;
/// - a function with exits returns which way it left in 32 bits, 0 for returning; any other gives its result in
///   registers.
#[derive(Clone, Debug, Default)]
pub(super) struct Abi {
    /// The result goes through the first argument.
    pub(super) result_by_pointer: bool,
    /// For each exit, whether it has a pointer, and which argument it is.
    pub(super) exits: Vec<Option<usize>>,
    /// The first parameter's argument.
    pub(super) first_param: usize,
}

/// The signature and the convention of a function with these parameters, result and exits.
pub(super) fn signature(types: &Types, call_conv: CallConv, params: &[Ty], ret: Ty, exits: &[Ty]) -> (Signature, Abi) {
    let mut sig = Signature::new(call_conv);
    let mut abi = Abi::default();
    let value_ret = ret != Ty::UNIT && shape(types, ret) != Shape::Memory;
    abi.result_by_pointer = ret != Ty::UNIT && (!value_ret || !exits.is_empty());
    if abi.result_by_pointer {
        sig.params.push(AbiParam::new(I64));
    }
    for &e in exits {
        abi.exits.push((e != Ty::UNIT).then(|| {
            sig.params.push(AbiParam::new(I64));
            sig.params.len() - 1
        }));
    }
    abi.first_param = sig.params.len();
    for &p in params {
        match shape(types, p) {
            Shape::Memory => sig.params.push(AbiParam::new(I64)),
            s => sig.params.extend(words(s).iter().map(|&t| AbiParam::new(t))),
        }
    }
    if !exits.is_empty() {
        sig.returns.push(AbiParam::new(I32));
    } else if value_ret {
        sig.returns.extend(words(shape(types, ret)).iter().map(|&t| AbiParam::new(t)));
    }
    (sig, abi)
}
