//! The queries: a file's parse, its items, and per definition its parse and the stages after it.

use std::sync::{Arc, OnceLock};

use super::db::{Db, DefId, FileId, Namespace, Query, QueryKind, Table, Value, text_hash};
use super::hash::{ContentHash, StableHasher};
use super::text::Text;
use crate::syntax::{Kind, Tree, parse};

/// A file's syntax tree; `None` for a file of 4 GiB or more.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub tree: Option<Arc<Tree>>,
    /// The tree is a function of the text, so the text is what is compared and hashed.
    text: Text,
}

impl Value for Parsed {
    fn same(&self, old: &Self) -> bool {
        self.text == old.text
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.text.hash()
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
        Parsed { tree: parse(&text).ok().map(Arc::new), text }
    }
}

/// A file's definitions in source order. A reader sees their keys only, so an edit inside a body, or
/// one that only moves items, leaves it unchanged.
#[derive(Clone, Debug)]
pub struct Items {
    pub defs: Arc<[DefId]>,
    /// The keys' hash, once asked for.
    keys_hash: Arc<OnceLock<ContentHash>>,
}

impl Value for Items {
    /// In one database, a key and its `DefId` name each other.
    fn same(&self, old: &Self) -> bool {
        self.defs == old.defs
    }

    fn fingerprint(&self, db: &Db) -> ContentHash {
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

pub(super) struct ItemsQuery;

impl Query for ItemsQuery {
    type Key = FileId;
    type Value = Items;
    const KIND: QueryKind = QueryKind::Items;

    fn table(db: &mut Db) -> &mut Table<Items> {
        &mut db.items
    }

    /// Cuts each `fn` and `struct` out of the file's tree by its span and writes its row of the
    /// definition table, with its text. Error nodes between items define nothing.
    fn execute(db: &mut Db, file: FileId) -> Items {
        let parsed = db.get::<ParseFile>(file);
        let text = db.source(file);
        let pass = db.begin_items();
        let mut defs = Vec::new();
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
                defs.push(db.found_item(file, ns, name, item_text, pass));
            }
        }
        db.end_items(file, pass);
        Items { defs: defs.into(), keys_hash: Arc::default() }
    }
}

/// One definition's syntax: its text and the tree of that text alone, so nothing in it depends on
/// where the item is in its file. `None` when the definition is gone.
#[derive(Clone, Debug)]
pub struct DefSyntax(pub Option<Arc<DefSyntaxData>>);

#[derive(Debug)]
pub struct DefSyntaxData {
    pub text: Text,
    /// Offsets are from the item's first byte.
    pub tree: Tree,
}

impl DefSyntax {
    fn of(text: Text) -> DefSyntax {
        // An item's text is shorter than its file, which parsed, so it parses.
        DefSyntax(parse(&text).ok().map(|tree| Arc::new(DefSyntaxData { text, tree })))
    }

    fn text(&self) -> Option<&Text> {
        self.0.as_ref().map(|d| &d.text)
    }
}

impl Value for DefSyntax {
    fn same(&self, old: &Self) -> bool {
        self.text() == old.text()
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        text_hash(self.text())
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
        db.def_source(def).map_or(DefSyntax(None), DefSyntax::of)
    }
}

/// The result of a stage that doesn't exist yet: a hash of its input, so that it changes exactly when
/// its input does. Name resolution, type checking and code generation replace these (#4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage(pub ContentHash);

impl Value for Stage {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.0
    }
}

fn stage(name: &'static str, input: ContentHash) -> Stage {
    Stage(StableHasher::new(name).write_hash(input).finish())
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
        let syntax = db.get::<DefParse>(def);
        stage("resolve", syntax.fingerprint(db))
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
/// `Items` holds this database's indices. An entry ends with a hash of its kind and its bytes, so one
/// that was cut short, added to, damaged or of another kind is `None`, never another value.
pub trait Persist: Sized {
    /// The kind of entry, unlike any other's.
    const ENTRY: &'static str;
    /// Writes the value alone; [`Persist::encode`] writes the entry.
    fn write(&self, out: &mut Vec<u8>);
    fn read(bytes: &[u8]) -> Option<Self>;

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        let sum = entry_hash::<Self>(&out);
        out.extend_from_slice(&sum.0);
        out
    }

    fn decode(entry: &[u8]) -> Option<Self> {
        let (bytes, sum) = entry.split_last_chunk()?;
        if entry_hash::<Self>(bytes).0 == *sum { Self::read(bytes) } else { None }
    }
}

fn entry_hash<P: Persist>(bytes: &[u8]) -> ContentHash {
    StableHasher::new("entry").write_str(P::ENTRY).write_bytes(bytes).finish()
}

/// A definition's syntax is stored as its text: parsing it again is deterministic and costs less
/// than reading a tree.
impl Persist for DefSyntax {
    const ENTRY: &'static str = "def_syntax";

    fn write(&self, out: &mut Vec<u8>) {
        match &self.0 {
            None => out.push(0),
            Some(d) => {
                out.push(1);
                out.extend_from_slice(d.text.as_bytes());
            }
        }
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        match bytes.split_first()? {
            (0, []) => Some(DefSyntax(None)),
            (1, text) => Some(DefSyntax::of(Text::new(std::str::from_utf8(text).ok()?))),
            _ => None,
        }
    }
}

impl Persist for Stage {
    const ENTRY: &'static str = "stage";

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.0);
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        Some(Stage(ContentHash(bytes.try_into().ok()?)))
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
