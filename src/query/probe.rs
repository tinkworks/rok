//! Queries for tests of the engine: until name resolution exists, no real query reads another
//! definition, so none has dependencies that cross files, change from run to run, change apart or lead
//! back to where they started.

use std::sync::Arc;

use super::db::{Db, DefId, FileId, QueryKind};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::queries::{DefForm, Signature, Stage};
use super::store::Codec;
use crate::syntax::Kind;

/// Called with a definition's name as [`Uses`] starts on it, after its thread has claimed it.
pub(super) type Hook = Arc<dyn Fn(&Db, &str) + Send + Sync>;

/// What a file defines, by name: a query with a file as its key.
pub(super) struct NameList(pub(super) Vec<(Box<str>, DefId)>);

impl Value for NameList {
    fn same(&self, old: &Self) -> bool {
        self.0 == old.0
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
        let mut h = StableHasher::new("names");
        for (name, def) in &self.0 {
            let k = db.def_key(*def);
            h.write_str(name).write_str(k.ns.name()).write_u64(u64::from(k.nth));
        }
        h.finish()
    }
}

pub(super) struct FileNames;

impl Query for FileNames {
    type Key = FileId;
    const KIND: QueryKind = QueryKind::Names;

    fn execute(cx: &mut Cx<'_>, file: FileId) -> Result<NameList, Cycle> {
        let defs = cx.items(file).defs.iter();
        let mut names: Vec<_> = defs.map(|&d| (Box::from(cx.db().def_key(d).name), d)).collect();
        // Not by index, which another database numbers otherwise.
        names.sort_by_key(|&(_, d)| cx.db().def_key(d));
        Ok(NameList(names))
    }
}

/// A caller: reads every definition that a definition's words name, in any file, by its signature; or
/// all that one uses in turn when the name starts with `f`, as code fused with its callee does. So
/// functions that call each other are a cycle, and one that calls them from outside reports it.
pub(super) struct Uses;

impl Query for Uses {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Uses;
    const STORED: Option<Codec<Stage>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Stage, Cycle> {
        if let Some(hook) = &cx.db().on_uses {
            hook(cx.db(), cx.db().def_key(def).name);
        }
        let mut h = StableHasher::new("uses");
        let form = cx.get::<DefForm>(def)?;
        h.write_hash(form.fingerprint(cx.db()));
        let Some(root) = form.root() else { return Ok(Stage(h.finish())) };
        // Not its own name, the second token.
        for (_, word) in form.tokens(root).skip(2).filter(|t| t.0 == Kind::Ident) {
            // The first file that defines it, so that adding a file can hide a definition in another.
            let mut found = None;
            for &file in cx.files() {
                let names = cx.get::<FileNames>(file)?;
                found = names.0.iter().find(|n| *n.0 == *word).map(|n| n.1);
                if found.is_some() {
                    break;
                }
            }
            let Some(found) = found else {
                h.write_str("unknown").write_str(word);
                continue;
            };
            if word.starts_with('f') {
                match cx.get::<Uses>(found) {
                    Ok(used) => h.write_hash(used.0),
                    // The diagnostic a real query would give.
                    Err(cycle) => h.write_str("cycle").write_hash(cycle.fingerprint(cx.db())),
                };
            } else {
                let sig = cx.get::<Signature>(found)?;
                h.write_hash(sig.fingerprint(cx.db()));
            }
        }
        Ok(Stage(h.finish()))
    }
}
