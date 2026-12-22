//! A number in a register, in the fewest instructions that `movz`, `movn`, `movk`, one `orr` with a logical immediate
//! and `orr` of a register with itself can do it in: never more than four. Now and then two logical immediates would
//! take one less. Clang looks for those; here it isn't worth the search.

use super::encode::{Inst, Shift, W32, W64, Width, movk, movn, movz, orr, orr_imm};
use super::reg::{Reg, ZR};

/// The instructions, in order. The rest of the array is `None`.
type Sequence = [Option<Inst>; 4];

/// The instructions that put `value` into `d`. For a 32-bit number, `value` is that number with zeros above, as
/// a `W32` operation leaves it.
#[inline]
pub fn constant(d: Reg, value: u64) -> Sequence {
    match u16::try_from(value) {
        Ok(small) => [movz(W64, d, small, 0), None, None, None],
        Err(_) => large(d, value),
    }
}

fn half(value: u64, i: u32) -> u16 {
    let b = value.to_le_bytes();
    let at = 2 * i as usize;
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn with_half(value: u64, i: u32, new: u16) -> u64 {
    value & !(0xffff << (16 * i)) | u64::from(new) << (16 * i)
}

fn large(d: Reg, value: u64) -> Sequence {
    let halves = [0, 1, 2, 3].map(|i| half(value, i));
    let count = |of: u16| halves.iter().filter(|h| **h == of).count();
    let (zeros, ones) = (count(0), count(0xffff));
    let narrow = value >> 32 == 0;
    // One.
    if value == u64::MAX || value == 0xffff_ffff {
        return [movn(if narrow { W32 } else { W64 }, d, 0, 0), None, None, None];
    }
    if zeros == 3 {
        return moves(W64, d, value, false);
    }
    if ones == 3 {
        return moves(W64, d, value, true);
    }
    if narrow && ones == 1 {
        return moves(W32, d, value, true);
    }
    let one = if narrow { orr_imm(W32, d, ZR, value) } else { orr_imm(W64, d, ZR, value) };
    if one.is_some() {
        return [one, None, None, None];
    }
    // Two.
    if zeros == 2 {
        return moves(W64, d, value, false);
    }
    if ones == 2 {
        return moves(W64, d, value, true);
    }
    for i in 0..4 {
        for with in others(halves, i) {
            if let Some(first) = orr_imm(W64, d, ZR, with_half(value, i, with)) {
                return [Some(first), movk(W64, d, half(value, i), i), None, None];
            }
        }
    }
    // Three.
    if zeros == 1 {
        return moves(W64, d, value, false);
    }
    if ones == 1 {
        return moves(W64, d, value, true);
    }
    if value >> 32 == value & 0xffff_ffff {
        let [a, b, ..] = constant(d, value >> 32);
        return [a, b, orr(W64, d, d, d).shifted(Shift::Lsl, 32), None];
    }
    for i in 0..4 {
        for with in others(halves, i) {
            let value = with_half(value, i, with);
            for k in i + 1..4 {
                for with in others(halves, k) {
                    if let Some(first) = orr_imm(W64, d, ZR, with_half(value, k, with)) {
                        return [Some(first), movk(W64, d, halves[i as usize], i), movk(W64, d, halves[k as usize], k), None];
                    }
                }
            }
        }
    }
    moves(W64, d, value, false)
}

/// What half `i` could be instead, for the whole to be a logical immediate: nothing but zeros or ones, or, where it
/// repeats, one of the others.
fn others(halves: [u16; 4], i: u32) -> [u16; 4] {
    let other = |by: usize| halves[(i as usize + by) % 4];
    [0, 0xffff, other(2), other(1)]
}

/// `movz`, or `movn` if most halves are ones, and a `movk` for each other half.
fn moves(w: Width, d: Reg, value: u64, inverted: bool) -> Sequence {
    let rest = if inverted { 0xffff } else { 0 };
    let mut out = [None; 4];
    let mut used = 0;
    for i in 0..w.bits() / 16 {
        let h = half(value, i);
        if h == rest {
            continue;
        }
        out[used] = match (used, inverted) {
            (0, true) => movn(w, d, !h, i),
            (0, false) => movz(w, d, h, i),
            _ => movk(w, d, h, i),
        };
        used += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::reg::X3;
    use super::*;

    /// What the instructions leave in the register, read back from their bits alone.
    fn run(sequence: Sequence) -> (u64, usize) {
        let mut x = 0xdead_beef_dead_beef_u64;
        let words: Vec<u32> = sequence.iter().map_while(|i| i.map(Inst::word)).collect();
        assert_eq!(words.len(), sequence.iter().flatten().count(), "no gap");
        for w in &words {
            assert_eq!(w & 31, 3);
            let mask = if w >> 31 == 1 { u64::MAX } else { 0xffff_ffff };
            let (shift, imm) = (16 * ((w >> 21) & 3), u64::from((w >> 5) & 0xffff));
            x = mask
                & match w & 0x7f80_0000 {
                    0x5280_0000 => imm << shift,
                    0x1280_0000 => !(imm << shift),
                    0x7280_0000 => x & !(0xffff << shift) | imm << shift,
                    0x3200_0000 => super::super::encode::tests::unmasked(*w),
                    0x2a00_0000 => {
                        assert_eq!(*w, 0xaa03_8063, "orr x3, x3, x3, lsl #32");
                        x | x << 32
                    }
                    _ => panic!("{w:#x}"),
                };
        }
        (x, words.len())
    }

    #[test]
    fn a_constant_is_what_its_instructions_make_in_as_many_of_them_as_clang_uses_or_rarely_one_more() {
        let (mut fewer, mut more) = (0, Vec::new());
        for line in include_str!("constants.txt").lines().filter(|l| !l.starts_with('#')) {
            let (value, clang) = line.split_once(' ').unwrap();
            let (value, clang) = (u64::from_str_radix(value, 16).unwrap(), clang.parse::<usize>().unwrap());
            let (made, count) = run(constant(X3, value));
            assert_eq!(made, value, "{value:#x}");
            fewer += usize::from(count < clang);
            if count > clang {
                more.push(value);
                assert_eq!((clang, count), (2, 3), "{value:#x}");
            }
        }
        // Of 1568, most of them picked for their edges.
        assert_eq!(more.len(), 36, "{more:#x?}");
        assert!(fewer < 20, "{fewer} are shorter than clang's: is the table right?");
    }

    #[test]
    fn model_every_mix_of_edge_halves_is_what_its_instructions_make() {
        let edges = [0, 1, 0x7fff, 0x8000, 0xff00, 0xfffe, 0xffff, 0x1234];
        let mut counts = [0; 5];
        for i in 0..8usize.pow(4) {
            let value = (0..4).fold(0, |v, k| v << 16 | edges[i / 8usize.pow(k) % 8]);
            let (made, count) = run(constant(X3, value));
            assert_eq!(made, value, "{value:#x}");
            counts[count] += 1;
        }
        assert!(counts[0] == 0 && counts[1..].iter().all(|n| *n > 50), "{counts:?}");
    }
}
