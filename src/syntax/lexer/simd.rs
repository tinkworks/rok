//! The byte classes of 64 bytes at a time with the CPU's vector instructions: NEON on aarch64, AVX2
//! or SSE2 on `x86_64`. The one module that may use `unsafe` (AGENTS.md, "Unsafe boundaries"). An
//! `unsafe` block here does one of two things: it loads a vector from an array whose length the type
//! gives, or it calls a function that needs an instruction set the CPU is known to have, because the
//! build enables it (NEON, SSE2) or because the CPU was asked at run time (AVX2). Each path gives the
//! same classes as the scalar engine, which the tests check on every byte value in every position.

use super::Class64;
#[cfg(test)]
use super::Classify;

/// A path that this CPU can run: only this module makes one, after checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::syntax) struct Isa(Path);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    Neon,
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    Sse2,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

/// The path of the baseline vector unit, when the build enables it: NEON on aarch64, SSE2 on `x86_64`.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
const BASELINE: Option<Isa> = Some(Isa(Path::Neon));
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
const BASELINE: Option<Isa> = Some(Isa(Path::Sse2));
#[cfg(not(any(all(target_arch = "aarch64", target_feature = "neon"), all(target_arch = "x86_64", target_feature = "sse2"))))]
const BASELINE: Option<Isa> = None;

/// AVX2, if this CPU has it: asked at run time (the standard library caches the answer).
fn avx2() -> Option<Isa> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        return Some(Isa(Path::Avx2));
    }
    None
}

/// The fastest path this CPU has, or `None` for the scalar one.
pub(in crate::syntax) fn best() -> Option<Isa> {
    avx2().or(BASELINE)
}

/// Every path this CPU can run, so that tests compare each of them with the scalar one.
#[cfg(test)]
pub(in crate::syntax) fn available() -> Vec<Isa> {
    BASELINE.into_iter().chain(avx2()).collect()
}

/// The classes of `b` with `isa`, as `super::classes` gives them.
pub(in crate::syntax) fn classes(isa: Isa, b: &[u8]) -> Vec<Class64> {
    match isa.0 {
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        Path::Neon => super::classes(b, neon::Neon),
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        Path::Sse2 => super::classes(b, sse2::Sse2),
        #[cfg(target_arch = "x86_64")]
        Path::Avx2 => super::classes(b, avx2::Avx2(())),
    }
}

/// The classes of one block with `isa`, for the tests that compare it with the scalar engine.
#[cfg(test)]
pub(in crate::syntax) fn classify(isa: Isa, block: &[u8; 64]) -> Class64 {
    match isa.0 {
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        Path::Neon => neon::Neon.classify(block),
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        Path::Sse2 => sse2::Sse2.classify(block),
        #[cfg(target_arch = "x86_64")]
        Path::Avx2 => avx2::Avx2(()).classify(block),
    }
}

/// A class lookup per byte, 16 at a time, from the class table in eight vectors.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon {
    use core::arch::aarch64::{
        uint8x16_t, uint8x16x4_t, vcombine_u8, vcreate_u8, vdupq_n_u8, veorq_u8, vget_lane_u64, vld4q_u8, vorrq_u8, vqtbl4q_u8,
        vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16, vsriq_n_u8, vtstq_u8,
    };

    use super::super::{Class64, Classify, NL, PLAIN, SPACE, WORD, byte_class};

    /// The class table of bytes 0 to 127 as 16 words of eight bytes, little-endian.
    const TABLE: [u64; 16] = {
        let mut t = [0u64; 16];
        let mut c = 0usize;
        while c < 128 {
            #[expect(clippy::cast_possible_truncation, reason = "c < 128")]
            let class = byte_class(c as u8) as u64;
            t[c / 8] |= class << (8 * (c % 8));
            c += 1;
        }
        t
    };

    #[inline]
    #[target_feature(enable = "neon")]
    fn vector(lo: u64, hi: u64) -> uint8x16_t {
        vcombine_u8(vcreate_u8(lo), vcreate_u8(hi))
    }

    /// One bit a byte, in order, from four vectors loaded by `vld4q_u8`, where only bit 7 of each byte
    /// counts: byte `4 j + k` of the block is byte `j` of vector `k`, and comes out as bit `4 j + k`.
    #[inline]
    #[target_feature(enable = "neon")]
    fn movemask(v: [uint8x16_t; 4]) -> u64 {
        let t0 = vsriq_n_u8::<1>(v[1], v[0]);
        let t1 = vsriq_n_u8::<1>(v[3], v[2]);
        let t2 = vsriq_n_u8::<2>(t1, t0);
        let t3 = vsriq_n_u8::<4>(t2, t2);
        vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(t3))))
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn bits(classes: [uint8x16_t; 4], class: u8) -> u64 {
        let m = vdupq_n_u8(class);
        movemask(classes.map(|c| vtstq_u8(c, m)))
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn classify(block: &[u8; 64]) -> Class64 {
        // The table of bytes 0 to 63 and of 64 to 127. Bytes from 128 are in neither, and `vqtbl4q_u8`
        // gives 0 for them, the class of a byte that is none of these. Constants: inlined into a loop,
        // they are made once, before it.
        let [t0, t1, t2, t3, t4, t5, t6, t7, t8, t9, t10, t11, t12, t13, t14, t15] = TABLE;
        let lo = uint8x16x4_t(vector(t0, t1), vector(t2, t3), vector(t4, t5), vector(t6, t7));
        let hi = uint8x16x4_t(vector(t8, t9), vector(t10, t11), vector(t12, t13), vector(t14, t15));
        // SAFETY: `block` is a reference to 64 bytes, all of which `vld4q_u8` reads, and it needs no
        // alignment.
        let v = unsafe { vld4q_u8(block.as_ptr()) };
        let flip = vdupq_n_u8(0x40);
        let class = |x: uint8x16_t| vorrq_u8(vqtbl4q_u8(lo, x), vqtbl4q_u8(hi, veorq_u8(x, flip)));
        let classes = [class(v.0), class(v.1), class(v.2), class(v.3)];
        Class64::new(bits(classes, WORD), bits(classes, SPACE), bits(classes, PLAIN), bits(classes, NL))
    }

    #[derive(Clone, Copy)]
    pub(in super::super) struct Neon;

    impl Classify for Neon {
        #[inline]
        fn classify(self, block: &[u8; 64]) -> Class64 {
            // SAFETY: the build enables NEON for every function (`cfg(target_feature = "neon")`).
            unsafe { classify(block) }
        }
    }
}

/// The classes by comparisons, 16 or 32 bytes at a time: SSE2 has no byte shuffle to look them up.
#[cfg(target_arch = "x86_64")]
macro_rules! compare {
    ($v:ident, $set1:ident, $or:ident, $and:ident, $eq:ident, $min:ident, $sub:ident) => {{
        let eq = |c: u8| $eq($v, $set1(i8::from_ne_bytes([c])));
        let below = |x, n: u8| {
            let n = $set1(i8::from_ne_bytes([n]));
            $eq($min(x, n), x)
        };
        let lower = $or($v, $set1(0x20));
        let letter = below($sub(lower, $set1(0x61)), 25);
        let digit = below($sub($v, $set1(0x30)), 9);
        let word = $or($or(letter, digit), eq(b'_'));
        let nl = eq(b'\n');
        let space = $or($or(eq(b' '), nl), $or(eq(b'\t'), eq(b'\r')));
        // `(` and `)`, `:` and `;` differ in bit 0; `[` and `{`, `]` and `}` in bit 5.
        let pair = $and($v, $set1(i8::from_ne_bytes([0xFE])));
        let pairs = $or($eq(pair, $set1(0x28)), $eq(pair, $set1(0x3A)));
        let brackets = $or($eq(lower, $set1(0x7B)), $eq(lower, $set1(0x7D)));
        let plain = $or($or(pairs, brackets), eq(b','));
        [word, space, plain, nl]
    }};
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod sse2 {
    use core::arch::x86_64::{
        __m128i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_min_epu8, _mm_movemask_epi8, _mm_or_si128, _mm_set1_epi8, _mm_sub_epi8,
    };

    use super::super::{Class64, Classify};

    #[inline]
    #[target_feature(enable = "sse2")]
    fn masks(v: __m128i) -> [u16; 4] {
        compare!(v, _mm_set1_epi8, _mm_or_si128, _mm_and_si128, _mm_cmpeq_epi8, _mm_min_epu8, _mm_sub_epi8)
            .map(|m| u16::try_from(_mm_movemask_epi8(m) & 0xFFFF).unwrap_or(0))
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    fn classify(block: &[u8; 64]) -> Class64 {
        let mut out = [0u64; 4];
        for (k, part) in (0u32..).zip(block.as_chunks::<16>().0) {
            // SAFETY: `part` is a reference to 16 bytes, which `_mm_loadu_si128` reads, unaligned.
            let v = unsafe { _mm_loadu_si128(part.as_ptr().cast()) };
            for (o, m) in out.iter_mut().zip(masks(v)) {
                *o |= u64::from(m).wrapping_shl(k.wrapping_mul(16));
            }
        }
        let [word, space, plain, nl] = out;
        Class64::new(word, space, plain, nl)
    }

    #[derive(Clone, Copy)]
    pub(in super::super) struct Sse2;

    impl Classify for Sse2 {
        #[inline]
        fn classify(self, block: &[u8; 64]) -> Class64 {
            // SAFETY: the build enables SSE2 for every function (`cfg(target_feature = "sse2")`).
            unsafe { classify(block) }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use core::arch::x86_64::{
        __m256i, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_min_epu8, _mm256_movemask_epi8, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_sub_epi8,
    };

    use super::super::{Class64, Classify};

    #[inline]
    #[target_feature(enable = "avx2")]
    fn masks(v: __m256i) -> [u32; 4] {
        compare!(v, _mm256_set1_epi8, _mm256_or_si256, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_min_epu8, _mm256_sub_epi8)
            .map(|m| u32::from_ne_bytes(_mm256_movemask_epi8(m).to_ne_bytes()))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn classify(block: &[u8; 64]) -> Class64 {
        let mut out = [0u64; 4];
        for (k, part) in (0u32..).zip(block.as_chunks::<32>().0) {
            // SAFETY: `part` is a reference to 32 bytes, which `_mm256_loadu_si256` reads, unaligned.
            let v = unsafe { _mm256_loadu_si256(part.as_ptr().cast()) };
            for (o, m) in out.iter_mut().zip(masks(v)) {
                *o |= u64::from(m).wrapping_shl(k.wrapping_mul(32));
            }
        }
        let [word, space, plain, nl] = out;
        Class64::new(word, space, plain, nl)
    }

    /// The whole loop in one AVX2 function, so that `classify` is inlined into it: the build doesn't
    /// enable AVX2, so a caller without the attribute can't inline it.
    #[target_feature(enable = "avx2")]
    fn classify_all(blocks: &[[u8; 64]], out: &mut Vec<Class64>) {
        out.extend(blocks.iter().map(|b| classify(b)));
    }

    /// Made only by `classes` and `classify` in `simd`, for an `Isa` of `Path::Avx2`, which only `avx2`
    /// makes.
    #[derive(Clone, Copy)]
    pub(in super::super) struct Avx2(pub(in super::super) ());

    impl Classify for Avx2 {
        #[inline]
        fn classify(self, block: &[u8; 64]) -> Class64 {
            // SAFETY: an `Avx2` is made only for `Path::Avx2`, which `simd::avx2` makes only after
            // `is_x86_feature_detected!("avx2")`.
            unsafe { classify(block) }
        }

        fn classify_all(self, blocks: &[[u8; 64]], out: &mut Vec<Class64>) {
            // SAFETY: as in `classify`.
            unsafe { classify_all(blocks, out) }
        }
    }
}
