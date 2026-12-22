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
    /// What it takes from the limit now.
    held: u64,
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

/// Buffers up to this size have a power of two of bytes, so that those that were freed fit the next ones.
const SMALL: usize = 4096;
/// The powers of two from 16 to [`SMALL`], and how many freed buffers of each are kept: 32 KB in all, the one thing
/// that isn't taken from the limit.
const SIZES: usize = 9;
const SPARE: usize = 4;

/// What a program may hold. What is taken from the limit is what is really held: room and not only what is in use.
/// The places of buffers that are gone stay, as the most there were at once, to know a pointer to one.
#[derive(Debug)]
pub(super) struct Memory {
    buffers: Vec<Buffer>,
    /// The places that no live buffer has. It always has room for all of them.
    free: Vec<u32>,
    /// Bytes of freed buffers, by size.
    spare: [Vec<Vec<u8>>; SIZES],
    left: u64,
}

/// How many bytes a buffer of `size` has room for, and where in [`Memory::spare`] such are kept, if they are.
fn room(size: usize) -> (usize, Option<usize>) {
    match size {
        0 => (0, None),
        1..=SMALL => {
            let room = size.next_power_of_two().max(16);
            (room, Some(room.trailing_zeros() as usize - 4))
        }
        _ => (size, None),
    }
}

/// What a map of this many pointers takes, at the most: nodes have room for 11 and hold at least 5, but for the first.
fn pointers_cost(n: usize) -> u64 {
    if n == 0 { 0 } else { 192 + 64 * n as u64 }
}

/// Makes room for `more`, and takes it from what is left. While it is copied, both are there. It grows to twice its size,
/// or by an eighth where that is all that fits. By less it doesn't, or adding a little each time would copy all of it each
/// time: this way what is copied is at most some nine times what is added.
fn reserve<T>(left: &mut u64, v: &mut Vec<T>, more: usize) -> Result<(), MemoryError> {
    let need = v.len().checked_add(more).ok_or(MemoryError::Limit)?;
    if need <= v.capacity() {
        return Ok(());
    }
    let cost = |n: usize| (n as u64).saturating_mul(size_of::<T>() as u64);
    let grown = |by: usize| need.max(v.capacity().saturating_add(by)).max(4);
    for room in [grown(v.capacity()), grown(v.capacity().div_ceil(8))] {
        if let Some(rest) = left.checked_sub(cost(room)) {
            let mut new = Vec::with_capacity(room);
            new.append(v);
            *left = rest + cost(v.capacity());
            *v = new;
            return Ok(());
        }
    }
    Err(MemoryError::Limit)
}

impl Memory {
    pub(super) fn new(limit: u64) -> Memory {
        Memory { buffers: Vec::new(), free: Vec::new(), spare: Default::default(), left: limit }
    }

    /// Takes from the limit without a buffer.
    pub(super) fn charge(&mut self, bytes: u64) -> Result<(), MemoryError> {
        self.left = self.left.checked_sub(bytes).ok_or(MemoryError::Limit)?;
        Ok(())
    }

    /// Makes room in what the interpreter keeps itself.
    pub(super) fn reserve<T>(&mut self, v: &mut Vec<T>, more: usize) -> Result<(), MemoryError> {
        reserve(&mut self.left, v, more)
    }

    /// Gives back room that [`Memory::reserve`] made, once most of it is empty.
    pub(super) fn trim<T>(&mut self, v: &mut Vec<T>) {
        let before = v.capacity();
        if before > 1024 && before / 4 > v.len() {
            v.shrink_to(before / 2);
            self.left += ((before - v.capacity()) * size_of::<T>()) as u64;
        }
    }

    /// A buffer of zeros.
    pub(super) fn alloc(&mut self, size: u64) -> Result<BufId, MemoryError> {
        let size = usize::try_from(size).map_err(|_| MemoryError::Limit)?;
        let (room, kept) = room(size);
        self.charge(room as u64)?;
        let place = if let Some(p) = self.free.pop() {
            p
        } else {
            let place = u32::try_from(self.buffers.len()).map_err(|_| MemoryError::Limit)?;
            reserve(&mut self.left, &mut self.free, self.buffers.len() + 1)?;
            reserve(&mut self.left, &mut self.buffers, 1)?;
            self.buffers.push(Buffer::default());
            place
        };
        let b = &mut self.buffers[place as usize];
        b.live = true;
        b.held = room as u64;
        b.bytes = match kept {
            Some(i) => {
                let mut bytes = self.spare[i].pop().unwrap_or_else(|| Vec::with_capacity(room));
                bytes.resize(size, 0);
                bytes
            }
            None => vec![0; size],
        };
        Ok(BufId { place, age: b.age })
    }

    pub(super) fn free(&mut self, id: BufId) {
        self.end(id, false);
    }

    /// Frees a buffer, and gives a big one's bytes. Those of a small one may be kept, and are only given if `give`.
    fn end(&mut self, id: BufId, give: bool) -> Option<Vec<u8>> {
        let b = self.get_mut(id).ok()?;
        b.live = false;
        b.age = b.age.wrapping_add(1);
        b.pointers.clear();
        let (mut bytes, held) = (std::mem::take(&mut b.bytes), std::mem::take(&mut b.held));
        self.left += held;
        self.free.push(id.place);
        if give {
            return Some(bytes);
        }
        if let Some(i) = room(bytes.len()).1
            && self.spare[i].len() < SPARE
        {
            bytes.clear();
            self.spare[i].push(bytes);
        }
        None
    }

    /// The bytes of a buffer, which is gone.
    pub(super) fn take(&mut self, id: BufId) -> Result<Vec<u8>, MemoryError> {
        self.end(id, true).ok_or(MemoryError::Outside)
    }

    /// Takes from the limit what a buffer's pointers take now.
    fn settle(&mut self, id: BufId) -> Result<(), MemoryError> {
        let b = self.get_mut(id)?;
        let now = room(b.bytes.len()).0 as u64 + pointers_cost(b.pointers.len());
        let before = b.held;
        self.left = (self.left + before).checked_sub(now).ok_or(MemoryError::Limit)?;
        self.get_mut(id)?.held = now;
        Ok(())
    }

    /// What it holds, by the room it takes, the spare buffers too.
    #[cfg(test)]
    pub(super) fn held(&self) -> u64 {
        let of = |b: &Buffer| b.bytes.capacity() as u64 + pointers_cost(b.pointers.len());
        let places = self.buffers.capacity() * size_of::<Buffer>() + self.free.capacity() * size_of::<u32>();
        let spare: usize = self.spare.iter().flatten().map(Vec::capacity).sum();
        self.buffers.iter().map(of).sum::<u64>() + (places + spare) as u64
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
        if b.pointers.is_empty() {
            return Ok(());
        }
        forget(&mut b.pointers, to.at, bytes.len() as u64);
        self.settle(to.buf)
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
            self.settle(to.buf)?;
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
        let end = from.at.saturating_add(len);
        let moved = if source.pointers.is_empty() { 0 } else { source.pointers.range(from.at..end).count() };
        // They are held twice for a moment.
        let twice = 2 * pointers_cost(moved);
        self.charge(twice)?;
        let source = self.get(from.buf)?;
        let pointers: Vec<_> = if source.pointers.is_empty() {
            Vec::new()
        } else {
            source.pointers.range(from.at..end).map(|(&at, &buf)| (at - from.at + to.at, buf)).collect()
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
        if moved == 0 && b.pointers.is_empty() {
            return Ok(());
        }
        forget(&mut b.pointers, to.at, len);
        b.pointers.extend(pointers);
        self.left += twice;
        self.settle(to.buf)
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
    use crate::testgen::Rng;

    #[test]
    fn a_pointer_goes_with_its_bytes_and_dies_with_its_buffer() {
        let mut m = Memory::new(10_000);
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
        let mut m = Memory::new(1000);
        let first = m.alloc(0).unwrap();
        m.free(first);
        let before = m.left;
        let a = m.alloc(500).unwrap();
        assert_eq!((m.left, m.alloc(400)), (before - 512, Err(MemoryError::Limit)));
        m.free(a);
        m.free(a);
        assert_eq!(m.left, before);
        assert_eq!(m.alloc(u64::MAX), Err(MemoryError::Limit));
        // What is used again is zero again.
        let b = m.alloc(8).unwrap();
        m.store(Addr { buf: b, at: 0 }, 8, Val { bits: 7, buf: None }).unwrap();
        m.free(b);
        let c = m.alloc(8).unwrap();
        assert_eq!(m.load(Addr { buf: c, at: 0 }, 8), Ok(Val::default()));
    }

    /// However little is left, what is added a little at a time isn't copied each time.
    #[test]
    fn what_grows_near_the_limit_is_copied_a_few_times() {
        for other in [0, 24 << 20, 40 << 20, 60 << 20, (64 << 20) - 100] {
            let mut m = Memory::new(64 << 20);
            m.charge(other).unwrap();
            let (mut v, mut copied, mut growths) = (Vec::<u8>::new(), 0, 0);
            loop {
                let (len, room) = (v.len(), v.capacity());
                if m.reserve(&mut v, 1).is_err() {
                    break;
                }
                if v.capacity() != room {
                    (copied, growths) = (copied + len, growths + 1);
                }
                v.push(0);
            }
            assert!(growths < 60 && copied <= 9 * v.len() && !v.is_empty(), "{growths} growths, {copied} of {} copied", v.len());
        }
    }

    /// What is taken from the limit is what is held, after any order of buffers that come and go.
    #[test]
    fn nothing_is_held_that_the_limit_does_not_count() {
        const LIMIT: u64 = 1 << 18;
        let mut full = 0;
        for seed in 1..40 {
            let mut rng = Rng(seed);
            let mut m = Memory::new(LIMIT);
            let mut live = Vec::new();
            let mut stopped = false;
            for _ in 0..3000 {
                let size = [0, 0, 1, 16, 24, 700, 4096, 4097, 20_000][rng.below(9)];
                match rng.below(5) {
                    0 | 1 if !live.is_empty() => m.free(live.swap_remove(rng.below(live.len()))),
                    2 if live.len() > 1 => {
                        // A pointer goes to one, and from there to another.
                        let [a, b] = [0; 2].map(|_| Addr { buf: live[rng.below(live.len())], at: 0 });
                        let len = m.get(a.buf).unwrap().bytes.len().min(m.get(b.buf).unwrap().bytes.len()) as u64;
                        let stored = if len >= 8 { m.store(a, 8, Val { bits: 0, buf: Some(b.buf) }) } else { Ok(()) };
                        // A program ends there.
                        stopped = stored.and_then(|()| m.copy(b, a, len)).is_err();
                        if stopped {
                            break;
                        }
                    }
                    _ => match m.alloc(size) {
                        Ok(b) => live.push(b),
                        Err(_) => full += 1,
                    },
                }
                if rng.below(1000) == 0 {
                    live.drain(..).for_each(|b| m.free(b));
                }
            }
            let spare: u64 = m.spare.iter().flatten().map(|b| b.capacity() as u64).sum();
            assert!(spare <= 32 << 10, "{spare}");
            assert!(m.held() - spare <= LIMIT, "seed {seed}");
            assert!(stopped || m.held() - spare == LIMIT - m.left, "seed {seed}");
        }
        assert!(full > 30, "{full}");
    }
}
