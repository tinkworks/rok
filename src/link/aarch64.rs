//! Fills the addresses into aarch64 instructions. An address is an offset from the image's start, which is on
//! a 4 KiB page wherever the system loads it.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::bytes::{le32, put};
use crate::artifact::{Reloc, RelocKind, SymbolId};

/// Bytes of a branch, and of any instruction.
pub(super) const INSTRUCTION: u32 = 4;

/// Bytes of a stub.
pub(super) const STUB: u32 = 12;

/// Why an instruction can't hold an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// It is out of reach from here. From another place it may not be.
    Far(&'static str),
    Wrong(&'static str),
}

/// Why a relocation can't be filled in, or the symbol that has no address.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failed {
    /// The symbol that the relocation at this offset names has no address.
    Undefined(u32, SymbolId),
    /// It has no pointer.
    NoPointer(u32, SymbolId),
    At(u32, Refused),
}

/// Fills in the relocations of an artifact that will be at `at`. Addresses from `data` on are constants; those
/// before are functions, and what follows a function's address may not be its code. `pointer` says where the pointer
/// to an import is.
pub(super) fn relocate(
    code: &mut [u8],
    at: u32,
    relocs: &[Reloc],
    data: u32,
    address: impl Fn(SymbolId) -> Option<u32>,
    pointer: impl Fn(SymbolId) -> Option<u32>,
) -> Result<(), Failed> {
    for r in relocs {
        let bad = |why| Failed::At(r.offset, Refused::Wrong(why));
        let place = at.checked_add(r.offset).filter(|p| p.is_multiple_of(INSTRUCTION)).ok_or(bad("it is not on an instruction"))?;
        let old = le32(code, r.offset).ok_or(bad("it is outside the code"))?;
        let target = || {
            let target = address(r.target).ok_or(Failed::Undefined(r.offset, r.target))?;
            if r.addend != 0 && target < data {
                return Err(bad("only data takes an addend, not a function"));
            }
            target.checked_add_signed(r.addend).ok_or(bad("its target is outside the image"))
        };
        let pointer = || {
            let pointer = pointer(r.target).ok_or(Failed::NoPointer(r.offset, r.target))?;
            if r.addend == 0 { Ok(pointer) } else { Err(bad("an import's pointer takes no addend")) }
        };
        // One match, as a program has very many of these.
        let new = match r.kind {
            RelocKind::Call => call(old, place, target()?),
            RelocKind::Page => page(old, place, target()?),
            RelocKind::PageOffset => page_offset(old, target()?),
            RelocKind::PointerPage => page(old, place, pointer()?),
            RelocKind::PointerPageOffset if old & 0xffc0_0000 != 0xf940_0000 => {
                Err(Refused::Wrong("a pointer's page offset must be an `ldr` of 8 bytes"))
            }
            RelocKind::PointerPageOffset => page_offset(old, pointer()?),
            RelocKind::PcRel32 => Err(Refused::Wrong("`PcRel32` is x86-64's: arm64 reaches data by `Page` and `PageOffset`")),
        };
        let new = new.map_err(|why| Failed::At(r.offset, why))?;
        put(code, r.offset, &new.to_le_bytes()).ok_or(bad("it is outside the code"))?;
    }
    Ok(())
}

/// `b` from `place` to `target`.
pub(super) fn branch(place: u32, target: u32) -> Result<u32, Refused> {
    call(0x1400_0000, place, target)
}

/// A jump through the pointer at `pointer`: `adrp x16`, `ldr x16, [x16]`, `br x16`.
pub(super) fn stub(at: u32, pointer: u32) -> Result<[u32; 3], Refused> {
    Ok([page(0x9000_0010, at, pointer)?, page_offset(0xf940_0210, pointer)?, 0xd61f_0200])
}

fn call(old: u32, place: u32, target: u32) -> Result<u32, Refused> {
    if old & 0x7c00_0000 != 0x1400_0000 {
        return Err(Refused::Wrong("a call must be a `bl` or `b`"));
    }
    let by = i64::from(target).wrapping_sub(i64::from(place));
    if by & 3 != 0 {
        return Err(Refused::Wrong("a call's target is not an instruction"));
    }
    let field = signed(by >> 2, 26).ok_or(Refused::Far("a call reaches 128 MiB, and its target is farther"))?;
    Ok((old & 0xfc00_0000) | field)
}

fn page(old: u32, place: u32, target: u32) -> Result<u32, Refused> {
    if old & 0x9f00_0000 != 0x9000_0000 {
        return Err(Refused::Wrong("a page must be an `adrp`"));
    }
    let by = i64::from(target >> 12).wrapping_sub(i64::from(place >> 12));
    let field = signed(by, 21).ok_or(Refused::Far("the page is too far"))?;
    Ok((old & 0x9f00_001f) | ((field & 3) << 29) | ((field >> 2) << 5))
}

fn page_offset(old: u32, target: u32) -> Result<u32, Refused> {
    let low = target & 0xfff;
    let scale = if old & 0xffc0_0000 == 0x9100_0000 {
        0
    } else if old & 0x3b00_0000 == 0x3900_0000 {
        // The size field, and 16 bytes for a whole vector register.
        if old & 0xc480_0000 == 0x0480_0000 { 4 } else { old >> 30 }
    } else {
        return Err(Refused::Wrong("a page offset must be an `add`, or a load or store with an unsigned offset"));
    };
    if low & (1u32 << scale).wrapping_sub(1) != 0 {
        return Err(Refused::Wrong("the address isn't aligned for this load or store"));
    }
    Ok((old & 0xffc0_03ff) | ((low >> scale) << 10))
}

/// `n` as a two's-complement field of `bits`, or `None` if it doesn't fit.
fn signed(n: i64, bits: u32) -> Option<u32> {
    let half = 1i64.checked_shl(bits.checked_sub(1)?)?;
    let mask = half.checked_mul(2)?.checked_sub(1)?;
    if (half.checked_neg()?..half).contains(&n) { u32::try_from(n & mask).ok() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_match_what_the_system_assembler_writes() {
        // clang -c, then otool -tv: bl .+8, bl .-4, b .-4.
        assert_eq!(call(0x9400_0000, 0x1000, 0x1008), Ok(0x9400_0002));
        assert_eq!(call(0x9400_0000, 0x1000, 0xffc), Ok(0x97ff_ffff));
        assert_eq!(branch(0x1000, 0xffc), Ok(0x17ff_ffff));
        // adrp x1 to the third page on, and to the page before.
        assert_eq!(page(0x9000_0001, 0x1ffc, 0x4000), Ok(0xf000_0001));
        assert_eq!(page(0x9000_0001, 0x2000, 0x1fff), Ok(0xf0ff_ffe1));
        // add x1, x1, #0x123; ldr x0, [x1, #0x128]; ldrb w0, [x1, #0x123]; ldr q0, [x1, #0x120].
        assert_eq!(page_offset(0x9100_0021, 0x5123), Ok(0x9104_8c21));
        assert_eq!(page_offset(0xf940_0020, 0x5128), Ok(0xf940_9420));
        assert_eq!(page_offset(0x3940_0020, 0x5123), Ok(0x3944_8c20));
        assert_eq!(page_offset(0x3dc0_0020, 0x5120), Ok(0x3dc0_4820));
    }

    #[test]
    fn the_last_address_in_reach_is_accepted_and_the_next_refused() {
        let far = 128 << 20;
        assert!(call(0x9400_0000, 0, far - 4).is_ok() && call(0x9400_0000, 0, far).is_err());
        assert!(call(0x9400_0000, far, 0).is_ok() && call(0x9400_0000, far + 4, 0).is_err());
        assert_eq!((signed(-(1 << 20), 21), signed(1 << 20, 21)), (Some(1 << 20), None));
    }

    #[test]
    fn what_is_not_the_expected_instruction_is_refused() {
        const NOP: u32 = 0xd503_201f;
        assert!(call(NOP, 0, 8).is_err() && page(NOP, 0, 8).is_err() && page_offset(NOP, 8).is_err());
        assert!(call(0x9400_0000, 0, 6).is_err(), "between two instructions");
        assert!(page_offset(0xf940_0020, 0x5123).is_err(), "an 8-byte load from an odd address");

        let mut symbols = crate::artifact::Artifacts::new(crate::target::Target::AARCH64_MACOS);
        let target = symbols.intern("f", crate::artifact::Origin::Rok).unwrap();
        let r = Reloc { offset: 0, kind: RelocKind::Call, target, addend: 0 };
        let relocated = |r: Reloc, at, data, to| relocate(&mut 0x9400_0000u32.to_le_bytes(), at, &[r], data, |_| to, |_| None);
        // As constants, which take addends.
        let run = |r, at, to| relocated(r, at, 0, to);
        assert_eq!(run(r, 0, Some(8)), Ok(()));
        assert_eq!(run(Reloc { addend: 4, ..r }, 0, Some(8)), Ok(()));
        assert_eq!(relocated(r, 0, 12, Some(8)), Ok(()));
        assert!(matches!(relocated(Reloc { addend: 4, ..r }, 0, 12, Some(8)), Err(Failed::At(0, Refused::Wrong(_)))));
        assert_eq!(run(r, 0, None), Err(Failed::Undefined(0, target)));
        for (r, at, to) in [
            (Reloc { offset: 2, ..r }, 0, 8),
            (Reloc { offset: 4, ..r }, 0, 8),
            (Reloc { offset: u32::MAX, ..r }, 8, 8),
            (Reloc { addend: -12, ..r }, 0, 8),
            (Reloc { addend: i32::MAX, ..r }, 0, u32::MAX),
            (Reloc { kind: RelocKind::PcRel32, ..r }, 0, 8),
        ] {
            assert!(matches!(run(r, at, Some(to)), Err(Failed::At(..))), "{r:?}");
        }
    }
}
