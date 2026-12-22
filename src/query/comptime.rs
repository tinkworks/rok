//! The query for a call that runs while compiling (docs/comptime.md), and its result: a value, or why there is none.
//!
//! Its key is the whole call: the function, its arguments, the target and the limits. It reads the MIR of each function
//! that is called as it runs, so an edit of any other function leaves its result as it is.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use super::db::{Db, DefId, Note, QueryKind, View};
use super::engine::{Cx, Cycle, Key, Of, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::mir::Mir;
use super::queries::Signature;
use super::store::{Codec, Persist, put_def, take_def};
use crate::check::Sig;
use crate::comptime::{self, Call, Cause, Failure, decode, encode, encode_call, run};
use crate::mir::{Body, Code};
use crate::syntax::NodeId;

/// A call, as an index into one database's table of them. As with a [`DefId`], it is never given to another call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CallId(pub(super) u32);

impl Key for CallId {
    const OF: Of = Of::Call;

    fn index(self) -> u32 {
        self.0
    }

    fn at(index: u32) -> Self {
        CallId(index)
    }
}

/// The calls asked for so far.
#[derive(Default)]
pub(super) struct Calls {
    rows: Vec<(Call, ContentHash)>,
    by_name: HashMap<ContentHash, CallId>,
}

impl Calls {
    pub(super) fn name(&self, id: CallId) -> ContentHash {
        self.rows[id.0 as usize].1
    }

    pub(super) fn find(&self, name: ContentHash) -> Option<CallId> {
        self.by_name.get(&name).copied()
    }
}

impl Db {
    /// The key of a call that [`View::comptime`] answers. Between two views, like an edit: every key is made before queries
    /// run (docs/query.md). The same call has the same key.
    ///
    /// # Panics
    /// If a definition in it isn't this database's.
    pub fn call(&mut self, call: Call) -> CallId {
        let bytes = encode_call(&call, &|def, out| put_def(self, def, out));
        let name = StableHasher::new("call").write_bytes(&bytes).finish();
        if let Some(known) = self.calls.find(name) {
            return known;
        }
        let id = CallId(u32::try_from(self.calls.rows.len()).expect("fewer than 2^32 calls"));
        self.calls.rows.push((call, name));
        self.calls.by_name.insert(name, id);
        self.memos.grow::<CallId>(self.calls.rows.len());
        id
    }
}

/// What a call gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computed(pub Result<comptime::Value, Failure>);

pub(super) struct Comptime;

impl Query for Comptime {
    type Key = CallId;
    const KIND: QueryKind = QueryKind::Comptime;
    const STORED: Option<Codec<Computed>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, id: CallId) -> Result<Computed, Cycle> {
        let db = cx.db();
        compute(cx, &db.calls.rows[id.0 as usize].0)
    }
}

/// Runs a call as a part of the query that asks, which then depends on what the call read. For one that learns of a call
/// only as it runs, such as the expansion of a macro.
pub(super) fn compute(cx: &mut Cx<'_>, call: &Call) -> Result<Computed, Cycle> {
    let reads = Reads { cx: RefCell::new(cx), cycle: Cell::new(None) };
    let ran = run(&reads, call);
    match reads.cycle.into_inner() {
        Some(cycle) => Err(cycle),
        None => Ok(Computed(ran.result)),
    }
}

/// The functions that a run asks for, each of which the query then depends on.
struct Reads<'c, 'db> {
    cx: RefCell<&'c mut Cx<'db>>,
    /// The function's MIR needs what this call gives. It stops the run, and is the query's result.
    cycle: Cell<Option<Cycle>>,
}

impl Code for Reads<'_, '_> {
    fn body(&self, def: DefId) -> Option<&Body> {
        match self.cx.borrow_mut().get::<Mir>(def) {
            Ok(mir) => mir.body(),
            Err(cycle) => {
                self.cycle.set(Some(cycle));
                None
            }
        }
    }
}

impl Value for Computed {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
        match &self.0 {
            Ok(value) => StableHasher::new("value").write_bytes(&encode(value, &|def, out| put_def(db, def, out))).finish(),
            Err(failure) => {
                let Failure { why, at, calls, calls_left_out } = failure;
                let mut bytes = Vec::new();
                if let Cause::Prints(def) | Cause::NoBody(def) = why {
                    put_def(db, *def, &mut bytes);
                }
                let mut h = StableHasher::new("no value");
                h.write_bytes(&bytes).write_str(&failure.message(&|def| db.def_name(def)));
                let calls = calls.iter().map(|c| (c.def, c.node, c.times));
                for (def, node, times) in at.map(|(def, node)| (def, node, 0)).into_iter().chain(calls) {
                    let mut key = Vec::new();
                    put_def(db, def, &mut key);
                    h.write_bytes(&key).write_u64(node.0.into()).write_u64(times);
                }
                h.write_u64(*calls_left_out).finish()
            }
        }
    }
}

/// Only a value is worth keeping: a reason why there is none is no entry, and is found again.
impl Persist for Computed {
    fn write(&self, db: &Db, out: &mut Vec<u8>) {
        if let Ok(value) = &self.0 {
            out.append(&mut encode(value, &|def, out| put_def(db, def, out)));
        }
    }

    fn read(db: &Db, bytes: &[u8]) -> Option<Self> {
        decode(bytes, &|from| take_def(db, from)).map(|v| Computed(Ok(v)))
    }
}

impl<'db> View<'db> {
    /// What a call gives, or why it gives nothing.
    pub fn comptime(self, call: CallId) -> Result<&'db Computed, Cycle> {
        self.get::<Comptime>(call)
    }

    /// A value as it would be written, up to about `limit` characters.
    pub fn show_value(self, value: &comptime::Value, limit: usize) -> String {
        let name = |def: DefId| self.def_key(def).name;
        let field = |def: DefId, i: u64| {
            let sig: Option<&'db Sig> = self.get::<Signature>(def).ok();
            sig.and_then(|s| s.fields().get(usize::try_from(i).ok()?)).map_or("?", |f| &*f.name)
        };
        value.show(&name, &field, limit)
    }

    /// Why a call has no value, as a user sees it: what is wrong with the call that `asks`, which is a node of a definition,
    /// and then each place on the way to where it stopped. A place whose definition is gone is left out.
    pub fn show_failure(self, failure: &Failure, asks: (DefId, NodeId)) -> Vec<Note> {
        let name = |def: DefId| self.def_key(def).name;
        let notes = std::iter::once((asks.0, asks.1, failure.message(&name))).chain(failure.notes(&name));
        let place = |(def, node, message)| self.node_span(def, node).map(|(file, span)| Note { file, span, message });
        notes.filter_map(place).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::super::store::tests::MemStore;
    use super::super::{Namespace, QueryStats, Stats};
    use super::*;
    use crate::comptime::{LIMITS, Value as V};
    use crate::target::{Os, Target};

    const FILE: &str = "a.rok";
    const TEXT: &str = "struct P { x: i64, ok: bool }
fn table(n: i64) -> [i64; 4] {
    let mut t = [0; 4];
    let mut i = 0;
    while i < 4 { t[i] = if n > 10 { big(i) } else { small(i) * n }; i += 1; }
    t
}
fn big(i: i64) -> i64 { i + 1000 }
fn small(i: i64) -> i64 { i * i }
fn pair(x: i64) -> P { P { x: small(x), ok: true } }
fn wrong(x: i64) -> i64 { x + 9223372036854775807 }
";

    fn db(text: &str) -> Db {
        let mut db = Db::new();
        db.set_threads(1);
        db.set_source(FILE, text.to_string()).unwrap();
        db.sync();
        db
    }

    fn call(db: &mut Db, name: &str, args: Vec<V>) -> CallId {
        let view = db.sync();
        let mut defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
        let def = defs.find(|&d| view.def_key(d).ns == Namespace::Value && view.def_key(d).name == name).unwrap();
        db.call(Call { def, args, target: Target::AARCH64_MACOS, limits: LIMITS })
    }

    fn shown(view: View<'_>, id: CallId) -> String {
        match &view.comptime(id).unwrap().0 {
            Ok(v) => view.show_value(v, 200),
            Err(e) => e.message(&|d| view.def_key(d).name),
        }
    }

    fn since(db: &Db, before: &Stats) -> QueryStats {
        db.stats().get(QueryKind::Comptime) - before.get(QueryKind::Comptime)
    }

    #[test]
    fn a_result_depends_on_what_the_run_read_and_on_nothing_else() {
        let mut db = db(TEXT);
        let id = call(&mut db, "table", vec![V::i64(2)]);
        assert_eq!(id, call(&mut db, "table", vec![V::i64(2)]), "the same call");
        assert_ne!(id, call(&mut db, "table", vec![V::i64(3)]));
        let mut ask = |text: &str| {
            db.set_source(FILE, text.to_string()).unwrap();
            let before = db.stats();
            let said = shown(db.sync(), id);
            let s = since(&db, &before);
            (said, s.executed, s.cut_off)
        };
        assert_eq!(ask(TEXT), ("[0, 2, 8, 18]".into(), 1, 0));
        assert_eq!(ask(TEXT), ("[0, 2, 8, 18]".into(), 0, 0));
        // `big` is in the body of `table`, but this call never runs it.
        assert_eq!(ask(&TEXT.replace("i + 1000", "i + 2000")), ("[0, 2, 8, 18]".into(), 0, 0));
        assert_eq!(ask(&TEXT.replace("i + 1000", "i  +  1000 /* the same */")), ("[0, 2, 8, 18]".into(), 0, 0));
        assert_eq!(ask(&TEXT.replace("{ i * i }", "{ i * i * 1 }")), ("[0, 2, 8, 18]".into(), 1, 1), "run, and the same");
        assert_eq!(ask(&TEXT.replace("{ i * i }", "{ i + i }")), ("[0, 4, 8, 12]".into(), 1, 0));
        let broken = "this can't run while compiling: `small` has an error or isn't there";
        assert_eq!(ask(&TEXT.replace("{ i * i }", "{ true }")), (broken.into(), 1, 0));
        assert_eq!(ask(&TEXT.replace("n > 10", "true")), ("[1000, 1001, 1002, 1003]".into(), 1, 0));
    }

    /// Nothing else is looked at, not even the function's MIR.
    #[test]
    fn an_unchanged_call_costs_one_lookup() {
        let mut db = db(TEXT);
        let id = call(&mut db, "table", vec![V::i64(2)]);
        let first = db.sync().comptime(id).unwrap().clone();
        let before = db.stats();
        assert_eq!(id, call(&mut db, "table", vec![V::i64(2)]));
        assert_eq!(*db.sync().comptime(id).unwrap(), first);
        for &kind in QueryKind::ALL {
            let did = db.stats().get(kind) - before.get(kind);
            let want = QueryStats { hits: u64::from(kind == QueryKind::Comptime), ..QueryStats::default() };
            assert_eq!(did, want, "{}", kind.name());
        }
    }

    /// A store without this value, with a damaged one or with one that means nothing gives the same answer: the call runs.
    /// Why a call has no value isn't stored.
    #[test]
    fn a_store_that_does_not_help_changes_no_answer() {
        let store = Arc::new(MemStore::default());
        let go = |name: &str| {
            let mut db = db(TEXT);
            db.set_store(store.clone());
            let id = call(&mut db, name, vec![V::i64(3)]);
            (shown(db.sync(), id), since(&db, &Stats::default()).executed)
        };
        let table = ("[0, 3, 12, 27]".to_string(), 1);
        assert_eq!(go("table"), table);
        assert_eq!(go("table"), (table.0.clone(), 0));
        for entry in store.entries.lock().unwrap().values_mut() {
            entry.truncate(entry.len() / 2);
        }
        assert_eq!(go("table"), table);
        assert_eq!(go("table"), (table.0, 0), "put right by the run");
        let wrong = ("a number doesn't fit its type", 1);
        for _ in 0..2 {
            let (said, ran) = go("wrong");
            assert!(said.ends_with(wrong.0) && ran == wrong.1, "{said}, {ran}");
        }
    }

    #[test]
    fn a_struct_shows_the_names_of_its_fields() {
        let mut db = db(TEXT);
        let id = call(&mut db, "pair", vec![V::i64(-3)]);
        assert_eq!(shown(db.sync(), id), "P { x: 9, ok: true }");
    }

    #[test]
    fn the_target_and_the_limits_are_part_of_the_call() {
        let mut db = db(TEXT);
        let id = call(&mut db, "pair", vec![V::i64(3)]);
        let of = db.calls.rows[id.0 as usize].0.clone();
        let mut ids = vec![id];
        ids.push(db.call(Call { target: Target { os: Os::Ios, ..of.target }, ..of.clone() }));
        ids.push(db.call(Call { target: Target { page_size: 4096, ..of.target }, ..of.clone() }));
        ids.push(db.call(Call { limits: crate::comptime::Limits { steps: 7, ..LIMITS }, ..of.clone() }));
        ids.push(db.call(Call { args: vec![V::u64(3)], ..of.clone() }));
        ids.push(db.call(Call { limits: crate::comptime::Limits { memory: 7, ..LIMITS }, ..of.clone() }));
        ids.push(db.call(Call { limits: crate::comptime::Limits { depth: 1, ..LIMITS }, ..of }));
        let names: std::collections::HashSet<_> = ids.iter().map(|&i| db.calls.name(i)).collect();
        assert_eq!(names.len(), ids.len());
        let view = db.sync();
        assert_eq!(shown(view, ids[1]), "P { x: 9, ok: true }");
        assert_eq!(shown(view, ids[3]), "this isn't done after 7 steps, the most that a call may take while compiling");
        assert_eq!(shown(view, ids[4]), "argument 1 isn't of the type that the function takes");
    }

    /// Another process, whose definitions have other numbers, finds a value without running anything, and names it alike.
    #[test]
    fn a_stored_value_is_found_by_another_database() {
        let store = Arc::new(MemStore::default());
        let mut one = db(TEXT);
        one.set_store(store.clone());
        let mut other = db(TEXT);
        other.set_source("0.rok", "struct Q { x: i64 }\nfn q() {}\n".to_string()).unwrap();
        other.set_store(store);
        let ids = [&mut one, &mut other].map(|db| ["pair", "table"].map(|f| call(db, f, vec![V::i64(3)])));
        assert_eq!(ids[0].map(|i| one.calls.name(i)), ids[1].map(|i| other.calls.name(i)));
        let mut said = Vec::new();
        for (db, ids) in [(&mut one, ids[0]), (&mut other, ids[1])] {
            let view = db.sync();
            said.push(
                ids.map(|i| (shown(view, i), view.result_name::<Comptime>(i).unwrap(), view.comptime(i).unwrap().fingerprint(view.0))),
            );
        }
        assert_eq!(said[0], said[1]);
        let ran = |db: &Db| (since(db, &Stats::default()).executed, since(db, &Stats::default()).loaded);
        assert_eq!((ran(&one), ran(&other)), ((2, 0), (0, 2)));
    }

    #[test]
    fn the_answer_is_the_same_on_any_number_of_threads_and_is_made_once() {
        let mut want = None;
        for threads in [1, 8] {
            let mut db = db(TEXT);
            db.patience = Duration::ZERO;
            let ids: Vec<_> = (0..40).map(|n| call(&mut db, "table", vec![V::i64(n)])).collect();
            let view = db.sync();
            let all: Vec<Vec<_>> = std::thread::scope(|scope| {
                let ids = &ids;
                let each = move |t: usize| (0..ids.len()).map(|i| ids[(i * 7 + t) % ids.len()]).for_each(|id| drop(view.comptime(id)));
                for t in 0..threads {
                    scope.spawn(move || each(t));
                }
                (0..threads).map(|_| ids.iter().map(|&id| shown(view, id)).collect()).collect()
            });
            assert!(all.iter().all(|a| *a == all[0]));
            assert_eq!(*want.get_or_insert(all[0].clone()), all[0]);
            assert_eq!(since(&db, &Stats::default()).executed, 40);
        }
    }

    #[test]
    fn a_failure_is_shown_at_the_call_and_along_the_way() {
        let text = "fn deep(n: i64) -> i64 {
    deep(n + 1)
}
fn start(n: i64) -> i64 {
    deep(n)
}
fn user() {}
";
        let mut db = db(text);
        let id = call(&mut db, "start", vec![V::i64(0)]);
        let view = db.sync();
        let user = view.items(view.file(FILE).unwrap()).defs[2];
        let Computed(Err(failure)) = view.comptime(id).unwrap() else { panic!("it never ends") };
        let notes = view.show_failure(failure, (user, NodeId(0)));
        let line = |n: &Note| text[..n.span.start as usize].lines().count();
        let words: Vec<_> = notes.iter().map(|n| (&text[n.span.start as usize..n.span.end as usize], &*n.message)).collect();
        assert_eq!(words.len(), 4, "{words:?}");
        assert!(words[0].1.starts_with("this needs more than 10000 functions"), "{words:?}");
        assert_eq!(words[1], ("deep(n)", "`start` calls `deep` here"));
        assert_eq!((words[2].0, line(&notes[2])), ("deep(n + 1)", 2));
        assert!(words[2].1.starts_with("`deep` calls itself here, ") && words[2].1.ends_with(" times inside each other"), "{words:?}");
        assert_eq!(words[3].1, "it was here when it was stopped");
    }
}
