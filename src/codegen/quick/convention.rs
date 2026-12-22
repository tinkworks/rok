//! How a function gets its arguments and gives its result: Apple's C convention for arm64, between rok's functions
//! too. This file is the only one that knows it. What rok adds: a number is widened to 64 bits by whoever makes it, not
//! to 32, an array goes as a struct of the same bytes would, and `EXIT` says how a function with exits was left.

use crate::codegen::arm64::reg::{Reg, X0, X1, X2, X3, X4, X5, X6, X7, X8};

/// The registers for arguments, and from the first on for a result.
pub(super) const ARGUMENTS: [Reg; 8] = [X0, X1, X2, X3, X4, X5, X6, X7];
/// Where a result in memory goes: the caller puts the address here.
pub(super) const RESULT: Reg = X8;
/// 0 if a function with exits returned, or the exit's number.
pub(super) const EXIT: Reg = X8;

/// The most bytes that go in registers. More are in memory, and their address is passed.
const IN_REGISTERS: u64 = 16;

/// Where one argument is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pass {
    /// It has no bytes.
    Nothing,
    /// In this one of `ARGUMENTS`, and in the next if it has two words.
    Registers(usize),
    /// This far from the stack pointer at the call.
    Stack(u32),
    /// Its address is in this register. The copy there is the callee's.
    Address(usize),
    /// Its address is this far from the stack pointer at the call.
    StackAddress(u32),
}

/// Gives the arguments of a call their places, one after the other.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Places {
    registers: usize,
    stack: u32,
}

impl Places {
    /// The next one's place. `scalar`: a number, which takes only its own size on the stack.
    pub(super) fn next(&mut self, size: u64, scalar: bool) -> Pass {
        if size == 0 {
            return Pass::Nothing;
        }
        if size > IN_REGISTERS {
            return match self.words(1) {
                Some(r) => Pass::Address(r),
                None => Pass::StackAddress(self.push(8)),
            };
        }
        match self.words(if size > 8 { 2 } else { 1 }) {
            Some(r) => Pass::Registers(r),
            None if scalar => Pass::Stack(self.push(if size <= 4 { size.next_power_of_two() } else { 8 })),
            None if size > 8 => {
                let first = self.push(8);
                self.push(8);
                Pass::Stack(first)
            }
            None => Pass::Stack(self.push(8)),
        }
    }

    /// Registers for all of it. If they run out, no later argument gets one either.
    fn words(&mut self, n: usize) -> Option<usize> {
        let first = self.registers;
        if first + n > ARGUMENTS.len() {
            self.registers = ARGUMENTS.len();
            return None;
        }
        self.registers += n;
        Some(first)
    }

    fn push(&mut self, size: u64) -> u32 {
        let size = u32::try_from(size).unwrap_or(8);
        let at = self.stack.next_multiple_of(size);
        self.stack = at + size;
        at
    }

    /// What all of them take on the stack.
    pub(super) fn stack(self) -> u32 {
        self.stack
    }
}

/// Whether a result of this size is written to memory, at the address in `RESULT`.
pub(super) fn in_memory(size: u64) -> bool {
    size > IN_REGISTERS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(sizes: &[(u64, bool)]) -> (Vec<Pass>, u32) {
        let mut p = Places::default();
        (sizes.iter().map(|&(size, scalar)| p.next(size, scalar)).collect(), p.stack())
    }

    #[test]
    fn arguments_go_where_c_puts_them() {
        use Pass::*;
        let word = (8, true);
        assert_eq!(places(&[word, (16, false), (0, false), (3, false), (17, false)]).0, [
            Registers(0),
            Registers(1),
            Nothing,
            Registers(3),
            Address(4)
        ]);
        // Two words that don't fit in what is left go to the stack, and so does everything after them.
        let mut all = vec![word; 7];
        all.extend([(16, false), word, (1, true), (4, true), (1, true), (24, false), (3, false)]);
        let (found, stack) = places(&all);
        assert_eq!(found[7..], [Stack(0), Stack(16), Stack(24), Stack(28), Stack(32), StackAddress(40), Stack(48)]);
        assert_eq!(stack, 56);
        assert!(in_memory(17) && !in_memory(16));
    }
}
