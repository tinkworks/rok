//! A value as bytes, to hash and to keep in a store (docs/query.md), and a call as the bytes that name it. A definition is
//! written by the caller's `def`, which gives its key: an index means nothing in another database.

use std::sync::Arc;

use super::value::{Shape, Value};
use super::{Call, Limits};
use crate::check::{Scalar, ScalarKind};
use crate::lower::MAX_NESTING;
use crate::query::DefId;
use crate::target::{Arch, Environment, Features, ObjectFormat, Os, Target, Version};

type PutDef<'f> = &'f dyn Fn(DefId, &mut Vec<u8>);
type TakeDef<'f> = &'f dyn Fn(&mut &[u8]) -> Option<DefId>;

fn put(out: &mut Vec<u8>, x: u64) {
    out.extend_from_slice(&x.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn take(from: &mut &[u8]) -> Option<u64> {
    let (head, rest) = from.split_first_chunk()?;
    *from = rest;
    Some(u64::from_le_bytes(*head))
}

fn take_bytes<'b>(from: &mut &'b [u8]) -> Option<&'b [u8]> {
    let n = usize::try_from(take(from)?).ok()?;
    let (head, rest) = from.split_at_checked(n)?;
    *from = rest;
    Some(head)
}

/// Equal values have equal bytes, and different ones don't.
pub(crate) fn encode(value: &Value, def: PutDef<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.bytes().len() + 64);
    put_value(value, def, &mut out);
    out
}

fn put_value(value: &Value, def: PutDef<'_>, out: &mut Vec<u8>) {
    put_shape(value.shape(), def, out);
    put_bytes(out, value.bytes());
    put(out, value.texts().len() as u64);
    for t in value.texts() {
        put_bytes(out, t.as_bytes());
    }
}

/// `None` for bytes that [`encode`] doesn't make, or with a definition that `def` doesn't know.
pub(crate) fn decode(mut bytes: &[u8], def: TakeDef<'_>) -> Option<Value> {
    let from = &mut bytes;
    let shape = take_shape(from, def, 0)?;
    let data = take_bytes(from)?.to_vec();
    let mut texts = Vec::new();
    for _ in 0..take(from)? {
        texts.push(std::str::from_utf8(take_bytes(from)?).ok()?.into());
    }
    Value::new(shape, data, texts).filter(|_| from.is_empty())
}

fn put_shape(shape: &Shape, def: PutDef<'_>, out: &mut Vec<u8>) {
    match shape {
        Shape::Scalar(Scalar { kind, bits, lanes }) => {
            out.push(match kind {
                ScalarKind::Bool => 0,
                ScalarKind::Signed => 1,
                ScalarKind::Unsigned => 2,
            });
            put(out, u64::from(*bits) | u64::from(*lanes) << 16);
        }
        Shape::Text => out.push(3),
        Shape::Array { elem, len } => {
            out.push(4);
            put(out, *len);
            put_shape(elem, def, out);
        }
        Shape::Struct { def: d, fields } => {
            out.push(5);
            def(*d, out);
            put(out, fields.len() as u64);
            fields.iter().for_each(|f| put_shape(f, def, out));
        }
    }
}

fn take_shape(from: &mut &[u8], def: TakeDef<'_>, depth: u32) -> Option<Shape> {
    if depth > MAX_NESTING {
        return None;
    }
    let (&tag, rest) = from.split_first()?;
    *from = rest;
    Some(match tag {
        0..=2 => {
            let kind = [ScalarKind::Bool, ScalarKind::Signed, ScalarKind::Unsigned][usize::from(tag)];
            let bits = u16::try_from(take(from)?.checked_sub(1 << 16)?).ok().filter(|b| (1..=64).contains(b))?;
            Shape::Scalar(Scalar { kind, bits, lanes: 1 })
        }
        3 => Shape::Text,
        4 => {
            let len = take(from)?;
            Shape::Array { elem: Arc::new(take_shape(from, def, depth + 1)?), len }
        }
        5 => {
            let d = def(from)?;
            let n = take(from)?;
            Shape::Struct { def: d, fields: (0..n).map(|_| take_shape(from, def, depth + 1)).collect::<Option<_>>()? }
        }
        _ => return None,
    })
}

/// Everything that decides what a call gives, but for the functions that run: those are what it reads.
pub(crate) fn encode_call(call: &Call, def: PutDef<'_>) -> Vec<u8> {
    let Call { def: of, args, target, limits: Limits { steps, memory } } = call;
    let mut out = Vec::new();
    def(*of, &mut out);
    put_target(target, &mut out);
    put(&mut out, *steps);
    put(&mut out, *memory);
    put(&mut out, args.len() as u64);
    args.iter().for_each(|a| put_value(a, def, &mut out));
    out
}

/// All of the target (docs/design.md, choice 6), though today only the size of a pointer can change a value.
fn put_target(target: &Target, out: &mut Vec<u8>) {
    let Target { arch, os, environment, min_os, sdk, page_size, format, features: Features(features) } = target;
    let number = |v: &Version| u64::from(v.major) << 16 | u64::from(v.minor) << 8 | u64::from(v.patch);
    out.extend([
        match arch {
            Arch::Aarch64 => 0,
            Arch::X86_64 => 1,
        },
        match os {
            Os::MacOs => 0,
            Os::Ios => 1,
            Os::Linux => 2,
        },
        match environment {
            Environment::Device => 0,
            Environment::Simulator => 1,
        },
        match format {
            ObjectFormat::MachO => 0,
            ObjectFormat::Elf => 1,
        },
    ]);
    for x in [number(min_os), number(sdk), u64::from(*page_size), *features] {
        put(out, x);
    }
}
