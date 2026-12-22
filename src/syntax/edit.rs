//! The tree of a text after an edit, from the tree before it: only the items the edit touches are lexed
//! and parsed.
//!
//! It is the rule of `pieces.rs` again. A line that begins with `fn`, `struct` or `enum`, and is an item of the old
//! tree, is a place where the lexer and the parser start afresh. What is before the last one in front of
//! the edit reads the same text as before, up to and including that keyword, which is as far as it looks.
//! What is after the first one behind the edit reads the same text too, if the lexer and the parser get
//! there between two items: the piece between the two says so, as a piece of a file does. See
//! docs/syntax.md, "One item again".

use super::lexer;
use super::pieces::{Piece, item_keyword, limit};
use super::tree::Node;
use super::{Diagnostic, Kind, Span, TooLarge, Tree};

/// Where an item starts in the old text, or the text's start or end: its first token and byte.
#[derive(Clone, Copy, Debug)]
struct Place {
    token: usize,
    byte: usize,
}

impl Tree {
    /// Makes the tree of `old` the tree of `new`: the one that [`parse`](super::parse) gives, sooner if they
    /// differ in a few places close together. What changed is found by comparing the texts, so nobody has to
    /// say it, and nobody can say it wrong. `old` must be the text this is the tree of. After an error the tree is still the one of `old`.
    pub fn update(&mut self, old: &str, new: &str) -> Result<(), TooLarge> {
        self.update_counting(old, new, &mut 0)
    }

    /// Adds to `work` the bytes it lexed, or read to find where a comment ends, once for each time.
    pub(super) fn update_counting(&mut self, old: &str, new: &str, work: &mut usize) -> Result<(), TooLarge> {
        if u32::try_from(new.len()).is_err() {
            return Err(TooLarge);
        }
        let eof = self.tokens.len().saturating_sub(1);
        let length = self.tokens.span(eof).end as usize;
        // Where the errors that were left out are isn't known.
        if self.omitted > 0 || length != old.len() {
            *work = work.saturating_add(new.len());
            *self = Piece::parse(new, 0, new.len())?.into_tree()?;
            return Ok(());
        }
        let same = common_prefix(old.as_bytes(), new.as_bytes());
        if same == old.len() && same == new.len() {
            return Ok(());
        }
        let (old_rest, new_rest) = (old.as_bytes().get(same..), new.as_bytes().get(same..));
        let behind = common_suffix(old_rest.unwrap_or_default(), new_rest.unwrap_or_default());
        // Offsets behind the edit, from the one text to the other. Both lengths are at least `behind`.
        let moved = |byte: usize| byte.saturating_add(new.len()).saturating_sub(old.len());

        let from = self.last_item(new, same);
        let end = Place { token: eof, byte: old.len() };
        let next_item = |least: usize| self.first_item(new, least, moved).unwrap_or(end);
        let mut to = next_item(old.len().saturating_sub(behind));
        let mut piece = Piece::parse(new, from.byte, moved(to.byte))?;
        *work = work.saturating_add(moved(to.byte).saturating_sub(from.byte));
        // As in `pieces.rs`: once more up to the first item after a comment that ran over this one, then to the
        // end of the text, which is always right.
        for last_try in [false, true] {
            if to.token == eof || !(piece.overran || piece.open.is_some()) {
                break;
            }
            to = end;
            if let (false, Some(open)) = (last_try, piece.open) {
                let closed = lexer::comment_end(new.as_bytes(), open);
                *work = work.saturating_add(closed.saturating_sub(open));
                // It ran past `to`, so it ends behind the edit.
                to = next_item(closed.saturating_add(old.len()).saturating_sub(new.len()));
            }
            piece = Piece::parse(new, from.byte, moved(to.byte))?;
            *work = work.saturating_add(moved(to.byte).saturating_sub(from.byte));
        }
        self.replace(from, to, piece, old.len(), new.len())
    }

    /// The nodes that end before token `t` or at it. They are in the order of their ends.
    fn nodes_up_to(&self, t: usize) -> usize {
        self.nodes.partition_point(|n| n.end as usize <= t)
    }

    /// Whether the keyword that is token `t` starts an item. All do, but for one in an `Error` node: taken as an
    /// error as deep as the parser goes, or part of a form that isn't built yet, as after `pub` or in an `impl`.
    fn starts_item(&self, t: usize) -> bool {
        self.nodes.get(self.nodes_up_to(t)).is_some_and(|n| n.kind != Kind::Error || n.start as usize > t)
    }

    /// The last item that begins a line at or before byte `same`, up to which the texts are the same, and
    /// still does in `new`. The text's start if there is none.
    fn last_item(&self, new: &str, same: usize) -> Place {
        let mut t = self.tokens.spans.partition_point(|s| s.start as usize <= same);
        while let Some(i) = self.tokens.kinds.get(..t).and_then(|kinds| kinds.iter().rposition(|&k| is_keyword(k))) {
            let byte = self.tokens.span(i).start as usize;
            if self.is_item_of(new, i, byte) {
                return Place { token: i, byte };
            }
            t = i;
        }
        Place { token: 0, byte: 0 }
    }

    /// The first item at or after byte `least`, from which on the texts are the same, that begins a line in
    /// `new`, where it is `moved`.
    fn first_item(&self, new: &str, least: usize, moved: impl Fn(usize) -> usize) -> Option<Place> {
        let mut t = self.tokens.spans.partition_point(|s| (s.start as usize) < least);
        while let Some(n) = self.tokens.kinds.get(t..).and_then(|kinds| kinds.iter().position(|&k| is_keyword(k))) {
            let i = t.saturating_add(n);
            let byte = self.tokens.span(i).start as usize;
            if self.is_item_of(new, i, moved(byte)) {
                return Some(Place { token: i, byte });
            }
            t = i.saturating_add(1);
        }
        None
    }

    fn is_item_of(&self, new: &str, t: usize, byte: usize) -> bool {
        item_keyword(new.as_bytes(), byte).is_some_and(|(kind, _)| kind == self.tokens.kind(t)) && self.starts_item(t)
    }

    /// Puts `piece` in place of what is from `from` to `to`, and moves what is after it.
    fn replace(&mut self, from: Place, to: Place, piece: Piece, old_len: usize, new_len: usize) -> Result<(), TooLarge> {
        let index = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
        let at_end = to.byte == old_len;
        // The `File` node stays last.
        let last = self.nodes.len().saturating_sub(1);
        let (first, next) = (self.nodes_up_to(from.token).min(last), self.nodes_up_to(to.token).min(last));
        let first = if from.token == 0 { 0 } else { first };
        let next = if at_end { last } else { next };
        let nodes = first.saturating_add(piece.nodes.len());
        if u32::try_from(nodes.saturating_add(self.nodes.len()).saturating_sub(next)).is_err() {
            return Err(TooLarge);
        }

        // An error at an item's keyword is about the item before it: an item takes its keyword first.
        let kept = if from.byte == 0 { 0 } else { self.diagnostics.partition_point(|d| d.span.start as usize <= from.byte) };
        let gone = if at_end { self.diagnostics.len() } else { self.diagnostics.partition_point(|d| d.span.start as usize <= to.byte) };

        // The piece's last token is the one at `to`, which is here already.
        let count = piece.tokens.kinds.len().saturating_sub(1);
        let tokens = from.token.saturating_add(count);
        // Added wrapping, so that they can be negative. What they give fits: it is an offset into the new text,
        // or an index of a token or a node of it.
        let byte = index(new_len).wrapping_sub(index(old_len));
        let token = index(tokens).wrapping_sub(index(to.token));
        let node = index(nodes).wrapping_sub(index(next));
        let shifted = |s: Span, by: u32| Span { start: s.start.wrapping_add(by), end: s.end.wrapping_add(by) };
        let shift = |n: Node, tokens: u32, nodes: u32| Node {
            kind: n.kind,
            start: n.start.wrapping_add(tokens),
            end: n.end.wrapping_add(tokens),
            first: n.first.wrapping_add(nodes),
        };

        let start = index(from.byte);
        self.tokens.kinds.splice(from.token..to.token, piece.tokens.kinds.into_iter().take(count));
        self.tokens.spans.splice(from.token..to.token, piece.tokens.spans.into_iter().take(count).map(|s| shifted(s, start)));
        if byte != 0 {
            let spans = self.tokens.spans.iter_mut().skip(tokens);
            spans.for_each(|s| *s = shifted(*s, byte));
        }
        let (before, under) = (index(from.token), index(first));
        self.nodes.splice(first..next, piece.nodes.into_iter().map(|n| shift(n, before, under)));
        if token != 0 || node != 0 {
            self.nodes.iter_mut().skip(nodes).for_each(|n| *n = shift(*n, token, node));
        }
        if let Some(root) = self.nodes.last_mut() {
            *root = Node { kind: Kind::File, start: 0, end: index(self.tokens.kinds.len()), first: 0 };
        }
        self.unchecked = (self.unchecked || piece.unchecked) && self.nodes.iter().any(|n| n.kind.is_unchecked());
        let errors = kept.saturating_add(piece.diagnostics.len());
        self.diagnostics.splice(kept..gone, piece.diagnostics.into_iter().map(|d| Diagnostic { span: shifted(d.span, start), ..d }));
        self.diagnostics.iter_mut().skip(errors).for_each(|d| d.span = shifted(d.span, byte));
        self.omitted = piece.omitted.saturating_add(limit(&mut self.diagnostics));
        Ok(())
    }
}

fn is_keyword(kind: Kind) -> bool {
    matches!(kind, Kind::EnumKw | Kind::FnKw | Kind::StructKw)
}

/// Bytes compared at once, which the compiler vectorizes.
const BLOCK: usize = 64;

/// How many bytes `a` and `b` start with that are the same.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let blocks = a.as_chunks::<BLOCK>().0.iter().zip(b.as_chunks::<BLOCK>().0).take_while(|(a, b)| a == b).count();
    let same = blocks.saturating_mul(BLOCK);
    let rest = |t: &'_ [u8]| t.len().min(same);
    let (a, b) = (a.get(rest(a)..).unwrap_or_default(), b.get(rest(b)..).unwrap_or_default());
    same.saturating_add(a.iter().zip(b).take_while(|(a, b)| a == b).count())
}

/// How many bytes `a` and `b` end with that are the same.
fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    let blocks = a.as_rchunks::<BLOCK>().1.iter().rev().zip(b.as_rchunks::<BLOCK>().1.iter().rev());
    let same = blocks.take_while(|(a, b)| a == b).count().saturating_mul(BLOCK);
    let head = |t: &[u8]| t.len().saturating_sub(same);
    let (a, b) = (a.get(..head(a)).unwrap_or_default(), b.get(..head(b)).unwrap_or_default());
    same.saturating_add(a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count())
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;

    /// Updates the tree of `old` to `new` and compares it with a full parse. Returns the work.
    fn same(old: &str, new: &str) -> usize {
        let mut work = 0;
        let mut tree = parse(old).unwrap();
        tree.update_counting(old, new, &mut work).unwrap();
        assert!(tree == parse(new).unwrap(), "from {old:?}\nto {new:?}");
        work
    }

    #[test]
    fn common_ends_are_found_at_every_length() {
        for len in 0..200 {
            let a = vec![b'a'; len];
            assert_eq!((common_prefix(&a, &a), common_suffix(&a, &a)), (len, len));
            for at in 0..len {
                let mut b = a.clone();
                b[at] = b'b';
                assert_eq!((common_prefix(&a, &b), common_suffix(&a, &b)), (at, len - at - 1));
                assert_eq!((common_prefix(&a, &a[..at]), common_suffix(&a[..at], &a)), (at, at));
            }
        }
    }

    /// Every byte removed, and these put at every byte, of a text with every kind of trouble.
    #[test]
    fn an_edit_at_any_byte_gives_the_tree_of_a_full_parse() {
        let text = "x \nfn a() { 1 <<= 2 }\n/* \nfn b() {}\n/*\nfn c() {} */ */ struct\nstruct S { a: b\n\
                    fn d(\nfn e() -> [\nfn\n// fn\nfn f() { ( }\n\"fn { /*\" \"\nfn h() { \"struct }\n/*\nfn g() {}\n*/\nfn i() {}";
        for at in 0..=text.len() {
            let (before, after) = text.split_at(at);
            for new in ["fn", "\nfn ", "\nstruct T {}\n", "/*", "*/", "\"", "\n", "x", "{", "}", "//", "é", "#", "\u{FEFF}"] {
                let new = format!("{before}{new}{after}");
                same(text, &new);
                same(&new, text);
            }
            for n in 1..=8.min(after.len()) {
                same(text, &format!("{before}{}", &after[n..]));
            }
            same(text, before);
            same(before, text);
            same(text, after);
            same(after, text);
        }
    }

    /// The parser may take an item's keyword as an error at its deepest: then it starts no item, before the
    /// edit or after it.
    #[test]
    fn a_keyword_taken_at_the_deepest_level_starts_no_item() {
        for depth in 250..260 {
            for open in ["(", "{", "[", "-", "f(", "if "] {
                let deep = |n: usize| format!("fn a() {{}}\nfn b() {{ {}\nfn c() {{ x }}\nstruct S {{}}\nfn d() {{}}", open.repeat(n));
                let text = deep(depth);
                same(&text, &deep(depth + 1));
                same(&deep(depth + 1), &text);
                same(&text, &text.replace('x', "y + 1"));
                same(&text, &text.replace("struct S", "fn e() {}\nstruct S"));
            }
        }
    }

    /// Behind the braces of an f-string the lexer isn't between two items, so an `fn` in them starts none.
    #[test]
    fn a_keyword_in_the_braces_of_a_string_starts_no_item() {
        for before in ["struct ", "x ", "fn a() { ", "fn a() -> ", "fn a(", "pub ", "enum A { b ", "const A: ", "when ", "|x "] {
            for rest in ["fn \"\nfn c() {}", "fn b() {}\"\nfn c() {}", "struct B}\"\nfn c() {}"] {
                let (text, new) = (format!("{before}f\"a{{{rest}"), format!("{before}/\n{rest}"));
                same(&text, &new);
                same(&new, &text);
            }
        }
    }

    #[test]
    fn an_edit_reads_only_the_items_it_touches() {
        let item = "\nfn f() { g(1, 2) }";
        let text = item.repeat(1000);
        let edit = |at: usize, new: &str| {
            let at = item.len() * 500 + at;
            format!("{}{new}{}", &text[..at], &text[at..])
        };
        // In a body, in the name, between two items, and one more item.
        for (at, new) in [(12, "3 + "), (4, "oo"), (0, "\n\n// c"), (1, "fn h() {}\n"), (17, "{")] {
            let work = same(&text, &edit(at, new));
            assert!(work <= 2 * item.len() + new.len(), "{at}, {new:?}: {work}");
        }
        // At a keyword: it belongs to the item before it too.
        for (at, new) in [(1, "x"), (2, "x"), (3, "x"), (1, " ")] {
            let work = same(&text, &edit(at, new));
            assert!(work <= 3 * item.len(), "{at}, {new:?}: {work}");
        }
        // A comment that ends ten items later: what is behind it stays.
        let closed = format!("{}*/{}", &text[..item.len() * 510], &text[item.len() * 510..]);
        let at = item.len() * 500 + 1;
        let work = same(&closed, &format!("{}/*{}", &closed[..at], &closed[at..]));
        assert!(work <= 30 * item.len(), "{work}");
        // One that never ends takes the rest of the text, and nothing before it.
        let work = same(&text, &edit(1, "/*"));
        assert!((500 * item.len()..=2 * 510 * item.len()).contains(&work), "{work}");
        assert_eq!(same(&text, &text), 0);
        // An `enum` begins an item as well as they do.
        let item = "\nenum E { A, B }";
        let (before, after) = (item.repeat(500), item.repeat(500));
        let work = same(&format!("{before}{after}"), &format!("{before}{}{after}", item.replace('A', "A(a: b)")));
        assert!(work <= 5 * item.len(), "{work}");
    }

    /// An `fn (` in a closure's parameters is a type, and an item once it begins a line.
    #[test]
    fn a_function_type_in_a_closure_that_comes_to_begin_a_line_starts_an_item() {
        for text in [
            "fn f() { g(|h: fn(i64)| 1); }",
            "fn f() { g(|h: fn(i64) -> i64| { h(1) }); }\nfn g() {}",
            "fn{|fn({",
            "impl A { fn f(g: i64) { 1 } }",
            "fn f() -> fn(i64) -> i64 { g(1) }",
        ] {
            let at = text.rfind("fn(").or(text.rfind("fn f")).unwrap();
            for gap in ["\n", "\n    "] {
                let new = format!("{}{gap}{}", &text[..at], &text[at..]);
                same(text, &new);
                same(&new, text);
            }
            same(&format!("{}\n    {}", &text[..at], &text[at..]), &format!("{}\n{}", &text[..at], &text[at..]));
        }
    }

    #[test]
    fn a_text_of_another_length_than_the_trees_is_parsed_whole() {
        let mut tree = parse("fn f() {}").unwrap();
        tree.update("fn f", "fn g() {}").unwrap();
        assert_eq!(tree, parse("fn g() {}").unwrap());
    }
}
