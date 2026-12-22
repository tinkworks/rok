//! The query for a definition's MIR, and MIR as a query's result (docs/mir.md): compared as a value, named by its
//! bytes and kept in a store as them.

use super::db::{Db, DefId, DefKey, KeyName, Namespace, QueryKind, View};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::queries::{BorrowCheck, Signature, TypeCheck};
use super::store::Persist;
use crate::lower::{Lowered, Refused, lower};
use crate::mir::{Body, Code, decode, encode};

/// Lowers a definition if nothing is wrong with it: reads its borrow check, its type check, and the signatures of what it calls and of the structs it uses. Not
/// stored: reading a body back costs more than making it (docs/mir.md).
pub(super) struct Mir;

impl Query for Mir {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Mir;

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Lowered, Cycle> {
        // This one is broken if type checking found something, too.
        if cx.get::<BorrowCheck>(def)?.broken {
            return Ok(Lowered(Err(Refused::NoBody)));
        }
        let Some(body) = cx.get::<TypeCheck>(def)?.body() else { return Ok(Lowered(Err(Refused::NoBody))) };
        lower(body, def, &mut |def| cx.get::<Signature>(def))
    }
}

impl Value for Lowered {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
        let (why, def, node) = match &self.0 {
            Ok(body) => return body.fingerprint(db),
            Err(Refused::NoBody) => (0, None, 0),
            Err(Refused::TooDeep(def)) => (1, Some(*def), 0),
            Err(Refused::TooDeepHere(node)) => (2, None, node.0),
            Err(Refused::TooLarge) => (3, None, 0),
            Err(Refused::Mistake(node)) => (4, None, node.0),
        };
        let mut bytes = vec![why];
        bytes.extend_from_slice(&node.to_le_bytes());
        if let Some(def) = def {
            put_def(db, def, &mut bytes);
        }
        StableHasher::new("no mir").write_bytes(&bytes).finish()
    }
}

/// A program's functions, for the interpreter. A function that has no MIR stops it when it is called.
impl Code for View<'_> {
    fn body(&self, def: DefId) -> Option<&Body> {
        self.mir(def).ok()?.body()
    }
}

/// A definition by its key, which means the same in every database.
fn put_def(db: &Db, def: DefId, out: &mut Vec<u8>) {
    let key = db.def_key(def);
    out.push(match key.ns {
        Namespace::Value => 0,
        Namespace::Type => 1,
    });
    out.extend_from_slice(&key.nth.to_le_bytes());
    for s in [key.file, key.name] {
        out.extend_from_slice(&(s.len() as u64).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
}

/// Reads what [`put_def`] wrote, for a definition this database knows.
fn take_def(db: &Db, from: &mut &[u8]) -> Option<DefId> {
    fn array<const N: usize>(from: &mut &[u8]) -> Option<[u8; N]> {
        let (head, rest) = from.split_first_chunk()?;
        *from = rest;
        Some(*head)
    }
    fn str<'b>(from: &mut &'b [u8]) -> Option<&'b str> {
        let n = usize::try_from(u64::from_le_bytes(array(from)?)).ok()?;
        let (head, rest) = from.split_at_checked(n)?;
        *from = rest;
        std::str::from_utf8(head).ok()
    }
    let ns = match array(from)? {
        [0] => Namespace::Value,
        [1] => Namespace::Type,
        _ => return None,
    };
    let nth = u32::from_le_bytes(array(from)?);
    let (file, name) = (str(from)?, str(from)?);
    db.find_key(KeyName::Def(DefKey { file, ns, name, nth })).map(DefId)
}

impl Value for Body {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
        let mut bytes = Vec::new();
        self.write(db, &mut bytes);
        StableHasher::new("mir").write_bytes(&bytes).finish()
    }
}

impl Persist for Body {
    fn write(&self, db: &Db, out: &mut Vec<u8>) {
        out.append(&mut encode(self, &|def, out| put_def(db, def, out)));
    }

    fn read(db: &Db, bytes: &[u8]) -> Option<Self> {
        decode(bytes, &|from| take_def(db, from))
    }
}

#[cfg(test)]
mod tests {
    use super::super::db::QueryKind;
    use super::super::store::{Codec, open, seal};
    use super::*;
    use crate::mir::{Program, parse};

    /// A database whose definitions have the keys of a text's, after `before` others.
    fn db(program: &Program, before: usize) -> (Db, Vec<DefId>) {
        let mut db = Db::new();
        let others: String = (0..before).flat_map(|i| ["fn other".to_string(), i.to_string(), "() {}\n".into()]).collect();
        db.set_source("0.rok", others).unwrap();
        let text: String =
            program.names.iter().map(|n| if n == "Pair" { "struct Pair {}\n".into() } else { format!("fn {n}() {{}}\n") }).collect();
        db.set_source("a.rok", text).unwrap();
        let view = db.sync();
        let defs = view.items(view.file("a.rok").unwrap()).defs.to_vec();
        (db, defs)
    }

    const TEXT: &str = "fn main() {
  live _0: Pair
  _0 = call swap(1i64, 2i64)
  return
}
fn swap(_0: i64, _1: i64) -> Pair {
  live _2: Pair
  _2 = make(_1, _0)
  return _2
}
struct Pair {i64, i64}
";

    #[test]
    fn it_is_the_same_in_a_database_that_numbers_definitions_otherwise() {
        let program = parse(TEXT).unwrap();
        let (one, defs) = db(&program, 0);
        assert_eq!(defs.iter().map(|d| d.0).collect::<Vec<_>>(), [0, 1, 2], "as the text numbers them");
        let (other, moved) = db(&program, 5);
        assert_ne!(defs, moved);
        let bodies: Vec<_> = program.bodies.iter().map(|b| &b.1).collect();
        for body in &bodies {
            let mut bytes = Vec::new();
            body.write(&one, &mut bytes);
            let there = <Body as Persist>::read(&other, &bytes).unwrap();
            assert_eq!((there.fingerprint(&other), there.insts.len()), (body.fingerprint(&one), body.insts.len()));
            assert!(there.structs.iter().all(|s| s.of.def == moved[2]));
            assert_eq!(<Body as Persist>::read(&one, &bytes).as_ref(), Some(*body));
            assert_eq!(<Body as Persist>::read(&Db::new(), &bytes), None, "a definition it doesn't know");
        }
        assert_ne!(bodies[0].fingerprint(&one), bodies[1].fingerprint(&one));
    }

    /// If this changes, so did the bytes of every stored body: the compiler's build is part of an entry's name, so
    /// nothing else has to.
    #[test]
    fn a_known_answer_pins_the_hash_across_hosts() {
        let program = parse(TEXT).unwrap();
        let (db, _) = db(&program, 0);
        assert_eq!(program.bodies[1].1.fingerprint(&db).to_string(), "0926c365a5e31aa3073a80cffd97af7fef813176944d510f98f6950db7156175");
    }

    #[test]
    fn a_damaged_entry_is_refused() {
        let program = parse(TEXT).unwrap();
        let (db, _) = db(&program, 0);
        let (name, kind) = (ContentHash([7; 32]), QueryKind::TypeCheck);
        let body = &program.bodies[0].1;
        let entry = seal(&db, name, kind, &[], Codec::new(), body);
        assert_eq!(<Body as Persist>::read(&db, open(name, kind, &entry).unwrap().value).as_ref(), Some(body));
        for bit in 0..entry.len() * 8 {
            let mut bytes = entry.clone();
            bytes[bit / 8] ^= 1 << (bit % 8);
            assert!(open(name, kind, &bytes).is_none());
        }
        // Without the entry's own hash: cut short or longer, it is no body.
        let mut bytes = Vec::new();
        body.write(&db, &mut bytes);
        assert!((0..bytes.len()).all(|n| <Body as Persist>::read(&db, &bytes[..n]).is_none()));
        bytes.push(0);
        assert_eq!(<Body as Persist>::read(&db, &bytes), None);
    }
}
