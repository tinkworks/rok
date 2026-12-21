//! Reads and writes at 32-bit offsets, checked: a place outside the bytes is `None`.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::ops::Range;

pub(super) fn slice(b: &[u8], at: u32, len: u32) -> Option<&[u8]> {
    b.get(at as usize..at.checked_add(len)? as usize)
}

pub(super) fn slice_mut(b: &mut [u8], at: u32, len: u32) -> Option<&mut [u8]> {
    b.get_mut(at as usize..at.checked_add(len)? as usize)
}

pub(super) fn array<const N: usize>(b: &[u8], at: u32) -> Option<[u8; N]> {
    b.get(at as usize..)?.first_chunk().copied()
}

pub(super) fn le32(b: &[u8], at: u32) -> Option<u32> {
    array(b, at).map(u32::from_le_bytes)
}

pub(super) fn le64(b: &[u8], at: u32) -> Option<u64> {
    array(b, at).map(u64::from_le_bytes)
}

pub(super) fn be32(b: &[u8], at: u32) -> Option<u32> {
    array(b, at).map(u32::from_be_bytes)
}

pub(super) fn put(b: &mut [u8], at: u32, what: &[u8]) -> Option<()> {
    slice_mut(b, at, u32::try_from(what.len()).ok()?)?.copy_from_slice(what);
    Some(())
}

/// `n` rounded up to a multiple of `align`, a power of two.
pub(super) fn round_up(n: u32, align: u32) -> Option<u32> {
    let mask = align.checked_sub(1)?;
    Some(n.checked_add(mask)? & !mask)
}

/// `inner` lies in `outer`.
pub(super) fn within(inner: &Range<u32>, outer: &Range<u32>) -> bool {
    outer.start <= inner.start && inner.start <= inner.end && inner.end <= outer.end
}
