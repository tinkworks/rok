//! Results kept outside the process, shared between worktrees (#13): how they are named, found without
//! running their query, and written. See docs/query.md. The store itself is a trait: #13 builds the one on
//! disk, and tests keep entries in memory.
//!
//! A query is a pure function, so what it reads next follows from what it was told so far. The names
//! follow that: the first is made of the compiler's build, the query and its key, and each read makes
//! the next name from the one before, what was read and what it said. The name after the last read is the
//! result's own (`View::content_key`).
//!
//! An entry is kept under the name at which a lookup found nothing, and holds the reads from there on
//! with what each said, and the result. So a lookup takes one entry when nothing changed since it was
//! written, and one more for each read that says something else; and everything ever stored under one
//! name is right, whoever wrote it last.

use super::db::{Db, DefId, DefKey, Dep, KeyName, Namespace, QueryKind};
use super::hash::{ContentHash, StableHasher};

/// A store of entries by name. An entry that was lost or damaged is only a miss: each one is checked
/// against its name when it is read. Several threads use one at once.
pub trait Store: Send + Sync {
    fn get(&self, name: ContentHash) -> Option<Vec<u8>>;
    /// Keeps an entry, in place of any with that name. A store that can't may drop it.
    fn put(&self, name: ContentHash, entry: &[u8]);
}

/// A result that can go in a store: bytes out, and the same value back. An index means nothing in another
/// database, so a result that holds one writes the key's name, which `db` gives, and finds it again.
pub(super) trait Persist: Sized {
    fn write(&self, db: &Db, out: &mut Vec<u8>);
    fn read(db: &Db, bytes: &[u8]) -> Option<Self>;
}

/// [`Persist`], as a value a query can have or not.
pub(super) struct Codec<V> {
    pub(super) write: fn(&V, &Db, &mut Vec<u8>),
    pub(super) read: fn(&Db, &[u8]) -> Option<V>,
}

impl<V> Clone for Codec<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for Codec<V> {}

impl<V: Persist> Codec<V> {
    pub(super) const fn new() -> Self {
        Codec { write: V::write, read: V::read }
    }
}

/// The name a lookup starts from: what is known before anything is read.
pub(super) fn first_name(db: &Db, build: ContentHash, query: Dep) -> ContentHash {
    let mut h = StableHasher::new("result");
    h.write_hash(build);
    write_dep(&mut h, db, query);
    h.finish()
}

/// The name after one more read, which said `answer`.
pub(super) fn next_name(db: &Db, name: ContentHash, read: Dep, answer: ContentHash) -> ContentHash {
    let mut h = StableHasher::new("read");
    h.write_hash(name);
    write_dep(&mut h, db, read);
    h.write_hash(answer).finish()
}

/// A query and its key, by name.
pub(super) fn write_dep(h: &mut StableHasher, db: &Db, dep: Dep) {
    let mut bytes = Vec::new();
    put_dep(&mut bytes, dep.kind, db.key_name(dep));
    h.write_bytes(&bytes);
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&u64::try_from(s.len()).unwrap_or(u64::MAX).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn put_dep(out: &mut Vec<u8>, kind: QueryKind, key: KeyName<'_>) {
    put_str(out, kind.name());
    put_key(out, key);
}

/// A key by name, tagged with what it names. A method's, which also has a type and perhaps a trait, will be a tag of its own.
fn put_key(out: &mut Vec<u8>, key: KeyName<'_>) {
    match key {
        KeyName::Workspace => out.push(0),
        KeyName::File(path) => {
            out.push(1);
            put_str(out, path);
        }
        KeyName::Def(k) => {
            out.push(match k.ns {
                Namespace::Value => 2,
                Namespace::Type => 3,
            });
            put_str(out, k.folder);
            put_str(out, k.name);
            out.extend_from_slice(&k.nth.to_le_bytes());
        }
        KeyName::Name(name) => {
            out.push(4);
            put_str(out, name);
        }
        KeyName::Call(name) => {
            out.push(5);
            out.extend_from_slice(&name.0);
        }
    }
}

/// A definition in a result, by its key.
pub(super) fn put_def(db: &Db, def: DefId, out: &mut Vec<u8>) {
    put_key(out, KeyName::Def(db.def_key(def)));
}

/// Reads what [`put_def`] wrote, for a definition this database knows.
pub(super) fn take_def(db: &Db, from: &mut &[u8]) -> Option<DefId> {
    let mut rest = Bytes(from);
    let key = rest.key().filter(|k| matches!(k, KeyName::Def(_)))?;
    *from = rest.0;
    db.find_key(key).map(DefId)
}

/// The hash an entry ends with: of its name and kind too, so one that was cut short, added to, damaged,
/// of another kind or put under another name is no entry.
fn checksum(name: ContentHash, kind: QueryKind, body: &[u8]) -> ContentHash {
    StableHasher::new("entry").write_hash(name).write_str(kind.name()).write_bytes(body).finish()
}

/// An entry: the reads after `name`, each with what it says now, and the result.
pub(super) fn seal<V>(db: &Db, name: ContentHash, kind: QueryKind, reads: &[Dep], codec: Codec<V>, value: &V) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&u64::try_from(reads.len()).unwrap_or(u64::MAX).to_le_bytes());
    for &dep in reads {
        put_dep(&mut out, dep.kind, db.key_name(dep));
        out.extend_from_slice(&db.fingerprint(dep).0);
    }
    (codec.write)(value, db, &mut out);
    let sum = checksum(name, kind, &out);
    out.extend_from_slice(&sum.0);
    out
}

pub(super) struct Entry<'a> {
    reads: Vec<(QueryKind, KeyName<'a>, ContentHash)>,
    pub(super) value: &'a [u8],
}

impl Entry<'_> {
    /// What was read, in order, and what each said. `None` for a key this database never saw: then the
    /// entry isn't one of this query's.
    pub(super) fn reads(&self, db: &Db) -> impl Iterator<Item = (Option<Dep>, ContentHash)> {
        self.reads.iter().map(|&(kind, key, said)| (db.find_key(key).map(|index| Dep { kind, index }), said))
    }
}

/// The entry in `bytes`, if it is one for this name and kind.
pub(super) fn open(name: ContentHash, kind: QueryKind, bytes: &[u8]) -> Option<Entry<'_>> {
    let (body, sum) = bytes.split_last_chunk()?;
    if checksum(name, kind, body).0 != *sum {
        return None;
    }
    let mut rest = Bytes(body);
    let count = rest.u64()?;
    let mut reads = Vec::new();
    for _ in 0..count {
        let kind = rest.str()?;
        let kind = *QueryKind::ALL.iter().find(|k| k.name() == kind)?;
        let key = rest.key()?;
        reads.push((kind, key, ContentHash(rest.array()?)));
    }
    Some(Entry { reads, value: rest.0 })
}

/// Bytes not read yet.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*head)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn str(&mut self) -> Option<&'a str> {
        let n = usize::try_from(self.u64()?).ok()?;
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        std::str::from_utf8(head).ok()
    }

    /// What [`put_key`] wrote.
    fn key(&mut self) -> Option<KeyName<'a>> {
        Some(match self.array::<1>()? {
            [0] => KeyName::Workspace,
            [1] => KeyName::File(self.str()?),
            [tag @ (2 | 3)] => KeyName::Def(DefKey {
                ns: if tag == 2 { Namespace::Value } else { Namespace::Type },
                folder: self.str()?,
                name: self.str()?,
                nth: u32::from_le_bytes(self.array()?),
            }),
            [4] => KeyName::Name(self.str()?),
            [5] => KeyName::Call(ContentHash(self.array()?)),
            _ => return None,
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::query::Stage;

    /// The test double: entries in memory.
    #[derive(Default)]
    pub(crate) struct MemStore {
        pub(crate) entries: Mutex<HashMap<ContentHash, Vec<u8>>>,
        pub(crate) gets: AtomicUsize,
    }

    impl Store for MemStore {
        fn get(&self, name: ContentHash) -> Option<Vec<u8>> {
            self.gets.fetch_add(1, Ordering::Relaxed);
            self.entries.lock().unwrap().get(&name).cloned()
        }

        fn put(&self, name: ContentHash, entry: &[u8]) {
            self.entries.lock().unwrap().insert(name, entry.to_vec());
        }
    }

    /// A database with one definition, and an entry of its type check with one read.
    fn sealed(value: Stage) -> (ContentHash, Vec<u8>) {
        let mut db = Db::new();
        db.set_source("a.rok", "fn a() {}\n".to_string()).unwrap();
        let def = db.sync().items(crate::query::FileId(0)).defs[0];
        let name = ContentHash([7; 32]);
        let read = Dep { kind: QueryKind::DefEntry, index: def.0 };
        (name, seal(&db, name, QueryKind::TypeCheck, &[read], Codec::new(), &value))
    }

    #[test]
    fn an_entry_gives_back_what_was_sealed_under_its_name_only() {
        let value = Stage(ContentHash([1; 32]));
        let (name, bytes) = sealed(value);
        let entry = open(name, QueryKind::TypeCheck, &bytes).unwrap();
        assert_eq!(<Stage as Persist>::read(&Db::new(), entry.value), Some(value));
        let key = KeyName::Def(DefKey { folder: "", ns: Namespace::Value, name: "a", nth: 0 });
        assert_eq!(entry.reads, [(QueryKind::DefEntry, key, crate::query::hash_str("fn a() {}"))]);
        assert!(open(name, QueryKind::Resolve, &bytes).is_none(), "another kind's");
        assert!(open(ContentHash([8; 32]), QueryKind::TypeCheck, &bytes).is_none(), "another name's");
    }

    #[test]
    fn a_damaged_entry_is_refused() {
        let (name, entry) = sealed(Stage(ContentHash([1; 32])));
        let cut = (0..entry.len()).map(|n| entry[..n].to_vec());
        let longer = (0..=u8::MAX).map(|b| [&entry[..], &[b]].concat());
        let flipped = (0..entry.len() * 8).map(|bit| {
            let mut e = entry.clone();
            e[bit / 8] ^= 1 << (bit % 8);
            e
        });
        assert!(cut.chain(longer).chain(flipped).all(|e| open(name, QueryKind::TypeCheck, &e).is_none()));
    }

    #[test]
    fn every_part_of_a_name_counts() {
        let mut db = Db::new();
        for path in ["a.rok", "b.rok"] {
            db.set_source(path, "fn f() {}\nfn g() {}\nfn f() {}\nstruct f {}\n".to_string()).unwrap();
        }
        let view = db.sync();
        let defs: Vec<_> = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied()).collect();
        assert_eq!(defs.len(), 8);
        let [x, y] = [1, 2].map(|b| ContentHash([b; 32]));
        let mut names = Vec::new();
        for index in defs.iter().map(|d| d.0) {
            for kind in [QueryKind::Resolve, QueryKind::TypeCheck] {
                let first = first_name(&db, x, Dep { kind, index });
                let read = Dep { kind, index };
                names.extend([first, first_name(&db, y, Dep { kind, index })]);
                names.extend([next_name(&db, x, read, x), next_name(&db, x, read, y), next_name(&db, y, read, x)]);
            }
        }
        let distinct: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(distinct.len(), names.len());
    }
}
