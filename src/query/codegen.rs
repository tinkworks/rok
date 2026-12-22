//! The query for a function's machine code, and that code as a query's result (docs/codegen.md): compared as a value, named
//! by its bytes and kept in a store as them, with definitions by the names of their keys.

use std::borrow::Cow;

use super::db::{Db, DefId, KeyName, QueryKind};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::mir::Mir;
use super::store::{Bytes, Codec, Persist, put_key};
use crate::artifact::{ArtifactError, Artifacts, Origin, SymbolId};
use crate::codegen::quick::{Error, Object, Quick};
use crate::target::Target;

/// The one target there is code for. When there is a second, the target has to become a part of the query's key
/// (docs/query.md): until then it is a part of the compiler, whose build is in every stored result's name.
pub const CODE_TARGET: Target = Target::AARCH64_MACOS;

/// Makes a function's code. Reads its MIR and nothing else, since that has the signatures of what it calls.
pub(super) struct Codegen;

impl Query for Codegen {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Codegen;
    const STORED: Option<Codec<Generated>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Generated, Cycle> {
        let Some(body) = cx.get::<Mir>(def)?.body() else { return Ok(Generated(Err(NoCode::NoMir))) };
        let db = cx.db();
        let made = cx.back_end().and_then(|BackEnd { quick, work }| Object::new(quick, work, &mut |s, d| symbol(db, s, d), def, body));
        Ok(Generated(made.map_err(NoCode::BackEnd)))
    }
}

/// Why a definition has no code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoCode {
    /// It has no MIR, and [`View::mir`](super::View::mir) says why.
    NoMir,
    BackEnd(Error),
}

/// A function's code, or why there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generated(pub Result<Object, NoCode>);

/// One thread's back end, with a store to work in.
pub(super) struct BackEnd {
    quick: Quick,
    work: Artifacts,
}

impl BackEnd {
    pub(super) fn new() -> Result<Self, Error> {
        let mut work = Artifacts::new(CODE_TARGET);
        Ok(BackEnd { quick: Quick::new(&mut work)?, work })
    }
}

/// The symbol of the function with this name: the name itself, so that a debugger shows it. A name that starts with `_`
/// may be a function's of the system, such as `_write`, so it gets a `rok.` in front, which no name in rok can have.
pub fn symbol_name(name: &str) -> Cow<'_, str> {
    if name.starts_with('_') { format!("rok.{name}").into() } else { name.into() }
}

pub(super) fn symbol(db: &Db, store: &mut Artifacts, def: DefId) -> Result<SymbolId, ArtifactError> {
    store.intern(&symbol_name(db.def_name(def)), Origin::Rok)
}

impl Value for Generated {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
        match &self.0 {
            Ok(object) => object.fingerprint(db),
            Err(why) => StableHasher::new("no code").write_str(&format!("{why:?}")).finish(),
        }
    }
}

/// Only code is worth keeping: the reason why there is none is no entry, and is found again.
impl Persist for Generated {
    fn write(&self, db: &Db, out: &mut Vec<u8>) {
        if let Ok(object) = &self.0 {
            object.write(db, out);
        }
    }

    fn read(db: &Db, bytes: &[u8]) -> Option<Self> {
        Some(Generated(Ok(Object::read(db, bytes)?)))
    }
}

fn put_def(db: &Db, def: DefId, out: &mut Vec<u8>) {
    put_key(out, KeyName::Def(db.def_key(def)));
}

/// Reads what [`put_def`] wrote, for a definition this database knows.
fn take_def(db: &Db, from: &mut &[u8]) -> Option<DefId> {
    let mut rest = Bytes(from);
    let key = rest.key().filter(|k| matches!(k, KeyName::Def(_)))?;
    *from = rest.0;
    db.find_key(key).map(DefId)
}

impl Value for Object {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
        let mut bytes = Vec::new();
        self.write(db, &mut bytes);
        StableHasher::new("object").write_bytes(&bytes).finish()
    }
}

impl Persist for Object {
    fn write(&self, db: &Db, out: &mut Vec<u8>) {
        out.append(&mut self.encode(&|def, out| put_def(db, def, out)));
    }

    fn read(db: &Db, bytes: &[u8]) -> Option<Self> {
        Object::decode(bytes, &|from| take_def(db, from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::arm64::runtime::Rt;
    use crate::codegen::quick::Refers;
    use crate::mir::parse;

    const TEXT: &str = "fn main() {
  print \"one\"
  %0 = call twice(21i64)
  print_i64 %0
  print \"two\"
  return
}
fn twice(_0: i64) -> i64 {
  %0 = checked_mul _0, 2i64
  return %0
}
";

    /// A database whose definitions have the keys of the text's, after some others.
    fn db(before: usize) -> (Db, Vec<DefId>) {
        let mut db = Db::new();
        db.set_source("0.rok", (0..before).fold(String::new(), |all, i| all + &format!("fn other{i}() {{}}\n"))).unwrap();
        db.set_source("a.rok", "fn main() {}\nfn twice() {}\n".to_string()).unwrap();
        let view = db.sync();
        let defs = view.items(view.file("a.rok").unwrap()).defs.to_vec();
        (db, defs)
    }

    fn names(db: &Db) -> impl FnMut(&mut Artifacts, DefId) -> Result<SymbolId, ArtifactError> {
        |store, def| store.intern(db.def_key(def).name, Origin::Rok)
    }

    #[test]
    fn stored_code_is_the_same_artifact_in_another_database() {
        let program = parse(TEXT).unwrap();
        let ((one, _), (other, moved)) = (db(0), db(5));
        let mut work = Artifacts::new(Target::AARCH64_MACOS);
        let mut quick = Quick::new(&mut work).unwrap();
        let (one, other) = (&one, &other);
        for (i, (def, body)) in program.bodies.iter().enumerate() {
            let object = Object::new(&mut quick, &mut work, &mut names(one), *def, body).unwrap();
            let mut bytes = Vec::new();
            object.write(one, &mut bytes);
            assert_eq!(<Object as Persist>::read(one, &bytes).as_ref(), Some(&object));
            let there = <Object as Persist>::read(other, &bytes).unwrap();
            assert_eq!((there.def(), there.fingerprint(other)), (moved[i], object.fingerprint(one)));
            if i == 0 {
                assert_eq!(there.refers().filter(|r| *r == Refers::Def(moved[1])).count(), 1);
                assert!(there.used().has(Rt::Print) && there.used().has(Rt::PrintI64) && !there.used().has(Rt::PanicOverflow));
                assert!((0..2).all(|t| there.refers().any(|r| r == Refers::Text(t))));
            }
            // In a store it is what `function` makes there.
            let shown = |store: &Artifacts, id| {
                let a = store.get(id).unwrap();
                let relocs: Vec<_> = a.relocs.iter().map(|r| (r.offset, r.kind, store.name(r.target).to_owned(), r.addend)).collect();
                let marks: Vec<_> = a.source_map.iter().map(|m| (m.code, m.source, store.name(m.of).to_owned())).collect();
                (a.bytes.to_vec(), relocs, marks, a.prologue, a.epilogues.to_vec(), a.frame_size, store.name(a.symbol).to_owned())
            };
            let mut store = Artifacts::new(Target::AARCH64_MACOS);
            let id = there.add_to(&mut store, &mut names(other)).unwrap();
            let direct = quick.function(&mut work, &mut names(one), *def, body).unwrap();
            assert_eq!(shown(&store, id), shown(&work, direct));

            // Cut short, longer, or for definitions it doesn't know, it is nothing.
            assert!((0..bytes.len()).all(|n| <Object as Persist>::read(one, &bytes[..n]).is_none()));
            assert_eq!(<Object as Persist>::read(&Db::new(), &bytes), None);
            bytes.push(0);
            assert_eq!(<Object as Persist>::read(one, &bytes), None);
        }
    }
}
