//! The interpreter's memory: buffers of bytes in the target's layout. A pointer is a buffer and an offset, never an
//! address, so nothing a program computes depends on where something is.

use std::collections::BTreeMap;

use crate::check::Layout;

/// A buffer, which is gone once it was freed even if its place is used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BufId {
    place: u32,
    age: u32,
}

/// A value in registers: the bytes it has in memory, the first lowest, and for a pointer the buffer that its first
/// word is an offset in. The second word of a slice or a string is its length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Val {
    pub(super) bits: u128,
    pub(super) buf: Option<BufId>,
}

/// Where something is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Addr {
    pub(super) buf: BufId,
    pub(super) at: u64,
}

#[derive(Debug, Default)]
struct Buffer {
    age: u32,
    live: bool,
    bytes: Vec<u8>,
    /// Which buffer the pointer at an offset is into.
    pointers: BTreeMap<u64, BufId>,
}

/// Why memory can't be had, or isn't there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryError {
    /// The limit is reached.
    Limit,
    /// What is read or written isn't there: the MIR is wrong.
    Outside,
}

/// What a buffer costs beside its bytes, so that many empty ones reach the limit too.
const OVERHEAD: u64 = 64;

#[derive(Debug)]
pub(super) struct Memory {
    buffers: Vec<Buffer>,
    free: Vec<u32>,
    pub(super) left: u64,
}

impl Memory {
    pub(super) fn new(limit: u64) -> Memory {
        Memory { buffers: Vec::new(), free: Vec::new(), left: limit }
    }

    /// Takes from the limit without a buffer.
    pub(super) fn charge(&mut self, bytes: u64) -> Result<(), MemoryError> {
        self.left = self.left.checked_sub(bytes).ok_or(MemoryError::Limit)?;
        Ok(())
    }

    pub(super) fn refund(&mut self, bytes: u64) {
        self.left = self.left.saturating_add(bytes);
    }

    /// A buffer of zeros.
    pub(super) fn alloc(&mut self, size: u64) -> Result<BufId, MemoryError> {
        self.charge(size.saturating_add(OVERHEAD))?;
        let size = usize::try_from(size).map_err(|_| MemoryError::Limit)?;
        let place = if let Some(p) = self.free.pop() {
            p
        } else {
            self.buffers.push(Buffer::default());
            u32::try_from(self.buffers.len() - 1).map_err(|_| MemoryError::Limit)?
        };
        let b = &mut self.buffers[place as usize];
        b.live = true;
        b.bytes.resize(size, 0);
        Ok(BufId { place, age: b.age })
    }

    pub(super) fn free(&mut self, id: BufId) {
        if let Ok(b) = self.get_mut(id) {
            b.live = false;
            b.age = b.age.wrapping_add(1);
            b.pointers.clear();
            let size = b.bytes.len() as u64;
            // A small one is kept for the next that takes this place.
            if size > 4096 {
                b.bytes = Vec::new();
            } else {
                b.bytes.clear();
            }
            self.free.push(id.place);
            self.refund(size + OVERHEAD);
        }
    }

    fn get(&self, id: BufId) -> Result<&Buffer, MemoryError> {
        self.buffers.get(id.place as usize).filter(|b| b.live && b.age == id.age).ok_or(MemoryError::Outside)
    }

    fn get_mut(&mut self, id: BufId) -> Result<&mut Buffer, MemoryError> {
        self.buffers.get_mut(id.place as usize).filter(|b| b.live && b.age == id.age).ok_or(MemoryError::Outside)
    }

    pub(super) fn bytes(&self, from: Addr, len: u64) -> Result<&[u8], MemoryError> {
        let b = self.get(from.buf)?;
        range(from.at, len).and_then(|r| b.bytes.get(r)).ok_or(MemoryError::Outside)
    }

    /// Whether any pointer starts in these bytes.
    pub(super) fn has_pointer(&self, from: Addr, len: u64) -> bool {
        self.get(from.buf).is_ok_and(|b| b.pointers.range(from.at..from.at.saturating_add(len)).next().is_some())
    }

    /// Writes bytes that hold no pointer.
    pub(super) fn write(&mut self, to: Addr, bytes: &[u8]) -> Result<(), MemoryError> {
        let b = self.get_mut(to.buf)?;
        range(to.at, bytes.len() as u64).and_then(|r| b.bytes.get_mut(r)).ok_or(MemoryError::Outside)?.copy_from_slice(bytes);
        forget(&mut b.pointers, to.at, bytes.len() as u64);
        Ok(())
    }

    /// The value there, of at most 16 bytes.
    pub(super) fn load(&self, from: Addr, size: u64) -> Result<Val, MemoryError> {
        let mut bits = [0; 16];
        let bytes = self.bytes(from, size)?;
        bits.get_mut(..bytes.len()).ok_or(MemoryError::Outside)?.copy_from_slice(bytes);
        let pointers = &self.get(from.buf)?.pointers;
        let buf = if pointers.is_empty() { None } else { pointers.get(&from.at).copied() };
        Ok(Val { bits: u128::from_le_bytes(bits), buf })
    }

    pub(super) fn store(&mut self, to: Addr, size: u64, value: Val) -> Result<(), MemoryError> {
        let bytes = value.bits.to_le_bytes();
        let len = usize::try_from(size).ok().filter(|&n| n <= bytes.len()).ok_or(MemoryError::Outside)?;
        self.write(to, &bytes[..len])?;
        if let Some(buf) = value.buf {
            self.get_mut(to.buf)?.pointers.insert(to.at, buf);
        }
        Ok(())
    }

    /// Copies bytes and the pointers in them.
    pub(super) fn copy(&mut self, to: Addr, from: Addr, len: u64) -> Result<(), MemoryError> {
        self.bytes(to, len)?;
        if to == from || len == 0 {
            return self.bytes(from, len).map(|_| ());
        }
        let source = self.get(from.buf)?;
        let pointers: Vec<_> = if source.pointers.is_empty() {
            Vec::new()
        } else {
            source.pointers.range(from.at..from.at.saturating_add(len)).map(|(&at, &buf)| (at - from.at + to.at, buf)).collect()
        };
        if to.buf == from.buf {
            let (r, at) = range(from.at, len).zip(usize::try_from(to.at).ok()).ok_or(MemoryError::Outside)?;
            self.bytes(from, len)?;
            self.get_mut(to.buf)?.bytes.copy_within(r, at);
        } else {
            // Taken out of its buffer for as long as it is written from the other.
            let mut target = std::mem::take(&mut self.get_mut(to.buf)?.bytes);
            let done = self.bytes(from, len).map(|bytes| {
                if let Some(r) = range(to.at, len) {
                    target[r].copy_from_slice(bytes);
                }
            });
            self.get_mut(to.buf)?.bytes = target;
            done?;
        }
        let b = self.get_mut(to.buf)?;
        forget(&mut b.pointers, to.at, len);
        b.pointers.extend(pointers);
        Ok(())
    }

    /// Fills an array from its first element, `size` bytes that are written already.
    pub(super) fn repeat(&mut self, buf: BufId, size: u64) -> Result<(), MemoryError> {
        let b = self.get_mut(buf)?;
        let size = usize::try_from(size).map_err(|_| MemoryError::Outside)?;
        let mut done = size;
        while size > 0 && done < b.bytes.len() {
            let n = done.min(b.bytes.len() - done);
            b.bytes.copy_within(..n, done);
            done += n;
        }
        Ok(())
    }
}

/// The pointers in bytes that were overwritten are gone.
fn forget(pointers: &mut BTreeMap<u64, BufId>, at: u64, len: u64) {
    if !pointers.is_empty() {
        pointers.retain(|&p, _| p < at || p >= at.saturating_add(len));
    }
}

fn range(at: u64, len: u64) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(at).ok()?;
    Some(start..start.checked_add(usize::try_from(len).ok()?)?)
}

/// A size of a [`Layout`], for a buffer.
pub(super) fn size(layout: Option<Layout>) -> Result<u64, MemoryError> {
    layout.map(|l| l.size).ok_or(MemoryError::Limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_goes_with_its_bytes_and_dies_with_its_buffer() {
        let mut m = Memory::new(1000);
        let [a, b, c] = [8, 32, 32].map(|n| m.alloc(n).unwrap());
        let at = |buf, at| Addr { buf, at };
        m.store(at(b, 8), 8, Val { bits: 3, buf: Some(a) }).unwrap();
        m.copy(at(c, 16), at(b, 0), 16).unwrap();
        assert_eq!(m.load(at(c, 24), 8), Ok(Val { bits: 3, buf: Some(a) }));
        assert!(m.has_pointer(at(c, 0), 32) && !m.has_pointer(at(c, 0), 24));
        // Overwritten with a number, it is one.
        m.store(at(c, 24), 8, Val { bits: 3, buf: None }).unwrap();
        assert_eq!(m.load(at(c, 24), 8), Ok(Val { bits: 3, buf: None }));
        m.free(a);
        let again = m.alloc(8).unwrap();
        assert_eq!((again.place, m.load(at(a, 0), 8)), (a.place, Err(MemoryError::Outside)));
        assert_eq!(m.load(at(again, 1), 8), Err(MemoryError::Outside));
        assert_eq!(m.load(at(again, u64::MAX), 8), Err(MemoryError::Outside));
    }

    #[test]
    fn the_limit_counts_what_is_live() {
        let mut m = Memory::new(300);
        let a = m.alloc(200).unwrap();
        assert_eq!(m.alloc(0), Err(MemoryError::Limit));
        m.free(a);
        m.free(a);
        assert_eq!(m.left, 300);
        assert_eq!(m.alloc(u64::MAX), Err(MemoryError::Limit));
        // What is used again is zero again.
        let b = m.alloc(8).unwrap();
        m.store(Addr { buf: b, at: 0 }, 8, Val { bits: 7, buf: None }).unwrap();
        m.free(b);
        let c = m.alloc(8).unwrap();
        assert_eq!(m.load(Addr { buf: c, at: 0 }, 8), Ok(Val::default()));
    }
}
