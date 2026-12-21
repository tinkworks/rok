//! The queries: per definition its parse, its form without formatting, its signature and the stages after.

use std::sync::{Arc, OnceLock};

use super::db::{Db, DefId, KeyName, Namespace, QueryKind};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::store::{self, Codec, Persist};
use super::text::Text;
use crate::check::{self, Ast, Checked, Env, Resolved, Sig};
use crate::syntax::{Kind, NodeId, Tree, parse};

/// A file's text and its syntax tree; no tree for a file of 4 GiB or more.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub text: Text,
    pub tree: Option<Arc<Tree>>,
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
    /// The hash of its [`Form`], once asked for.
    form_hash: OnceLock<ContentHash>,
}

fn absent() -> ContentHash {
    StableHasher::new("absent").finish()
}

impl Value for DefSyntax {
    /// The tree is a function of the text, so the text is what is compared and hashed.
    fn same(&self, old: &Self) -> bool {
        let text = |s: &Self| s.0.as_ref().map(|d| d.text.clone());
        text(self) == text(old)
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.0.as_ref().map_or_else(absent, |d| d.text.hash())
    }
}

/// A definition without its formatting: its tokens and the shape of its tree, but no whitespace, no
/// comment and no comma after the last element of a list, which are what `rok fmt` may change. Its hash is
/// the definition's. `None` when the definition is gone.
///
/// It shows no byte offset, because it doesn't change when they do. A result that points at a place keeps
/// the node, which formatting leaves as it is, and [`View::node_span`](super::View::node_span) finds it in
/// the text of the moment.
#[derive(Clone, Debug)]
pub struct Form(Option<Arc<DefSyntaxData>>);

impl Form {
    pub fn is_gone(&self) -> bool {
        self.0.is_none()
    }

    pub fn root(&self) -> Option<NodeId> {
        self.0.as_ref().map(|d| d.tree.root())
    }

    pub fn kind(&self, node: NodeId) -> Option<Kind> {
        self.0.as_ref().map(|d| d.tree.kind(node))
    }

    /// A node's children, in source order.
    pub fn children(&self, node: NodeId) -> Vec<NodeId> {
        self.0.as_ref().map_or_default(|d| d.tree.children(node))
    }

    /// The tokens of a node, in order.
    pub fn tokens(&self, node: NodeId) -> impl Iterator<Item = (Kind, &str)> {
        self.0.iter().flat_map(move |d| {
            let (start, end) = d.tree.token_range(node);
            d.form_tokens(start, end)
        })
    }

    /// The tree and its words, for the checker, which names places by node.
    fn ast(&self) -> Option<Ast<'_>> {
        self.0.as_ref().map(|d| Ast::new(&d.tree, &d.text))
    }

    fn all_tokens(&self) -> impl Iterator<Item = (Kind, &str)> {
        self.0.iter().flat_map(|d| d.form_tokens(0, d.tree.tokens().len()))
    }
}

impl DefSyntaxData {
    fn form_tokens(&self, start: usize, end: usize) -> impl Iterator<Item = (Kind, &str)> {
        let tokens = self.tree.tokens();
        // In a definition without errors a comma before a closing bracket is a list's trailing one. With
        // errors it may be what is wrong, as in `f(,)`, and `rok fmt` leaves such a file alone.
        let clean = self.tree.diagnostics().is_empty();
        let closes = |k: Kind| matches!(k, Kind::RParen | Kind::RBracket | Kind::RBrace);
        (start..end).filter_map(move |t| {
            let kind = tokens.kind(t);
            let left_out = kind == Kind::Eof || (clean && kind == Kind::Comma && closes(tokens.kind(t.saturating_add(1))));
            (!left_out).then(|| (kind, self.tree.token_text(&self.text, t)))
        })
    }
}

/// Hashes tokens: each one's kind, then its text if the kind doesn't give it, ending in a space, which no
/// token holds.
fn hash_tokens<'a>(domain: &'static str, tokens: impl Iterator<Item = (Kind, &'a str)>) -> ContentHash {
    let mut bytes = Vec::with_capacity(1024);
    for (kind, text) in tokens {
        bytes.push(kind as u8);
        if matches!(kind, Kind::Ident | Kind::Int | Kind::Float | Kind::ErrorToken) {
            bytes.extend_from_slice(text.as_bytes());
            bytes.push(b' ');
        }
    }
    StableHasher::new(domain).write_bytes(&bytes).finish()
}

impl Value for Form {
    /// The tree's shape is a function of the tokens, so they are what is compared and hashed.
    fn same(&self, old: &Self) -> bool {
        self.is_gone() == old.is_gone() && self.all_tokens().eq(old.all_tokens())
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.0.as_ref().map_or_else(absent, |d| *d.form_hash.get_or_init(|| hash_tokens("form", self.all_tokens())))
    }
}

pub(super) struct DefForm;

impl Query for DefForm {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::DefForm;

    /// Parses the item's text again, alone: items are independent (docs/syntax.md), and a tree of its
    /// own has no offsets from the file. An item's text is shorter than its file, which parsed, so it does.
    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Form, Cycle> {
        Ok(Form(cx.def_source(def).and_then(|text| {
            let tree = parse(text).ok()?;
            Some(Arc::new(DefSyntaxData { text: text.clone(), tree, form_hash: OnceLock::new() }))
        })))
    }
}

pub(super) struct DefParse;

impl Query for DefParse {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::DefParse;

    /// The form was made from the text of the moment, whether or not a reader of it can tell, because
    /// the text is what it reads. So only a query that shows places reads this, and nothing is parsed twice.
    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<DefSyntax, Cycle> {
        cx.def_source(def);
        Ok(DefSyntax(cx.get::<DefForm>(def)?.0.clone()))
    }
}

type Encode<V> = fn(&V, &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8>;

/// The bytes of a result, the definitions in it by the names of their keys.
fn bytes<V>(value: &V, db: &Db, encode: Encode<V>) -> Vec<u8> {
    encode(value, &|def, out| store::put_key(out, KeyName::Def(db.def_key(def))))
}

/// Reads a definition's key, for one this database knows.
fn known_def(db: &Db, from: &mut &[u8]) -> Option<DefId> {
    let mut rest = store::Bytes(from);
    let key = rest.key().filter(|k| matches!(k, KeyName::Def(_)))?;
    *from = rest.0;
    db.find_key(key).map(DefId)
}

/// A result that is compared as a value and hashed by its bytes.
macro_rules! by_bytes {
    ($V:ty, $domain:literal, $encode:path) => {
        impl Value for $V {
            fn same(&self, old: &Self) -> bool {
                self == old
            }

            fn fingerprint(&self, db: &Db) -> ContentHash {
                StableHasher::new($domain).write_bytes(&bytes(self, db, $encode)).finish()
            }
        }
    };
    ($V:ty, $domain:literal, $encode:path, $decode:path) => {
        by_bytes!($V, $domain, $encode);

        impl Persist for $V {
            fn write(&self, db: &Db, out: &mut Vec<u8>) {
                out.append(&mut bytes(self, db, $encode));
            }

            fn read(db: &Db, bytes: &[u8]) -> Option<Self> {
                $decode(bytes, &|from| known_def(db, from))
            }
        }
    };
}
by_bytes!(Sig, "signature", check::encode_sig);
by_bytes!(Resolved, "resolve", check::encode_resolved, check::decode_resolved);
by_bytes!(Checked, "type_check", check::encode_checked, check::decode_checked);

/// Other definitions, as a check may read them.
struct Others<'c, 'db>(&'c mut Cx<'db>);

impl<'db> Env<'db> for Others<'_, 'db> {
    fn name(&self, def: DefId) -> &'db str {
        self.0.def_name(def)
    }

    fn lookup(&mut self, ns: Namespace, name: &str) -> Option<DefId> {
        self.0.defined(ns, name)
    }

    fn first_named_as(&mut self, def: DefId) -> Option<DefId> {
        self.0.first_named_as(def)
    }

    fn signature(&mut self, def: DefId) -> Result<&'db Sig, Cycle> {
        self.0.get::<Signature>(def)
    }
}

/// What a definition's users see of it: the types it names, and nothing of a body.
pub(super) struct Signature;

impl Query for Signature {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Signature;

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Sig, Cycle> {
        let Some(ast) = cx.get::<DefForm>(def)?.ast() else { return Ok(Sig::gone()) };
        // Its own check reports what is wrong: this result says only that something is.
        Ok(check::signature(ast, &mut Others(cx), &mut Vec::new()))
    }
}

/// The result of a stage that doesn't exist yet: a hash of its input, so that it changes exactly when
/// its input does. Code generation replaces it (#6).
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

impl Persist for Stage {
    fn write(&self, _: &Db, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.0);
    }

    fn read(_: &Db, bytes: &[u8]) -> Option<Self> {
        Some(Stage(ContentHash(bytes.try_into().ok()?)))
    }
}

fn stage(name: &'static str, input: ContentHash) -> Stage {
    Stage(StableHasher::new(name).write_hash(input).finish())
}

/// What each name in a definition means. Reads its form and the names it uses, whether they are found or not.
pub(super) struct Resolve;

impl Query for Resolve {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Resolve;
    const STORED: Option<Codec<Resolved>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Resolved, Cycle> {
        let Some(ast) = cx.get::<DefForm>(def)?.ast() else { return Ok(Resolved::default()) };
        Ok(check::resolve(ast, &mut Others(cx), def))
    }
}

/// Checks a definition: reads its form, its signature, what its names mean and the signatures of what it
/// uses, never their bodies.
pub(super) struct TypeCheck;

impl Query for TypeCheck {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::TypeCheck;
    const STORED: Option<Codec<Checked>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Checked, Cycle> {
        let Some(ast) = cx.get::<DefForm>(def)?.ast() else { return Ok(Checked::gone()) };
        let sig = cx.get::<Signature>(def)?;
        let names = cx.get::<Resolve>(def)?;
        check::check(ast, &mut Others(cx), def, sig, names)
    }
}

/// Placeholder: reads the type check. Not stored: its name will need the target (docs/query.md).
pub(super) struct Codegen;

impl Query for Codegen {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Codegen;

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Stage, Cycle> {
        Ok(stage("codegen", cx.get::<TypeCheck>(def)?.fingerprint(cx.db())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_not_taken_for_part_of_the_word_before_it() {
        // `Kind`s whose byte is a letter or a digit: "a" and one of them, and the one word of both.
        let tokens = crate::syntax::lex("+ - * / % ( ) [ ] { } < > ! & | ^ . , : ; = -> == != <= >= << >>").unwrap();
        let kinds = (0..tokens.len()).map(|i| tokens.kind(i)).filter(|&k| (k as u8).is_ascii_alphanumeric());
        let mut tried = 0;
        for kind in kinds {
            let word = format!("a{}", char::from(kind as u8));
            let two = hash_tokens("test", [(Kind::Ident, "a"), (kind, "?")].into_iter());
            assert_ne!(two, hash_tokens("test", [(Kind::Ident, &*word)].into_iter()));
            tried += 1;
        }
        assert!(tried > 0);
    }
}
