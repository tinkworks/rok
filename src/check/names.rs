//! Names: a fast hash of one, and which known name an unknown one is close to.

/// A name's hash, to find it fast. Two names can share one, so whoever finds a name by it compares the names
/// too, and it is part of no result.
pub(super) fn hash(name: &str) -> u32 {
    // The high bits depend on every byte.
    (mixed(name.as_bytes()) >> 32) as u32
}

fn mixed(name: &[u8]) -> u64 {
    let mut h = 0u64;
    let mix = |h: u64, x: u64| (h.rotate_left(5) ^ x).wrapping_mul(0x517C_C1B7_2722_0A95);
    let (words, rest) = name.as_chunks();
    for &w in words {
        h = mix(h, u64::from_le_bytes(w));
    }
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    h = mix(mix(h, u64::from_le_bytes(last)), name.len() as u64);
    // A table reads the low bits and the highest seven.
    h ^ (h >> 32)
}

/// [`hash`], for a `HashMap` keyed by names.
#[derive(Default)]
pub(crate) struct NameHasher(u64);

impl std::hash::Hasher for NameHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0 = self.0.rotate_left(5) ^ mixed(bytes);
    }

    /// What a `str` ends with, so that a pair of them is framed. A name is a key alone.
    fn write_u8(&mut self, _: u8) {}

    fn finish(&self) -> u64 {
        self.0
    }
}

/// How many letters put in, left out, changed or swapped with the next make `a` of `b`; `None` if more
/// than `limit`.
fn distance(a: &[u8], b: &[u8], limit: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = Vec::with_capacity(last.len());
        row.push(i);
        for j in 1..=b.len() {
            let mut d = (last[j - 1] + usize::from(a[i - 1] != b[j - 1])).min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row.push(d);
        }
        if row.iter().all(|&d| d > limit) {
            return None;
        }
        before = std::mem::replace(&mut last, row);
    }
    last.last().copied().filter(|&d| d <= limit)
}

/// The known name closest to `word`, if one is close enough to be meant: the first by name of several,
/// whatever order they come in.
pub(crate) fn closest<'n>(word: &str, known: impl IntoIterator<Item = &'n str>) -> Option<&'n str> {
    let limit = match word.len() {
        0 | 1 => return None,
        2..=5 => 1,
        6..=8 => 2,
        _ => 3,
    };
    // Each step of a distance puts at most one byte in and takes one out, so names that differ in more bytes than that are
    // far apart. That is seen in a tenth of the time.
    let bytes = |name: &str| name.bytes().fold(0u64, |all, b| all | 1 << (b & 63));
    let (own, most) = (bytes(word), 2 * limit);
    let maybe = |k: &&str| k.len().abs_diff(word.len()) <= limit && (bytes(k) ^ own).count_ones() as usize <= most;
    let near = |k: &'n str| distance(word.as_bytes(), k.as_bytes(), limit).map(|d| (d, k));
    known.into_iter().filter(|k| !k.is_empty() && *k != word).filter(maybe).filter_map(near).min().map(|(_, k)| k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_is_of_the_whole_name() {
        let names = ["", "a", "b", "aa", "a_name_of_more_than_eight", "a_name_of_more_than_eighty", "b_name_of_more_than_eight"];
        let hashes: std::collections::HashSet<_> = names.iter().map(|n| hash(n)).collect();
        assert_eq!(hashes.len(), names.len());
        // Two that share one, which src/query/mod.rs uses.
        assert_eq!(hash("caxcsmszwvdr"), hash("yckdmzehhcmm"));
    }

    #[test]
    fn a_close_name_is_found_and_a_far_one_is_not() {
        let known = ["count", "counter", "total", "x", "xs", "print"];
        for (word, want) in [("cuont", Some("count")), ("coun", Some("count")), ("pritn", Some("print")), ("y", None), ("zebra", None)] {
            assert_eq!(closest(word, known), want, "{word}");
        }
        assert_eq!(closest("ab", ["ad", "ac"]), Some("ac"), "a tie goes by name");
        assert_eq!(closest("count", ["count"]), None, "itself says nothing");
        assert_eq!(distance(b"abcdef", b"badcfe", 3), Some(3));
        assert_eq!(distance(b"abc", b"xyz", 2), None);
    }
}
