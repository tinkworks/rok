//! The names of definitions, over every file: which definitions have one, and since when. One row a name, so
//! that a query depends on the names it looked for and on no others, found or not. A row says how many there are and
//! not where, so it stays as it is when one moves to another file.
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

/// In each array, functions come first and then types ([`Namespace`]).
struct Row {
    name: Arc<str>,
    /// How many definitions of this name there are now: those whose `nth` is less.
    there: [u32; 2],
    /// The definition whose `nth` is 0, once there has been one.
    first: [Option<DefId>; 2],
    /// Those after it, by `nth`. Only a program with an error has any.
    more: Option<Box<[Vec<DefId>; 2]>>,
    changed_at: Revision,
}

impl Row {
    fn new(name: Arc<str>) -> Row {
        Row { name, there: [0; 2], first: [None; 2], more: None, changed_at: Revision(0) }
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

    /// How many names have a row, or get one at the next sync.
    pub(super) fn count(&self) -> usize {
        self.rows.len() + self.count.load(Ordering::Relaxed) as usize
    }

    pub(super) fn name(&self, id: u32) -> &str {
        let id = id as usize;
        self.rows.get(id).map_or_else(|| self.asked_for.get(id - self.rows.len()), |r| &r.name)
    }

    /// The row of a name that something was once defined with or looked for by, as of the last sync.
    pub(super) fn find(&self, name: &str) -> Option<u32> {
        self.ids.get(name).copied()
    }

    /// How many definitions of a name there are.
    pub(super) fn there(&self, id: u32, ns: Namespace) -> u32 {
        self.rows.get(id as usize).map_or(0, |r| r.there[ns as usize])
    }

    /// The definition of a name with this `nth`, whether it is there now or was once.
    pub(super) fn def(&self, id: u32, ns: Namespace, nth: u32) -> Option<DefId> {
        let row = self.rows.get(id as usize)?;
        match nth.checked_sub(1) {
            None => row.first[ns as usize],
            Some(i) => row.more.as_ref()?[ns as usize].get(i as usize).copied(),
        }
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

    /// Keeps a new definition, the next `nth` of its name, and gives the name back for its row.
    pub(super) fn made(&mut self, id: u32, ns: Namespace, def: DefId) -> Arc<str> {
        let row = &mut self.rows[id as usize];
        match &mut row.first[ns as usize] {
            first @ None => *first = Some(def),
            Some(_) => row.more.get_or_insert_default()[ns as usize].push(def),
        }
        row.name.clone()
    }

    /// Says how many definitions of a name there are now.
    pub(super) fn set_there(&mut self, id: u32, ns: Namespace, n: u32, now: Revision) {
        let row = &mut self.rows[id as usize];
        if row.there[ns as usize] != n {
            row.there[ns as usize] = n;
            row.changed_at = now;
        }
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
        let value = Namespace::Value;
        assert_eq!((names.there(asked[7], value), names.def(asked[7], value, 0), names.find("x7")), (0, None, None));
        names.settle();
        assert_eq!((names.find("x7"), names.changed_at(asked[7])), (Some(asked[7]), Revision(0)));
        assert_eq!((names.id("x7"), names.name(asked[99])), (asked[7], "x99"));
        assert_eq!(names.add("x7"), asked[7]);
    }

    #[test]
    fn a_row_keeps_its_definitions_by_nth_and_changes_only_with_how_many_there_are() {
        let mut names = Names::default();
        let (value, ty) = (Namespace::Value, Namespace::Type);
        let a = names.add("a");
        for (ns, d) in [(value, 1), (ty, 2), (value, 3), (value, 4), (ty, 5)] {
            assert_eq!(&*names.made(a, ns, DefId(d)), "a");
        }
        let all = |ns| (0..4).map_while(|nth| names.def(a, ns, nth)).map(|d| d.0).collect::<Vec<_>>();
        assert_eq!((all(value), all(ty), names.there(a, value)), (vec![1, 3, 4], vec![2, 5], 0));
        names.set_there(a, value, 3, Revision(2));
        names.set_there(a, value, 3, Revision(3));
        assert_eq!((names.there(a, value), names.there(a, ty), names.changed_at(a)), (3, 0, Revision(2)));
        names.set_there(a, value, 1, Revision(4));
        assert_eq!((names.def(a, value, 2), names.changed_at(a)), (Some(DefId(4)), Revision(4)), "it was there once");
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
