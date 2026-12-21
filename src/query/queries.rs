//! The queries: per definition its parse, its form without formatting, its signature and the stages after.

use std::sync::{Arc, OnceLock};

use super::db::{Db, DefId, QueryKind};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::store::{Codec, Persist};
use super::text::Text;
use crate::syntax::{Kind, NodeId, Span, Tree, parse};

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
    /// Which of these tokens the form has.
    fn form_indices(&self, start: usize, end: usize) -> impl Iterator<Item = usize> {
        let tokens = self.tree.tokens();
        // In a definition without errors a comma before a closing bracket is a list's trailing one. With
        // errors it may be what is wrong, as in `f(,)`, and `rok fmt` leaves such a file alone.
        let clean = self.tree.diagnostics().is_empty();
        let closes = |k: Kind| matches!(k, Kind::RParen | Kind::RBracket | Kind::RBrace);
        (start..end).filter(move |&t| match tokens.kind(t) {
            Kind::Eof => false,
            Kind::Comma => !clean || !closes(tokens.kind(t.saturating_add(1))),
            _ => true,
        })
    }

    fn form_tokens(&self, start: usize, end: usize) -> impl Iterator<Item = (Kind, &str)> {
        self.form_indices(start, end).map(|t| (self.tree.tokens().kind(t), self.tree.token_text(&self.text, t)))
    }

    fn hash_form(&self, domain: &'static str, start: usize, end: usize) -> ContentHash {
        hash_tokens(domain, &self.text, self.form_indices(start, end).map(|t| self.tree.tokens().span(t)))
    }
}

/// Hashes the tokens of `text` at these places, none of them empty: all their bytes, and a bit for each
/// byte that says whether a token ends there. A token's kind follows from its text, so this doesn't depend on
/// which kinds there are: a new one can't be forgotten here.
fn hash_tokens(domain: &'static str, text: &str, spans: impl Iterator<Item = Span>) -> ContentHash {
    /// Copied at once, whatever a token's length: nearly all are shorter, and it is one load and one store.
    const CHUNK: usize = 16;
    let text = text.as_bytes();
    let mut bytes = vec![0; text.len().saturating_add(CHUNK)];
    let mut ends = vec![0u8; text.len().div_ceil(8)];
    let mut n = 0usize;
    for span in spans {
        let (start, end) = (span.start as usize, span.end as usize);
        let len = end.saturating_sub(start);
        let next = n.saturating_add(len);
        match text.get(start..start.saturating_add(CHUNK)) {
            // What is copied past the token's end is written over by the next, or cut off below.
            Some(chunk) if len <= CHUNK => bytes[n..n.saturating_add(CHUNK)].copy_from_slice(chunk),
            _ => bytes[n..next].copy_from_slice(&text[start..end]),
        }
        n = next;
        let last = n.saturating_sub(1);
        ends[last / 8] |= 1 << (last % 8);
    }
    StableHasher::new(domain).write_bytes(&bytes[..n]).write_bytes(&ends[..n.div_ceil(8)]).finish()
}

impl Value for Form {
    /// The tree's shape is a function of the tokens, so they are what is compared and hashed.
    fn same(&self, old: &Self) -> bool {
        self.is_gone() == old.is_gone() && self.all_tokens().eq(old.all_tokens())
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.0.as_ref().map_or_else(absent, |d| *d.form_hash.get_or_init(|| d.hash_form("form", 0, d.tree.tokens().len())))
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
    /// Where its tokens end in the definition's.
    fn end(&self, d: &DefSyntaxData) -> usize {
        self.body.map_or(d.tree.tokens().len(), |b| d.tree.token_range(b).0)
    }

    fn tokens(&self) -> impl Iterator<Item = (Kind, &str)> {
        self.form.0.iter().flat_map(|d| d.form_tokens(0, self.end(d)))
    }
}

impl Value for Sig {
    fn same(&self, old: &Self) -> bool {
        self.form.is_gone() == old.form.is_gone() && self.tokens().eq(old.tokens())
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.form.0.as_ref().map_or_else(absent, |d| d.hash_form("signature", 0, self.end(d)))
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
    fn tokens_are_hashed_by_all_their_text_and_where_each_ends() {
        // Tokens with a gap between them, whose bytes are not hashed.
        let hash = |gap: &str, tokens: &[&str]| {
            let (mut text, mut spans) = (gap.to_string(), Vec::new());
            for token in tokens {
                let start = u32::try_from(text.len()).unwrap();
                text = text + token + gap;
                spans.push(Span { start, end: start + u32::try_from(token.len()).unwrap() });
            }
            hash_tokens("test", &text, spans.into_iter())
        };
        let long = "0123456789abcdefghijklmnopqrstuvwxyz";
        let lists: [&[&str]; 16] = [
            &[],
            &["a"],
            &["ab"],
            &["a", "b"],
            &["a", "b", "c"],
            &["ab", "c"],
            &["a", "bc"],
            &["\0"],
            &["\0", "\0"],
            &[&long[..15]],
            &[&long[..16]],
            &[&long[..17]],
            &[long],
            &[&long[..16], &long[16..]],
            &[&long[..17], &long[17..]],
            &[&long[..17], &long[17..], "a"],
        ];
        let hashes: std::collections::HashSet<_> = lists.iter().map(|l| hash("", l)).collect();
        assert_eq!(hashes.len(), lists.len());
        for l in lists {
            assert_eq!(hash(" ", l), hash("", l));
            assert_eq!(hash("/* a longer gap */", l), hash("", l));
        }
    }
}
