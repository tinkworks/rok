//! A stable 128-bit hash: the same bytes give the same hash on every host and in every run, so it can
//! name a result in a cache shared between worktrees (#13). See docs/query.md.
//!
//! Not cryptographic. The cache is per user, so nobody chooses its inputs to collide; by chance, two
//! different inputs share a hash about once in 2^64 pairs.

use std::fmt;

/// A content hash: of a text, of a query's result, or of what a query read.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hash128(pub u128);

impl fmt::Debug for Hash128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl fmt::Display for Hash128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

const K: [u64; 8] = [
    0xa076_1d64_78bd_642f,
    0xe703_7ed1_a0b4_28db,
    0x8ebc_6af0_9c88_c6e3,
    0x5899_65cc_7537_4cc3,
    0x1d8e_4e27_c47d_124f,
    0x9e37_79b9_7f4a_7c15,
    0xbf58_476d_1ce4_e5b9,
    0x94d0_49bb_1331_11eb,
];

/// The 128-bit product of `a` and `b`, its halves folded together.
#[inline]
fn mix(a: u64, b: u64) -> u64 {
    let r = u128::from(a).wrapping_mul(u128::from(b));
    #[expect(clippy::cast_possible_truncation, reason = "the low and the high half")]
    let (lo, hi) = (r as u64, (r >> 64) as u64);
    lo ^ hi
}

/// Hashes what is written to it, 16 bytes at a time. Each `write_*` call is framed by its length, so
/// `write_bytes(b"ab"); write_bytes(b"c")` and `write_bytes(b"a"); write_bytes(b"bc")` differ.
#[derive(Clone, Copy, Debug)]
pub struct StableHasher {
    a: u64,
    b: u64,
}

impl Default for StableHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StableHasher {
    pub fn new() -> Self {
        Self { a: K[0], b: K[1] }
    }

    #[inline]
    fn absorb(&mut self, w0: u64, w1: u64) {
        let a = mix(w0 ^ self.a ^ K[2], w1 ^ self.b ^ K[3]);
        let b = mix(w1 ^ self.a ^ K[4], w0 ^ self.b ^ K[5]);
        self.a = a;
        self.b = b;
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.absorb(u64::try_from(bytes.len()).unwrap_or(u64::MAX), K[6]);
        let (chunks, rest) = bytes.as_chunks::<16>();
        for c in chunks {
            let (w0, w1) = c.split_at(8);
            self.absorb(word(w0), word(w1));
        }
        if !rest.is_empty() {
            // Zeros after the tail: the length written first tells it from real zeros.
            let (w0, w1) = rest.split_at(rest.len().min(8));
            self.absorb(word(w0), word(w1));
        }
        self
    }

    pub fn write_str(&mut self, s: &str) -> &mut Self {
        self.write_bytes(s.as_bytes())
    }

    pub fn write_u64(&mut self, x: u64) -> &mut Self {
        self.absorb(x, K[7]);
        self
    }

    pub fn write_hash(&mut self, h: Hash128) -> &mut Self {
        #[expect(clippy::cast_possible_truncation, reason = "the low and the high half")]
        let (lo, hi) = (h.0 as u64, (h.0 >> 64) as u64);
        self.absorb(lo, hi);
        self
    }

    pub fn finish(&self) -> Hash128 {
        let a = mix(self.a ^ K[6], self.b ^ K[7]);
        let b = mix(self.b ^ K[4], a ^ K[1]);
        Hash128((u128::from(a) << 64) | u128::from(b))
    }
}

/// A little-endian word from up to 8 bytes.
#[inline]
fn word(bytes: &[u8]) -> u64 {
    let mut w = [0u8; 8];
    w.iter_mut().zip(bytes).for_each(|(d, s)| *d = *s);
    u64::from_le_bytes(w)
}

/// The hash of one text.
pub fn hash_str(s: &str) -> Hash128 {
    StableHasher::new().write_str(s).finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_answers_pin_the_hash_across_hosts_and_versions() {
        // If these change, every cache entry made before is lost: bump the cache's version with them.
        assert_eq!(hash_str("").to_string(), KNOWN_EMPTY);
        assert_eq!(hash_str("fn f() {}").to_string(), KNOWN_FN);
    }

    const KNOWN_EMPTY: &str = "451e9191be0fc3549d2c2e7845004ffb";
    const KNOWN_FN: &str = "09e6fa93df5be2c88f53bd5e8ce56922";

    #[test]
    fn lengths_frame_each_write() {
        let ab_c = StableHasher::new().write_str("ab").write_str("c").finish();
        let a_bc = StableHasher::new().write_str("a").write_str("bc").finish();
        assert_ne!(ab_c, a_bc);
        assert_ne!(hash_str(""), hash_str("\0"));
        assert_ne!(hash_str("a"), hash_str("a\0"));
    }

    #[test]
    fn nearby_inputs_differ_in_both_halves() {
        let mut seen = std::collections::HashSet::new();
        let mut lo = std::collections::HashSet::new();
        let mut hi = std::collections::HashSet::new();
        let base = "fn f(a: i64) -> i64 { a + 1 }".repeat(3);
        for i in 0..base.len() {
            for b in *b"x0 " {
                let mut bytes = base.clone().into_bytes();
                bytes[i] = b;
                let h = StableHasher::new().write_bytes(&bytes).finish();
                seen.insert(h);
                lo.insert(h.0 & u128::from(u64::MAX));
                hi.insert(h.0 >> 64);
            }
        }
        // Some edits put back the byte that was there; every other one is new.
        let distinct: std::collections::HashSet<Vec<u8>> = (0..base.len())
            .flat_map(|i| {
                (*b"x0 ").map(|b| {
                    let mut bytes = base.clone().into_bytes();
                    bytes[i] = b;
                    bytes
                })
            })
            .collect();
        assert_eq!(seen.len(), distinct.len());
        assert_eq!(lo.len(), distinct.len());
        assert_eq!(hi.len(), distinct.len());
    }
}
