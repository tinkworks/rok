//! The queries: per definition its parse, its form without formatting, its signature and the stages after.

use std::sync::{Arc, OnceLock};

use super::db::{Db, DefId, QueryKind};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::store::{Codec, Persist};
use super::text::Text;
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

/// What a definition's users see of it: a function's tokens before its body, all of a struct's. Until
/// types exist (#5) it is those tokens; then it will be the types they name.
#[derive(Clone, Debug)]
pub struct Sig {
    form: Form,
    /// A function's body, which is left out.
    body: Option<NodeId>,
}

impl Sig {
    fn tokens(&self) -> impl Iterator<Item = (Kind, &str)> {
        self.form.0.iter().flat_map(move |d| {
            let end = self.body.map_or(d.tree.tokens().len(), |b| d.tree.token_range(b).0);
            d.form_tokens(0, end)
        })
    }
}

impl Value for Sig {
    fn same(&self, old: &Self) -> bool {
        self.form.is_gone() == old.form.is_gone() && self.tokens().eq(old.tokens())
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        if self.form.is_gone() { absent() } else { hash_tokens("signature", self.tokens()) }
    }
}

pub(super) struct Signature;

impl Query for Signature {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Signature;

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Sig, Cycle> {
        let form = cx.get::<DefForm>(def)?.clone();
        let body = form.0.as_ref().and_then(|d| {
            let item = d.tree.children_rev(d.tree.root()).last()?;
            d.tree.children_rev(item).find(|&n| d.tree.kind(n) == Kind::Block)
        });
        Ok(Sig { form, body })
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

/// Placeholder: reads the definition's form. The resolver will read the names in scope too.
pub(super) struct Resolve;

impl Query for Resolve {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Resolve;
    const STORED: Option<Codec<Stage>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Stage, Cycle> {
        let form = cx.get::<DefForm>(def)?;
        Ok(stage("resolve", form.fingerprint(cx.db())))
    }
}

/// Placeholder: reads the resolution and the definition's own signature, which its body is checked
/// against. The checker will read the signatures of what the body uses too, and never their bodies.
pub(super) struct TypeCheck;

impl Query for TypeCheck {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::TypeCheck;
    const STORED: Option<Codec<Stage>> = Some(Codec::new());

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Stage, Cycle> {
        cx.get::<Signature>(def)?;
        Ok(stage("type_check", cx.get::<Resolve>(def)?.0))
    }
}

/// Placeholder: reads the type check. Not stored: its name will need the target (docs/query.md).
pub(super) struct Codegen;

impl Query for Codegen {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::Codegen;

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Stage, Cycle> {
        Ok(stage("codegen", cx.get::<TypeCheck>(def)?.0))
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
