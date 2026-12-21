//! The queries: a file's parse, its items, and per definition its parse and the stages after it.

use std::sync::Arc;

use super::db::{Db, DefId, FileId, Namespace, Query, QueryKind, Table, Value, absent};
use super::hash::{Hash128, StableHasher, hash_str};
use crate::syntax::{Kind, Tree, parse};

/// A file's syntax tree; `None` for a file of 4 GiB or more.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub tree: Option<Arc<Tree>>,
    /// The text's hash: the tree is a function of the text.
    text_hash: Hash128,
}

impl Value for Parsed {
    fn fingerprint(&self) -> Hash128 {
        self.text_hash
    }
}

pub(super) struct ParseFile;

impl Query for ParseFile {
    type Key = FileId;
    type Value = Parsed;
    const KIND: QueryKind = QueryKind::ParseFile;

    fn table(db: &mut Db) -> &mut Table<Parsed> {
        &mut db.parse_file
    }

    fn execute(db: &mut Db, file: FileId) -> Parsed {
        let text = db.source(file);
        Parsed { tree: parse(&text).ok().map(Arc::new), text_hash: hash_str(&text) }
    }
}

/// A file's definitions in source order. Its fingerprint is of their keys only, so an edit inside a
/// body, or one that only moves items, leaves it unchanged.
#[derive(Clone, Debug)]
pub struct Items {
    pub defs: Arc<[DefId]>,
    keys_hash: Hash128,
}

impl Value for Items {
    fn fingerprint(&self) -> Hash128 {
        self.keys_hash
    }
}

pub(super) struct ItemsQuery;

impl Query for ItemsQuery {
    type Key = FileId;
    type Value = Items;
    const KIND: QueryKind = QueryKind::Items;

    fn table(db: &mut Db) -> &mut Table<Items> {
        &mut db.items
    }

    /// Cuts each `fn` and `struct` out of the file's tree by its span and writes its row of the
    /// definition table, with the hash of its text. Error nodes between items define nothing.
    fn execute(db: &mut Db, file: FileId) -> Items {
        let parsed = db.get::<ParseFile>(file);
        let text = db.source(file);
        let pass = db.begin_items();
        let mut defs = Vec::new();
        let mut keys = StableHasher::new();
        if let Some(tree) = &parsed.tree {
            for item in tree.items() {
                let ns = match tree.kind(item) {
                    Kind::Fn => Namespace::Value,
                    Kind::Struct => Namespace::Type,
                    _ => continue,
                };
                let (first, _) = tree.token_range(item);
                let name_token = first.saturating_add(1);
                let name = if tree.tokens().kind(name_token) == Kind::Ident { tree.token_text(&text, name_token) } else { "" };
                let span = tree.span(item);
                let item_text = text.get(span.start as usize..span.end as usize).unwrap_or_default();
                let def = db.found_item(file, ns, name, span, hash_str(item_text), pass);
                keys.write_u64(ns as u64).write_str(name).write_u64(u64::from(db.def_entry(def).nth));
                defs.push(def);
            }
        }
        db.end_items(file, pass);
        Items { defs: defs.into(), keys_hash: keys.finish() }
    }
}

/// One definition's syntax: its text and the tree of that text alone, so nothing in it depends on
/// where the item is in its file. `None` when the definition is gone.
#[derive(Clone, Debug)]
pub struct DefSyntax(pub Option<Arc<DefSyntaxData>>);

#[derive(Debug)]
pub struct DefSyntaxData {
    pub text: Box<str>,
    /// Offsets are from the item's first byte.
    pub tree: Tree,
    hash: Hash128,
}

impl DefSyntax {
    fn of(text: &str) -> DefSyntax {
        // An item's text is shorter than its file, which parsed, so it parses.
        DefSyntax(parse(text).ok().map(|tree| Arc::new(DefSyntaxData { text: text.into(), tree, hash: hash_str(text) })))
    }
}

impl Value for DefSyntax {
    fn fingerprint(&self) -> Hash128 {
        self.0.as_ref().map_or_else(absent, |d| d.hash)
    }
}

pub(super) struct DefParse;

impl Query for DefParse {
    type Key = DefId;
    type Value = DefSyntax;
    const KIND: QueryKind = QueryKind::DefParse;

    fn table(db: &mut Db) -> &mut Table<DefSyntax> {
        &mut db.def_parse
    }

    /// Parses the item's text again, alone: items are independent (docs/syntax.md), and a tree of its
    /// own has no offsets from the file.
    fn execute(db: &mut Db, def: DefId) -> DefSyntax {
        match db.def_source(def) {
            Some((text, span)) => DefSyntax::of(text.get(span.start as usize..span.end as usize).unwrap_or_default()),
            None => DefSyntax(None),
        }
    }
}

/// The result of a stage that doesn't exist yet: a hash of its input, so that it changes exactly when
/// its input does. Name resolution, type checking and code generation replace these (#4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage(pub Hash128);

impl Value for Stage {
    fn fingerprint(&self) -> Hash128 {
        self.0
    }
}

fn stage(name: &str, input: Hash128) -> Stage {
    Stage(StableHasher::new().write_str(name).write_hash(input).finish())
}

/// Placeholder: reads the definition's syntax. The resolver will read the names in scope too.
pub(super) struct Resolve;

impl Query for Resolve {
    type Key = DefId;
    type Value = Stage;
    const KIND: QueryKind = QueryKind::Resolve;

    fn table(db: &mut Db) -> &mut Table<Stage> {
        &mut db.resolve
    }

    fn execute(db: &mut Db, def: DefId) -> Stage {
        stage("resolve", db.get::<DefParse>(def).fingerprint())
    }
}

/// Placeholder: reads the resolution. The checker will read the signatures it calls too.
pub(super) struct TypeCheck;

impl Query for TypeCheck {
    type Key = DefId;
    type Value = Stage;
    const KIND: QueryKind = QueryKind::TypeCheck;

    fn table(db: &mut Db) -> &mut Table<Stage> {
        &mut db.type_check
    }

    fn execute(db: &mut Db, def: DefId) -> Stage {
        stage("type_check", db.get::<Resolve>(def).0)
    }
}

/// Placeholder: reads the type check.
pub(super) struct Codegen;

impl Query for Codegen {
    type Key = DefId;
    type Value = Stage;
    const KIND: QueryKind = QueryKind::Codegen;

    fn table(db: &mut Db) -> &mut Table<Stage> {
        &mut db.codegen
    }

    fn execute(db: &mut Db, def: DefId) -> Stage {
        stage("codegen", db.get::<TypeCheck>(def).0)
    }
}

/// A result that can go in the store shared between worktrees (#13): bytes out, and the same value
/// back. Per-definition results only; a file's parse and items are cheaper to redo than to read, and
/// `Items` holds this database's indices.
pub trait Persist: Sized {
    fn encode(&self, out: &mut Vec<u8>);
    fn decode(bytes: &[u8]) -> Option<Self>;
}

/// A definition's syntax is stored as its text: parsing it again is deterministic and costs less
/// than reading a tree.
impl Persist for DefSyntax {
    fn encode(&self, out: &mut Vec<u8>) {
        match &self.0 {
            None => out.push(0),
            Some(d) => {
                out.push(1);
                out.extend_from_slice(d.text.as_bytes());
            }
        }
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes.split_first()? {
            (0, []) => Some(DefSyntax(None)),
            (1, text) => Some(DefSyntax::of(std::str::from_utf8(text).ok()?)),
            _ => None,
        }
    }
}

impl Persist for Stage {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.0.to_le_bytes());
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        Some(Stage(Hash128(u128::from_le_bytes(bytes.try_into().ok()?))))
    }
}

/// The queries, public.
impl Db {
    pub fn parse_file(&mut self, file: FileId) -> Parsed {
        self.get::<ParseFile>(file)
    }

    pub fn items(&mut self, file: FileId) -> Items {
        self.get::<ItemsQuery>(file)
    }

    pub fn def_syntax(&mut self, def: DefId) -> DefSyntax {
        self.get::<DefParse>(def)
    }

    pub fn resolve(&mut self, def: DefId) -> Stage {
        self.get::<Resolve>(def)
    }

    pub fn type_check(&mut self, def: DefId) -> Stage {
        self.get::<TypeCheck>(def)
    }

    pub fn codegen(&mut self, def: DefId) -> Stage {
        self.get::<Codegen>(def)
    }

    /// Every stage that exists for every definition of every file, as a build would ask for them.
    /// Returns how many definitions there are.
    pub fn check(&mut self) -> usize {
        let mut n = 0usize;
        for file in self.files() {
            let items = self.items(file);
            for &def in items.defs.iter() {
                self.codegen(def);
                n = n.saturating_add(1);
            }
        }
        n
    }
}
