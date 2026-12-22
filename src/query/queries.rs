//! The queries: per definition its parse, its form without formatting, its signature and the stages after.

use std::sync::{Arc, OnceLock};

use super::db::{Db, DefId, Namespace, QueryKind};
use super::engine::{Cx, Cycle, Query, Value};
use super::hash::{ContentHash, StableHasher};
use super::store::{self, Codec, Persist};
use super::text::Text;
use crate::borrow;
use crate::check::{self, Ast, Checked, Env, Resolved, Sig};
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

    /// The tree and its words, for the checker, which names places by node.
    pub(crate) fn ast(&self) -> Option<Ast<'_>> {
        self.0.as_ref().map(|d| Ast::new(&d.tree, &d.text))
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
        let clean = Ast::new(&self.tree, &self.text).is_formattable();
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

    /// Which of the form's tokens begin an arm of a `when`, by their number in it. A line break may end an arm, so the tokens
    /// alone don't say: `A -> f` with `(b) -> 1` on the next line is two arms, and `A -> f(b) -> 1` is one with a mistake.
    /// In a definition with a mistake it is every token that begins a line: what is left out may end there.
    fn lines(&self) -> Vec<u32> {
        let tokens = self.tree.tokens();
        if !Ast::new(&self.tree, &self.text).is_formattable() {
            let form = self.form_indices(0, tokens.len()).zip(0..);
            return form.filter(|&(t, _)| tokens.breaks_line(self.text.as_bytes(), t)).map(|(_, n)| n).collect();
        }
        if !(0..tokens.len()).any(|t| tokens.kind(t) == Kind::WhenKw) {
            return Vec::new();
        }
        let nodes = (0..=self.tree.root().0).map(NodeId);
        let mut starts: Vec<usize> = nodes
            .filter(|&n| self.tree.kind(n) == Kind::Arm && self.tree.arm_begins(&self.text, n))
            .map(|n| self.tree.token_range(n).0)
            .collect();
        starts.sort_unstable();
        let mut starts = starts.into_iter().peekable();
        let form = self.form_indices(0, tokens.len()).zip(0..);
        form.filter_map(|(t, n)| starts.next_if(|&s| s <= t).map(|_| n)).collect()
    }

    /// The hash of the whole form. One in which no line matters has that of its tokens.
    fn hash(&self) -> ContentHash {
        let tokens = self.form_indices(0, self.tree.tokens().len()).map(|t| self.tree.tokens().span(t));
        let hash = hash_tokens("form", &self.text, tokens);
        let lines = self.lines();
        if lines.is_empty() {
            return hash;
        }
        let lines: Vec<u8> = lines.iter().flat_map(|n| n.to_le_bytes()).collect();
        StableHasher::new("form with lines").write_bytes(&hash.0).write_bytes(&lines).finish()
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
    /// The tree's shape is a function of the tokens and of where the arms of a `when` begin, so these are what is
    /// compared and hashed.
    fn same(&self, old: &Self) -> bool {
        let lines = |f: &Self| f.0.as_ref().map_or_default(|d| d.lines());
        self.is_gone() == old.is_gone() && self.all_tokens().eq(old.all_tokens()) && lines(self) == lines(old)
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.0.as_ref().map_or_else(absent, |d| *d.form_hash.get_or_init(|| d.hash()))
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
    encode(value, &|def, out| store::put_def(db, def, out))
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
                $decode(bytes, &|from| store::take_def(db, from))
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

/// The result of a query that only tests ask (probe.rs): a hash of what it read.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stage(pub(crate) ContentHash);

#[cfg(test)]
impl Value for Stage {
    fn same(&self, old: &Self) -> bool {
        self == old
    }

    fn fingerprint(&self, _: &Db) -> ContentHash {
        self.0
    }
}

#[cfg(test)]
impl Persist for Stage {
    fn write(&self, _: &Db, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.0);
    }

    fn read(_: &Db, bytes: &[u8]) -> Option<Self> {
        Some(Stage(ContentHash(bytes.try_into().ok()?)))
    }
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

/// The definition and the others, as borrow checking may read them.
struct Borrows<'c, 'db>(&'c mut Cx<'db>, DefId);

impl<'db> borrow::Structs<'db> for Borrows<'_, 'db> {
    fn signature(&mut self, def: DefId) -> Result<&'db Sig, Cycle> {
        self.0.get::<Signature>(def)
    }
}

impl<'db> borrow::Env<'db> for Borrows<'_, 'db> {
    fn name(&self, def: DefId) -> &'db str {
        self.0.def_name(def)
    }

    fn ast(&mut self) -> Result<Option<Ast<'db>>, Cycle> {
        Ok(self.0.get::<DefForm>(self.1)?.ast())
    }
}

/// Checks how a function uses values and references: reads its typed body and the signatures of what is in it.
pub(super) struct BorrowCheck;

impl Query for BorrowCheck {
    type Key = DefId;
    const KIND: QueryKind = QueryKind::BorrowCheck;

    fn execute(cx: &mut Cx<'_>, def: DefId) -> Result<Checked, Cycle> {
        let checked = cx.get::<TypeCheck>(def)?;
        borrow::check(checked, &mut Borrows(cx, def))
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
