//! Where an entry of a table is that is only ever added to. Most tables have a few entries, which are compared one by
//! one. A longer one is hashed, from when it is first asked for.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;

/// A table that is no longer than this is never hashed.
const FEW: usize = 32;

#[derive(Debug)]
pub(super) struct Seen<K> {
    /// The place of each entry so far.
    places: HashMap<K, usize>,
}

impl<K> Default for Seen<K> {
    fn default() -> Self {
        Seen { places: HashMap::new() }
    }
}

impl<K: Eq + Hash> Seen<K> {
    /// The place of `key` in a table of `len` entries, all different, that `at` gives.
    pub(super) fn find(&mut self, key: K, len: usize, at: impl Fn(usize) -> K) -> Option<usize> {
        if len <= FEW {
            return (0..len).find(|&i| at(i) == key);
        }
        for i in self.places.len()..len {
            self.places.insert(at(i), i);
        }
        self.places.get(&key).copied()
    }

    /// The same by reference, for what costs something to copy.
    pub(super) fn find_as<'t, Q>(&mut self, key: &Q, len: usize, at: impl Fn(usize) -> &'t K) -> Option<usize>
    where
        K: Borrow<Q> + Clone + 't,
        Q: Eq + Hash + ?Sized,
    {
        if len <= FEW {
            return (0..len).find(|&i| at(i).borrow() == key);
        }
        for i in self.places.len()..len {
            self.places.insert(at(i).clone(), i);
        }
        self.places.get(key).copied()
    }

    /// For another table. Its memory goes too, because clearing it would cost every later table as much.
    pub(super) fn clear(&mut self) {
        if !self.places.is_empty() {
            self.places = HashMap::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_found_in_a_short_table_and_in_a_long_one() {
        let (mut seen, mut table) = (Seen::default(), Vec::new());
        for i in 0..200 {
            assert_eq!(seen.find(i * 7, table.len(), |j| table[j]), None);
            table.push(i * 7);
            assert_eq!(seen.find(i / 2 * 7, table.len(), |j| table[j]), Some(i / 2));
        }
        seen.clear();
        assert_eq!(seen.find(7, 1, |_| 8), None);
        assert_eq!(seen.find(7, 40, |i| i + 1), Some(6));
    }
}
