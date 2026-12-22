//! The names of definitions, over every file: which definitions have one, and since when. One row a name, so
//! that a query depends on the names it looked for and on no others, found or not.
//!
//! A name gets its row, for ever, when something is first defined with it or, while queries run, when one
//! first looks for it. The number of a row follows from which thread was first, so nobody outside this
//! database sees one: a dependency is named, hashed and stored by the name itself and its definitions.

use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::db::{DefId, Namespace, Revision, lock};
use crate::check::NameHasher;

const PARTS: usize = 32;

type Ids = HashMap<Arc<str>, u32, BuildHasherDefault<NameHasher>>;

struct Row {
    name: Arc<str>,
    /// The definitions there are of this name, in any file and namespace. Nearly always one.
    first: Option<(DefId, Namespace)>,
    more: Vec<(DefId, Namespace)>,
    changed_at: Revision,
}

impl Row {
    fn new(name: Arc<str>) -> Row {
        Row { name, first: None, more: Vec::new(), changed_at: Revision(0) }
    }
}

#[derive(Default)]
pub(super) struct Names {
    ids: Ids,
    rows: Vec<Row>,
    /// Names that had no row when a query looked for them: they get the numbers after the rows', and
    /// their rows at the next sync. In parts by hash, so that threads seldom wait for each other.
    asked: [Mutex<Ids>; PARTS],
    /// How many those are.
    count: AtomicU32,
    asked_for: Appended,
}

impl Names {
    /// A name's row.
    pub(super) fn id(&self, name: &str) -> u32 {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let part = self.ids.hasher().hash_one(name).to_le_bytes()[2] as usize % PARTS;
        let mut asked = lock(&self.asked[part]);
        if let Some(&id) = asked.get(name) {
            return id;
        }
        let i = self.count.fetch_add(1, Ordering::Relaxed) as usize;
        let id = number(self.rows.len() + i);
        let name: Arc<str> = name.into();
        self.asked_for.set(i, name.clone());
        asked.insert(name, id);
        id
    }

    pub(super) fn name(&self, id: u32) -> &str {
        let id = id as usize;
        self.rows.get(id).map_or_else(|| self.asked_for.get(id - self.rows.len()), |r| &r.name)
    }

    pub(super) fn defs(&self, id: u32) -> impl Iterator<Item = (DefId, Namespace)> {
        self.rows.get(id as usize).into_iter().flat_map(|r| r.first.into_iter().chain(r.more.iter().copied()))
    }

    /// When a definition of this name last came or went.
    pub(super) fn changed_at(&self, id: u32) -> Revision {
        self.rows.get(id as usize).map_or(Revision(0), |r| r.changed_at)
    }

    // By a sync.

    /// Gives rows to the names that queries looked for.
    pub(super) fn settle(&mut self) {
        let count = std::mem::take(self.count.get_mut());
        if count == 0 {
            return;
        }
        self.asked = Default::default();
        let names = std::mem::take(&mut self.asked_for);
        for i in 0..count as usize {
            let name: Arc<str> = names.get(i).into();
            self.ids.insert(name.clone(), number(self.rows.len()));
            self.rows.push(Row::new(name));
        }
    }

    pub(super) fn add(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = number(self.rows.len());
        let name: Arc<str> = name.into();
        self.ids.insert(name.clone(), id);
        self.rows.push(Row::new(name));
        id
    }

    pub(super) fn define(&mut self, id: u32, def: DefId, ns: Namespace, now: Revision) {
        let row = &mut self.rows[id as usize];
        // An item without a name can't be meant by one.
        if row.name.is_empty() {
            return;
        }
        if row.first.is_none() {
            row.first = Some((def, ns));
        } else {
            row.more.push((def, ns));
        }
        row.changed_at = now;
    }

    pub(super) fn remove(&mut self, id: u32, def: DefId, now: Revision) {
        let row = &mut self.rows[id as usize];
        if row.first.is_some_and(|d| d.0 == def) {
            row.first = row.more.pop();
        } else {
            row.more.retain(|d| d.0 != def);
        }
        row.changed_at = now;
    }
}

fn number(i: usize) -> u32 {
    u32::try_from(i).expect("fewer than 2^32 names")
}

/// Names added one after the other while others are read, without a lock to read: the `k`th block has
/// room for `2^k`, so none ever moves.
#[derive(Default)]
struct Appended([Block; 32]);

type Block = OnceLock<Box<[OnceLock<Arc<str>>]>>;

impl Appended {
    fn at(&self, i: usize) -> (&Block, usize, usize) {
        let k = (i + 1).ilog2();
        (&self.0[k as usize], 1 << k, i + 1 - (1 << k))
    }

    /// Each place is written once, under a lock of [`Names::asked`].
    fn set(&self, i: usize, name: Arc<str>) {
        let (block, size, at) = self.at(i);
        let _ = block.get_or_init(|| (0..size).map(|_| OnceLock::new()).collect())[at].set(name);
    }

    fn get(&self, i: usize) -> &str {
        let (block, _, at) = self.at(i);
        block.get().and_then(|b| b[at].get()).map_or("", |n| n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_row_from_the_first_time_it_is_looked_for() {
        let mut names = Names::default();
        let a = names.add("a");
        let asked: Vec<u32> = (0..100).map(|i| names.id(&format!("x{i}"))).collect();
        assert_eq!((names.id("a"), names.id("x7"), names.name(asked[99])), (a, asked[7], "x99"));
        assert_eq!((names.defs(asked[7]).count(), names.changed_at(asked[7])), (0, Revision(0)));
        names.settle();
        assert_eq!((names.id("x7"), names.name(asked[99])), (asked[7], "x99"));
        assert_eq!(names.add("x7"), asked[7]);
        let [one, two, three] = [1, 2, 3].map(DefId);
        for d in [one, two, three] {
            names.define(asked[7], d, Namespace::Value, Revision(2));
        }
        names.remove(asked[7], one, Revision(3));
        assert_eq!((names.defs(asked[7]).map(|d| d.0).collect::<Vec<_>>(), names.changed_at(asked[7])), (vec![three, two], Revision(3)));
        names.remove(asked[7], two, Revision(4));
        assert_eq!(names.defs(asked[7]).map(|d| d.0).collect::<Vec<_>>(), [three]);
    }

    #[test]
    fn threads_that_look_for_one_name_get_one_row() {
        let names = Names::default();
        let start = std::sync::Barrier::new(8);
        let ids: Vec<Vec<u32>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        (0..200).map(|i| names.id(&format!("x{i}"))).collect()
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(ids.iter().all(|i| *i == ids[0]));
        assert!((0..200).all(|i| names.name(ids[0][i]) == format!("x{i}")));
    }
}
