//! Queries for tests of the engine: until name resolution exists, no real query reads another
//! definition, so none has dependencies that cross files, change from run to run, or change apart.

use super::db::{Db, DefId, Query, QueryKind, Table, Value};
use super::hash::StableHasher;
use super::queries::{DefParse, ItemsQuery, Stage};
use crate::syntax::Kind;

/// What a caller sees of a definition: its text up to the body. An edit in the body is cut off here.
pub(super) struct Signature;

impl Query for Signature {
    type Key = DefId;
    type Value = Stage;
    const KIND: QueryKind = QueryKind::Signature;

    fn table(db: &mut Db) -> &mut Table<Stage> {
        &mut db.signature
    }

    fn execute(db: &mut Db, def: DefId) -> Stage {
        let syntax = db.get::<DefParse>(def);
        let text = syntax.0.as_ref().map(|d| d.text.split('{').next().unwrap_or_default());
        let mut h = StableHasher::new("signature");
        text.map(|t| h.write_str(t));
        Stage(h.finish())
    }
}

/// Every definition a definition's words name, in any file: by its signature, or by its whole text
/// when the name starts with `f`, as a caller fused with its callee reads the body.
pub(super) struct Uses;

impl Query for Uses {
    type Key = DefId;
    type Value = Stage;
    const KIND: QueryKind = QueryKind::Uses;

    fn table(db: &mut Db) -> &mut Table<Stage> {
        &mut db.uses
    }

    fn execute(db: &mut Db, def: DefId) -> Stage {
        let mut h = StableHasher::new("uses");
        let Some(syntax) = db.get::<DefParse>(def).0 else { return Stage(h.finish()) };
        let tokens = syntax.tree.tokens();
        for i in 0..tokens.len() {
            if tokens.kind(i) != Kind::Ident {
                continue;
            }
            let word = syntax.tree.token_text(&syntax.text, i);
            // The first file that defines it, so an edit in one file can hide a definition in another.
            let found = db.files().find_map(|f| db.get::<ItemsQuery>(f).defs.iter().copied().find(|&d| db.def_key(d).name == word));
            let Some(found) = found else {
                h.write_str("unknown").write_str(word);
                continue;
            };
            let read = if word.starts_with('f') {
                let body = db.get::<DefParse>(found);
                body.fingerprint(db)
            } else {
                db.get::<Signature>(found).0
            };
            let key = db.def_key(found);
            h.write_str(key.file).write_str(key.ns.name()).write_str(key.name).write_u64(u64::from(key.nth)).write_hash(read);
        }
        Stage(h.finish())
    }
}

impl Db {
    pub(super) fn uses(&mut self, def: DefId) -> Stage {
        self.get::<Uses>(def)
    }
}
