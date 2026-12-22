//! Fills addresses into x86-64 instructions. Every address is relative to the instruction, so the image works
//! wherever the system loads it. A relocation's offset is that of its 32-bit field, and:
//!
//! - `Call` is the displacement of `call`, `jmp` or a conditional `jmp`, from the end of the field, which ends the
//!   instruction;
//! - `PcRel32` is the displacement of a RIP-relative operand, `[rip + disp32]`: the target plus the addend minus the
//!   field's own address, as ELF's `R_X86_64_PC32`. Its target is data;
//! - `Page`, `PageOffset`, `PointerPage` and `PointerPageOffset` are arm64's, and refused.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::super::aarch64::{Failed, Refused};
use super::super::bytes::{le32, put};
use crate::artifact::{Reloc, RelocKind, SymbolId};

/// Bytes of the field a relocation fills in.
const FIELD: u32 = 4;

/// Fills in the relocations of an artifact that will be at `at`. Addresses from `data` on are constants; those
/// before are functions, and what follows a function's address may not be its code.
pub(in crate::link) fn relocate(
    code: &mut [u8],
    at: u32,
    relocs: &[Reloc],
    data: u32,
    address: impl Fn(SymbolId) -> Option<u32>,
) -> Result<(), Failed> {
    for r in relocs {
        let target = address(r.target).ok_or(Failed::Undefined(r.offset, r.target))?;
        let bad = |why| Failed::At(r.offset, Refused::Wrong(why));
        le32(code, r.offset).ok_or(bad("it is outside the code"))?;
        let before = |n: u32| r.offset.checked_sub(n).and_then(|i| code.get(i as usize)).copied();
        let field = at.checked_add(r.offset).ok_or(bad("it is outside the image"))?;
        let (fits, from, why) = match r.kind {
            RelocKind::Call => {
                if r.addend != 0 {
                    return Err(bad("a call takes no addend"));
                }
                let call = matches!(before(1), Some(0xe8 | 0xe9)) || before(2) == Some(0x0f) && matches!(before(1), Some(0x80..=0x8f));
                let end = field.checked_add(FIELD).ok_or(bad("it is outside the image"))?;
                (call, end, "a call must be a `call`, `jmp` or `jcc` with a 32-bit displacement")
            }
            RelocKind::PcRel32 => {
                if target < data {
                    return Err(bad("`PcRel32` reaches data, not a function"));
                }
                let rip = before(1).is_some_and(|modrm| modrm & 0xc7 == 0x05);
                (rip, field, "an address must be a RIP-relative operand, `[rip + disp32]`")
            }
            RelocKind::Page | RelocKind::PageOffset | RelocKind::PointerPage | RelocKind::PointerPageOffset => {
                return Err(bad("this kind is arm64's: x86-64 reaches data with `PcRel32`"));
            }
        };
        if !fits {
            return Err(bad(why));
        }
        let target = target.checked_add_signed(r.addend).ok_or(bad("its target is outside the image"))?;
        let field = displacement(from, target).map_err(|why| Failed::At(r.offset, why))?;
        put(code, r.offset, &field.to_le_bytes()).ok_or(bad("it is outside the code"))?;
    }
    Ok(())
}

/// From `from`, the end of the field or the field itself, to `target`.
fn displacement(from: u32, target: u32) -> Result<i32, Refused> {
    let by = i64::from(target).wrapping_sub(i64::from(from));
    i32::try_from(by).map_err(|_| Refused::Far("a 32-bit displacement reaches 2 GiB, and its target is farther"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact::{Artifacts, Origin};
    use crate::target::Target;

    fn reloc(kind: RelocKind, offset: u32, addend: i32) -> Reloc {
        let mut symbols = Artifacts::new(Target::AARCH64_MACOS);
        let target = symbols.intern("f", Origin::Rok).unwrap();
        Reloc { offset, kind, target, addend }
    }

    #[test]
    fn fields_match_what_the_system_assembler_writes() {
        // As `as` and `objdump -d` have them at 0x1000: call 0x1100; lea rsi, [rip + 0xffc], which is 0x2008;
        // jne 0xff0; cmp byte ptr [rip + 0xfe7], 7, which is 0x2000 and has an immediate after the field.
        let mut code = [0xe8, 0, 0, 0, 0, 0x48, 0x8d, 0x35, 0, 0, 0, 0, 0x0f, 0x85, 0, 0, 0, 0, 0x80, 0x3d, 0, 0, 0, 0, 7];
        let relocs = [
            (reloc(RelocKind::Call, 1, 0), 0x1100),
            (reloc(RelocKind::PcRel32, 8, 8 - 4), 0x2000),
            (reloc(RelocKind::Call, 14, 0), 0xff0),
            (reloc(RelocKind::PcRel32, 20, -5), 0x2000),
        ];
        for (r, to) in relocs {
            relocate(&mut code, 0x1000, &[r], 0x2000, |_| Some(to)).unwrap();
        }
        let expected =
            [0xe8, 0xfb, 0, 0, 0, 0x48, 0x8d, 0x35, 0xfc, 0x0f, 0, 0, 0x0f, 0x85, 0xde, 0xff, 0xff, 0xff, 0x80, 0x3d, 0xe7, 0x0f, 0, 0, 7];
        assert_eq!(code, expected);
    }

    #[test]
    fn the_last_address_in_reach_is_accepted_and_the_next_refused() {
        let most = 1u32 << 31;
        assert_eq!(displacement(0, most - 1), Ok(i32::MAX));
        assert!(displacement(0, most).is_err());
        assert_eq!(displacement(most, 0), Ok(i32::MIN));
        assert!(displacement(most + 1, 0).is_err());
    }

    #[test]
    fn what_is_not_the_expected_instruction_is_refused() {
        let run = |mut code: Vec<u8>, r: Reloc, data, to| relocate(&mut code, 0, &[r], data, |_| to);
        let wrong = |result| matches!(result, Err(Failed::At(_, Refused::Wrong(_))));
        let call = vec![0xe8, 0, 0, 0, 0];
        assert_eq!(run(call.clone(), reloc(RelocKind::Call, 1, 0), 0, Some(8)), Ok(()));
        // Not a call, not at its field, arm64's kinds, a call with an addend, even to data, and a field cut short.
        assert!(wrong(run(vec![0x90, 0, 0, 0, 0], reloc(RelocKind::Call, 1, 0), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 0, 0), 0, Some(8))));
        for kind in [RelocKind::Page, RelocKind::PageOffset, RelocKind::PointerPage, RelocKind::PointerPageOffset] {
            assert!(wrong(run(call.clone(), reloc(kind, 1, 0), 0, Some(8))), "{kind:?}");
        }
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 1, 4), 16, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 1, 4), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 2, 0), 0, Some(8))));
        // A RIP-relative operand, one that uses a register instead, and one that reaches a function.
        let lea = vec![0x48, 0x8d, 0x35, 0, 0, 0, 0];
        assert_eq!(run(lea.clone(), reloc(RelocKind::PcRel32, 3, 4), 0, Some(8)), Ok(()));
        assert!(wrong(run(vec![0x48, 0x8d, 0x36, 0, 0, 0, 0], reloc(RelocKind::PcRel32, 3, 0), 0, Some(8))));
        assert!(wrong(run(lea, reloc(RelocKind::PcRel32, 3, -4), 16, Some(8))));
        let r = reloc(RelocKind::Call, 1, 0);
        assert_eq!(run(call, r, 0, None), Err(Failed::Undefined(1, r.target)));
    }
}
