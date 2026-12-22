//! What a compile-time function is given and gives: a value on its own, with no address and nothing of the run that made it.
//!
//! It is the value's bytes as they lie in the target's memory, zeros between the fields, so that a table is what will be
//! in the program, and two values are equal exactly when their bytes and shapes are.

use std::fmt::Write as _;
use std::sync::Arc;

use super::Cause;
use crate::check::{Args, Instance, Layout, Marks, Scalar, ScalarKind, Ty, TypeKind};
use crate::mir::Body;
use crate::query::DefId;

/// A shape is a tree, though a struct may be in it many times: this many parts, and as deep as a type may be.
pub(super) const MAX_PARTS: u32 = 10_000;
const MAX_DEPTH: u32 = crate::lower::MAX_NESTING;

/// A type that a value may have. It names a struct and has its fields, so it means the same without a body.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    /// An integer or a `bool`.
    Scalar(Scalar),
    Array {
        elem: Arc<Shape>,
        len: u64,
    },
    Struct {
        def: DefId,
        fields: Arc<[Shape]>,
    },
}

impl Shape {
    pub const I64: Shape = Shape::Scalar(Scalar { kind: ScalarKind::Signed, bits: 64, lanes: 1 });
    pub const U64: Shape = Shape::Scalar(Scalar { kind: ScalarKind::Unsigned, bits: 64, lanes: 1 });
    pub const BOOL: Shape = Shape::Scalar(Scalar { kind: ScalarKind::Bool, bits: 1, lanes: 1 });

    /// The shape of a type of a body. An error for what no value has: a reference, nothing, a vector, a type with a mark,
    /// or one with too many parts.
    pub(super) fn of(body: &Body, ty: Ty) -> Result<Shape, Cause> {
        let mut parts = 0;
        Shape::read(body, ty, 0, &mut parts).ok_or(if parts > MAX_PARTS { Cause::TooManyParts } else { Cause::NoValue })
    }

    fn read(body: &Body, ty: Ty, depth: u32, parts: &mut u32) -> Option<Shape> {
        *parts += 1;
        let data = body.types.get(ty);
        if depth > MAX_DEPTH || *parts > MAX_PARTS || data.marks != Marks::default() {
            return None;
        }
        Some(match data.kind {
            TypeKind::Scalar(s) if s.lanes == 1 => Shape::Scalar(s),
            TypeKind::Array { elem, len } => Shape::Array { elem: Shape::read(body, elem, depth + 1, parts)?.into(), len },
            // A value says which struct it is of, but not yet with which types.
            TypeKind::Struct(Instance { def, args: Args::NONE }) => {
                let fields = body.fields(ty)?.iter().map(|&f| Shape::read(body, f, depth + 1, parts));
                Shape::Struct { def, fields: fields.collect::<Option<_>>()? }
            }
            _ => return None,
        })
    }

    /// How many parts the type has, a struct in it each time that it is there.
    fn parts(&self) -> u64 {
        match self {
            Shape::Scalar(_) => 1,
            Shape::Array { elem, .. } => 1 + elem.parts(),
            Shape::Struct { fields, .. } => 1 + fields.iter().map(Shape::parts).sum::<u64>(),
        }
    }

    /// The steps that [`Value::new`] takes at most: it finds the layout of each part of the value.
    pub(super) fn work(&self) -> u64 {
        let inner = match self {
            Shape::Scalar(_) => 0,
            Shape::Array { elem, .. } if size(elem) == 0 => 0,
            // Nothing to look at, or one pass over the bytes.
            Shape::Array { elem, len } if matches!(**elem, Shape::Scalar(_)) => len / 8,
            Shape::Array { elem, len } => elem.work().saturating_mul(*len),
            Shape::Struct { fields, .. } => fields.iter().fold(0, |all, f| f.work().saturating_add(all)),
        };
        inner.saturating_add(self.parts())
    }

    fn layout(&self) -> Option<Layout> {
        match self {
            Shape::Scalar(s) => {
                let size = u64::from(s.bits).div_ceil(8).next_power_of_two();
                Some(Layout { size, align: size })
            }
            Shape::Array { elem, len } => {
                let elem = elem.layout()?;
                Some(Layout { size: elem.size.checked_mul(*len)?, align: elem.align })
            }
            Shape::Struct { fields, .. } => Shape::offsets(fields, |_| ()),
        }
    }

    /// The layout of a struct of these fields, and each one's offset.
    fn offsets(fields: &[Shape], at: impl FnMut(u64)) -> Option<Layout> {
        Layout::fields(fields.iter().map(Shape::layout).collect::<Option<Vec<_>>>()?, at)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Value {
    shape: Shape,
    bytes: Box<[u8]>,
}

/// A part of a value, or all of it.
#[derive(Clone, Copy, Debug)]
pub struct Part<'v> {
    value: &'v Value,
    shape: &'v Shape,
    at: usize,
}

/// What a part is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int(i128),
    Bool(bool),
    /// So many elements, for [`Part::part`].
    Array(u64),
    /// So many fields.
    Struct(DefId, u64),
}

impl Value {
    pub fn i64(x: i64) -> Value {
        Value { shape: Shape::I64, bytes: x.to_le_bytes().into() }
    }

    pub fn u64(x: u64) -> Value {
        Value { shape: Shape::U64, bytes: x.to_le_bytes().into() }
    }

    pub fn bool(x: bool) -> Value {
        Value { shape: Shape::BOOL, bytes: [u8::from(x)].into() }
    }

    /// `None` if they aren't all of the shape `elem`.
    pub fn array(elem: Shape, elems: &[Value]) -> Option<Value> {
        let shape = Shape::Array { elem: elem.into(), len: elems.len() as u64 };
        Value::of_parts(shape, elems)
    }

    /// A struct of its fields, in the order they are written in it.
    pub fn record(def: DefId, fields: &[Value]) -> Option<Value> {
        let shape = Shape::Struct { def, fields: fields.iter().map(|f| f.shape.clone()).collect() };
        Value::of_parts(shape, fields)
    }

    fn of_parts(shape: Shape, parts: &[Value]) -> Option<Value> {
        let mut bytes = vec![0; usize::try_from(shape.layout()?.size).ok()?];
        let mut offsets = Vec::with_capacity(parts.len());
        match &shape {
            Shape::Struct { fields, .. } => drop(Shape::offsets(fields, |at| offsets.push(at))?),
            Shape::Array { elem, .. } => {
                let size = elem.layout()?.size;
                if parts.iter().any(|p| p.shape != **elem) {
                    return None;
                }
                offsets.extend((0..parts.len() as u64).map(|i| i * size));
            }
            Shape::Scalar(_) => return None,
        }
        for (part, at) in parts.iter().zip(offsets) {
            let at = usize::try_from(at).ok()?;
            bytes.get_mut(at..at + part.bytes.len())?.copy_from_slice(&part.bytes);
        }
        Some(Value { shape, bytes: bytes.into() })
    }

    /// A value of these bytes, if they are ones that a value of this shape has: no other bytes mean the same.
    pub(super) fn new(shape: Shape, bytes: Vec<u8>) -> Option<Value> {
        let value = Value { shape, bytes: bytes.into() };
        let mut end = 0;
        let right = value.shape.layout().is_some_and(|l| l.size == value.bytes.len() as u64)
            && value.is_right(&value.shape, 0, &mut end)
            && value.zeros(end, value.bytes.len());
        right.then_some(value)
    }

    fn zeros(&self, from: usize, to: usize) -> bool {
        self.bytes.get(from..to).is_some_and(|b| b.iter().all(|&b| b == 0))
    }

    /// `end` is that of the last scalar before, and then of the last one in this.
    fn is_right(&self, shape: &Shape, at: usize, end: &mut usize) -> bool {
        match shape {
            Shape::Scalar(s) => {
                let gap = self.zeros(*end, at);
                *end = at + size(shape);
                let bits = Part { value: self, shape, at }.bits();
                gap && (s.bits >= 64 || bits >> s.bits == 0)
            }
            Shape::Array { elem, len } => {
                let step = size(elem);
                if let Shape::Scalar(s) = &**elem {
                    let gap = self.zeros(*end, at);
                    *end = at + step * usize::try_from(*len).unwrap_or(0);
                    // Every pattern is a number, as long as all of its bits are in the type.
                    let whole = u64::from(s.bits) == 8 * step as u64;
                    let right = |b: &[u8]| whole || s.kind == ScalarKind::Bool && b.iter().all(|&b| b <= 1);
                    return gap && self.bytes.get(at..*end).is_some_and(right);
                }
                step == 0 || (0..*len).all(|i| self.is_right(elem, at + step * usize::try_from(i).unwrap_or(0), end))
            }
            Shape::Struct { fields, .. } => {
                let mut offsets = Vec::with_capacity(fields.len());
                let known = Shape::offsets(fields, |o| offsets.push(usize::try_from(o).unwrap_or(usize::MAX))).is_some();
                known && fields.iter().zip(offsets).all(|(f, o)| self.is_right(f, at + o, end))
            }
        }
    }

    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Its bytes in the target's memory, for constant data.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn whole(&self) -> Part<'_> {
        Part { value: self, shape: &self.shape, at: 0 }
    }

    /// The value as it would be written, up to about `limit` characters. `field` gives the name of a struct's field.
    pub fn show<'n>(&self, name: &dyn Fn(DefId) -> &'n str, field: &dyn Fn(DefId, u64) -> &'n str, limit: usize) -> String {
        let mut out = String::new();
        self.whole().show(name, field, limit, &mut out);
        out
    }
}

/// A size of a shape that is a part of a value: it is known, and fits.
fn size(shape: &Shape) -> usize {
    shape.layout().and_then(|l| usize::try_from(l.size).ok()).unwrap_or(0)
}

impl<'v> Part<'v> {
    pub fn shape(self) -> &'v Shape {
        self.shape
    }

    /// A little-endian number of up to 8 bytes.
    fn word(self, from: usize, len: usize) -> u64 {
        let mut word = [0; 8];
        if let Some(bytes) = self.value.bytes.get(self.at + from..self.at + from + len) {
            word[..len].copy_from_slice(bytes);
        }
        u64::from_le_bytes(word)
    }

    /// The bits of an integer or a `bool`, those above it zero.
    fn bits(self) -> u64 {
        self.word(0, size(self.shape))
    }

    pub fn kind(self) -> Kind {
        match self.shape {
            Shape::Scalar(s) => match s.kind {
                ScalarKind::Bool => Kind::Bool(self.bits() != 0),
                ScalarKind::Unsigned => Kind::Int(self.bits().into()),
                ScalarKind::Signed => {
                    let above = 64 - u32::from(s.bits.min(64));
                    Kind::Int(((self.bits() << above).cast_signed() >> above).into())
                }
            },
            Shape::Array { len, .. } => Kind::Array(*len),
            Shape::Struct { def, fields } => Kind::Struct(*def, fields.len() as u64),
        }
    }

    /// An element or a field.
    pub fn part(self, i: u64) -> Option<Part<'v>> {
        let (shape, offset) = match self.shape {
            Shape::Array { elem, len } if i < *len => (&**elem, elem.layout()?.size.checked_mul(i)?),
            Shape::Struct { fields, .. } => {
                let i = usize::try_from(i).ok().filter(|&i| i < fields.len())?;
                let mut offset = 0;
                Shape::offsets(&fields[..=i], |at| offset = at)?;
                (&fields[i], offset)
            }
            _ => return None,
        };
        Some(Part { shape, at: self.at + usize::try_from(offset).ok()?, ..self })
    }

    /// Its elements or fields, in order; none for a scalar.
    pub fn parts(self) -> impl Iterator<Item = Part<'v>> {
        (0..).map_while(move |i| self.part(i))
    }

    fn show<'n>(self, name: &dyn Fn(DefId) -> &'n str, field: &dyn Fn(DefId, u64) -> &'n str, limit: usize, out: &mut String) {
        let (def, n) = match self.kind() {
            Kind::Int(x) => return out.push_str(&x.to_string()),
            Kind::Bool(x) => return out.push_str(if x { "true" } else { "false" }),
            Kind::Array(n) => (None, n),
            Kind::Struct(def, n) => (Some(def), n),
        };
        if let Some(def) = def {
            out.push_str(name(def));
            out.push(' ');
        }
        out.push_str(if def.is_some() { "{" } else { "[" });
        for (i, part) in (0..n).zip(self.parts()) {
            out.push_str(match (i, def) {
                (0, None) => "",
                (0, Some(_)) => " ",
                _ => ", ",
            });
            if out.len() >= limit {
                let _ = write!(out, "… {} more", n - i);
                break;
            }
            if let Some(def) = def {
                let _ = write!(out, "{}: ", field(def, i));
            }
            part.show(name, field, limit, out);
        }
        out.push_str(match def {
            Some(_) if n > 0 => " }",
            Some(_) => "}",
            None => "]",
        });
    }
}
