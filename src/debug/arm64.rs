//! Where an aarch64 instruction can go next. The controller reads a function's own code with it to find every way
//! out of a source line, so it covers the branches a rok back end may use (docs/debug.md).
#![deny(clippy::arithmetic_side_effects)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    /// The next instruction.
    Next,
    /// `b`, by this many bytes. With a relocation it is a tail call.
    Jump(i64),
    /// A conditional branch: by this many bytes, or the next instruction.
    Branch(i64),
    /// `bl`
    Call,
    /// `blr`
    CallRegister,
    /// `br`: a jump table or a tail call.
    JumpRegister,
    Return,
    /// `brk` or an undefined instruction: nothing comes after it.
    Trap,
}

/// The signed field of `bits` bits from bit `low` of `w`, in instructions, as bytes.
fn offset(w: u32, low: u32, bits: u32) -> i64 {
    let up = 32_u32.wrapping_sub(low.wrapping_add(bits));
    let field = w.wrapping_shl(up).cast_signed().wrapping_shr(32_u32.wrapping_sub(bits));
    i64::from(field).wrapping_mul(4)
}

pub(super) fn flow(w: u32) -> Flow {
    match w {
        _ if w >> 26 == 0b00_0101 => Flow::Jump(offset(w, 0, 26)),
        _ if w >> 26 == 0b10_0101 => Flow::Call,
        // b.cond, and cbz and cbnz.
        _ if w >> 24 == 0x54 || w & 0x7e00_0000 == 0x3400_0000 => Flow::Branch(offset(w, 5, 19)),
        // tbz and tbnz.
        _ if w & 0x7e00_0000 == 0x3600_0000 => Flow::Branch(offset(w, 5, 14)),
        // Bit 24 is set in the forms that check a signed pointer.
        _ if w >> 25 == 0b110_1011 => match (w >> 21) & 7 {
            0 => Flow::JumpRegister,
            1 => Flow::CallRegister,
            2 => Flow::Return,
            _ => Flow::Trap,
        },
        _ if w >> 21 == 0b110_1010_0001 || w >> 16 == 0 => Flow::Trap,
        _ => Flow::Next,
    }
}

/// An address without the bits above it that pointer signing uses.
pub(super) fn strip(address: u64) -> u64 {
    address & 0x0000_7fff_ffff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodings as `clang -c` and `otool -tv` give them.
    #[test]
    fn every_kind_of_branch_is_known() {
        for (w, expected) in [
            (0xd503_201f, Flow::Next),         // nop
            (0xf940_0129, Flow::Next),         // ldr x9, [x9]
            (0x1400_0002, Flow::Jump(8)),      // b .+8
            (0x17ff_ffff, Flow::Jump(-4)),     // b .-4
            (0x9400_0000, Flow::Call),         // bl
            (0x5400_0040, Flow::Branch(8)),    // b.eq .+8
            (0x54ff_ffe1, Flow::Branch(-4)),   // b.ne .-4
            (0xb400_0054, Flow::Branch(8)),    // cbz x20, .+8
            (0x35ff_ffe0, Flow::Branch(-4)),   // cbnz w0, .-4
            (0x3600_005f, Flow::Branch(8)),    // tbz wzr, #0, .+8
            (0xb707_ffe0, Flow::Branch(-4)),   // tbnz x0, #32, .-4
            (0xd61f_0200, Flow::JumpRegister), // br x16
            (0xd63f_0100, Flow::CallRegister), // blr x8
            (0xd73f_0900, Flow::CallRegister), // blraa x8, x0
            (0xd65f_03c0, Flow::Return),       // ret
            (0xd65f_0bff, Flow::Return),       // retaa
            (0xd420_0020, Flow::Trap),         // brk #1
            (0x0000_0000, Flow::Trap),         // udf #0
        ] {
            assert_eq!(flow(w), expected, "{w:#010x}");
        }
    }
}
