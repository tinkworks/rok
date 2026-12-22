//! Several stores of artifacts seen as one, without copying them: each name has one number, whichever stores
//! use it.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::cell::Cell;

use super::LinkError;
use crate::artifact::{ArtifactId, Artifacts, NameIndex, Origin, SymbolId, readable};
use crate::target::Target;

const LARGE: LinkError = LinkError::TooLarge;

pub(super) struct Stores<'a> {
    all: &'a [&'a Artifacts],
    /// Each store's number and its place in `all`, in order of the number.
    by_number: Vec<(u32, usize)>,
    /// Where each store's symbols start in `global`.
    starts: Vec<usize>,
    /// For each symbol of each store, its number here.
    global: Vec<u32>,
    /// For each symbol here, one store that has it and its number there.
    found_in: Vec<(&'a Artifacts, u32)>,
    /// Two symbols of one name, one of them the system's.
    both: Vec<[u32; 2]>,
}

impl<'a> Stores<'a> {
    pub(super) fn new(all: &'a [&'a Artifacts]) -> Result<Self, LinkError> {
        let mut by_number: Vec<_> = all.iter().enumerate().map(|(i, store)| (store.number(), i)).collect();
        by_number.sort_unstable();
        let total = all.iter().try_fold(0usize, |n, store| n.checked_add(store.symbols().len())).ok_or(LARGE)?;
        u32::try_from(total).map_err(|_| LARGE)?;
        let mut stores = Self {
            all,
            by_number,
            starts: Vec::with_capacity(all.len()),
            global: Vec::with_capacity(total),
            found_in: Vec::with_capacity(total),
            both: Vec::new(),
        };
        if let [one] = all {
            // Its names differ already.
            let count = u32::try_from(total).map_err(|_| LARGE)?;
            stores.starts.push(0);
            stores.global.extend(0..count);
            stores.found_in.extend((0..count).map(|i| (*one, i)));
        } else {
            stores.merge(total);
        }
        Ok(stores)
    }

    fn merge(&mut self, total: usize) {
        let mut index = NameIndex::with_room(total);
        for store in self.all {
            self.starts.push(self.global.len());
            for (local, (hash, origin)) in (0u32..).zip(store.symbols().iter()) {
                let name = store.symbols().name(local);
                let other = Cell::new(None);
                let known = index.find(hash, |i| {
                    let same = self.name(i) == name;
                    let own = self.origin(i) == Some(origin);
                    if same && !own {
                        other.set(Some(i));
                    }
                    same && own
                });
                let number = known.unwrap_or_else(|| {
                    // It fits: there are no more than all the stores' symbols.
                    let new = u32::try_from(self.found_in.len()).unwrap_or(u32::MAX);
                    self.found_in.push((store, local));
                    index.insert(hash, new);
                    self.both.extend(other.get().map(|other| [other, new]));
                    new
                });
                self.global.push(number);
            }
        }
    }

    /// The target all stores are for.
    pub(super) fn target(&self) -> Result<&'a Target, LinkError> {
        let target = self.all.first().ok_or(LinkError::NoArtifact)?.target();
        if self.all.iter().any(|store| store.target() != target) {
            return Err(LinkError::Target("the artifacts are for different targets"));
        }
        Ok(target)
    }

    /// The place among the stores of the one with this number.
    fn place(&self, number: u32) -> Option<usize> {
        let i = self.by_number.binary_search_by_key(&number, |(number, _)| *number).ok()?;
        self.by_number.get(i).map(|(_, place)| *place)
    }

    /// The artifact's store, and where that store's symbols start among all.
    pub(super) fn store(&self, id: ArtifactId) -> Option<(&'a Artifacts, usize)> {
        let place = self.place(id.store())?;
        Some((self.all.get(place)?, *self.starts.get(place)?))
    }

    /// The number of a symbol here.
    pub(super) fn number(&self, id: SymbolId) -> Option<u32> {
        let start = self.starts.get(self.place(id.store())?)?;
        self.global.get(start.checked_add(id.index())?).copied()
    }

    /// The numbers of all stores' symbols, one store after another.
    pub(super) fn global(&self) -> &[u32] {
        &self.global
    }

    /// How many symbols there are here.
    pub(super) fn len(&self) -> usize {
        self.found_in.len()
    }

    /// The name as a store holds it: an import's may have its library.
    pub(super) fn name(&self, i: u32) -> Option<&'a [u8]> {
        self.found_in.get(i as usize).and_then(|(store, local)| store.symbols().name(*local))
    }

    pub(super) fn origin(&self, i: u32) -> Option<Origin> {
        self.found_in.get(i as usize).and_then(|(store, local)| store.symbols().origin(*local))
    }

    /// The name, for an error.
    pub(super) fn text(&self, i: u32) -> String {
        readable(self.name(i).unwrap_or(b"?"))
    }

    /// Pairs of symbols that have one name, one of them the system's. Both can't be in one file.
    pub(super) fn both(&self) -> &[[u32; 2]] {
        &self.both
    }
}
