//! The engine: inputs, memos, dependencies, revisions and early cutoff. See docs/query.md.
//!
//! Each query's result is kept in a memo with the dependencies it read, the revision it was last
//! checked in and the revision it last changed in. After an edit a memo is checked again by asking
//! whether any dependency changed since; a query runs again only if one did, and a result equal to the
//! old one (by fingerprint) keeps the old change revision, so what read it runs no more (early cutoff).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use super::hash::{Hash128, StableHasher, hash_str};
use super::queries::{Codegen, DefParse, ItemsQuery, ParseFile, Resolve, TypeCheck};
use super::stats::Stats;
use crate::syntax::Span;

/// Counts edits: every change to an input makes a new revision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(pub u64);

/// A file, by its path relative to the workspace. An index into this database's files: never stored
/// outside it, where the path names the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// A definition: a top-level item, by its file, namespace, name and how many items of that name came
/// before it there. An index into this database's definition table, like [`FileId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefId(pub u32);

/// The kinds of query, and of input. Their order is the order of [`Stats::iter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum QueryKind {
    /// Input: a file's text.
    Source,
    /// A file's syntax tree.
    ParseFile,
    /// A file's definitions, by key; it also fills the definition table.
    Items,
    /// Input made by `Items`: one definition's text, by hash.
    DefEntry,
    /// One definition's syntax tree, from its text alone.
    DefParse,
    /// Placeholders until name resolution, type checking and code generation exist (#4).
    Resolve,
    TypeCheck,
    Codegen,
}

impl QueryKind {
    pub const ALL: [QueryKind; 8] = [
        QueryKind::Source,
        QueryKind::ParseFile,
        QueryKind::Items,
        QueryKind::DefEntry,
        QueryKind::DefParse,
        QueryKind::Resolve,
        QueryKind::TypeCheck,
        QueryKind::Codegen,
    ];

    pub fn name(self) -> &'static str {
        match self {
            QueryKind::Source => "source",
            QueryKind::ParseFile => "parse_file",
            QueryKind::Items => "items",
            QueryKind::DefEntry => "def_entry",
            QueryKind::DefParse => "def_parse",
            QueryKind::Resolve => "resolve",
            QueryKind::TypeCheck => "type_check",
            QueryKind::Codegen => "codegen",
        }
    }
}

/// What a query read: a kind and the index of its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Dep {
    pub(super) kind: QueryKind,
    pub(super) index: u32,
}

/// A result, the hash of it, what was read to make it, and when.
pub(super) struct Memo<V> {
    pub(super) value: V,
    pub(super) fingerprint: Hash128,
    pub(super) deps: Vec<Dep>,
    /// The last revision in which it was known to be up to date.
    verified_at: Revision,
    /// The last revision in which its fingerprint changed.
    changed_at: Revision,
}

pub(super) struct Slot<V> {
    pub(super) memo: Option<Memo<V>>,
    /// Being run or checked: met again on the way down, it is a cycle.
    active: bool,
}

/// One kind's memos, indexed by key.
pub(super) struct Table<V> {
    slots: Vec<Slot<V>>,
}

impl<V> Default for Table<V> {
    fn default() -> Self {
        Table { slots: Vec::new() }
    }
}

impl<V> Table<V> {
    fn slot(&mut self, i: usize) -> &mut Slot<V> {
        if i >= self.slots.len() {
            self.slots.resize_with(i.saturating_add(1), || Slot { memo: None, active: false });
        }
        &mut self.slots[i]
    }

    pub(super) fn memo(&self, i: usize) -> Option<&Memo<V>> {
        self.slots.get(i).and_then(|s| s.memo.as_ref())
    }
}

/// A result a query can return: cheap to clone (shared parts behind `Arc`) and with a stable hash of
/// everything a reader of it can see.
pub(super) trait Value: Clone {
    fn fingerprint(&self) -> Hash128;
}

/// A key: a dense index.
pub(super) trait Key: Copy {
    fn index(self) -> u32;
}

impl Key for FileId {
    fn index(self) -> u32 {
        self.0
    }
}

impl Key for DefId {
    fn index(self) -> u32 {
        self.0
    }
}

/// One kind of query: where its memos are and how to compute it.
pub(super) trait Query {
    type Key: Key;
    type Value: Value;
    const KIND: QueryKind;
    fn table(db: &mut Db) -> &mut Table<Self::Value>;
    fn execute(db: &mut Db, key: Self::Key) -> Self::Value;
}

pub(super) struct File {
    pub(super) path: Box<str>,
    pub(super) text: Arc<str>,
    pub(super) hash: Hash128,
    changed_at: Revision,
    /// Every definition ever found in the file, by name, in the order they were made.
    pub(super) by_name: HashMap<Box<str>, Vec<DefId>>,
    pub(super) defs: Vec<DefId>,
}

/// Whether a name is a value's (a function) or a type's (a struct): one of each may share a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Namespace {
    Value,
    Type,
}

/// One row of the definition table: an input that `Items` writes.
pub(super) struct DefEntry {
    pub(super) file: FileId,
    pub(super) ns: Namespace,
    pub(super) name: Box<str>,
    pub(super) nth: u32,
    /// The key's stable hash: the file's path, the namespace, the name and `nth`.
    pub(super) key_hash: Hash128,
    /// Where the item is in its file now. Not part of `hash`: moving an item changes nothing that reads it.
    pub(super) span: Span,
    /// The hash of the item's text, or of nothing when it is gone.
    pub(super) hash: Hash128,
    pub(super) present: bool,
    pub(super) changed_at: Revision,
    /// The last run of `Items` that found it.
    pub(super) pass: u64,
}

/// A definition's key, to show or compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefKey<'a> {
    pub file: &'a str,
    pub ns: Namespace,
    pub name: &'a str,
    pub nth: u32,
}

/// The hash of a definition that is gone.
pub(super) fn absent() -> Hash128 {
    hash_str("\0absent")
}

/// The compiler's queries and their memos, for one workspace.
pub struct Db {
    revision: Revision,
    files: Vec<File>,
    paths: HashMap<Box<str>, FileId>,
    defs: Vec<DefEntry>,
    pass: u64,
    pub(super) parse_file: Table<<ParseFile as Query>::Value>,
    pub(super) items: Table<<ItemsQuery as Query>::Value>,
    pub(super) def_parse: Table<<DefParse as Query>::Value>,
    pub(super) resolve: Table<<Resolve as Query>::Value>,
    pub(super) type_check: Table<<TypeCheck as Query>::Value>,
    pub(super) codegen: Table<<Codegen as Query>::Value>,
    /// The dependencies of each query running, innermost last.
    stack: Vec<Vec<Dep>>,
    /// Dependency lists of replaced memos, to reuse.
    spare: Vec<Vec<Dep>>,
    stats: Stats,
}

impl Default for Db {
    fn default() -> Self {
        Self::new()
    }
}

impl Db {
    pub fn new() -> Self {
        Db {
            revision: Revision(0),
            files: Vec::new(),
            paths: HashMap::new(),
            defs: Vec::new(),
            pass: 0,
            parse_file: Table::default(),
            items: Table::default(),
            def_parse: Table::default(),
            resolve: Table::default(),
            type_check: Table::default(),
            codegen: Table::default(),
            stack: Vec::new(),
            spare: Vec::new(),
            stats: Stats::default(),
        }
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Times one run in `n` of each kind of query; 0 times none. The counters are always on.
    pub fn set_sample_every(&mut self, n: u64) {
        self.stats.sample_every = n;
    }

    /// Sets a file's text. `path` is relative to the workspace, so that results made from it can be
    /// shared with another worktree (#13). The same text again is no edit: the revision stays.
    pub fn set_source(&mut self, path: &str, text: String) -> FileId {
        let hash = hash_str(&text);
        if let Some(&id) = self.paths.get(path) {
            if self.files[id.0 as usize].hash == hash {
                return id;
            }
            self.revision = Revision(self.revision.0.saturating_add(1));
            let file = &mut self.files[id.0 as usize];
            file.text = text.into();
            file.hash = hash;
            file.changed_at = self.revision;
            return id;
        }
        self.revision = Revision(self.revision.0.saturating_add(1));
        let id = FileId(u32::try_from(self.files.len()).expect("fewer than 2^32 files"));
        self.files.push(File {
            path: path.into(),
            text: text.into(),
            hash,
            changed_at: self.revision,
            by_name: HashMap::new(),
            defs: Vec::new(),
        });
        self.paths.insert(path.into(), id);
        id
    }

    pub fn file(&self, path: &str) -> Option<FileId> {
        self.paths.get(path).copied()
    }

    pub fn files(&self) -> impl Iterator<Item = FileId> + use<> {
        (0..u32::try_from(self.files.len()).unwrap_or(u32::MAX)).map(FileId)
    }

    pub fn path(&self, file: FileId) -> &str {
        &self.files[file.0 as usize].path
    }

    pub fn def_key(&self, def: DefId) -> DefKey<'_> {
        let e = &self.defs[def.0 as usize];
        DefKey { file: &self.files[e.file.0 as usize].path, ns: e.ns, name: &e.name, nth: e.nth }
    }

    // The engine.

    /// A query's result, recorded as a dependency of the query running.
    pub(super) fn get<Q: Query>(&mut self, key: Q::Key) -> Q::Value {
        self.fresh::<Q>(key);
        self.record(Dep { kind: Q::KIND, index: key.index() });
        Q::table(self).memo(key.index() as usize).expect("a fresh query has a memo").value.clone()
    }

    fn record(&mut self, dep: Dep) {
        if let Some(frame) = self.stack.last_mut() {
            frame.push(dep);
        }
    }

    /// Brings a query's memo up to date, running it if what it read changed, and returns the revision
    /// its result last changed in.
    pub(super) fn fresh<Q: Query>(&mut self, key: Q::Key) -> Revision {
        let i = key.index() as usize;
        let now = self.revision;
        let slot = Q::table(self).slot(i);
        assert!(!slot.active, "query cycle through {} {i}", Q::KIND.name());
        if let Some(memo) = &mut slot.memo {
            if memo.verified_at == now {
                let changed_at = memo.changed_at;
                self.stats.kind(Q::KIND).hits += 1;
                return changed_at;
            }
            let since = memo.verified_at;
            let deps = std::mem::take(&mut memo.deps);
            slot.active = true;
            let changed = deps.iter().any(|&d| self.changed_after(d, since));
            let slot = Q::table(self).slot(i);
            slot.active = false;
            if let Some(memo) = &mut slot.memo {
                memo.deps = deps;
                if !changed {
                    memo.verified_at = now;
                    let changed_at = memo.changed_at;
                    self.stats.kind(Q::KIND).verified += 1;
                    return changed_at;
                }
            }
        }
        self.execute::<Q>(key)
    }

    fn execute<Q: Query>(&mut self, key: Q::Key) -> Revision {
        let i = key.index() as usize;
        Q::table(self).slot(i).active = true;
        let frame = self.spare.pop().unwrap_or_default();
        self.stack.push(frame);
        let start = self.stats.should_time(Q::KIND).then(Instant::now);
        let value = Q::execute(self, key);
        let nanos = start.map(|s| u64::try_from(s.elapsed().as_nanos()).unwrap_or(u64::MAX));
        let deps = self.stack.pop().unwrap_or_default();
        let fingerprint = value.fingerprint();
        let now = self.revision;
        let slot = Q::table(self).slot(i);
        slot.active = false;
        let (changed_at, cut_off) = match &slot.memo {
            Some(old) if old.fingerprint == fingerprint => (old.changed_at, true),
            _ => (now, false),
        };
        let old = slot.memo.replace(Memo { value, fingerprint, deps, verified_at: now, changed_at });
        if let Some(mut old) = old {
            old.deps.clear();
            self.spare.push(old.deps);
        }
        let s = self.stats.kind(Q::KIND);
        s.executed += 1;
        s.cut_off += u64::from(cut_off);
        if let Some(n) = nanos {
            s.timed += 1;
            s.timed_nanos = s.timed_nanos.saturating_add(n);
        }
        changed_at
    }

    /// Whether what `dep` names changed after `since`, bringing it up to date first.
    fn changed_after(&mut self, dep: Dep, since: Revision) -> bool {
        let changed_at = match dep.kind {
            QueryKind::Source => self.files[dep.index as usize].changed_at,
            QueryKind::DefEntry => self.def_entry_fresh(DefId(dep.index)),
            QueryKind::ParseFile => self.fresh::<ParseFile>(FileId(dep.index)),
            QueryKind::Items => self.fresh::<ItemsQuery>(FileId(dep.index)),
            QueryKind::DefParse => self.fresh::<DefParse>(DefId(dep.index)),
            QueryKind::Resolve => self.fresh::<Resolve>(DefId(dep.index)),
            QueryKind::TypeCheck => self.fresh::<TypeCheck>(DefId(dep.index)),
            QueryKind::Codegen => self.fresh::<Codegen>(DefId(dep.index)),
        };
        changed_at > since
    }

    // Inputs, read from inside queries.

    /// A file's text, recorded as a dependency.
    pub(super) fn source(&mut self, file: FileId) -> Arc<str> {
        self.record(Dep { kind: QueryKind::Source, index: file.0 });
        self.files[file.0 as usize].text.clone()
    }

    /// Brings a definition's row up to date, by checking its file's `Items`, which writes it.
    fn def_entry_fresh(&mut self, def: DefId) -> Revision {
        let file = self.defs[def.0 as usize].file;
        self.fresh::<ItemsQuery>(file);
        self.defs[def.0 as usize].changed_at
    }

    /// A definition's text, as the file's text and the item's span in it, recorded as a dependency on
    /// the definition's row alone: an edit elsewhere in the file leaves the row's hash, and so this
    /// read, unchanged. `None` when the definition is gone.
    pub(super) fn def_source(&mut self, def: DefId) -> Option<(Arc<str>, Span)> {
        self.def_entry_fresh(def);
        self.record(Dep { kind: QueryKind::DefEntry, index: def.0 });
        let e = &self.defs[def.0 as usize];
        e.present.then(|| (self.files[e.file.0 as usize].text.clone(), e.span))
    }

    /// Starts a run of `Items` over a file: definitions not found again before [`Db::end_items`] are gone.
    pub(super) fn begin_items(&mut self) -> u64 {
        self.pass = self.pass.saturating_add(1);
        self.pass
    }

    /// Records an item found by `Items`: finds or makes its row and updates it.
    pub(super) fn found_item(&mut self, file: FileId, ns: Namespace, name: &str, span: Span, hash: Hash128, pass: u64) -> DefId {
        let now = self.revision;
        let f = &mut self.files[file.0 as usize];
        let defs = &mut self.defs;
        let ids = f.by_name.get(name).map_or_default(Vec::as_slice);
        let found = ids.iter().copied().find(|d| {
            let e = &defs[d.0 as usize];
            e.ns == ns && e.pass != pass
        });
        let def = if let Some(def) = found {
            def
        } else {
            let nth = u32::try_from(ids.iter().filter(|d| defs[d.0 as usize].ns == ns).count()).unwrap_or(u32::MAX);
            let def = DefId(u32::try_from(defs.len()).expect("fewer than 2^32 definitions"));
            let key_hash = StableHasher::new().write_str(&f.path).write_u64(ns as u64).write_str(name).write_u64(u64::from(nth)).finish();
            defs.push(DefEntry { file, ns, name: name.into(), nth, key_hash, span, hash: absent(), present: false, changed_at: now, pass });
            f.by_name.entry(name.into()).or_default().push(def);
            f.defs.push(def);
            def
        };
        let e = &mut defs[def.0 as usize];
        e.pass = pass;
        e.span = span;
        if !e.present || e.hash != hash {
            e.present = true;
            e.hash = hash;
            e.changed_at = now;
        }
        def
    }

    /// Ends a run of `Items`: what it didn't find is gone.
    pub(super) fn end_items(&mut self, file: FileId, pass: u64) {
        let now = self.revision;
        for &def in &self.files[file.0 as usize].defs {
            let e = &mut self.defs[def.0 as usize];
            if e.pass != pass && e.present {
                e.present = false;
                e.hash = absent();
                e.changed_at = now;
            }
        }
    }

    pub(super) fn def_entry(&self, def: DefId) -> &DefEntry {
        &self.defs[def.0 as usize]
    }

    /// The fingerprint of what `dep` names, which must be up to date.
    fn dep_fingerprint(&self, dep: Dep) -> Hash128 {
        let i = dep.index as usize;
        let memo = |fp: Option<Hash128>| fp.unwrap_or_default();
        match dep.kind {
            QueryKind::Source => self.files[i].hash,
            QueryKind::DefEntry => self.defs[i].hash,
            QueryKind::ParseFile => memo(self.parse_file.memo(i).map(|m| m.fingerprint)),
            QueryKind::Items => memo(self.items.memo(i).map(|m| m.fingerprint)),
            QueryKind::DefParse => memo(self.def_parse.memo(i).map(|m| m.fingerprint)),
            QueryKind::Resolve => memo(self.resolve.memo(i).map(|m| m.fingerprint)),
            QueryKind::TypeCheck => memo(self.type_check.memo(i).map(|m| m.fingerprint)),
            QueryKind::Codegen => memo(self.codegen.memo(i).map(|m| m.fingerprint)),
        }
    }

    /// The name of a per-definition result in a store shared between worktrees (#13): the compiler's
    /// version, the kind, the definition's key (its path, namespace, name and `nth`) and the
    /// fingerprint of everything the query read, in order. No index or pointer goes in, so two
    /// databases with the same sources at the same relative paths give the same names. `None` for a
    /// kind that isn't per definition: a file's parse is cheaper to redo than to read.
    pub fn content_key(&mut self, kind: QueryKind, def: DefId) -> Option<Hash128> {
        let i = def.0 as usize;
        let deps = match kind {
            QueryKind::DefParse => {
                self.fresh::<DefParse>(def);
                self.def_parse.memo(i).map(|m| m.deps.clone())
            }
            QueryKind::Resolve => {
                self.fresh::<Resolve>(def);
                self.resolve.memo(i).map(|m| m.deps.clone())
            }
            QueryKind::TypeCheck => {
                self.fresh::<TypeCheck>(def);
                self.type_check.memo(i).map(|m| m.deps.clone())
            }
            QueryKind::Codegen => {
                self.fresh::<Codegen>(def);
                self.codegen.memo(i).map(|m| m.deps.clone())
            }
            QueryKind::Source | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry => None,
        }?;
        let mut h = StableHasher::new();
        h.write_str(env!("CARGO_PKG_VERSION")).write_u64(kind as u64).write_hash(self.defs[i].key_hash);
        for d in deps {
            h.write_u64(d.kind as u64).write_hash(self.dep_fingerprint(d));
        }
        Some(h.finish())
    }
}
