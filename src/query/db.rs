//! The engine: inputs, memos, dependencies, revisions and early cutoff. See docs/query.md.
//!
//! Each query's result is kept in a memo with the dependencies it read, the revision it was last
//! checked in and the revision it last changed in. After an edit a memo is checked again by asking
//! whether any dependency changed since; a query runs again only if one did, and a result equal to the
//! old one keeps the old change revision, so what read it runs no more (early cutoff). Results are
//! compared as values: a hash is made only to name one outside this process ([`Db::content_key`]).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use super::build_id::{BuildId, NoBuildId};
use super::hash::{ContentHash, StableHasher};
#[cfg(test)]
use super::probe::{Signature, Uses};
use super::queries::{Codegen, DefParse, ItemsQuery, ParseFile, Resolve, TypeCheck};
use super::stats::Stats;
use super::text::Text;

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
    /// Input made by `Items`: one definition's text.
    DefEntry,
    /// One definition's syntax tree, from its text alone.
    DefParse,
    /// Placeholders until name resolution, type checking and code generation exist (#4).
    Resolve,
    TypeCheck,
    Codegen,
    /// Test-only queries whose dependencies cross files and change between runs (probe.rs).
    #[cfg(test)]
    Signature,
    #[cfg(test)]
    Uses,
}

impl QueryKind {
    pub const ALL: &[QueryKind] = &[
        QueryKind::Source,
        QueryKind::ParseFile,
        QueryKind::Items,
        QueryKind::DefEntry,
        QueryKind::DefParse,
        QueryKind::Resolve,
        QueryKind::TypeCheck,
        QueryKind::Codegen,
        #[cfg(test)]
        QueryKind::Signature,
        #[cfg(test)]
        QueryKind::Uses,
    ];

    /// The kind's name, also in [`Db::content_key`]: unlike its number, another kind doesn't move it.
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
            #[cfg(test)]
            QueryKind::Signature => "signature",
            #[cfg(test)]
            QueryKind::Uses => "uses",
        }
    }
}

/// What a query read: a kind and the index of its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Dep {
    pub(super) kind: QueryKind,
    pub(super) index: u32,
}

/// A result, what was read to make it, and when.
pub(super) struct Memo<V> {
    pub(super) value: V,
    pub(super) deps: Vec<Dep>,
    /// The last revision in which it was known to be up to date.
    verified_at: Revision,
    /// The last revision in which its value changed.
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

/// A result a query can return: cheap to clone (shared parts behind `Arc`).
pub(super) trait Value: Clone {
    /// Whether a reader can't tell this result from the one before, by comparing them, not their hashes.
    fn same(&self, old: &Self) -> bool;

    /// A stable hash of everything a reader can see: equal exactly when [`Value::same`] says so. Asked
    /// for only to name a result outside this process.
    fn fingerprint(&self, db: &Db) -> ContentHash;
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
    pub(super) text: Text,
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

impl Namespace {
    /// Its name in a hash.
    pub(super) fn name(self) -> &'static str {
        match self {
            Namespace::Value => "value",
            Namespace::Type => "type",
        }
    }
}

/// One row of the definition table: an input that `Items` writes.
pub(super) struct DefEntry {
    pub(super) file: FileId,
    pub(super) ns: Namespace,
    pub(super) name: Box<str>,
    pub(super) nth: u32,
    /// The item's text; `None` when it is gone. Not where it is: moving an item changes nothing that
    /// reads the row.
    pub(super) text: Option<Text>,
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

/// The hash of a definition's text, or of its absence.
pub(super) fn text_hash(text: Option<&Text>) -> ContentHash {
    text.map_or_else(|| StableHasher::new("absent").finish(), Text::hash)
}

/// A result to name with [`Db::content_key`]. These are the front end's: named by what they read and
/// nothing else, so every target shares them. An artifact will be a variant of its own that can't be
/// made without its back end, instance and target (docs/query.md); until then `codegen` has no name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResultKey {
    DefSyntax(DefId),
    Resolve(DefId),
    TypeCheck(DefId),
}

/// A path [`Db::set_source`] refuses: it is absolute, empty, or has a `..`, a `\\` or a drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadPath(pub String);

impl fmt::Display for BadPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a path inside the workspace, separated by `/`", self.0)
    }
}

impl std::error::Error for BadPath {}

/// One spelling for each file, since the path is part of a result's name: `./src//a.rok` is `src/a.rok`.
fn normal_path(path: &str) -> Result<String, BadPath> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let drive = parts.first().is_some_and(|p| p.ends_with(':'));
    if path.starts_with('/') || path.contains('\\') || drive || parts.is_empty() || parts.contains(&"..") {
        return Err(BadPath(path.into()));
    }
    Ok(parts.join("/"))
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
    #[cfg(test)]
    pub(super) signature: Table<<Signature as Query>::Value>,
    #[cfg(test)]
    pub(super) uses: Table<<Uses as Query>::Value>,
    pub(super) build: Arc<BuildId>,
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
            #[cfg(test)]
            signature: Table::default(),
            #[cfg(test)]
            uses: Table::default(),
            build: BuildId::running(),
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

    /// Sets a file's text. `path` is relative to the workspace and separated by `/` on every host, so
    /// that results made from it can be shared with another worktree (#13); `.` and empty parts are
    /// dropped. Case, Unicode form and symbolic links are the caller's: pass the name the directory
    /// lists. The same text again is no edit: the revision stays.
    pub fn set_source(&mut self, path: &str, text: String) -> Result<FileId, BadPath> {
        let path = normal_path(path)?;
        if let Some(&id) = self.paths.get(&*path) {
            if *self.files[id.0 as usize].text == *text {
                return Ok(id);
            }
            self.revision = Revision(self.revision.0.saturating_add(1));
            let file = &mut self.files[id.0 as usize];
            file.text = Text::new(text);
            file.changed_at = self.revision;
            return Ok(id);
        }
        self.revision = Revision(self.revision.0.saturating_add(1));
        let id = FileId(u32::try_from(self.files.len()).expect("fewer than 2^32 files"));
        self.files.push(File {
            path: path.as_str().into(),
            text: Text::new(text),
            changed_at: self.revision,
            by_name: HashMap::new(),
            defs: Vec::new(),
        });
        self.paths.insert(path.into(), id);
        Ok(id)
    }

    pub fn file(&self, path: &str) -> Option<FileId> {
        self.paths.get(&*normal_path(path).ok()?).copied()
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
        let now = self.revision;
        let slot = Q::table(self).slot(i);
        slot.active = false;
        let (changed_at, cut_off) = match &slot.memo {
            Some(old) if value.same(&old.value) => (old.changed_at, true),
            _ => (now, false),
        };
        let old = slot.memo.replace(Memo { value, deps, verified_at: now, changed_at });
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
            #[cfg(test)]
            QueryKind::Signature => self.fresh::<Signature>(DefId(dep.index)),
            #[cfg(test)]
            QueryKind::Uses => self.fresh::<Uses>(DefId(dep.index)),
        };
        changed_at > since
    }

    // Inputs, read from inside queries.

    /// A file's text, recorded as a dependency.
    pub(super) fn source(&mut self, file: FileId) -> Text {
        self.record(Dep { kind: QueryKind::Source, index: file.0 });
        self.files[file.0 as usize].text.clone()
    }

    /// Brings a definition's row up to date, by checking its file's `Items`, which writes it.
    fn def_entry_fresh(&mut self, def: DefId) -> Revision {
        let file = self.defs[def.0 as usize].file;
        self.fresh::<ItemsQuery>(file);
        self.defs[def.0 as usize].changed_at
    }

    /// A definition's text, recorded as a dependency on the definition's row alone: an edit elsewhere
    /// in the file leaves the row, and so this read, unchanged. `None` when the definition is gone.
    pub(super) fn def_source(&mut self, def: DefId) -> Option<Text> {
        self.def_entry_fresh(def);
        self.record(Dep { kind: QueryKind::DefEntry, index: def.0 });
        self.defs[def.0 as usize].text.clone()
    }

    /// Starts a run of `Items` over a file: definitions not found again before [`Db::end_items`] are gone.
    pub(super) fn begin_items(&mut self) -> u64 {
        self.pass = self.pass.saturating_add(1);
        self.pass
    }

    /// Records an item found by `Items`: finds or makes its row and updates it.
    pub(super) fn found_item(&mut self, file: FileId, ns: Namespace, name: &str, text: &str, pass: u64) -> DefId {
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
            defs.push(DefEntry { file, ns, name: name.into(), nth, text: None, changed_at: now, pass });
            f.by_name.entry(name.into()).or_default().push(def);
            f.defs.push(def);
            def
        };
        let e = &mut defs[def.0 as usize];
        e.pass = pass;
        if e.text.as_deref() != Some(text) {
            e.text = Some(Text::new(text));
            e.changed_at = now;
        }
        def
    }

    /// Ends a run of `Items`: what it didn't find is gone.
    pub(super) fn end_items(&mut self, file: FileId, pass: u64) {
        let now = self.revision;
        for &def in &self.files[file.0 as usize].defs {
            let e = &mut self.defs[def.0 as usize];
            if e.pass != pass && e.text.is_some() {
                e.text = None;
                e.changed_at = now;
            }
        }
    }

    /// The fingerprint of what `dep` names, which must be up to date.
    fn dep_fingerprint(&self, dep: Dep) -> ContentHash {
        fn memo<V: Value>(db: &Db, table: &Table<V>, i: usize) -> ContentHash {
            table.memo(i).expect("what a fresh query read has a memo").value.fingerprint(db)
        }
        let i = dep.index as usize;
        match dep.kind {
            QueryKind::Source => self.files[i].text.hash(),
            QueryKind::DefEntry => text_hash(self.defs[i].text.as_ref()),
            QueryKind::ParseFile => memo(self, &self.parse_file, i),
            QueryKind::Items => memo(self, &self.items, i),
            QueryKind::DefParse => memo(self, &self.def_parse, i),
            QueryKind::Resolve => memo(self, &self.resolve, i),
            QueryKind::TypeCheck => memo(self, &self.type_check, i),
            QueryKind::Codegen => memo(self, &self.codegen, i),
            #[cfg(test)]
            QueryKind::Signature => memo(self, &self.signature, i),
            #[cfg(test)]
            QueryKind::Uses => memo(self, &self.uses, i),
        }
    }

    /// The name of a result in a store shared between worktrees (#13): the compiler's build, the kind,
    /// the definition's key (its path, namespace, name and `nth`) and the fingerprint of everything the
    /// query read, in order. No index or pointer goes in, so two databases with the same sources at the
    /// same relative paths give the same names. An error when the compiler can't tell which build it is.
    pub fn content_key(&mut self, result: &ResultKey) -> Result<ContentHash, NoBuildId> {
        match *result {
            ResultKey::DefSyntax(def) => self.def_result_key::<DefParse>(def),
            ResultKey::Resolve(def) => self.def_result_key::<Resolve>(def),
            ResultKey::TypeCheck(def) => self.def_result_key::<TypeCheck>(def),
        }
    }

    pub(super) fn def_result_key<Q: Query<Key = DefId>>(&mut self, def: DefId) -> Result<ContentHash, NoBuildId> {
        let build = self.build.get()?;
        self.fresh::<Q>(def);
        let deps = Q::table(self).memo(def.0 as usize).expect("a fresh query has a memo").deps.clone();
        let read: Vec<_> = deps.iter().map(|&d| (d.kind, self.dep_fingerprint(d))).collect();
        Ok(result_name(build, Q::KIND, self.def_key(def), &read))
    }
}

fn result_name(build: ContentHash, kind: QueryKind, key: DefKey<'_>, read: &[(QueryKind, ContentHash)]) -> ContentHash {
    let mut h = StableHasher::new("result");
    h.write_hash(build).write_str(kind.name());
    h.write_str(key.file).write_str(key.ns.name()).write_str(key.name).write_u64(u64::from(key.nth));
    for &(kind, fingerprint) in read {
        h.write_str(kind.name()).write_hash(fingerprint);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_of_a_results_name_counts() {
        use QueryKind::{DefParse, Resolve, TypeCheck};
        let [x, y] = [1, 2].map(|b| ContentHash([b; 32]));
        let key = DefKey { file: "a.rok", ns: Namespace::Value, name: "f", nth: 0 };
        let read = [(DefParse, x), (Resolve, x)];
        let names = [
            result_name(x, TypeCheck, key, &read),
            result_name(y, TypeCheck, key, &read),
            result_name(x, Resolve, key, &read),
            result_name(x, TypeCheck, DefKey { file: "b.rok", ..key }, &read),
            result_name(x, TypeCheck, DefKey { ns: Namespace::Type, ..key }, &read),
            result_name(x, TypeCheck, DefKey { name: "g", ..key }, &read),
            result_name(x, TypeCheck, DefKey { nth: 1, ..key }, &read),
            result_name(x, TypeCheck, key, &read[..1]),
            result_name(x, TypeCheck, key, &[(DefParse, x), (Resolve, y)]),
            result_name(x, TypeCheck, key, &[(DefParse, x), (TypeCheck, x)]),
        ];
        let distinct: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
    }

    #[test]
    fn a_path_has_one_spelling_and_stays_in_the_workspace() {
        for same in ["src/a.rok", "./src/a.rok", "src//a.rok", "src/./a.rok"] {
            assert_eq!(normal_path(same).unwrap(), "src/a.rok");
        }
        for bad in ["", ".", "/src/a.rok", "../a.rok", "src/../a.rok", "src\\a.rok", "C:/a.rok"] {
            assert!(normal_path(bad).is_err(), "{bad}");
        }
    }
}
