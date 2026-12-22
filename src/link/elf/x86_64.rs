//! Fills addresses into x86-64 instructions. Every address is relative to the instruction, so the image works
//! wherever the system loads it.
//!
//! `RelocKind` names aarch64's instructions, and none is x86-64's yet. Until it has its own (docs/link.md), a
//! relocation's offset is that of the 32-bit field, and:
//!
//! - `Call` is the displacement of `call`, `jmp` or a conditional `jmp`, from the end of the instruction;
//! - `PageOffset` is that of a RIP-relative operand, `[rip + disp32]`, which ends its instruction: there is no
//!   immediate after it;
//! - `Page` is refused, as x86-64 has no instruction that takes a page, and so are `PointerPage` and
//!   `PointerPageOffset`, as a static executable imports nothing.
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
        if r.addend != 0 && target < data {
            return Err(bad("only data takes an addend, not a function"));
        }
        let target = target.checked_add_signed(r.addend).ok_or(bad("its target is outside the image"))?;
        le32(code, r.offset).ok_or(bad("it is outside the code"))?;
        let before = |n: u32| r.offset.checked_sub(n).and_then(|i| code.get(i as usize)).copied();
        let fits = match r.kind {
            RelocKind::Call => matches!(before(1), Some(0xe8 | 0xe9)) || before(2) == Some(0x0f) && matches!(before(1), Some(0x80..=0x8f)),
            RelocKind::PageOffset => before(1).is_some_and(|modrm| modrm & 0xc7 == 0x05),
            RelocKind::Page => return Err(bad("x86-64 has no page: address data with `PageOffset`, RIP-relative")),
            RelocKind::PointerPage | RelocKind::PointerPageOffset => {
                return Err(bad("a Linux executable imports nothing, so it has no pointers"));
            }
        };
        if !fits {
            return Err(bad(match r.kind {
                RelocKind::Call => "a call must be a `call`, `jmp` or `jcc` with a 32-bit displacement",
                _ => "an address must be a RIP-relative operand, `[rip + disp32]`",
            }));
        }
        let end = at.checked_add(r.offset).and_then(|p| p.checked_add(FIELD)).ok_or(bad("it is outside the image"))?;
        let field = displacement(end, target).map_err(|why| Failed::At(r.offset, why))?;
        put(code, r.offset, &field.to_le_bytes()).ok_or(bad("it is outside the code"))?;
    }
    Ok(())
}

/// From the end of the instruction at `end` to `target`.
fn displacement(end: u32, target: u32) -> Result<i32, Refused> {
    let by = i64::from(target).wrapping_sub(i64::from(end));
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
        // jne 0xff0.
        let mut code = [0xe8, 0, 0, 0, 0, 0x48, 0x8d, 0x35, 0, 0, 0, 0, 0x0f, 0x85, 0, 0, 0, 0];
        for (r, to) in
            [(reloc(RelocKind::Call, 1, 0), 0x1100), (reloc(RelocKind::PageOffset, 8, 8), 0x2000), (reloc(RelocKind::Call, 14, 0), 0xff0)]
        {
            relocate(&mut code, 0x1000, &[r], 0x2000, |_| Some(to)).unwrap();
        }
        assert_eq!(code, [0xe8, 0xfb, 0, 0, 0, 0x48, 0x8d, 0x35, 0xfc, 0x0f, 0, 0, 0x0f, 0x85, 0xde, 0xff, 0xff, 0xff]);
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
        // Not a call, not at its field, a page, a function with an addend, and a field cut short.
        assert!(wrong(run(vec![0x90, 0, 0, 0, 0], reloc(RelocKind::Call, 1, 0), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 0, 0), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Page, 1, 0), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::PointerPage, 1, 0), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::PointerPageOffset, 1, 0), 0, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 1, 4), 16, Some(8))));
        assert!(wrong(run(call.clone(), reloc(RelocKind::Call, 2, 0), 0, Some(8))));
        // A RIP-relative operand, and one that uses a register instead.
        assert_eq!(run(vec![0x48, 0x8d, 0x35, 0, 0, 0, 0], reloc(RelocKind::PageOffset, 3, 4), 0, Some(8)), Ok(()));
        assert!(wrong(run(vec![0x48, 0x8d, 0x36, 0, 0, 0, 0], reloc(RelocKind::PageOffset, 3, 0), 0, Some(8))));
        let r = reloc(RelocKind::Call, 1, 0);
        assert_eq!(run(call, r, 0, None), Err(Failed::Undefined(1, r.target)));
    }
}
