//! One workspace: its files and definitions (the inputs), and the memos of the queries over them. See
//! docs/query.md.
//!
//! Edits and the definition table are written only with `&mut Db`, by [`Db::sync`]. The [`View`] it returns
//! is shared: while one exists no input changes, so queries can run on any number of threads and read
//! inputs without a lock.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::build_id::{BuildId, NoBuildId};
use super::codegen::{self, Codegen, Generated};
use super::engine::{Cx, Cycle, Key, Memos, Query, Waits, with_query};
use super::hash::{ContentHash, StableHasher};
use super::mir::Mir;
use super::names::Names;
#[cfg(test)]
use super::probe::{FileNames, Uses};
#[cfg(test)]
use super::queries::Stage;
use super::queries::{BorrowCheck, DefForm, DefParse, DefSyntax, Form, Parsed, Resolve, Signature, TypeCheck};
use super::stats::{DEFAULT_SAMPLE_EVERY, Stats};
use super::store::{self, Store};
use super::text::Text;
use super::threads;
use crate::artifact::{ArtifactError, Artifacts, SymbolId};
use crate::check::{Ast, Checked, Code, Diagnostic, Place, Resolved, Sig, builtin_names, closest};
use crate::lower::Lowered;
use crate::syntax::{Kind, NodeId, Span, Tree, parse};

/// Counts edits: a [`Db::sync`] that finds an input changed makes a new revision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(pub u64);

/// A file, by its path relative to the workspace. An index into this database's files: never stored
/// outside it, where the path names the file, and never given to another path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// A definition: a top-level item, by its file, namespace, name and how many items of that name came
/// before it there. An index into this database's definition table, like [`FileId`].
///
/// An index is never given to another definition, even when its own is gone: memos hold indices and
/// compare them ([`Items`]), so one that changed its meaning would pass for unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefId(pub u32);

/// The kinds of query, and of input. Their order is the order of [`Stats::iter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum QueryKind {
    /// Input: which files there are.
    Files,
    /// Input made by [`Db::sync`]: a file's text and its tree.
    ParseFile,
    /// Input made by [`Db::sync`]: a file's definitions, by key.
    Items,
    /// Input made by [`Db::sync`]: one definition's text.
    DefEntry,
    /// Input made by [`Db::sync`]: which definitions have one name, in any file.
    Name,
    /// One definition's syntax tree, from its text alone, without what formatting may change.
    DefForm,
    /// The same tree with the text and the places in it.
    DefParse,
    /// What a definition's users see of it.
    Signature,
    /// What the names in it mean.
    Resolve,
    /// Its typed body and everything that is wrong with it.
    TypeCheck,
    /// What is wrong with how it uses values and references.
    BorrowCheck,
    /// Its MIR, if nothing is wrong with it.
    Mir,
    /// Its machine code, if it has MIR.
    Codegen,
    /// Test-only queries whose dependencies cross files, change between runs and form cycles (probe.rs).
    #[cfg(test)]
    Names,
    #[cfg(test)]
    Uses,
}

impl QueryKind {
    pub const ALL: &[QueryKind] = &[
        QueryKind::Files,
        QueryKind::ParseFile,
        QueryKind::Items,
        QueryKind::DefEntry,
        QueryKind::Name,
        QueryKind::DefForm,
        QueryKind::DefParse,
        QueryKind::Signature,
        QueryKind::Resolve,
        QueryKind::TypeCheck,
        QueryKind::BorrowCheck,
        QueryKind::Mir,
        QueryKind::Codegen,
        #[cfg(test)]
        QueryKind::Names,
        #[cfg(test)]
        QueryKind::Uses,
    ];

    /// The kind's name, also in [`View::content_key`]: unlike its number, another kind doesn't move it.
    pub fn name(self) -> &'static str {
        match self {
            QueryKind::Files => "files",
            QueryKind::ParseFile => "parse_file",
            QueryKind::Items => "items",
            QueryKind::DefEntry => "def_entry",
            QueryKind::Name => "name",
            QueryKind::DefForm => "def_form",
            QueryKind::DefParse => "def_parse",
            QueryKind::Signature => "signature",
            QueryKind::Resolve => "resolve",
            QueryKind::TypeCheck => "type_check",
            QueryKind::BorrowCheck => "borrow_check",
            QueryKind::Mir => "mir",
            QueryKind::Codegen => "codegen",
            #[cfg(test)]
            QueryKind::Names => "names",
            #[cfg(test)]
            QueryKind::Uses => "uses",
        }
    }
}

/// What a query read: a kind and the index of its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Dep {
    pub(super) kind: QueryKind,
    pub(super) index: u32,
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

/// A definition's key, to show or compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefKey<'a> {
    pub file: &'a str,
    pub ns: Namespace,
    pub name: &'a str,
    pub nth: u32,
}

/// Any key, by name rather than by index, so that it means the same in every database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyName<'a> {
    Workspace,
    File(&'a str),
    Def(DefKey<'a>),
    /// A name that a definition of any file may have.
    Name(&'a str),
}

/// A file's definitions in source order. A reader sees their keys only, so an edit inside a body, or
/// one that only moves items, leaves it unchanged.
#[derive(Clone, Debug)]
pub struct Items {
    /// Compared as indices: right only because an index names one definition for ever ([`DefId`]).
    pub defs: Arc<[DefId]>,
    /// The keys' hash, once asked for.
    keys_hash: OnceLock<ContentHash>,
}

impl Items {
    fn new(defs: Vec<DefId>) -> Self {
        Items { defs: defs.into(), keys_hash: OnceLock::new() }
    }

    pub(super) fn fingerprint(&self, db: &Db) -> ContentHash {
        *self.keys_hash.get_or_init(|| {
            let mut h = StableHasher::new("items");
            for &def in self.defs.iter() {
                let k = db.def_key(def);
                h.write_str(k.ns.name()).write_str(k.name).write_u64(u64::from(k.nth));
            }
            h.finish()
        })
    }
}

struct File {
    path: Box<str>,
    /// What the caller last set; `None` when the file isn't there.
    text: Option<Text>,
    /// What the last sync saw, and everything below was made from.
    parsed: Option<Parsed>,
    parsed_at: Revision,
    items: Items,
    items_at: Revision,
    /// Every definition ever found in the file, by name, in the order they were made.
    by_name: HashMap<Box<str>, Vec<DefId>>,
    defs: Vec<DefId>,
}

/// One row of the definition table.
struct DefEntry {
    file: FileId,
    ns: Namespace,
    name: Box<str>,
    /// Its name's row in [`Names`].
    name_id: u32,
    nth: u32,
    /// The item's text; `None` when it is gone.
    text: Option<Text>,
    changed_at: Revision,
    /// Where the item starts in its file. No query can read it, so moving an item changes none:
    /// only [`View::node_span`] does, to show a place.
    start: u32,
    /// The last sync of its file that found it.
    pass: u64,
}

/// The hash of a definition's text, or of its absence.
fn text_hash(text: Option<&Text>) -> ContentHash {
    text.map_or_else(|| StableHasher::new("absent").finish(), Text::hash)
}

/// A result to name with [`View::content_key`]. These are the front end's: named by what they read and
/// nothing else, so every target shares them. An artifact will be a variant of its own that can't be
/// made without its back end, instance and target (docs/query.md); until then only this crate names `codegen`'s.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResultKey {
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
    // `C:/a.rok`, and `C:a.rok`, which is relative to that drive's own folder.
    let drive = parts.first().is_some_and(|p| p.as_bytes().get(1) == Some(&b':'));
    if path.starts_with('/') || path.contains('\\') || drive || parts.is_empty() || parts.contains(&"..") {
        return Err(BadPath(path.into()));
    }
    Ok(parts.join("/"))
}

pub(super) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What queries that ran left to do, from every thread that ran some.
#[derive(Default)]
pub(super) struct Done {
    pub(super) stats: Stats,
    /// The memos made in this revision, to put in place of the old ones at the next sync.
    pub(super) ran: Vec<Dep>,
}

/// The compiler's inputs, queries and memos, for one workspace.
pub struct Db {
    pub(super) revision: Revision,
    files: Vec<File>,
    paths: HashMap<Box<str>, FileId>,
    /// The files that are there, by path, so that their order is the same in every database.
    present: Vec<FileId>,
    present_at: Revision,
    /// Files set or removed since the last sync.
    dirty: Vec<FileId>,
    defs: Vec<DefEntry>,
    pub(super) names: Names,
    pass: u64,
    pub(super) memos: Memos,
    pub(super) waits: Waits,
    /// Names the next thread's claims.
    pub(super) next_worker: AtomicU64,
    pub(super) done: Mutex<Done>,
    pub(super) build: Arc<BuildId>,
    pub(super) store: Option<Arc<dyn Store>>,
    pub(super) sample_every: u64,
    threads: usize,
    /// How long the first thread runs queries alone before others start.
    pub(super) patience: Duration,
    #[cfg(test)]
    pub(super) on_uses: Option<super::probe::Hook>,
}

impl Default for Db {
    fn default() -> Self {
        Self::new()
    }
}

impl Db {
    /// Uses every core; see [`Db::set_threads`].
    pub fn new() -> Self {
        Db {
            revision: Revision(0),
            files: Vec::new(),
            paths: HashMap::new(),
            present: Vec::new(),
            present_at: Revision(0),
            dirty: Vec::new(),
            defs: Vec::new(),
            names: Names::default(),
            pass: 0,
            memos: Memos::default(),
            waits: Waits::default(),
            next_worker: AtomicU64::new(1),
            done: Mutex::default(),
            build: BuildId::running(),
            store: None,
            sample_every: DEFAULT_SAMPLE_EVERY,
            threads: std::thread::available_parallelism().map_or(1, usize::from),
            patience: threads::PATIENCE,
            #[cfg(test)]
            on_uses: None,
        }
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn stats(&self) -> Stats {
        lock(&self.done).stats.clone()
    }

    /// Times one run in `n` of each kind of query on each thread; 0 times none. The counters are always on.
    pub fn set_sample_every(&mut self, n: u64) {
        self.sample_every = n;
    }

    /// How many threads [`View::check`] may use, at least 1. The results are the same for any number.
    pub fn set_threads(&mut self, n: usize) {
        self.threads = n.max(1);
    }

    /// Where results made elsewhere are looked up before their queries run, and new ones are put (#13).
    pub fn set_store(&mut self, store: Arc<dyn Store>) {
        self.store = Some(store);
    }

    /// Sets a file's text, adding the file if it is new. `path` is relative to the workspace and
    /// separated by `/` on every host, so that results made from it can be shared with another worktree
    /// (#13); `.` and empty parts are dropped. Case, Unicode form and symbolic links are the caller's: pass
    /// the name the directory lists. Queries see it after the next [`Db::sync`].
    pub fn set_source(&mut self, path: &str, text: String) -> Result<FileId, BadPath> {
        let path = normal_path(path)?;
        let id = if let Some(&id) = self.paths.get(&*path) {
            id
        } else {
            let id = FileId(u32::try_from(self.files.len()).expect("fewer than 2^32 files"));
            self.files.push(File {
                path: path.as_str().into(),
                text: None,
                parsed: None,
                parsed_at: Revision(0),
                items: Items::new(Vec::new()),
                items_at: Revision(0),
                by_name: HashMap::new(),
                defs: Vec::new(),
            });
            self.paths.insert(path.into(), id);
            id
        };
        let file = &mut self.files[id.0 as usize];
        if file.text.as_deref() != Some(&*text) {
            file.text = Some(Text::new(text));
            self.dirty.push(id);
        }
        Ok(id)
    }

    /// Removes a file and with it its definitions, from the next [`Db::sync`] on. Whether it was there.
    pub fn remove_source(&mut self, path: &str) -> Result<bool, BadPath> {
        let Some(&id) = self.paths.get(&*normal_path(path)?) else { return Ok(false) };
        let was = self.files[id.0 as usize].text.take().is_some();
        if was {
            self.dirty.push(id);
        }
        Ok(was)
    }

    /// Brings the inputs up to date with the edits since the last call: parses each changed file, on
    /// several threads if there are several, and then updates the definition table file by file. A
    /// new revision only if a text or the set of files changed.
    pub fn sync(&mut self) -> View<'_> {
        let mut dirty = std::mem::take(&mut self.dirty);
        dirty.retain(|f| {
            let file = &self.files[f.0 as usize];
            file.text.as_ref() != file.parsed.as_ref().map(|p| &p.text)
        });
        // By path, so that definitions are numbered alike whatever order the files were set in.
        dirty.sort_by_key(|f| &self.files[f.0 as usize].path);
        dirty.dedup();
        if !dirty.is_empty() {
            self.settle();
            self.names.settle();
            self.revision = Revision(self.revision.0.saturating_add(1));
            let parsed = self.parse(&dirty);
            for (&file, parsed) in dirty.iter().zip(parsed) {
                self.update_file(file, parsed);
            }
            if self.present_at == self.revision {
                self.present.sort_by_key(|f| &self.files[f.0 as usize].path);
            }
            self.memos.grow(self.files.len(), self.defs.len());
        }
        View(self)
    }

    /// Puts each memo made in the last revision in place of the one before it.
    fn settle(&mut self) {
        let done = self.done.get_mut().unwrap_or_else(PoisonError::into_inner);
        for dep in done.ran.drain(..) {
            self.memos.settle(dep);
        }
    }

    /// The files' trees for their texts of now. One that had a tree gets that one brought up to date, which reads
    /// only the items that changed; a copy of it, if someone else still holds it.
    fn parse(&mut self, files: &[FileId]) -> Vec<Option<Parsed>> {
        let before = files.iter().map(|f| {
            let parsed = self.files[f.0 as usize].parsed.as_mut()?;
            Some(Parsed { text: parsed.text.clone(), tree: Some(parsed.tree.take()?) })
        });
        // Each is taken once, by the thread that gets its index.
        let before: Vec<Mutex<Option<Parsed>>> = before.map(Mutex::new).collect();
        let parsed: Vec<OnceLock<Parsed>> = files.iter().map(|_| OnceLock::new()).collect();
        let timed = AtomicU64::new(0);
        threads::each(
            self.threads,
            files.len(),
            1,
            self.patience,
            || (),
            |(), i| {
                let Some(text) = &self.files[files[i].0 as usize].text else { return false };
                let start = Instant::now();
                let tree = match lock(&before[i]).take() {
                    Some(Parsed { text: old, tree: Some(mut tree) }) => Arc::make_mut(&mut tree).update(&old, text).ok().map(|()| tree),
                    _ => parse(text).ok().map(Arc::new),
                };
                let nanos = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
                timed.fetch_add(nanos, std::sync::atomic::Ordering::Relaxed);
                // Each index is given out once.
                let _ = parsed[i].set(Parsed { tree, text: text.clone() });
                true
            },
        );
        let parsed: Vec<_> = parsed.into_iter().map(OnceLock::into_inner).collect();
        let n = u64::try_from(parsed.iter().flatten().count()).unwrap_or(u64::MAX);
        let done = self.done.get_mut().unwrap_or_else(PoisonError::into_inner);
        let s = done.stats.kind(QueryKind::ParseFile);
        s.executed += n;
        s.timed += n;
        s.timed_nanos = s.timed_nanos.saturating_add(timed.into_inner());
        parsed
    }

    /// Cuts each `fn` and `struct` out of the file's tree by its span and updates its row. Error nodes
    /// between items define nothing. `None` is a file that is gone.
    fn update_file(&mut self, id: FileId, parsed: Option<Parsed>) {
        let start = Instant::now();
        let now = self.revision;
        self.pass = self.pass.saturating_add(1);
        let pass = self.pass;
        let old = self.files[id.0 as usize].items.defs.clone();
        let mut defs = Vec::with_capacity(old.len());
        // Whether every item so far is the one that was in its place before, as after an edit in a body:
        // then the next one probably is too, and needs no lookup by name.
        let mut in_step = true;
        if let Some(Parsed { tree: Some(tree), text }) = &parsed {
            for item in tree.items() {
                let ns = match tree.kind(item) {
                    Kind::Fn => Namespace::Value,
                    Kind::Struct => Namespace::Type,
                    _ => continue,
                };
                let name = item_name(tree, item, text);
                let same = old.get(defs.len()).copied().filter(|d| {
                    let e = &self.defs[d.0 as usize];
                    in_step && e.ns == ns && *e.name == *name
                });
                in_step = same.is_some();
                let def = same.unwrap_or_else(|| self.find_or_add(id, ns, name, pass));
                self.update_row(def, text, tree.span(item), pass);
                defs.push(def);
            }
        }
        let file = &mut self.files[id.0 as usize];
        for &def in &file.defs {
            let e = &mut self.defs[def.0 as usize];
            if e.pass != pass && e.text.is_some() {
                e.text = None;
                e.changed_at = now;
                self.names.remove(e.name_id, def, now);
                // Whatever read them runs again: a query without a memo is one that changed.
                self.memos.forget(def);
            }
        }
        if file.parsed.is_some() != parsed.is_some() {
            self.present_at = now;
            if parsed.is_some() {
                self.present.push(id);
            } else {
                self.present.retain(|&f| f != id);
                self.memos.forget(id);
            }
        }
        file.parsed = parsed;
        file.parsed_at = now;
        let same = *file.items.defs == *defs;
        if !same {
            file.items = Items::new(defs);
            file.items_at = now;
        }
        let done = self.done.get_mut().unwrap_or_else(PoisonError::into_inner);
        let s = done.stats.kind(QueryKind::Items);
        s.executed += 1;
        s.cut_off += u64::from(same);
        s.timed += 1;
        s.timed_nanos = s.timed_nanos.saturating_add(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }

    /// The row of the next item of this name: the first that this pass hasn't found, or a new one.
    fn find_or_add(&mut self, file: FileId, ns: Namespace, name: &str, pass: u64) -> DefId {
        let f = &mut self.files[file.0 as usize];
        let defs = &mut self.defs;
        let ids = f.by_name.get(name).map_or_default(Vec::as_slice);
        let found = ids.iter().copied().find(|d| {
            let e = &defs[d.0 as usize];
            e.ns == ns && e.pass != pass
        });
        if let Some(def) = found {
            return def;
        }
        let nth = u32::try_from(ids.iter().filter(|d| defs[d.0 as usize].ns == ns).count()).unwrap_or(u32::MAX);
        let def = DefId(u32::try_from(defs.len()).expect("fewer than 2^32 definitions"));
        let name_id = self.names.add(name);
        defs.push(DefEntry { file, ns, name: name.into(), name_id, nth, text: None, changed_at: self.revision, start: 0, pass });
        f.by_name.entry(name.into()).or_default().push(def);
        f.defs.push(def);
        def
    }

    fn update_row(&mut self, def: DefId, text: &str, span: Span, pass: u64) {
        let text = text.get(span.start as usize..span.end as usize).unwrap_or_default();
        let e = &mut self.defs[def.0 as usize];
        e.pass = pass;
        e.start = span.start;
        if e.text.as_deref() != Some(text) {
            if e.text.is_none() {
                self.names.define(e.name_id, def, e.ns, self.revision);
            }
            e.text = Some(Text::new(text));
            e.changed_at = self.revision;
        }
    }

    // Read by queries, through `Cx`, which records them.

    pub(super) fn present(&self) -> &[FileId] {
        &self.present
    }

    pub(super) fn file_items(&self, file: FileId) -> &Items {
        &self.files[file.0 as usize].items
    }

    pub(super) fn def_text(&self, def: DefId) -> Option<&Text> {
        self.defs[def.0 as usize].text.as_ref()
    }

    pub(super) fn def_key(&self, def: DefId) -> DefKey<'_> {
        let e = &self.defs[def.0 as usize];
        DefKey { file: &self.files[e.file.0 as usize].path, ns: e.ns, name: &e.name, nth: e.nth }
    }

    /// A definition's name.
    pub(super) fn def_name(&self, def: DefId) -> &str {
        &self.defs[def.0 as usize].name
    }

    /// Its namespace and its name's row.
    pub(super) fn def_name_id(&self, def: DefId) -> (Namespace, u32) {
        let e = &self.defs[def.0 as usize];
        (e.ns, e.name_id)
    }

    /// The definition that a name means, given the name's row: the first by path and then by order.
    pub(super) fn defined(&self, ns: Namespace, name: u32) -> Option<DefId> {
        let mut of_ns = self.names.defs(name).filter(|d| d.1 == ns).map(|d| d.0);
        let first = of_ns.next()?;
        Some(of_ns.fold(first, |a, b| if self.def_key(b) < self.def_key(a) { b } else { a }))
    }

    /// The revision an input last changed in; `None` for a query.
    pub(super) fn input_changed_at(&self, dep: Dep) -> Option<Revision> {
        let i = dep.index as usize;
        match dep.kind {
            QueryKind::Files => Some(self.present_at),
            QueryKind::ParseFile => Some(self.files[i].parsed_at),
            QueryKind::Items => Some(self.files[i].items_at),
            QueryKind::DefEntry => Some(self.defs[i].changed_at),
            QueryKind::Name => Some(self.names.changed_at(dep.index)),
            _ => None,
        }
    }

    /// The hash of what `dep` names, which must be up to date.
    pub(super) fn fingerprint(&self, dep: Dep) -> ContentHash {
        let i = dep.index as usize;
        with_query!(dep.kind, Q => self.memos.current::<Q>(dep.index).fingerprint(self);
            QueryKind::Files => {
                let mut h = StableHasher::new("files");
                for f in &self.present {
                    h.write_str(&self.files[f.0 as usize].path);
                }
                h.finish()
            },
            QueryKind::ParseFile => text_hash(self.files[i].parsed.as_ref().map(|p| &p.text)),
            QueryKind::Items => self.files[i].items.fingerprint(self),
            QueryKind::DefEntry => text_hash(self.defs[i].text.as_ref()),
            QueryKind::Name => {
                let mut keys: Vec<_> = self.names.defs(dep.index).map(|d| self.def_key(d.0)).collect();
                keys.sort_unstable();
                let mut h = StableHasher::new("name");
                h.write_str(self.names.name(dep.index));
                for k in keys {
                    h.write_str(k.file).write_str(k.ns.name()).write_u64(u64::from(k.nth));
                }
                h.finish()
            },
        )
    }

    pub(super) fn key_name(&self, dep: Dep) -> KeyName<'_> {
        fn name<K: Key>(db: &Db, index: u32) -> KeyName<'_> {
            if K::IS_FILE { KeyName::File(&db.files[index as usize].path) } else { KeyName::Def(db.def_key(DefId(index))) }
        }
        with_query!(dep.kind, Q => name::<<Q as Query>::Key>(self, dep.index);
            QueryKind::Files => KeyName::Workspace,
            QueryKind::ParseFile | QueryKind::Items => name::<FileId>(self, dep.index),
            QueryKind::DefEntry => name::<DefId>(self, dep.index),
            QueryKind::Name => KeyName::Name(self.names.name(dep.index)),
        )
    }

    /// The index of a key named elsewhere; `None` if this database never saw it.
    pub(super) fn find_key(&self, name: KeyName<'_>) -> Option<u32> {
        match name {
            KeyName::Workspace => Some(0),
            KeyName::File(path) => self.paths.get(path).map(|f| f.0),
            KeyName::Name(name) => Some(self.names.id(name)),
            KeyName::Def(k) => {
                let ids = self.files[self.paths.get(k.file)?.0 as usize].by_name.get(k.name)?;
                ids.iter().map(|d| d.0).find(|&d| self.def_key(DefId(d)) == k)
            }
        }
    }
}

/// A message and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub file: FileId,
    pub span: Span,
    pub message: String,
}

/// A diagnostic with its places in the files as they are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub code: Code,
    pub main: Note,
    pub related: Vec<Note>,
    pub fix: Option<ShownFix>,
}

/// What makes an error go away, all of its edits together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownFix {
    /// What it does.
    pub message: String,
    /// Each with the text to put in place of what is there as its message, in the order of the file, and none in
    /// another.
    pub edits: Vec<Note>,
}

fn item_name<'a>(tree: &Tree, item: NodeId, text: &'a str) -> &'a str {
    let (first, _) = tree.token_range(item);
    let name = first.saturating_add(1);
    if tree.tokens().kind(name) == Kind::Ident { tree.token_text(text, name) } else { "" }
}

/// The workspace as of one [`Db::sync`], to ask queries of. Shared: any number of threads may use one at
/// once, and a query two of them ask for runs once.
///
/// A query's result is an error when it is part of a cycle: it can't have a result without itself.
#[derive(Clone, Copy)]
pub struct View<'db>(pub(super) &'db Db);

impl<'db> View<'db> {
    /// The files that are there, by path.
    pub fn files(self) -> &'db [FileId] {
        self.0.present()
    }

    pub fn file(self, path: &str) -> Option<FileId> {
        let id = *self.0.paths.get(&*normal_path(path).ok()?)?;
        self.0.files[id.0 as usize].parsed.is_some().then_some(id)
    }

    pub fn path(self, file: FileId) -> &'db str {
        &self.0.files[file.0 as usize].path
    }

    pub fn def_key(self, def: DefId) -> DefKey<'db> {
        self.0.def_key(def)
    }

    /// A file's text and tree; `None` when it is gone.
    pub fn parse_file(self, file: FileId) -> Option<&'db Parsed> {
        self.0.files[file.0 as usize].parsed.as_ref()
    }

    pub fn items(self, file: FileId) -> &'db Items {
        self.0.file_items(file)
    }

    pub fn stats(self) -> Stats {
        self.0.stats()
    }

    pub(super) fn get<Q: Query>(self, key: Q::Key) -> Result<&'db Q::Value, Cycle> {
        Cx::new(self.0).get::<Q>(key)
    }

    pub fn def_syntax(self, def: DefId) -> Result<&'db DefSyntax, Cycle> {
        self.get::<DefParse>(def)
    }

    pub fn def_form(self, def: DefId) -> Result<&'db Form, Cycle> {
        self.get::<DefForm>(def)
    }

    pub fn signature(self, def: DefId) -> Result<&'db Sig, Cycle> {
        self.get::<Signature>(def)
    }

    pub fn resolve(self, def: DefId) -> Result<&'db Resolved, Cycle> {
        self.get::<Resolve>(def)
    }

    /// Its typed body, and everything that resolution and type checking say is wrong with it.
    pub fn type_check(self, def: DefId) -> Result<&'db Checked, Cycle> {
        self.get::<TypeCheck>(def)
    }

    /// What borrow checking says is wrong with it, without a body; nothing if type checking found something. A
    /// function is compiled only if this isn't `broken`.
    pub fn borrow_check(self, def: DefId) -> Result<&'db Checked, Cycle> {
        self.get::<BorrowCheck>(def)
    }

    /// Its MIR, or why it has none (docs/mir.md).
    pub fn mir(self, def: DefId) -> Result<&'db Lowered, Cycle> {
        self.get::<Mir>(def)
    }

    /// Its machine code for [`CODE_TARGET`](super::CODE_TARGET), or why it has none (docs/codegen.md).
    pub fn codegen(self, def: DefId) -> Result<&'db Generated, Cycle> {
        self.get::<Codegen>(def)
    }

    /// Gives a definition's symbol in a store of artifacts, as its code names it.
    pub fn symbol(self, store: &mut Artifacts, def: DefId) -> Result<SymbolId, ArtifactError> {
        codegen::symbol(self.0, store, def)
    }

    /// Where a node of a definition's tree is in its file now. A result made from the definition's
    /// [`Form`] names places by node, and this finds them after formatting or an edit above moved them.
    /// `None` when the definition is gone.
    pub fn node_span(self, def: DefId, node: NodeId) -> Option<(FileId, Span)> {
        let span = self.def_syntax(def).ok()?.0.as_ref()?.tree.span(node);
        Some(self.in_file(def, span))
    }

    /// Where a diagnostic's place is in its file now. `None` when the definition is gone.
    pub fn place_span(self, def: DefId, place: Place) -> Option<(FileId, Span)> {
        let syntax = self.def_syntax(def).ok()?.0.as_ref()?;
        Some(self.in_file(def, Ast::new(&syntax.tree, &syntax.text).span(place)))
    }

    fn in_file(self, def: DefId, span: Span) -> (FileId, Span) {
        let row = &self.0.defs[def.0 as usize];
        let at = |x: u32| row.start.saturating_add(x);
        (row.file, Span { start: at(span.start), end: at(span.end) })
    }

    /// One of [`View::type_check`]'s or [`View::borrow_check`]'s diagnostics of `def` with its places found, as a user sees it. `None` when
    /// the definition is gone.
    pub fn show(self, def: DefId, d: &Diagnostic) -> Option<Shown> {
        let place = |at, message| self.place_span(def, at).map(|(file, span)| Note { file, span, message });
        let mut message = d.message.clone();
        if let Some(u) = &d.unknown {
            let defs = self.files().iter().flat_map(|&f| self.items(f).defs.iter()).map(|&d| self.def_key(d));
            let globals = defs.filter(|k| k.ns == u.ns).map(|k| k.name).chain(builtin_names(u.ns));
            if let Some(near) = closest(&u.name, globals.chain(u.near.as_deref())) {
                message.push_str(&format!(": did you mean `{near}`?"));
            }
        }
        let related = d.related.iter().filter_map(|r| {
            let (file, span) = self.place_span(r.def.unwrap_or(def), r.at)?;
            Some(Note { file, span, message: r.message.clone() })
        });
        let fix = d.fix.as_ref().and_then(|f| {
            let edits = f.edits.iter().map(|e| place(e.at, e.with.clone())).collect::<Option<_>>()?;
            Some(ShownFix { message: f.message.clone(), edits })
        });
        Some(Shown { code: d.code, main: place(d.at, message)?, related: related.collect(), fix })
    }

    /// Checks every definition of every file, on [`Db::set_threads`] threads. Returns how many there are.
    pub fn check(self) -> usize {
        let defs: Vec<DefId> = self.files().iter().flat_map(|&f| self.items(f).defs.iter().copied()).collect();
        self.each(&defs, |cx, def| {
            // A cycle is each definition's own to report.
            let _ = cx.get::<BorrowCheck>(def);
        });
        defs.len()
    }

    /// Lowers every function of every file that has no error, on [`Db::set_threads`] threads. Returns how many
    /// definitions there are.
    pub fn lower(self) -> usize {
        let defs: Vec<DefId> = self.files().iter().flat_map(|&f| self.items(f).defs.iter().copied()).collect();
        self.each(&defs, |cx, def| {
            let _ = cx.get::<Mir>(def);
        });
        defs.len()
    }

    /// Makes the code of every function of every file that has no error, on [`Db::set_threads`] threads. Returns how
    /// many definitions there are.
    pub fn generate(self) -> usize {
        let defs: Vec<DefId> = self.files().iter().flat_map(|&f| self.items(f).defs.iter().copied()).collect();
        self.each(&defs, |cx, def| {
            let _ = cx.get::<Codegen>(def);
        });
        defs.len()
    }

    fn each(self, defs: &[DefId], work: impl Fn(&mut Cx<'db>, DefId) + Sync) {
        let db = self.0;
        let state = || Cx::new(db);
        threads::each(db.threads, defs.len(), threads::GRAIN, db.patience, state, |cx, i| {
            let before = cx.runs();
            work(cx, defs[i]);
            cx.runs() != before
        });
    }

    /// The name of a result in a store shared between worktrees (#13): the compiler's build, the kind,
    /// the definition's key (its path, namespace, name and `nth`) and the fingerprint of everything the
    /// query read, in order. No index or pointer goes in, so two databases with the same sources at the
    /// same relative paths give the same names. An error when the compiler can't tell which build it is.
    pub fn content_key(self, result: &ResultKey) -> Result<ContentHash, NoBuildId> {
        match *result {
            ResultKey::Resolve(def) => self.result_name::<Resolve>(def),
            ResultKey::TypeCheck(def) => self.result_name::<TypeCheck>(def),
        }
    }

    pub(super) fn result_name<Q: Query>(self, key: Q::Key) -> Result<ContentHash, NoBuildId> {
        let build = self.0.build.get()?;
        // Up to date now; an error is a result too.
        let _ = self.get::<Q>(key);
        let query = Dep { kind: Q::KIND, index: key.index() };
        let start = store::first_name(self.0, build, query);
        Ok(self
            .0
            .memos
            .current::<Q>(key.index())
            .deps
            .iter()
            .fold(start, |name, &d| store::next_name(self.0, name, d, self.0.fingerprint(d))))
    }
}

#[cfg(test)]
impl View<'_> {
    pub(super) fn names(self, file: FileId) -> Result<Vec<String>, Cycle> {
        self.get::<FileNames>(file).map(|n| n.0.iter().map(|(name, _)| name.to_string()).collect())
    }

    pub(super) fn uses(self, def: DefId) -> Result<Stage, Cycle> {
        self.get::<Uses>(def).copied()
    }

    /// The hash of what a query of a definition says, which means the same in every database.
    pub(crate) fn said(self, kind: QueryKind, def: DefId) -> ContentHash {
        with_query!(kind, Q => { let _ = self.get::<Q>(<<Q as Query>::Key as Key>::at(def.0)); };
            QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => (),
        );
        self.0.fingerprint(Dep { kind, index: def.0 })
    }

    /// What a query that is up to date read, by name.
    pub(super) fn deps(self, kind: QueryKind, index: u32) -> Vec<String> {
        let show = |d: &Dep| format!("{} {:?}", d.kind.name(), self.0.key_name(*d));
        with_query!(kind, Q => self.0.memos.current::<Q>(index).deps.iter().map(show).collect();
            QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => Vec::new(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_has_one_spelling_and_stays_in_the_workspace() {
        for same in ["src/a.rok", "./src/a.rok", "src//a.rok", "src/./a.rok"] {
            assert_eq!(normal_path(same).unwrap(), "src/a.rok");
        }
        for bad in ["", ".", "/src/a.rok", "../a.rok", "src/../a.rok", "src\\a.rok", "C:/a.rok", "C:a.rok"] {
            assert!(normal_path(bad).is_err(), "{bad}");
        }
    }
}
