//! A function's frame, as `Prologue` in src/artifact.rs defines it: the record, the saved registers, the slots, and
//! at the bottom what calls pass on the stack. It is known only when the body is written, so slots count up from
//! the stack pointer, which stays where the prologue puts it.

use super::constant::constant;
use super::encode::{Cond, Inst, Mem, Store, W64, add_imm, b_if, ldp, ret, store, stp, sub_imm, subs_imm};
use super::reg::{FP, LR, Reg, SP, X16, X19, ZR};

/// The most a prologue takes, in instructions: five pairs, two for the record, and nine to touch many pages.
pub(super) const MOST: usize = 16;

/// A callee may store its first registers this far below the stack pointer it is given, and more goes unprobed in
/// what C compilers make. So the last touch of a page is never further than a page less this from the end of a frame.
const UNPROBED: u32 = 1024;

/// More pages than this are touched by a loop.
const UNROLLED: u32 = 3;

/// A frame this large is an error. No thread's stack holds one.
pub(super) const LARGEST: u32 = 1 << 30;

/// A place in the frame, reserved until it is released. It belongs to the function it was taken in, and no
/// other function's `release` in the same assembler takes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Slot {
    offset: u32,
    size: u32,
    /// The function's number in its assembler, from 1 on, so a `Slot::default()` is none's.
    function: u32,
    /// How many slots the function took before this one.
    id: u32,
}

impl Slot {
    /// From the stack pointer, in the function's body.
    pub fn offset(self) -> i64 {
        self.offset.into()
    }

    pub fn size(self) -> u32 {
        self.size
    }
}

/// Released slots that are remembered. More would make the search slow, and few are of use at once.
const FREE: usize = 32;

#[derive(Debug, Default)]
pub(super) struct Slots {
    /// The end of the highest slot so far.
    end: u32,
    free: Vec<Slot>,
    /// The number of the function being written: each `clear` starts another.
    function: u32,
    /// How many slots it took, and a bit for each of them that says it is released.
    taken: u32,
    released: Vec<u64>,
}

impl Slots {
    pub(super) fn clear(&mut self) {
        self.end = 0;
        self.free.clear();
        self.function = self.function.wrapping_add(1).max(1);
        self.taken = 0;
        self.released.clear();
    }

    /// A slot of this function with a number of its own, so a release of an earlier one is seen.
    fn number(&mut self, offset: u32, size: u32) -> Option<Slot> {
        let id = self.taken;
        self.taken = id.checked_add(1)?;
        if id.is_multiple_of(64) {
            self.released.push(0);
        }
        Some(Slot { offset, size, function: self.function, id })
    }

    /// Room at the bottom, before any slot. `None` if there is a slot already.
    pub(super) fn outgoing(&mut self, bytes: u32) -> Option<()> {
        let bytes = bytes.checked_next_multiple_of(16).filter(|b| *b <= LARGEST)?;
        if self.end > 0 {
            return None;
        }
        self.end = bytes;
        Some(())
    }

    /// `align` is a power of two up to 16, which is what the stack pointer has.
    pub(super) fn take(&mut self, size: u32, align: u32) -> Option<Slot> {
        if !align.is_power_of_two() || align > 16 {
            return None;
        }
        if let Some(i) = self.free.iter().rposition(|s| s.size == size && s.offset.is_multiple_of(align)) {
            let again = self.free.swap_remove(i);
            return self.number(again.offset, again.size);
        }
        let offset = self.end.checked_next_multiple_of(align)?;
        self.end = offset.checked_add(size).filter(|end| *end <= LARGEST)?;
        self.number(offset, size)
    }

    /// `None` if it is released already, or isn't this function's: another's could overlap one that is live here.
    pub(super) fn release(&mut self, slot: Slot) -> Option<()> {
        if slot.function != self.function || slot.id >= self.taken {
            return None;
        }
        let word = self.released.get_mut(slot.id as usize / 64)?;
        let bit = 1 << (slot.id % 64);
        if *word & bit != 0 {
            return None;
        }
        *word |= bit;
        if self.free.len() < FREE {
            self.free.push(slot);
        }
        Some(())
    }

    pub(super) fn frame(&self, saved: u16) -> Frame {
        Frame { saved, locals: self.end.next_multiple_of(16) }
    }
}

/// The bit of a callee-saved register's pair in `Prologue::saved`.
pub(super) fn saved_bit(r: Reg) -> Option<u16> {
    let pair = r.number().checked_sub(X19.number())? / 2;
    (pair < 5).then(|| 1 << pair)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    /// As in `Prologue::saved`.
    pub(super) saved: u16,
    /// Slots and outgoing arguments: a multiple of 16.
    locals: u32,
}

/// A few instructions. One that couldn't be encoded makes all of them bad.
#[derive(Debug)]
pub(super) struct Few {
    list: [Inst; MOST],
    len: usize,
    bad: bool,
}

impl Few {
    fn new() -> Self {
        Self { list: [ret(); MOST], len: 0, bad: false }
    }

    fn put(&mut self, i: Option<Inst>) {
        match (i, self.list.get_mut(self.len)) {
            (Some(i), Some(to)) => {
                *to = i;
                self.len += 1;
            }
            _ => self.bad = true,
        }
    }

    pub(super) fn get(&self) -> Option<&[Inst]> {
        self.list.get(..self.len).filter(|_| !self.bad)
    }

    /// `sub sp, sp, #by`, for less than 16 MiB.
    fn lower(&mut self, by: u32) {
        if by >> 12 > 0 {
            self.put(sub_imm(W64, SP, SP, (by & !0xfff).into()));
        }
        if by & 0xfff > 0 {
            self.put(sub_imm(W64, SP, SP, (by & 0xfff).into()));
        }
    }

    /// Writes to where the stack pointer is: a full stack stops here, at the guard page.
    fn touch(&mut self) {
        self.put(store(Store::B64, ZR, Mem::Offset(SP, 0)));
    }
}

impl Frame {
    pub(super) fn size(self) -> u32 {
        16 + 16 * self.saved.count_ones() + self.locals
    }

    /// The saved pairs, the one at the lowest address last.
    fn pairs(self) -> impl DoubleEndedIterator<Item = (Reg, Reg)> {
        const PAIRS: [(Reg, Reg); 5] = {
            use super::reg::{X20, X21, X22, X23, X24, X25, X26, X27, X28};
            [(X19, X20), (X21, X22), (X23, X24), (X25, X26), (X27, X28)]
        };
        PAIRS.into_iter().enumerate().filter(move |(i, _)| self.saved >> i & 1 == 1).map(|(_, pair)| pair)
    }

    /// The prologue, and after how many of its instructions the frame pointer is set.
    pub(super) fn prologue(self, page: u32) -> (Few, usize) {
        let mut out = Few::new();
        let below = i64::from(self.saved.count_ones()) * 16;
        let push = Mem::Pre(SP, -below - 16);
        for (i, (low, high)) in (0i64..).zip(self.pairs().rev()) {
            out.put(stp(W64, high, low, if i == 0 { push } else { Mem::Offset(SP, 16 * i) }));
        }
        out.put(stp(W64, FP, LR, if below == 0 { push } else { Mem::Offset(SP, below) }));
        out.put(add_imm(W64, FP, SP, below.unsigned_abs()));
        let frame_at = out.len;
        self.make_room(page, &mut out);
        (out, frame_at)
    }

    /// Lowers the stack pointer over the locals. It never passes a page without writing to it, from the top down.
    fn make_room(self, page: u32, out: &mut Few) {
        // `sub` takes a page only as a multiple of 4096, below 16 MiB.
        if !page.is_power_of_two() || page < 4096 || page >> 24 != 0 {
            out.bad = true;
        } else if self.locals <= page - UNPROBED {
            out.lower(self.locals);
        } else {
            let (pages, rest) = (self.locals / page, self.locals % page);
            if pages <= UNROLLED {
                for _ in 0..pages {
                    out.lower(page);
                    out.touch();
                }
            } else {
                for i in constant(X16, pages.into()).into_iter().flatten() {
                    out.put(Some(i));
                }
                out.lower(page);
                out.touch();
                out.put(subs_imm(W64, X16, X16, 1));
                out.put(b_if(Cond::Ne, -12));
            }
            out.lower(rest);
            if rest > page - UNPROBED {
                out.touch();
            }
        }
    }

    /// A return, and after how many of its instructions the caller's frame pointer is back.
    pub(super) fn epilogue(self) -> (Few, usize) {
        let mut out = Few::new();
        let below = i64::from(self.saved.count_ones()) * 16;
        let pop = Mem::Post(SP, below + 16);
        if self.locals > 0 {
            out.put(sub_imm(W64, SP, FP, below.unsigned_abs()));
        }
        out.put(ldp(W64, FP, LR, if below == 0 { pop } else { Mem::Offset(SP, below) }));
        let start = out.len;
        let pairs = self.saved.count_ones();
        for (i, (low, high)) in self.pairs().enumerate() {
            let up = i64::from(pairs) - 1 - i64::try_from(i).unwrap_or(0);
            out.put(ldp(W64, high, low, if up == 0 { pop } else { Mem::Offset(SP, 16 * up) }));
        }
        out.put(Some(ret()));
        (out, start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_slot_of_this_function_that_is_live_can_be_released() {
        let mut slots = Slots::default();
        slots.clear();
        let earlier = slots.take(8, 8).unwrap();
        slots.clear();
        let all: Vec<Slot> = (0..FREE + 2).map(|_| slots.take(8, 8).unwrap()).collect();
        // Another function's slot has an offset that this one uses.
        assert!(all.iter().any(|s| s.offset == earlier.offset));
        assert_eq!((slots.release(earlier), slots.release(Slot::default())), (None, None));
        for s in &all {
            assert_eq!(slots.release(*s), Some(()));
        }
        // The last two weren't remembered, as the list was full, and are still released.
        for s in &all {
            assert_eq!(slots.release(*s), None);
        }
        // One given again is a slot of its own: the old one stays released.
        let again = slots.take(8, 8).unwrap();
        assert_eq!((slots.release(all[FREE - 1]), slots.release(again), slots.release(again)), (None, Some(()), None));
    }

    #[test]
    fn every_frame_has_a_prologue_that_fits_and_an_odd_page_size_has_none() {
        let mut longest = 0;
        for saved in 0..32 {
            for locals in [0, 16, 512, 4096, 0x3c00, 0x4000, 0x7ff0, 0xc000, 0xfff0, 0x1_0000, 0x12_3450, 0x100_0000, LARGEST - 16, LARGEST]
            {
                let frame = Frame { saved, locals };
                for page in [0x1000, 0x4000, 0x1_0000, 0x80_0000] {
                    let (code, frame_at) = frame.prologue(page);
                    let code = code.get().unwrap();
                    assert!(frame_at <= code.len() && (locals > 0 || frame_at == code.len()));
                    longest = longest.max(code.len());
                }
                for page in [0, 0x800, 0x3000, 0x100_0000, 0x8000_0000] {
                    assert!(frame.prologue(page).0.get().is_none());
                }
                let (code, start) = frame.epilogue();
                assert_eq!((code.get().unwrap().len(), start), (start + saved.count_ones() as usize + 1, 1 + usize::from(locals > 0)));
            }
        }
        assert_eq!(longest, MOST);
    }
}
