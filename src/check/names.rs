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

/// The last three rows of a [`distance`], kept for their room.
type Rows = [Vec<usize>; 3];

/// How many letters put in, left out, changed or swapped with the next make `a` of `b`; `None` if more
/// than `limit`.
fn distance(a: &[u8], b: &[u8], limit: usize, [before, last, row]: &mut Rows) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    last.clear();
    last.extend(0..=b.len());
    for other in [&mut *before, &mut *row] {
        other.clear();
        other.resize(b.len() + 1, limit + 1);
    }
    for i in 1..=a.len() {
        // Further from the diagonal than the limit, all is more than it.
        let (from, to) = (i.saturating_sub(limit).max(1), (i + limit).min(b.len()));
        row[from - 1] = if from == 1 { i } else { limit + 1 };
        let mut lowest = row[from - 1];
        for j in from..=to {
            let mut d = (last[j - 1] + usize::from(a[i - 1] != b[j - 1])).min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row[j] = d;
            lowest = lowest.min(d);
        }
        if let Some(next) = row.get_mut(to + 1) {
            *next = limit + 1;
        }
        if lowest > limit {
            return None;
        }
        // The oldest one's room is for the next.
        std::mem::swap(before, last);
        std::mem::swap(last, row);
    }
    last.last().copied().filter(|&d| d <= limit)
}

/// The known name closest to `word`, if one is close enough to be meant: the first by name of several,
/// whatever order they come in.
pub(crate) fn closest<'n>(word: &str, known: impl IntoIterator<Item = &'n str>) -> Option<&'n str> {
    let mut limit = match word.len() {
        0 | 1 => return None,
        2..=5 => 1,
        6..=8 => 2,
        _ => 3,
    };
    let bytes = |name: &str| name.bytes().fold(0u64, |all, b| all | 1 << (b & 63));
    let (own, mut rows, mut best) = (bytes(word), Rows::default(), None);
    for name in known {
        // Each step of a distance puts at most one byte in and takes one out, so names that differ in more bytes than that
        // are far apart.
        let is_far = || name.len().abs_diff(word.len()) > limit || (bytes(name) ^ own).count_ones() as usize > 2 * limit;
        if name.is_empty() || name == word || is_far() {
            continue;
        }
        if let Some(d) = distance(word.as_bytes(), name.as_bytes(), limit, &mut rows) {
            // One that is further is of no use from here on.
            limit = d;
            best = Some(best.map_or((d, name), |b| (d, name).min(b)));
        }
    }
    best.map(|(_, name)| name)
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
        let rows = &mut Rows::default();
        assert_eq!(distance(b"abcdef", b"badcfe", 3, rows), Some(3));
        assert_eq!(distance(b"abc", b"xyz", 2, rows), None);
    }

    /// Against all of the table, and every known name.
    #[test]
    fn what_a_limit_leaves_out_changes_nothing() {
        let mut rng = crate::testgen::Rng(0x2545_F491_4F6C_DD1D);
        let mut word = || (0..rng.below(9)).map(|_| rng.pick(&["a", "b", "c", "\u{e9}"])).collect::<String>();
        let (mut rows, mut found) = (Rows::default(), 0);
        for _ in 0..10_000 {
            let (a, known) = (word(), [word(), word(), word(), word()]);
            let full = known.each_ref().map(|b| distance(a.as_bytes(), b.as_bytes(), 30, &mut rows).unwrap());
            for (b, &full) in known.iter().zip(&full) {
                for limit in 0..5 {
                    let near = distance(a.as_bytes(), b.as_bytes(), limit, &mut rows);
                    assert_eq!(near, Some(full).filter(|&d| d <= limit), "{a} {b} {limit}");
                }
            }
            let limit = [0, 0, 1, 1, 1, 1, 2, 2, 2].get(a.len()).copied().unwrap_or(3);
            let near = known.iter().zip(full).filter(|(b, d)| !b.is_empty() && **b != a && *d <= limit);
            let want = near.map(|(b, d)| (d, b.as_str())).min().map(|(_, b)| b);
            found += usize::from(want.is_some());
            assert_eq!(closest(&a, known.iter().map(String::as_str)), want, "{a} {known:?}");
        }
        assert!(found > 300, "{found}");
    }
}
