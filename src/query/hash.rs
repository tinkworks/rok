//! The content hash: BLAKE3, 256 bits. The same bytes give the same hash on every host and in every run,
//! and nobody can make two inputs that share one, so it can decide that two things are equal and name a
//! result in a cache shared between worktrees (#13), even when the text is a stranger's. See docs/query.md.

use std::fmt;

/// A content hash: of a text, of a query's result, or of what a query read.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentHash(pub [u8; 32]);

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// What each `write_*` call puts before its bytes, so that no two series of calls hash the same input.
const BYTES: u8 = 0;
const NUMBER: u8 = 1;
const HASH: u8 = 2;

/// Hashes what is written to it, for one purpose, its domain: the same writes in two domains give two
/// hashes. Each write is framed by its type, and bytes by their length, so `"ab"` then `"c"` and `"a"`
/// then `"bc"` differ.
///
/// It keeps what is written and hashes it at the end: nearly every input is under 1 KiB, and
/// `blake3::Hasher` is 1.9 KB to set up and move.
#[derive(Clone, Debug)]
pub struct StableHasher(Vec<u8>);

impl StableHasher {
    pub fn new(domain: &'static str) -> Self {
        let mut h = Self(Vec::with_capacity(256));
        h.write_str(domain);
        h
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.framed(BYTES, u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        self.0.extend_from_slice(bytes);
        self
    }

    pub fn write_str(&mut self, s: &str) -> &mut Self {
        self.write_bytes(s.as_bytes())
    }

    pub fn write_u64(&mut self, x: u64) -> &mut Self {
        self.framed(NUMBER, x);
        self
    }

    pub fn write_hash(&mut self, h: ContentHash) -> &mut Self {
        self.0.push(HASH);
        self.0.extend_from_slice(&h.0);
        self
    }

    fn framed(&mut self, tag: u8, x: u64) {
        let mut frame = [tag; 9];
        frame[1..].copy_from_slice(&x.to_le_bytes());
        self.0.extend_from_slice(&frame);
    }

    pub fn finish(&self) -> ContentHash {
        ContentHash(*blake3::hash(&self.0).as_bytes())
    }
}

/// The hash of one text.
pub fn hash_str(s: &str) -> ContentHash {
    StableHasher::new("text").write_str(s).finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_answers_pin_the_hash_across_hosts_and_versions() {
        // If these change, every cache entry made before is lost.
        assert_eq!(hash_str("").to_string(), "d927931f9f147ea21221ffe999218d5ac32a698bc353b3b631f52c459f5bd06f");
        assert_eq!(hash_str("fn f() {}").to_string(), "e30d9df0ae42cd45b724ca5b537c642c3e6f7376608b10802bd9d03782dd4b57");
        // The same input, spelled out, to plain BLAKE3.
        let input = b"\0\x04\0\0\0\0\0\0\0text\0\x09\0\0\0\0\0\0\0fn f() {}";
        assert_eq!(hash_str("fn f() {}").0, *blake3::hash(input).as_bytes());
    }

    #[test]
    fn writes_are_framed_by_type_length_and_domain() {
        let h = || StableHasher::new("test");
        assert_ne!(h().write_str("ab").write_str("c").finish(), h().write_str("a").write_str("bc").finish());
        assert_ne!(h().write_str("").finish(), h().write_u64(0).finish());
        assert_ne!(h().write_hash(ContentHash([0; 32])).finish(), h().write_bytes(&[0; 32]).finish());
        assert_ne!(h().finish(), h().write_str("").finish());
        assert_ne!(h().write_str("a").finish(), StableHasher::new("other").write_str("a").finish());
        assert_ne!(hash_str("a"), hash_str("a\0"));
    }
}
