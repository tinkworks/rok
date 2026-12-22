//! What a compile-time function is given and gives: a value on its own, with no address and nothing of the run that made it.
//!
//! It is the value's bytes as they lie in the target's memory, zeros between the fields, so that a table is what will be
//! in the program, and two values are equal exactly when their bytes and shapes are. Where a text is, the bytes hold its
//! place among the value's texts and its length.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::check::{Layout, Marks, Scalar, ScalarKind, Target as Sizes, Ty, TypeKind};
use crate::mir::Body;
use crate::query::DefId;

/// Every target so far has pointers of 8 bytes. `run` asks for this again when there is a new architecture.
const SIZES: Sizes = Sizes::AARCH64_DARWIN;
/// A shape is a tree, though a struct may be in it many times: this many parts, and as deep as a type may be.
const MAX_PARTS: u32 = 10_000;
const MAX_DEPTH: u32 = crate::lower::MAX_NESTING;

/// A type that a value may have. It names a struct and has its fields, so it means the same without a body.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    /// An integer or a `bool`.
    Scalar(Scalar),
    Text,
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

    /// The shape of a type of a body. `None` for what no value has: a reference, nothing, a vector, a type with a mark,
    /// or one with too many parts.
    pub(super) fn of(body: &Body, ty: Ty) -> Option<Shape> {
        Shape::read(body, ty, 0, &mut 0)
    }

    fn read(body: &Body, ty: Ty, depth: u32, parts: &mut u32) -> Option<Shape> {
        *parts += 1;
        let data = body.types.get(ty);
        if depth > MAX_DEPTH || *parts > MAX_PARTS || data.marks != Marks::default() {
            return None;
        }
        Some(match data.kind {
            TypeKind::Scalar(s) if s.lanes == 1 => Shape::Scalar(s),
            TypeKind::Str => Shape::Text,
            TypeKind::Array { elem, len } => Shape::Array { elem: Shape::read(body, elem, depth + 1, parts)?.into(), len },
            TypeKind::Struct(def) => {
                let fields = body.fields(ty)?.iter().map(|&f| Shape::read(body, f, depth + 1, parts));
                Shape::Struct { def, fields: fields.collect::<Option<_>>()? }
            }
            _ => return None,
        })
    }

    pub(super) fn has_text(&self) -> bool {
        match self {
            Shape::Scalar(_) => false,
            Shape::Text => true,
            Shape::Array { elem, .. } => elem.has_text(),
            Shape::Struct { fields, .. } => fields.iter().any(Shape::has_text),
        }
    }

    fn layout(&self) -> Option<Layout> {
        let (types, none) = (crate::check::Types::default(), &mut |_| None);
        match self {
            Shape::Scalar(s) => {
                let size = u64::from(s.bits).div_ceil(8).next_power_of_two();
                Some(Layout { size, align: size })
            }
            Shape::Text => Layout::of(&types, Ty::STR, &SIZES, none),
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

    /// The type as it is written, `name` giving a struct's.
    pub fn show<'n>(&self, name: &dyn Fn(DefId) -> &'n str) -> String {
        match self {
            Shape::Scalar(s) => match s.kind {
                ScalarKind::Bool => "bool".into(),
                ScalarKind::Signed => format!("i{}", s.bits),
                ScalarKind::Unsigned => format!("u{}", s.bits),
            },
            Shape::Text => "a string literal".into(),
            Shape::Array { elem, len } => format!("[{}; {len}]", elem.show(name)),
            Shape::Struct { def, .. } => name(*def).into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Value {
    shape: Shape,
    bytes: Box<[u8]>,
    /// In the order they are in the value, each where it is used.
    texts: Box<[Box<str>]>,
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
pub enum Kind<'v> {
    Int(i128),
    Bool(bool),
    Text(&'v str),
    /// So many elements, for [`Part::part`].
    Array(u64),
    /// So many fields.
    Struct(DefId, u64),
}

impl Value {
    pub fn i64(x: i64) -> Value {
        Value { shape: Shape::I64, bytes: x.to_le_bytes().into(), texts: [].into() }
    }

    pub fn u64(x: u64) -> Value {
        Value { shape: Shape::U64, bytes: x.to_le_bytes().into(), texts: [].into() }
    }

    pub fn bool(x: bool) -> Value {
        Value { shape: Shape::BOOL, bytes: [u8::from(x)].into(), texts: [].into() }
    }

    pub fn text(s: &str) -> Value {
        Value { shape: Shape::Text, bytes: slot(0, s).into(), texts: [s.into()].into() }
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
        let mut texts = Vec::new();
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
            Shape::Scalar(_) | Shape::Text => return None,
        }
        for (part, at) in parts.iter().zip(offsets) {
            let at = usize::try_from(at).ok()?;
            bytes.get_mut(at..at + part.bytes.len())?.copy_from_slice(&part.bytes);
            if !part.texts.is_empty() {
                // Its texts go after those before it.
                let mut n = texts.len() as u64;
                each_text(&part.shape, 0, &mut |inner| {
                    let place = bytes.get_mut(at + inner..at + inner + 8)?;
                    place.copy_from_slice(&n.to_le_bytes());
                    n += 1;
                    Some(())
                })?;
                texts.extend(part.texts.iter().cloned());
            }
        }
        Some(Value { shape, bytes: bytes.into(), texts: texts.into() })
    }

    /// A value of these bytes, if they are ones that a value of this shape has: no other bytes mean the same.
    pub(super) fn new(shape: Shape, bytes: Vec<u8>, texts: Vec<Box<str>>) -> Option<Value> {
        let value = Value { shape, bytes: bytes.into(), texts: texts.into() };
        let mut seen = Seen { texts: 0, end: 0 };
        let right = value.shape.layout().is_some_and(|l| l.size == value.bytes.len() as u64)
            && value.is_right(&value.shape, 0, &mut seen)
            && value.zeros(seen.end, value.bytes.len())
            && seen.texts == value.texts.len();
        right.then_some(value)
    }

    fn zeros(&self, from: usize, to: usize) -> bool {
        self.bytes.get(from..to).is_some_and(|b| b.iter().all(|&b| b == 0))
    }

    fn is_right(&self, shape: &Shape, at: usize, seen: &mut Seen) -> bool {
        match shape {
            Shape::Scalar(_) | Shape::Text => {
                let gap = self.zeros(seen.end, at);
                let part = Part { value: self, shape, at };
                let right = match shape {
                    Shape::Scalar(s) => {
                        seen.end = at + size(shape);
                        let bits = part.word(0, size(shape));
                        s.bits >= 64 || bits >> s.bits == 0
                    }
                    _ => {
                        seen.end = at + 16;
                        seen.texts += 1;
                        let len = self.texts.get(seen.texts - 1).map(|t| t.len() as u64);
                        part.word(0, 8) == seen.texts as u64 - 1 && Some(part.word(8, 8)) == len
                    }
                };
                gap && right
            }
            Shape::Array { elem, len } => {
                let step = size(elem);
                step == 0 || (0..*len).all(|i| self.is_right(elem, at + step * usize::try_from(i).unwrap_or(0), seen))
            }
            Shape::Struct { fields, .. } => {
                let mut offsets = Vec::with_capacity(fields.len());
                let known = Shape::offsets(fields, |o| offsets.push(usize::try_from(o).unwrap_or(usize::MAX))).is_some();
                known && fields.iter().zip(offsets).all(|(f, o)| self.is_right(f, at + o, seen))
            }
        }
    }

    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Its bytes in the target's memory, for constant data. Where a text is, they hold its place in [`Value::texts`] and
    /// not an address.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn texts(&self) -> &[Box<str>] {
        &self.texts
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

/// How far a check is.
struct Seen {
    texts: usize,
    /// The end of the last scalar or text.
    end: usize,
}

/// A text's place and length.
fn slot(place: u64, s: &str) -> [u8; 16] {
    (u128::from(place) | u128::from(s.len() as u64) << 64).to_le_bytes()
}

/// A size of a shape that is a part of a value: it is known, and fits.
fn size(shape: &Shape) -> usize {
    shape.layout().and_then(|l| usize::try_from(l.size).ok()).unwrap_or(0)
}

/// Calls `f` with where each text is, in order.
fn each_text(shape: &Shape, at: usize, f: &mut dyn FnMut(usize) -> Option<()>) -> Option<()> {
    match shape {
        Shape::Scalar(_) => Some(()),
        Shape::Text => f(at),
        Shape::Array { elem, len } => {
            if !elem.has_text() {
                return Some(());
            }
            let step = size(elem);
            (0..usize::try_from(*len).ok()?).try_for_each(|i| each_text(elem, at + i * step, f))
        }
        Shape::Struct { fields, .. } => {
            let mut offsets = Vec::with_capacity(fields.len());
            Shape::offsets(fields, |o| offsets.push(o))?;
            fields.iter().zip(offsets).try_for_each(|(field, o)| each_text(field, at + usize::try_from(o).ok()?, f))
        }
    }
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
    pub(super) fn bits(self) -> u64 {
        self.word(0, size(self.shape))
    }

    pub fn kind(self) -> Kind<'v> {
        match self.shape {
            Shape::Scalar(s) => match s.kind {
                ScalarKind::Bool => Kind::Bool(self.bits() != 0),
                ScalarKind::Unsigned => Kind::Int(self.bits().into()),
                ScalarKind::Signed => {
                    let above = 64 - u32::from(s.bits.min(64));
                    Kind::Int(((self.bits() << above).cast_signed() >> above).into())
                }
            },
            Shape::Text => {
                let text = usize::try_from(self.word(0, 8)).ok().and_then(|i| self.value.texts.get(i));
                Kind::Text(text.map_or("", |t| t))
            }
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

    /// Its elements or fields, in order; none for a scalar or a text.
    pub fn parts(self) -> impl Iterator<Item = Part<'v>> {
        (0..).map_while(move |i| self.part(i))
    }

    /// The first element of an array whose elements are all the same.
    pub(super) fn same(self) -> Option<Part<'v>> {
        let first = self.part(0)?;
        let step = size(first.shape);
        if step == 0 {
            return Some(first);
        }
        // Two texts that are the same are in two places.
        let all = self.value.bytes.get(self.at..self.at + size(self.shape))?;
        let same = !first.shape.has_text() && all.chunks_exact(step).all(|e| *e == all[..step]);
        same.then_some(first)
    }

    fn show<'n>(self, name: &dyn Fn(DefId) -> &'n str, field: &dyn Fn(DefId, u64) -> &'n str, limit: usize, out: &mut String) {
        let (def, n) = match self.kind() {
            Kind::Int(x) => return out.push_str(&x.to_string()),
            Kind::Bool(x) => return out.push_str(if x { "true" } else { "false" }),
            Kind::Text(s) => return show_text(s, limit.saturating_sub(out.len()), out),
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

/// A text as a literal of rok's (docs/syntax.md), cut after about `limit` bytes.
fn show_text(s: &str, limit: usize, out: &mut String) {
    let start = out.len();
    out.push('"');
    for (i, c) in s.char_indices() {
        if out.len() - start > limit {
            let _ = write!(out, "\"… {} more bytes", s.len() - i);
            return;
        }
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '\\' | '"' => out.extend(['\\', c]),
            c if c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') => {
                let _ = write!(out, "\\u{{{:X}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
