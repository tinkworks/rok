//! A function's machine code as a query's result (docs/codegen.md): compared as a value, named by its bytes and kept in a
//! store as them, with definitions by the names of their keys. The query itself takes [`super::queries::Codegen`]'s place
//! when there is one for MIR (#5). It will read the MIR and nothing else, since that has the signatures of what is called;
//! the target is a part of its key (docs/query.md).

use super::db::{Db, DefId, KeyName};
use super::engine::Value;
use super::hash::{ContentHash, StableHasher};
use super::store::{Bytes, Persist, put_key};
use crate::codegen::quick::Object;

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
    use crate::artifact::{ArtifactError, Artifacts, Origin, SymbolId};
    use crate::codegen::arm64::runtime::Rt;
    use crate::codegen::quick::{Quick, Refers};
    use crate::mir::parse;
    use crate::target::Target;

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
