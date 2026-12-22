//! The engine: memos, dependencies, early cutoff, and queries shared between threads. See docs/query.md.
//!
//! Each query's result is kept in a memo with the dependencies it read, the revision it was last
//! checked in and the revision it last changed in. After an edit a memo is checked again by asking
//! whether any dependency changed since, in the order they were read; a query runs again only if one
//! did, and a result equal to the old one keeps the old change revision, so what read it runs no more
//! (early cutoff). Results are compared as values: a hash is made only to name one outside this process.
//!
//! A thread that brings a query up to date claims it first; another that needs it waits. So a query
//! runs at most once a revision. A thread waits for one query at a time, so the queries waiting for each
//! other form chains, and one that closes on itself is a cycle, on one thread or several. Every query
//! in it then gets the cycle as its result, whichever was asked for first ([`Cycle`]).

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use super::codegen::{BackEnd, Codegen};
use super::comptime::Comptime;
use super::db::{Db, DefId, Dep, FileId, Items, KeyName, Namespace, QueryKind, Revision, View, lock};
use super::hash::{ContentHash, StableHasher};
use super::mir::Mir;
#[cfg(test)]
use super::probe::{FileNames, Uses};
use super::queries::{BorrowCheck, DefForm, DefParse, Resolve, Signature, TypeCheck};
use super::stats::Stats;
use super::store::{self, Codec};
use super::text::Text;

/// A result a query can return.
pub(super) trait Value: Send + Sync {
    /// Whether a reader can't tell this result from the one before, by comparing them, not their hashes.
    fn same(&self, old: &Self) -> bool;

    /// A stable hash of everything a reader can see: equal exactly when [`Value::same`] says so. Asked
    /// for only to name a result outside this process.
    fn fingerprint(&self, db: &Db) -> ContentHash;
}

/// What a key is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Of {
    File,
    Def,
    Call,
}

/// A key: a dense index of a file, a definition or a call. New keys are made only with `&mut Db`, never while
/// queries run.
pub(super) trait Key: Copy {
    const OF: Of;
    fn index(self) -> u32;
    fn at(index: u32) -> Self;
}

impl Key for FileId {
    const OF: Of = Of::File;

    fn index(self) -> u32 {
        self.0
    }

    fn at(index: u32) -> Self {
        FileId(index)
    }
}

impl Key for DefId {
    const OF: Of = Of::Def;

    fn index(self) -> u32 {
        self.0
    }

    fn at(index: u32) -> Self {
        DefId(index)
    }
}

/// One kind of query: a pure function of its key and of what it reads through [`Cx`].
pub(super) trait Query: HasTable {
    type Key: Key;
    const KIND: QueryKind;
    /// How its results are written to a store, if they are worth storing.
    const STORED: Option<Codec<Self::Value>> = None;

    /// An error only when something it reads returned one: `?` passes a cycle on, and a query that
    /// reports it instead matches on the error.
    fn execute(cx: &mut Cx<'_>, key: Self::Key) -> Result<Self::Value, Cycle>;
}

/// Where a kind's memos are.
pub(super) trait HasTable: Sized + 'static {
    type Value: Value + 'static;
    fn table(memos: &Memos) -> &Table<Self::Value>;
    fn table_mut(memos: &mut Memos) -> &mut Table<Self::Value>;
}

/// Runs an expression with `$Q` as the query of a kind; inputs, which have no query, are the caller's.
macro_rules! with_query {
    ($kind:expr, $Q:ident => $e:expr; $($input:pat => $i:expr),* $(,)?) => {
        match $kind {
            $($input => $i,)*
            QueryKind::DefParse => { type $Q = DefParse; $e }
            QueryKind::DefForm => { type $Q = DefForm; $e }
            QueryKind::Signature => { type $Q = Signature; $e }
            QueryKind::Resolve => { type $Q = Resolve; $e }
            QueryKind::TypeCheck => { type $Q = TypeCheck; $e }
            QueryKind::BorrowCheck => { type $Q = BorrowCheck; $e }
            QueryKind::Mir => { type $Q = Mir; $e }
            QueryKind::Codegen => { type $Q = Codegen; $e }
            QueryKind::Comptime => { type $Q = Comptime; $e }
            #[cfg(test)]
            QueryKind::Names => { type $Q = FileNames; $e }
            #[cfg(test)]
            QueryKind::Uses => { type $Q = Uses; $e }
        }
    };
}
pub(super) use with_query;

macro_rules! memos {
    ($($(#[$attr:meta])* $field:ident: $Q:ident -> $V:ty,)*) => {
        /// Every kind's memos.
        #[derive(Default)]
        pub(super) struct Memos {
            $($(#[$attr])* $field: Table<$V>,)*
        }

        $($(#[$attr])*
        impl HasTable for $Q {
            type Value = $V;

            fn table(memos: &Memos) -> &Table<$V> {
                &memos.$field
            }

            fn table_mut(memos: &mut Memos) -> &mut Table<$V> {
                &mut memos.$field
            }
        })*
    };
}

memos! {
    def_parse: DefParse -> super::queries::DefSyntax,
    def_form: DefForm -> super::queries::Form,
    signature: Signature -> crate::check::Sig,
    resolve: Resolve -> crate::check::Resolved,
    type_check: TypeCheck -> crate::check::Checked,
    borrow_check: BorrowCheck -> crate::check::Checked,
    mir: Mir -> crate::lower::Lowered,
    codegen: Codegen -> super::codegen::Generated,
    comptime: Comptime -> super::comptime::Computed,
    #[cfg(test)]
    names: FileNames -> super::probe::NameList,
    #[cfg(test)]
    uses: Uses -> super::queries::Stage,
}

impl Memos {
    /// The memo of a query that is up to date.
    pub(super) fn current<Q: Query>(&self, index: u32) -> &Memo<Q::Value> {
        Q::table(self).slots[index as usize].current()
    }

    /// Makes room for so many keys.
    pub(super) fn grow<K: Key>(&mut self, n: usize) {
        for &kind in QueryKind::ALL {
            with_query!(kind, Q => {
                if <Q as Query>::Key::OF == K::OF {
                    Q::table_mut(self).slots.resize_with(n, Slot::default);
                }
            };
                QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => {},
            );
        }
    }

    /// Drops every memo of a key that is gone.
    pub(super) fn forget<K: Key>(&mut self, key: K) {
        for &kind in QueryKind::ALL {
            with_query!(kind, Q => {
                if <Q as Query>::Key::OF == K::OF
                    && let Some(slot) = Q::table_mut(self).slots.get_mut(key.index() as usize)
                {
                    *slot = Slot::default();
                }
            };
                QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => {},
            );
        }
    }

    pub(super) fn settle(&mut self, dep: Dep) {
        with_query!(dep.kind, Q => {
            let slot = &mut Q::table_mut(self).slots[dep.index as usize];
            if let Some(new) = slot.new.take() {
                slot.memo = Some(new);
            }
        };
            QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => {},
        );
    }

    fn state(&self, dep: Dep) -> &State {
        with_query!(dep.kind, Q => &Q::table(self).slots[dep.index as usize].state;
            QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => unreachable!("nothing waits for an input"),
        )
    }

    /// Whether someone waits for a query.
    #[cfg(test)]
    pub(super) fn is_waited<Q: Query>(&self, key: Q::Key) -> bool {
        Q::table(self).slots[key.index() as usize].state.0.load(Ordering::Acquire) & WAITED != 0
    }

    /// How many memos a key has.
    #[cfg(test)]
    pub(super) fn count<K: Key>(&self, key: K) -> usize {
        let has = |&&kind: &&QueryKind| {
            with_query!(kind, Q => <Q as Query>::Key::OF == K::OF && {
                let slot = &Q::table(self).slots[key.index() as usize];
                slot.memo.is_some() || slot.new.get().is_some()
            };
                QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => false,
            )
        };
        QueryKind::ALL.iter().filter(has).count()
    }
}

/// What a query read, in order. Most read one or two things: those need no allocation, and checking them
/// after an edit no load from elsewhere.
pub(super) enum Deps {
    One([Dep; 1]),
    Two([Dep; 2]),
    More(Box<[Dep]>),
}

impl From<&[Dep]> for Deps {
    fn from(deps: &[Dep]) -> Self {
        match *deps {
            [a] => Deps::One([a]),
            [a, b] => Deps::Two([a, b]),
            _ => Deps::More(deps.into()),
        }
    }
}

impl Deref for Deps {
    type Target = [Dep];

    fn deref(&self) -> &[Dep] {
        match self {
            Deps::One(d) => d,
            Deps::Two(d) => d,
            Deps::More(d) => d,
        }
    }
}

/// A result, what was read to make it, and when.
pub(super) struct Memo<V> {
    pub(super) value: Result<V, Cycle>,
    pub(super) deps: Deps,
    /// The last revision in which its value changed.
    changed_at: Revision,
}

impl<V: Value> Memo<V> {
    pub(super) fn fingerprint(&self, db: &Db) -> ContentHash {
        match &self.value {
            Ok(v) => v.fingerprint(db),
            Err(c) => c.fingerprint(db),
        }
    }
}

/// One query's memo. While queries run it is written once a revision at most, by the thread that has the
/// claim, and read without a lock: a reader looks at the memo only after `state` says it is up to date.
struct Slot<V> {
    state: State,
    /// The memo as of the revision before; only a sync writes it.
    memo: Option<Memo<V>>,
    /// This revision's, if the query ran in it.
    new: OnceLock<Memo<V>>,
}

impl<V> Default for Slot<V> {
    fn default() -> Self {
        Slot { state: State::default(), memo: None, new: OnceLock::new() }
    }
}

impl<V> Slot<V> {
    fn current(&self) -> &Memo<V> {
        self.new.get().or(self.memo.as_ref()).expect("a query that is up to date has a memo")
    }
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

/// Either the last revision in which a memo was known to be up to date, or the worker that is bringing it up
/// to date now, with a bit that says someone waits for it.
#[derive(Default)]
struct State(AtomicU64);

const CLAIMED: u64 = 1 << 63;
const WAITED: u64 = 1 << 62;

impl State {
    /// The revision, unless it is claimed.
    fn checked_at(&self) -> Option<Revision> {
        let s = self.0.load(Ordering::Acquire);
        (s & CLAIMED == 0).then_some(Revision(s))
    }

    /// Claims it for a worker, if it is still as it was seen. So nobody claims a query that was finished in
    /// between.
    fn claim(&self, seen: Revision, worker: u64) -> bool {
        self.0.compare_exchange(seen.0, CLAIMED | worker, Ordering::Acquire, Ordering::Relaxed).is_ok()
    }

    /// Ends the claim; whether someone waits.
    fn release(&self, checked_at: Revision) -> bool {
        self.0.swap(checked_at.0, Ordering::Release) & WAITED != 0
    }

    fn owner(&self) -> Option<u64> {
        let s = self.0.load(Ordering::Acquire);
        (s & CLAIMED != 0).then_some(s & !(CLAIMED | WAITED))
    }

    /// Asks whoever has the claim to wake the waiters; whether anyone has it.
    fn wait_for(&self) -> bool {
        let waited = |s| (s & CLAIMED != 0).then_some(s | WAITED);
        self.0.try_update(Ordering::AcqRel, Ordering::Acquire, waited).is_ok()
    }
}

/// The threads that wait for another's query. Only a thread that found a query claimed takes the lock, and
/// one that finished a query someone waits for.
#[derive(Default)]
pub(super) struct Waits {
    list: Mutex<Vec<Waiter>>,
    wake: Condvar,
}

struct Waiter {
    worker: u64,
    on: Dep,
    /// The queries it is in the middle of, innermost last: they all wait too.
    stack: Vec<Dep>,
}

impl Waits {
    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        lock(&self.list).len()
    }
}

/// Queries that each read the next, the last of them the first. None can have a result, so each one's
/// result is this error, and a query that reads one of them from outside gets it as a value.
///
/// The same whichever of them was asked for first and on however many threads: a query reads one thing at
/// a time, and stops for good at the first read that leads back to it. So who waits for whom at the
/// end, and with it every cycle, follows from the queries alone. It starts at the least of them by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cycle(Arc<[Dep]>);

impl Cycle {
    fn new(db: &Db, mut queries: Vec<Dep>) -> Self {
        let least = (0..queries.len()).min_by_key(|&i| (db.key_name(queries[i]), queries[i].kind.name()));
        queries.rotate_left(least.unwrap_or(0));
        Cycle(queries.into())
    }

    fn contains(&self, query: Dep) -> bool {
        self.0.contains(&query)
    }

    /// Its queries, each reading the next.
    pub fn queries<'db>(&self, view: View<'db>) -> Vec<(QueryKind, KeyName<'db>)> {
        self.0.iter().map(|&d| (d.kind, view.0.key_name(d))).collect()
    }

    pub(super) fn fingerprint(&self, db: &Db) -> ContentHash {
        let mut h = StableHasher::new("cycle");
        for &d in self.0.iter() {
            store::write_dep(&mut h, db, d);
        }
        h.finish()
    }
}

/// A query being brought up to date.
struct Frame {
    query: Dep,
    /// The revision its memo was last up to date in.
    since: Revision,
    /// Where its own reads start in [`Cx::reads`].
    reads: usize,
    /// The cycle it turned out to be part of: from then on it reads nothing more.
    cycle: Option<Cycle>,
}

/// What came of checking a memo or looking a result up.
enum Checked<T> {
    Good(T),
    Bad,
    /// The query is part of a cycle, which it found at the last of these reads.
    Stuck(Cycle, Deps),
}

/// One thread's queries: what they are in the middle of and what they read. Everything a query learns goes
/// through one, which records it.
pub(super) struct Cx<'db> {
    db: &'db Db,
    worker: u64,
    stack: Vec<Frame>,
    /// What the runs in the stack have read so far, one after the other: only the innermost reads.
    reads: Vec<Dep>,
    stats: Stats,
    ran: Vec<Dep>,
    /// Made when the first code is.
    back_end: Option<Box<BackEnd>>,
}

impl<'db> Cx<'db> {
    pub(super) fn new(db: &'db Db) -> Self {
        let worker = db.next_worker.fetch_add(1, Ordering::Relaxed);
        Cx { db, worker, stack: Vec::new(), reads: Vec::new(), stats: Stats::default(), ran: Vec::new(), back_end: None }
    }

    /// How many memos it has made.
    pub(super) fn runs(&self) -> usize {
        self.ran.len()
    }

    // What a query can read.

    /// Another query's result, or the cycle that query is part of. When the query asking is part of it
    /// too, its own result will be the cycle whatever it returns.
    pub(super) fn get<Q: Query>(&mut self, key: Q::Key) -> Result<&'db Q::Value, Cycle> {
        if let Some(cycle) = self.stuck() {
            return Err(cycle);
        }
        let memo = self.fresh::<Q>(key);
        if !self.stack.is_empty() {
            self.reads.push(Dep { kind: Q::KIND, index: key.index() });
        }
        memo?.value.as_ref().map_err(Clone::clone)
    }

    /// The files that are there, by path.
    #[cfg_attr(not(test), expect(dead_code, reason = "for what lists the workspace, such as documentation"))]
    pub(super) fn files(&mut self) -> &'db [FileId] {
        self.read(QueryKind::Files, 0);
        self.db.present()
    }

    /// A file's definitions; none when it is gone.
    #[cfg_attr(not(test), expect(dead_code, reason = "for what lists a file, such as an outline"))]
    pub(super) fn items(&mut self, file: FileId) -> &'db Items {
        self.read(QueryKind::Items, file.0);
        self.db.file_items(file)
    }

    /// A definition's text: an edit elsewhere in the file leaves it unchanged. `None` when it is gone.
    pub(super) fn def_source(&mut self, def: DefId) -> Option<&'db Text> {
        self.read(QueryKind::DefEntry, def.0);
        self.db.def_text(def)
    }

    /// The definition a name means: the first by path and then by order. An edit that leaves the definitions of
    /// this name as they are changes no answer, found or not.
    pub(super) fn defined(&mut self, ns: Namespace, name: &str) -> Option<DefId> {
        let id = self.db.names.id(name);
        self.read(QueryKind::Name, id);
        self.db.defined(ns, id)
    }

    /// The same for a definition's own name.
    pub(super) fn first_named_as(&mut self, def: DefId) -> Option<DefId> {
        let (ns, id) = self.db.def_name_id(def);
        self.read(QueryKind::Name, id);
        self.db.defined(ns, id)
    }

    /// A definition's name. No dependency: a [`DefId`] has one for ever.
    pub(super) fn def_name(&self, def: DefId) -> &'db str {
        self.db.def_name(def)
    }

    /// The database, for what is the same in every revision: the names of keys.
    pub(super) fn db(&self) -> &'db Db {
        self.db
    }

    /// This thread's back end, for its buffers. What it made before changes nothing in what it makes next.
    pub(super) fn back_end(&mut self) -> Result<&mut BackEnd, crate::codegen::quick::Error> {
        let back_end = match self.back_end.take() {
            Some(there) => there,
            None => Box::new(BackEnd::new()?),
        };
        Ok(self.back_end.insert(back_end))
    }

    fn read(&mut self, kind: QueryKind, index: u32) {
        if self.stack.last().is_some_and(|f| f.cycle.is_none()) {
            self.reads.push(Dep { kind, index });
        }
    }

    /// The cycle that the query running is part of.
    fn stuck(&self) -> Option<Cycle> {
        self.stack.last().and_then(|f| f.cycle.clone())
    }

    // The engine.

    /// Brings a query's memo up to date, by checking it, looking it up in the store or running it, or
    /// waits for the thread that does. An error is a cycle through the query that asked.
    fn fresh<Q: Query>(&mut self, key: Q::Key) -> Result<&'db Memo<Q::Value>, Cycle> {
        let query = Dep { kind: Q::KIND, index: key.index() };
        let now = self.db.revision;
        let slot = &Q::table(&self.db.memos).slots[key.index() as usize];
        let since = loop {
            match slot.state.checked_at() {
                Some(at) if at == now => {
                    self.stats.kind(Q::KIND).hits += 1;
                    return Ok(self.done(slot));
                }
                Some(at) if slot.state.claim(at, self.worker) => break at,
                Some(_) => {}
                None => self.wait(query, &slot.state)?,
            }
        };
        self.stack.push(Frame { query, since, reads: self.reads.len(), cycle: None });
        if let Some(memo) = self.update::<Q>(key, slot.memo.as_ref(), since) {
            let first = slot.new.set(memo).is_ok();
            assert!(first, "{} ran twice in one revision", Q::KIND.name());
            self.ran.push(query);
        }
        self.stack.pop();
        self.release(&slot.state, now);
        Ok(self.done(slot))
    }

    /// The memo of a query that is up to date. If it is a cycle, the queries in the stack that it names are
    /// told: another thread found it, or this one runs them again after a panic.
    fn done<V>(&mut self, slot: &'db Slot<V>) -> &'db Memo<V> {
        let memo = slot.current();
        if let Err(cycle) = &memo.value {
            self.join(cycle);
        }
        memo
    }

    /// The reads of the query running, in order.
    fn take_reads(&mut self) -> Deps {
        let start = self.stack.last().map_or(0, |f| f.reads);
        let reads = self.reads[start..].into();
        self.reads.truncate(start);
        reads
    }

    /// The query's new memo; `None` when the one it has is still right.
    fn update<Q: Query>(&mut self, key: Q::Key, old: Option<&'db Memo<Q::Value>>, since: Revision) -> Option<Memo<Q::Value>> {
        if let Some(old) = old {
            match self.check(&old.deps, since) {
                Checked::Good(()) => {
                    self.stats.kind(Q::KIND).verified += 1;
                    return None;
                }
                Checked::Stuck(cycle, deps) => {
                    self.stats.kind(Q::KIND).verified += 1;
                    return Some(self.memo(Err(cycle), deps, Some(old)).0);
                }
                Checked::Bad => {}
            }
        }
        let mut missed = None;
        if let Some(codec) = Q::STORED
            && let Some(store) = &self.db.store
            // A compiler that can't tell which build it is shares nothing.
            && let Ok(build) = self.db.build.get()
        {
            let start = store::first_name(self.db, build, Dep { kind: Q::KIND, index: key.index() });
            let mut miss = Miss { name: start, reads: 0 };
            match self.look_up(&**store, codec, &mut miss) {
                Checked::Good(value) => {
                    self.stats.kind(Q::KIND).loaded += 1;
                    let deps = self.take_reads();
                    return Some(self.memo(Ok(value), deps, old).0);
                }
                Checked::Stuck(cycle, deps) => {
                    self.stats.kind(Q::KIND).verified += 1;
                    return Some(self.memo(Err(cycle), deps, old).0);
                }
                Checked::Bad => missed = Some((store, codec, miss)),
            }
            self.take_reads();
        }

        let count = self.stats.kind(Q::KIND).executed;
        let start = (self.db.sample_every != 0 && count.is_multiple_of(self.db.sample_every)).then(Instant::now);
        let value = Q::execute(self, key);
        let nanos = start.map(|s| u64::try_from(s.elapsed().as_nanos()).unwrap_or(u64::MAX));
        let value = self.stuck().map_or(value, Err);
        let deps = self.take_reads();
        if let Some((store, codec, miss)) = missed
            && let Ok(value) = &value
        {
            let suffix = deps.get(miss.reads..).expect("a query reads the same things while they answer the same");
            store.put(miss.name, &store::seal(self.db, miss.name, Q::KIND, suffix, codec, value));
        }
        let (memo, cut_off) = self.memo(value, deps, old);
        let s = self.stats.kind(Q::KIND);
        s.executed += 1;
        s.cut_off += u64::from(cut_off);
        if let Some(n) = nanos {
            s.timed += 1;
            s.timed_nanos = s.timed_nanos.saturating_add(n);
        }
        Some(memo)
    }

    /// A memo made now, and whether its value is the old one's: then it changed when the old one did.
    fn memo<V: Value>(&self, value: Result<V, Cycle>, deps: Deps, old: Option<&Memo<V>>) -> (Memo<V>, bool) {
        let unchanged = old.filter(|old| match (&value, &old.value) {
            (Ok(new), Ok(old)) => new.same(old),
            (Err(new), Err(old)) => new == old,
            _ => false,
        });
        let changed_at = unchanged.map_or(self.db.revision, |old| old.changed_at);
        (Memo { value, deps, changed_at }, unchanged.is_some())
    }

    /// Whether none of what a memo read has changed after `since`. In the order it was read, and no further
    /// than the first change: what the query read next depended on the answer, and might not even exist.
    fn check(&mut self, deps: &[Dep], since: Revision) -> Checked<()> {
        for (i, &dep) in deps.iter().enumerate() {
            let changed_at = self.up_to_date(dep);
            if let Some(cycle) = self.stuck() {
                return Checked::Stuck(cycle, deps[..=i].into());
            }
            if changed_at > since {
                return Checked::Bad;
            }
        }
        Checked::Good(())
    }

    /// Brings what `dep` names up to date; the revision it last changed in.
    fn up_to_date(&mut self, dep: Dep) -> Revision {
        if let Some(at) = self.db.input_changed_at(dep) {
            return at;
        }
        with_query!(dep.kind, Q => self.fresh::<Q>(Key::at(dep.index)).map_or(self.db.revision, |m| m.changed_at);
            QueryKind::Files | QueryKind::ParseFile | QueryKind::Items | QueryKind::DefEntry | QueryKind::Name => self.db.revision,
        )
    }

    /// Finds a query's result without running it: brings what the stored one read up to date, in order,
    /// for as long as each says what it said then. Where one says something else, the name of the reads so
    /// far leads to what was stored for that answer. `miss` is left where nothing was found.
    fn look_up<V>(&mut self, store: &dyn store::Store, codec: Codec<V>, miss: &mut Miss) -> Checked<V> {
        let Some(&Frame { query, .. }) = self.stack.last() else { return Checked::Bad };
        let mut reads = 0usize;
        'entry: loop {
            let Some(entry) = store.get(miss.name) else { return Checked::Bad };
            let Some(entry) = store::open(miss.name, query.kind, &entry) else { return Checked::Bad };
            let mut name = miss.name;
            for (dep, then) in entry.reads(self.db) {
                let Some(dep) = dep else { return Checked::Bad };
                self.up_to_date(dep);
                self.reads.push(dep);
                if let Some(cycle) = self.stuck() {
                    return Checked::Stuck(cycle, self.take_reads());
                }
                reads = reads.saturating_add(1);
                let now = self.db.fingerprint(dep);
                name = store::next_name(self.db, name, dep, now);
                if now != then {
                    *miss = Miss { name, reads };
                    continue 'entry;
                }
            }
            return (codec.read)(self.db, entry.value).map_or(Checked::Bad, Checked::Good);
        }
    }

    // Sharing between threads.

    fn release(&self, state: &State, checked_at: Revision) {
        if state.release(checked_at) {
            // A waiter that saw the claim taken holds the lock until it sleeps, so it can't miss this.
            drop(lock(&self.db.waits.list));
            self.db.waits.wake.notify_all();
        }
    }

    /// Waits until the thread that claimed `on` is done with it, unless that thread waits for this one:
    /// then the queries between are a cycle. This thread's are told at once and end with it as their result.
    /// That wakes the next thread, which finds its own queries named in it ([`Cx::done`]), and so on round.
    fn wait(&mut self, on: Dep, state: &State) -> Result<(), Cycle> {
        let waits = &self.db.waits;
        let mut list = lock(&waits.list);
        if !state.wait_for() {
            return Ok(());
        }
        let stack: Vec<Dep> = self.stack.iter().map(|f| f.query).collect();
        if let Some(queries) = self.find_cycle(&list, &stack, on) {
            let cycle = Cycle::new(self.db, queries);
            self.join(&cycle);
            return Err(cycle);
        }
        list.push(Waiter { worker: self.worker, on, stack });
        // Said again each time: after a panic another waiter may have claimed it, and doesn't know of this one.
        while state.wait_for() {
            list = waits.wake.wait(list).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        list.retain(|w| w.worker != self.worker);
        Ok(())
    }

    /// Follows who waits for whom from `on`. The queries on the way, if it leads back to this thread.
    fn find_cycle(&self, list: &[Waiter], stack: &[Dep], on: Dep) -> Option<Vec<Dep>> {
        let mut queries = Vec::new();
        let mut next = on;
        loop {
            let owner = self.db.memos.state(next).owner()?;
            let waiter = list.iter().find(|w| w.worker == owner);
            let theirs = if owner == self.worker { stack } else { &waiter?.stack };
            let from = theirs.iter().position(|&q| q == next)?;
            queries.extend(&theirs[from..]);
            if owner == self.worker {
                return Some(queries);
            }
            next = waiter?.on;
        }
    }

    /// Tells this thread's queries in the cycle.
    fn join(&mut self, cycle: &Cycle) {
        for frame in self.stack.iter_mut().filter(|f| cycle.contains(f.query)) {
            frame.cycle = Some(cycle.clone());
        }
    }
}

/// Where a lookup found nothing: the name of the query's first reads, and how many those are.
struct Miss {
    name: ContentHash,
    reads: usize,
}

impl Drop for Cx<'_> {
    fn drop(&mut self) {
        // Only a panic leaves queries unfinished. They are as they were before, so whoever waits for one runs it.
        for frame in &self.stack {
            self.release(self.db.memos.state(frame.query), frame.since);
        }
        let mut done = lock(&self.db.done);
        done.stats.add(&self.stats);
        done.ran.append(&mut self.ran);
    }
}
