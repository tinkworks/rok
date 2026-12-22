//! One workspace: its files and definitions (the inputs), and the memos of the queries over them. See
//! docs/query.md.
//!
//! Edits and the definition table are written only with `&mut Db`, by [`Db::sync`]. The [`View`] it returns
//! is shared: while one exists no input changes, so queries can run on any number of threads and read
//! inputs without a lock.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::build_id::{BuildId, NoBuildId};
use super::codegen::{self, Codegen, Generated};
use super::comptime::{CallId, Calls, Comptime};
use super::engine::{Cx, Cycle, Key, Memos, Of, Query, Waits, with_query};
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
use crate::check::{Ast, Checked, Code, Diagnostic, Place, Resolved, Sig, Unknown, builtin_names, closest};
use crate::lower::Lowered;
use crate::syntax::{Kind, NodeId, Span, Tree, parse};

/// Counts edits: a [`Db::sync`] that finds an input changed makes a new revision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(pub u64);

/// A file, by its path relative to the workspace. An index into this database's files: never stored
/// outside it, where the path names the file, and never given to another path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// A definition: a top-level item, by its folder, namespace, name and how many items of that name came
/// before it there, by path and then by order. Not by its file, so it can move to another. An index into this database's definition table, like [`FileId`].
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
    /// What a call gives that runs while compiling.
    Comptime,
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
        QueryKind::Comptime,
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
            QueryKind::Comptime => "comptime",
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

/// The folder of every file, until folders are modules (docs/modules.md).
const FOLDER: &str = "";

/// A definition's key, to show or compare. In the order of keys, definitions don't change places when one moves to
/// another file. A method's will also have a type and a trait (docs/generics.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefKey<'a> {
    /// Its folder's path: empty for now, as all files are one folder.
    pub folder: &'a str,
    pub ns: Namespace,
    pub name: &'a str,
    /// How many of this name come before it in the folder: 0 for all in a program without an error.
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
    /// A call that runs while compiling, by the hash of its function's key, its arguments, target and limits.
    Call(ContentHash),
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
}

/// One row of the definition table.
struct DefEntry {
    ns: Namespace,
    name: Arc<str>,
    /// Its name's row in [`Names`].
    name_id: u32,
    nth: u32,
    /// The item's text; `None` when it is gone.
    text: Option<Text>,
    changed_at: Revision,
    /// The item's file and where it starts there. No query can read them, so moving an item changes none, in its file
    /// or to another: only [`View::node_span`] does, to show a place.
    file: FileId,
    start: u32,
    /// Only within a sync: its file gave the row up, and no item has taken it yet.
    vacant: bool,
}

/// In a file's list, the place of an item whose definition isn't known yet. Only within a sync.
const NOBODY: DefId = DefId(u32::MAX);

/// An item that isn't where one of its name was at the last sync, by its place in the list of one of the files.
struct Item {
    slot: (usize, usize),
    ns: Namespace,
    name_id: u32,
    span: Span,
}

/// One of several definitions of a name, to be numbered.
struct There {
    file: FileId,
    start: u32,
    text: Text,
    from: From,
}

/// Where a definition's place in a list is found.
enum From {
    /// Where this one is, which had the row until now.
    Row(DefId),
    /// An [`Item::slot`].
    Item(usize, usize),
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

/// What an unknown name is close to, given what [`View::near_defined`] says of it.
pub(crate) fn nearer(u: &Unknown, defined: Option<&str>) -> Option<String> {
    closest(&u.name, defined.into_iter().chain(u.near.as_deref())).map(Into::into)
}

/// One spelling for each file, since definitions of one name are numbered by path: `./src//a.rok` is `src/a.rok`.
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
    pub(super) calls: Calls,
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
            calls: Calls::default(),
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

    /// How many rows it keeps for files, definitions and names, with those that are gone: it never gives one back
    /// (docs/query.md, "What goes away").
    pub(crate) fn rows(&self) -> usize {
        self.files.len() + self.defs.len() + self.names.count()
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
    /// separated by `/` on every host, so that files have the same order in every worktree; `.` and empty parts are dropped. Case, Unicode form and symbolic links are the caller's: pass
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

    /// Whether [`Db::set_source`] takes `path`.
    pub(crate) fn takes(path: &str) -> bool {
        normal_path(path).is_ok()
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
    /// several threads if there are several, and then updates the definition table for all of them at once. A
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
            self.update_files(&dirty, parsed);
            if self.present_at == self.revision {
                self.present.sort_by_key(|f| &self.files[f.0 as usize].path);
            }
            self.memos.grow::<FileId>(self.files.len());
            self.memos.grow::<DefId>(self.defs.len());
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

    /// Cuts each `fn` and `struct` out of the files' trees by its span and brings the rows up to date. Error nodes
    /// between items define nothing. A tree that isn't there is a file that is gone.
    ///
    /// A row belongs to a folder and a name, so the files first give up the rows of the items that aren't where
    /// they were, and then every item takes the one of its name, whichever file had it. So an item that moved to
    /// another file has the row, and the memos, that it had.
    fn update_files(&mut self, files: &[FileId], parsed: Vec<Option<Parsed>>) {
        let start = Instant::now();
        let mut lists = Vec::with_capacity(files.len());
        let (mut placed, mut left) = (Vec::new(), Vec::new());
        for (i, (&file, parsed)) in files.iter().zip(&parsed).enumerate() {
            lists.push(self.keep_in_step(i, file, parsed.as_ref(), &mut placed, &mut left));
        }
        // Each takes the row of its name, unless there is another definition of that name.
        let (mut crowded, mut waiting) = (Vec::new(), Vec::new());
        for item in placed {
            let def = match (self.names.there(item.name_id, item.ns), self.names.def(item.name_id, item.ns, 0)) {
                (0, None) => self.add_def(item.name_id, item.ns, 0),
                (0, Some(def)) => def,
                (1, Some(def)) if self.defs[def.0 as usize].vacant => def,
                _ => {
                    crowded.push((item.name_id, item.ns));
                    waiting.push(item);
                    continue;
                }
            };
            let (list, at) = item.slot;
            let text = parsed[list].as_ref().map_or("", |p| cut(&p.text, item.span));
            self.set_row(def, files[list], item.span.start, text);
            self.names.set_there(item.name_id, item.ns, 1, self.revision);
            lists[list][at] = def;
        }
        for def in left {
            let e = &self.defs[def.0 as usize];
            let (id, ns) = (e.name_id, e.ns);
            if !e.vacant {
                continue;
            }
            if self.names.there(id, ns) > 1 {
                crowded.push((id, ns));
            } else {
                self.names.set_there(id, ns, 0, self.revision);
                self.drop_row(def);
            }
        }
        if !crowded.is_empty() {
            let waiting = waiting.into_iter().map(|w| {
                let (list, at) = w.slot;
                let text = parsed[list].as_ref().map_or("", |p| cut(&p.text, w.span));
                let there = There { file: files[list], start: w.span.start, text: Text::new(text), from: From::Item(list, at) };
                ((w.name_id, w.ns), there)
            });
            let waiting = waiting.collect();
            self.number(crowded, waiting, files, &mut lists);
        }
        let n = u64::try_from(files.len()).unwrap_or(u64::MAX);
        let mut same = 0;
        for ((&file, parsed), list) in files.iter().zip(parsed).zip(lists) {
            same += u64::from(!self.set_items(file, list));
            self.set_parsed(file, parsed);
        }
        let done = self.done.get_mut().unwrap_or_else(PoisonError::into_inner);
        let s = done.stats.kind(QueryKind::Items);
        s.executed += n;
        s.cut_off += same;
        s.timed += n;
        s.timed_nanos = s.timed_nanos.saturating_add(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }

    /// Updates the rows of a file's items up to the first that isn't the one that was in its place before, which after
    /// an edit in a body are all. The items from there on go to `placed`, and the definitions that were there
    /// before to `left`, their rows vacant. Returns the file's list, with [`NOBODY`] for each item placed.
    fn keep_in_step(&mut self, i: usize, id: FileId, parsed: Option<&Parsed>, placed: &mut Vec<Item>, left: &mut Vec<DefId>) -> Vec<DefId> {
        let old = self.files[id.0 as usize].items.defs.clone();
        let mut list = Vec::with_capacity(old.len());
        let mut in_step = 0;
        if let Some(Parsed { tree: Some(tree), text }) = parsed {
            for item in tree.items() {
                let ns = match tree.kind(item) {
                    Kind::Fn => Namespace::Value,
                    Kind::Struct => Namespace::Type,
                    _ => continue,
                };
                let (name, span) = (item_name(tree, item, text), tree.span(item));
                let same = old.get(in_step).copied().filter(|d| {
                    let e = &self.defs[d.0 as usize];
                    in_step == list.len() && e.ns == ns && *e.name == *name
                });
                if let Some(def) = same {
                    self.set_row(def, id, span.start, cut(text, span));
                    in_step += 1;
                } else {
                    placed.push(Item { slot: (i, list.len()), ns, name_id: self.names.add(name), span });
                }
                list.push(same.unwrap_or(NOBODY));
            }
        }
        for &def in &old[in_step..] {
            self.defs[def.0 as usize].vacant = true;
            left.push(def);
        }
        list
    }

    /// Numbers the definitions of each of these names again, by path and then by order: those that are there and those
    /// `waiting`. Only a program that defines a name twice, or did, gets here. A row that gets another number's
    /// text has changed, and a file that wasn't edited can have another list.
    fn number(
        &mut self,
        mut names: Vec<(u32, Namespace)>,
        mut waiting: Vec<((u32, Namespace), There)>,
        files: &[FileId],
        lists: &mut [Vec<DefId>],
    ) {
        names.sort_unstable();
        names.dedup();
        waiting.sort_by_key(|w| w.0);
        let mut waiting = waiting.into_iter().peekable();
        // What each definition that was in a list is now, and which files have one.
        let mut now: HashMap<DefId, DefId> = HashMap::new();
        let mut touched: HashSet<FileId> = HashSet::new();
        let mut slots = Vec::new();
        for name @ (id, ns) in names {
            let before = self.names.there(id, ns);
            let rows = (0..before).filter_map(|nth| self.names.def(id, ns, nth));
            let rows = rows.map(|d| (d, &self.defs[d.0 as usize])).filter(|(_, e)| !e.vacant);
            let mut all: Vec<There> =
                rows.filter_map(|(d, e)| Some(There { file: e.file, start: e.start, text: e.text.clone()?, from: From::Row(d) })).collect();
            all.extend(std::iter::from_fn(|| waiting.next_if(|w| w.0 == name)).map(|w| w.1));
            all.sort_by_key(|t| (&self.files[t.file.0 as usize].path, t.start));
            let mut nth = 0;
            for There { file, start, text, from } in all {
                let def = self.names.def(id, ns, nth).unwrap_or_else(|| self.add_def(id, ns, nth));
                self.set_row(def, file, start, &text);
                match from {
                    From::Row(d) if d != def => {
                        now.insert(d, def);
                        touched.insert(file);
                    }
                    From::Row(_) => {}
                    From::Item(list, at) => slots.push((list, at, def)),
                }
                nth += 1;
            }
            for nth in nth..before {
                if let Some(def) = self.names.def(id, ns, nth) {
                    self.drop_row(def);
                }
            }
            self.names.set_there(id, ns, nth, self.revision);
        }
        let renumber = |list: &mut Vec<DefId>| list.iter_mut().for_each(|d| *d = now.get(d).copied().unwrap_or(*d));
        for (file, list) in files.iter().zip(lists.iter_mut()) {
            if touched.remove(file) {
                renumber(list);
            }
        }
        for file in touched {
            let mut list = self.files[file.0 as usize].items.defs.to_vec();
            renumber(&mut list);
            self.set_items(file, list);
        }
        for (list, at, def) in slots {
            lists[list][at] = def;
        }
    }

    /// A new row, for the next `nth` of a name.
    fn add_def(&mut self, name_id: u32, ns: Namespace, nth: u32) -> DefId {
        let def = DefId(u32::try_from(self.defs.len()).ok().filter(|&d| d != NOBODY.0).expect("fewer than 2^32 definitions"));
        let name = self.names.made(name_id, ns, def);
        self.defs.push(DefEntry {
            ns,
            name,
            name_id,
            nth,
            text: None,
            changed_at: self.revision,
            file: FileId(0),
            start: 0,
            vacant: false,
        });
        def
    }

    /// Says where a definition is and what its text is.
    fn set_row(&mut self, def: DefId, file: FileId, start: u32, text: &str) {
        let e = &mut self.defs[def.0 as usize];
        (e.file, e.start, e.vacant) = (file, start, false);
        if e.text.as_deref() != Some(text) {
            e.text = Some(Text::new(text));
            e.changed_at = self.revision;
        }
    }

    /// A definition is gone. Whatever read it runs again: a query without a memo is one that changed.
    fn drop_row(&mut self, def: DefId) {
        let e = &mut self.defs[def.0 as usize];
        (e.text, e.changed_at, e.vacant) = (None, self.revision, false);
        self.memos.forget(def);
    }

    /// Sets a file's list. Whether it is another than before.
    fn set_items(&mut self, id: FileId, list: Vec<DefId>) -> bool {
        let file = &mut self.files[id.0 as usize];
        let changed = *file.items.defs != *list;
        if changed {
            file.items = Items::new(list);
            file.items_at = self.revision;
        }
        changed
    }

    fn set_parsed(&mut self, id: FileId, parsed: Option<Parsed>) {
        let file = &mut self.files[id.0 as usize];
        if file.parsed.is_some() != parsed.is_some() {
            self.present_at = self.revision;
            if parsed.is_some() {
                self.present.push(id);
            } else {
                self.present.retain(|&f| f != id);
                self.memos.forget(id);
            }
        }
        file.parsed = parsed;
        file.parsed_at = self.revision;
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
        DefKey { folder: FOLDER, ns: e.ns, name: &e.name, nth: e.nth }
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
        self.names.def(name, ns, 0).filter(|_| self.names.there(name, ns) > 0)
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
                // Their keys follow from how many there are.
                let [values, types] = [Namespace::Value, Namespace::Type].map(|ns| u64::from(self.names.there(dep.index, ns)));
                StableHasher::new("name").write_str(self.names.name(dep.index)).write_u64(values).write_u64(types).finish()
            },
        )
    }

    pub(super) fn key_name(&self, dep: Dep) -> KeyName<'_> {
        fn name<K: Key>(db: &Db, index: u32) -> KeyName<'_> {
            match K::OF {
                Of::File => KeyName::File(&db.files[index as usize].path),
                Of::Def => KeyName::Def(db.def_key(DefId(index))),
                Of::Call => KeyName::Call(db.calls.name(CallId(index))),
            }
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
            KeyName::Call(name) => self.calls.find(name).map(|c| c.0),
            KeyName::Def(k) if k.folder == FOLDER => self.names.def(self.names.find(k.name)?, k.ns, k.nth).map(|d| d.0),
            KeyName::Def(_) => None,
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

fn cut(text: &str, span: Span) -> &str {
    text.get(span.start as usize..span.end as usize).unwrap_or_default()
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
        self.show_with(def, d, |u| self.near(u))
    }

    /// The name that an unknown one is close to: a defined one, or the closest variable.
    fn near(self, u: &Unknown) -> Option<String> {
        nearer(u, self.near_defined(u.ns, &u.name).as_deref())
    }

    /// Of the names that are defined now, the one that `name` is close to: a search of every one of them.
    pub(crate) fn near_defined(self, ns: Namespace, name: &str) -> Option<String> {
        let defs = self.files().iter().flat_map(|&f| self.items(f).defs.iter()).map(|&d| self.def_key(d));
        let globals = defs.filter(|k| k.ns == ns).map(|k| k.name).chain(builtin_names(ns));
        closest(name, globals).map(Into::into)
    }

    /// [`View::show`] with the name that an unknown one is close to from `near`, for a caller that remembers it.
    pub(crate) fn show_with(self, def: DefId, d: &Diagnostic, near: impl FnOnce(&Unknown) -> Option<String>) -> Option<Shown> {
        let place = |at, message| self.place_span(def, at).map(|(file, span)| Note { file, span, message });
        let mut message = d.message.clone();
        if let Some(near) = d.unknown.as_ref().and_then(near) {
            message.push_str(&format!(": did you mean `{near}`?"));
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
        self.check_while(&|| true);
        self.count()
    }

    /// [`View::check`] for as long as `go_on` says so, which is asked before each definition. Whether it checked them all.
    /// What it did is kept, so the next call goes on from there.
    pub(crate) fn check_while(self, go_on: &(dyn Fn() -> bool + Sync)) -> bool {
        self.each_while(go_on, |cx, def| {
            // A cycle is each definition's own to report.
            let _ = cx.get::<BorrowCheck>(def);
        })
    }

    /// Lowers every function of every file that has no error, on [`Db::set_threads`] threads. Returns how many
    /// definitions there are.
    pub fn lower(self) -> usize {
        self.lower_while(&|| true);
        self.count()
    }

    /// [`View::lower`], as [`View::check_while`] is [`View::check`].
    pub(crate) fn lower_while(self, go_on: &(dyn Fn() -> bool + Sync)) -> bool {
        self.each_while(go_on, |cx, def| {
            let _ = cx.get::<Mir>(def);
        })
    }

    fn count(self) -> usize {
        self.files().iter().map(|&f| self.items(f).defs.len()).sum()
    }

    fn each_while(self, go_on: &(dyn Fn() -> bool + Sync), work: impl Fn(&mut Cx<'db>, DefId) + Sync) -> bool {
        let defs: Vec<DefId> = self.files().iter().flat_map(|&f| self.items(f).defs.iter().copied()).collect();
        let stopped = AtomicBool::new(false);
        self.each(&defs, |cx, def| {
            if stopped.load(Ordering::Relaxed) {
            } else if go_on() {
                work(cx, def);
            } else {
                stopped.store(true, Ordering::Relaxed);
            }
        });
        !stopped.into_inner()
    }

    /// The definitions of a file whose text meets `at`, or touches it.
    pub(crate) fn defs_at(self, file: FileId, at: Span) -> impl Iterator<Item = DefId> {
        self.items(file).defs.iter().copied().filter(move |def| {
            let row = &self.0.defs[def.0 as usize];
            let length = row.text.as_ref().map_or(0, |t| u32::try_from(t.len()).unwrap_or(u32::MAX));
            row.start <= at.end && row.start.saturating_add(length) >= at.start
        })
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
    /// the definition's key (its folder, namespace, name and `nth`) and the fingerprint of everything the
    /// query read, in order. No index or pointer goes in, so two databases with the same definitions
    /// give the same names, whichever files they are in. An error when the compiler can't tell which build it is.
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
