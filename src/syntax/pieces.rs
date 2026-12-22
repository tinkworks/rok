//! Lexes and parses one text in pieces, on several threads, into the tree that one thread gives.
//!
//! A text is cut only where a line begins with `fn`, `struct` or `enum`. Such a line starts an item unless it is
//! inside a block comment, or the parser was already as deep as it goes and takes the keyword as an
//! error. Nothing else may run past the end of its line: a token that could, such as a string with a
//! raw line break, would need a check like the comment's. An item's keyword elsewhere in a line, which a
//! string or a line comment can hold, is never a cut. Neither of the two can be seen from the cut, but the
//! piece before it can tell when it gets there: it ends in an open comment ([`Piece::open`]) or took the
//! keyword ([`Piece::overran`]). So every piece is parsed as if its cut were good, and the pieces are joined
//! in order: one that came out wrong is parsed again, together with those its text runs into. See
//! docs/syntax.md, "In pieces".

use std::num::NonZeroUsize;
use std::thread::{self, ScopedJoinHandle};

use super::code::Code;
use super::lexer::{self, IDENT};
use super::parser::Parser;
use super::tree::Node;
use super::{Diagnostic, Kind, MAX_DIAGNOSTICS, Span, Tokens, TooLarge, Tree, lex};

/// The least text worth a thread. A second one gains from about 48 KiB in all, measured
/// (bench/README.md), so it starts at 64.
const MIN_PIECE: usize = 32 * 1024;

/// How far past the ideal place to look for a cut. Without one there, the piece before gets longer.
const WINDOW: usize = MIN_PIECE;

/// Parses a whole file as [`super::parse`] does, on up to `threads` threads, the caller's included. The
/// tree is the same for any number. Files too small to gain use fewer threads than allowed, down to
/// one; to parse many files, give each its own thread and parse it with [`super::parse`].
pub fn parse_on(text: &str, threads: NonZeroUsize) -> Result<Tree, TooLarge> {
    let mut work = 0;
    let cuts = cuts(text, threads.get(), &mut work);
    parse_cut(text, &cuts, &mut work)
}

/// Parses `text` in one piece, on this thread.
pub(super) fn parse_whole(text: &str) -> Result<Tree, TooLarge> {
    Piece::parse(text, 0, text.len())?.into_tree()
}

/// Places to cut `text` into at most `threads` pieces of about the same length. Adds to `work` the bytes
/// it read.
fn cuts(text: &str, threads: usize, work: &mut usize) -> Vec<usize> {
    let b = text.as_bytes();
    let pieces = threads.min(b.len().wrapping_div(MIN_PIECE));
    let mut cuts = Vec::new();
    for i in 1..pieces {
        // Dividing first loses less than a byte a piece, and can't overflow.
        let ideal = b.len().checked_div(pieces).unwrap_or(0).saturating_mul(i);
        let end = ideal.saturating_add(WINDOW).min(b.len());
        let mut at = ideal.max(cuts.last().map_or(0, |&c: &usize| c.saturating_add(1)));
        while let Some(n) = b.get(at..end).and_then(|rest| rest.iter().position(|&c| c == b'\n')) {
            at = at.saturating_add(n).saturating_add(1);
            if item_keyword(b, at).is_some() {
                cuts.push(at);
                break;
            }
        }
        *work = work.saturating_add(at.min(end).saturating_sub(ideal));
    }
    cuts
}

/// The `fn`, `struct` or `enum` that begins a line at `at`: its kind and length.
pub(super) fn item_keyword(b: &[u8], at: usize) -> Option<(Kind, u32)> {
    if b.get(at.checked_sub(1)?) != Some(&b'\n') {
        return None;
    }
    let rest = b.get(at..)?;
    // One look at the first byte: most lines begin with none of the three.
    let (kind, word): (_, &[u8]) = match rest.first()? {
        b'e' => (Kind::EnumKw, b"enum"),
        b'f' => (Kind::FnKw, b"fn"),
        b's' => (Kind::StructKw, b"struct"),
        _ => return None,
    };
    let after = rest.strip_prefix(word)?;
    let whole = after.first().is_none_or(|&c| lexer::class(c) & IDENT == 0);
    whole.then_some((kind, u32::try_from(word.len()).ok()?))
}

/// Parses `text` cut at `cuts`, a thread for each piece. A cut that isn't at such a keyword, or
/// not after the one before it, is ignored: any `cuts` give the same tree. Adds to `work` the bytes it
/// read, once for each time.
pub(super) fn parse_cut(text: &str, cuts: &[usize], work: &mut usize) -> Result<Tree, TooLarge> {
    let b = text.as_bytes();
    if u32::try_from(b.len()).is_err() {
        return Err(TooLarge);
    }
    // Where each piece starts, and the end of the text.
    let mut bounds = vec![0];
    for &cut in cuts {
        if bounds.last().is_some_and(|&last| cut > last) && item_keyword(b, cut).is_some() {
            bounds.push(cut);
        }
    }
    bounds.push(b.len());
    // Every piece once, those that turn out not to count too.
    *work = work.saturating_add(b.len());
    if bounds.len() == 2 {
        return parse_whole(text);
    }
    let piece = |from, to| Piece::parse(text, from, to);
    let ranges = || bounds.iter().copied().zip(bounds.iter().copied().skip(1));

    let joined = thread::scope(|scope| {
        let mut others: Vec<Option<ScopedJoinHandle<'_, _>>> = Vec::new();
        for (from, to) in ranges().skip(1) {
            // Refused a thread, this one parses the piece when it gets there.
            others.push(thread::Builder::new().spawn_scoped(scope, move || piece(from, to)).ok());
        }
        let mut others = others.into_iter();
        let mut joined: Option<Piece> = None;
        // Everything before `done` is joined.
        let mut done = 0;
        for (i, (from, to)) in ranges().enumerate() {
            let ready = if i == 0 { None } else { others.next().flatten() };
            if from < done {
                // Part of a piece parsed again. The scope waits for its thread.
                continue;
            }
            let mut next = match ready {
                Some(thread) => thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))?,
                None => piece(from, to)?,
            };
            done = to;
            // Two tries: up to the first cut after the comment that ran over this one, then to the end
            // of the text, which is always right. So a byte is read a bounded number of times.
            for last_try in [false, true] {
                if done == b.len() || !(next.overran || next.open.is_some()) {
                    break;
                }
                done = b.len();
                if let (false, Some(open)) = (last_try, next.open) {
                    let end = lexer::comment_end(b, open);
                    *work = work.saturating_add(end.saturating_sub(open));
                    done = bounds.iter().copied().find(|&bound| bound >= end).unwrap_or(b.len());
                }
                next = piece(from, done)?;
                *work = work.saturating_add(done.saturating_sub(from));
            }
            match &mut joined {
                None if done == b.len() => joined = Some(next),
                None => joined = Some(Piece::with_room_for(b.len()).and(next, from)),
                Some(all) => all.append(&next, from),
            }
        }
        Ok(joined.unwrap_or_default())
    })?;
    joined.into_tree()
}

/// Part of a text, lexed and parsed alone. Its offsets and indexes count from its own start.
#[derive(Default)]
pub(super) struct Piece {
    /// The last token is `Eof` if the text ends here, else the keyword that starts the next piece.
    pub(super) tokens: Tokens,
    /// Without the `File` node.
    pub(super) nodes: Vec<Node>,
    /// The lexer's and the parser's, those that `limit` keeps.
    pub(super) diagnostics: Vec<Diagnostic>,
    /// How many more there were.
    pub(super) omitted: usize,
    /// Where in the whole text a comment starts that this piece doesn't close.
    pub(super) open: Option<usize>,
    /// The parser took the next piece's keyword as part of an item of this one.
    pub(super) overran: bool,
    /// Whether a node [is unchecked](Kind::is_unchecked).
    pub(super) unchecked: bool,
}

impl Piece {
    pub(super) fn parse(text: &str, from: usize, to: usize) -> Result<Self, TooLarge> {
        let own = text.get(from..to).unwrap_or_default();
        let mut tokens = lex(own)?;
        if let (Some((kind, len)), Some(last), Some(span)) =
            (item_keyword(text.as_bytes(), to), tokens.kinds.last_mut(), tokens.spans.last_mut())
        {
            *last = kind;
            span.end = span.end.saturating_add(len);
        }
        // An open comment runs to the end, so its error is the last.
        let open = tokens.errors.last().filter(|e| e.code == Code::OpenComment);
        let open = open.map(|e| from.saturating_add(e.span.start as usize));
        let mut p = Parser::new(&tokens, own);
        p.items();
        let (overran, unchecked) = (p.overran, p.unchecked);
        let nodes = std::mem::take(&mut p.nodes);
        let parsed = std::mem::take(&mut p.diagnostics);
        let mut diagnostics = std::mem::take(&mut tokens.errors);
        diagnostics.extend(parsed);
        diagnostics.sort_by_key(|d| d.span.start);
        let omitted = limit(&mut diagnostics);
        Ok(Piece { tokens, nodes, diagnostics, omitted, open, overran, unchecked })
    }

    /// The tree of a piece that is a whole text.
    pub(super) fn into_tree(mut self) -> Result<Tree, TooLarge> {
        let (Ok(end), Ok(_)) = (u32::try_from(self.tokens.kinds.len()), u32::try_from(self.nodes.len())) else {
            return Err(TooLarge);
        };
        self.nodes.push(Node { kind: Kind::File, start: 0, end, first: 0 });
        Ok(Tree { tokens: self.tokens, nodes: self.nodes, diagnostics: self.diagnostics, omitted: self.omitted, unchecked: self.unchecked })
    }

    /// Empty, with room for a text of `len` bytes: at most a token a byte, and Eof. Only address space
    /// until it is used, as in `lex`.
    fn with_room_for(len: usize) -> Self {
        let room = len.saturating_add(1);
        let tokens = Tokens { kinds: Vec::with_capacity(room), spans: Vec::with_capacity(room), errors: Vec::new() };
        Piece { tokens, nodes: Vec::with_capacity(room), ..Piece::default() }
    }

    fn and(mut self, next: Piece, at: usize) -> Self {
        self.append(&next, at);
        self
    }

    /// Adds the piece that starts at byte `at`, where this one ends.
    fn append(&mut self, next: &Piece, at: usize) {
        // The keyword this piece ended with is the next one's first token.
        self.tokens.kinds.pop();
        self.tokens.spans.pop();
        // The sums fit: the text is under 4 GiB, and more nodes than that are refused at the end.
        let index = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
        let (byte, token, node) = (index(at), index(self.tokens.kinds.len()), index(self.nodes.len()));
        let moved = |s: Span| Span { start: s.start.wrapping_add(byte), end: s.end.wrapping_add(byte) };
        self.tokens.kinds.extend_from_slice(&next.tokens.kinds);
        self.tokens.spans.extend(next.tokens.spans.iter().map(|&s| moved(s)));
        self.nodes.extend(next.nodes.iter().map(|n| Node {
            kind: n.kind,
            start: n.start.wrapping_add(token),
            end: n.end.wrapping_add(token),
            first: n.first.wrapping_add(node),
        }));
        // In order as they are: only the last errors of a piece can be at its end, on the keyword.
        self.diagnostics.extend(next.diagnostics.iter().map(|d| Diagnostic { span: moved(d.span), ..*d }));
        self.unchecked |= next.unchecked;
        self.omitted = self.omitted.saturating_add(next.omitted).saturating_add(limit(&mut self.diagnostics));
    }
}

/// Keeps the first `MAX_DIAGNOSTICS` about code and as many about comments, and says how many it dropped. Apart, so
/// that what is wrong with code never depends on its comments. The first ones of a text are among the first ones of
/// its pieces, so it doesn't matter whether pieces were limited before they are joined.
pub(super) fn limit(diagnostics: &mut Vec<Diagnostic>) -> usize {
    let all = diagnostics.len();
    if all > MAX_DIAGNOSTICS {
        let mut room = [MAX_DIAGNOSTICS; 2];
        diagnostics.retain(|d| {
            let room = &mut room[usize::from(d.in_comment())];
            let keep = *room > 0;
            *room = room.saturating_sub(1);
            keep
        });
        diagnostics.shrink_to_fit();
    }
    all.saturating_sub(diagnostics.len())
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;

    /// Cuts at every line that begins with an item's keyword.
    fn all_cuts(text: &str) -> Vec<usize> {
        (0..text.len()).filter(|&at| item_keyword(text.as_bytes(), at).is_some()).collect()
    }

    /// The tree of `text` cut at `cuts` is the one of a single piece. Returns the work.
    fn same(text: &str, cuts: &[usize]) -> usize {
        let mut work = 0;
        let cut = parse_cut(text, cuts, &mut work).unwrap();
        assert!(cut == parse(text).unwrap(), "cut at {cuts:?}: {text:?}");
        work
    }

    #[test]
    fn cuts_only_where_a_line_begins_with_an_item() {
        let b = b"fn a\nfn b\n fn c\nfnord\nstruct\nstructs\nfn(\nfn\nenum\n enum E\nenums\nenum{";
        let at: Vec<usize> = (0..=b.len()).filter(|&i| item_keyword(b, i).is_some()).collect();
        assert_eq!(at, [5, 22, 37, 41, 44, 63]);
    }

    /// One cut and two at every byte: in names, keywords, operators, comments and characters.
    #[test]
    fn a_cut_at_any_byte_gives_the_same_tree() {
        let text = "x é\nfn a() { 1 <<= 2 }\n/* é\nfn b() {}\n/*\nfn c() {} */ */ struct\nstruct S { a: b\n\
                    fn d(\nfn e() -> [\nfn\n// fn\nfn f() { ( }\n\"fn { /*\" \"\nfn h() { \"struct }\n/*\nfn g() {}\n";
        for a in 0..=text.len().saturating_add(1) {
            same(text, &[a]);
            for b in 0..=text.len() {
                same(text, &[a, b]);
            }
        }
        same(text, &all_cuts(text));
    }

    /// What the parser drops after an unfinished string ends at the next item, whichever piece that is in.
    #[test]
    fn a_cut_after_an_unfinished_string_changes_no_error() {
        let unfinished = "unterminated string";
        let ends = ["\n", "\r\n", "\n\n", "\n// c\n", "\n/* c */\n"];
        for line in [
            "\"abc",
            "g(\"abc);",
            "g(\"abc",
            "g(1, g(\"abc));",
            "g(g(g(\"abc,",
            "g([S { a: g(\"abc) }]);",
            "let s = [1, (\"abc;",
            "x[\"abc];",
            "if g(\"abc) {",
            "return -\"abc\\",
            "x = f\"abc;",
            "g(f\"\u{202E}abc\\q);",
        ] {
            for end in ends {
                for next in
                    ["fn b() { g(1 2) }", "struct S { a: b }", "fn", "struct", "fn (", "fn \"x", "fn f\"x\"", "struct \"x;", "fn b(\"x"]
                {
                    let text = format!("fn a() {{\n    {line}{end}{next}\nfn c() {{ {line}{end}{next}");
                    let cuts = all_cuts(&text);
                    assert!(cuts.len() >= 3, "{text:?}");
                    same(&text, &cuts);
                    for &cut in &cuts {
                        assert_eq!(same(&text, &[cut]), text.len());
                    }
                }
                // The first item has the string's own errors and its missing `}`: none about the list.
                let text = format!("fn a() {{\n    {line}{end}fn b() {{}}");
                let tree = parse_cut(&text, &all_cuts(&text), &mut 0).unwrap();
                let parsed = tree.diagnostics().iter().map(|d| d.message).filter(|m| m.starts_with("expected"));
                assert_eq!(parsed.collect::<Vec<_>>(), ["expected `}`"], "{text:?}");
                assert_eq!(tree.diagnostics().iter().filter(|d| d.message == unfinished).count(), 1, "{text:?}");
            }
        }
    }

    /// The error of an open comment is the lexer's last, whatever is in the comment.
    #[test]
    fn a_comment_with_a_text_direction_character_over_a_cut_is_seen() {
        for text in [
            "/* \u{202E}\nfn a() {}",
            "/*\nfn a() {} \u{2066} */\nfn b() {}",
            "fn a() { \"x\n/* \u{2066}\nfn b() {}\n\u{202E}*/\nfn c() {}",
        ] {
            assert!(same(text, &all_cuts(text)) > text.len(), "{text:?}");
        }
    }

    /// A comment over some cuts: the piece it starts in is parsed again up to the first cut after it, and
    /// the others are kept.
    #[test]
    fn a_comment_over_a_cut_costs_only_the_pieces_it_touches() {
        let item = "\nfn f() { g(1, 2) }";
        let text = format!("{0}\n/*{item}{item}{item}\n*/{0}", item.repeat(50));
        let cuts = all_cuts(&text);
        assert_eq!(cuts.len(), 103);
        let work = same(&text, &cuts);
        assert!(work > text.len() && work < text.len() + 9 * item.len(), "{work} for {}", text.len());
    }

    /// At the deepest level the parser takes the next token whatever it is, an item's keyword too.
    #[test]
    fn a_keyword_taken_at_the_deepest_level_is_not_a_cut() {
        let mut again = 0;
        for depth in 250..260 {
            for open in ["(", "{", "[", "-", "f(", "if "] {
                let text = format!("fn a() {{ {}\nfn b() {{}}\nstruct S {{}}\nfn c() {{}}", open.repeat(depth));
                again += usize::from(same(&text, &all_cuts(&text)) > text.len());
            }
        }
        // Once for each opener: at the one depth where the keyword is next.
        assert!(again >= 6, "{again}");
    }

    #[test]
    fn a_small_file_or_one_thread_is_one_piece() {
        let item = "\nfn f() { g(1, 2) }";
        let small = item.repeat(2 * MIN_PIECE / item.len());
        assert!(small.len() < 2 * MIN_PIECE);
        assert_eq!(cuts(&small, 16, &mut 0), []);
        let large = item.repeat(16 * MIN_PIECE / item.len() + 1);
        assert_eq!(cuts(&large, 1, &mut 0), []);
        for threads in [2, 3, 8, 16] {
            let cuts = cuts(&large, threads, &mut 0);
            assert_eq!(cuts.len(), threads - 1);
            assert_eq!(same(&large, &cuts), large.len());
        }
    }

    /// Whatever the text, a byte is lexed at most four times (its piece, the end of a comment, the pieces
    /// parsed again, the rest of the text parsed again), and once more by the search for cuts, which is bounded.
    #[test]
    fn the_work_grows_with_the_text() {
        let n = 20 * MIN_PIECE;
        let texts = [
            ("an open comment", format!("/*{}", "\nfn f() {}".repeat(n / 10))),
            ("nested open comments", "/*\nfn f() {}\n".repeat(n / 13)),
            ("a comment over every cut", "/*\nfn f() {}\n*/".repeat(n / 15)),
            ("comments of 40 KiB", format!("/*{}\n*/", "\nfn f() {}".repeat(4096)).repeat(n / 40_000)),
            ("open brackets", format!("fn f() {{ {}{}", "(".repeat(100_000), "\nfn f() {}".repeat(n / 10))),
            ("deep items", format!("\nfn f() {{ {}", "(".repeat(255)).repeat(n / 265)),
            ("open blocks", "\nfn f() {".repeat(n / 9)),
            ("one item", format!("fn f() {{{}}}", "\n    x = 1;".repeat(n / 11))),
            ("one line", "fn f() {} ".repeat(n / 10)),
            ("lines", "\n".repeat(n)),
            ("unfinished strings", "\nfn f() { g(g(\"abc));".repeat(n / 21)),
            ("prefixes", "\nfn f() { f\"\\q\" }".repeat(n / 17)),
            ("text-direction characters in an open comment", format!("/*{}", "\nfn f() {\u{202E}}".repeat(n / 13))),
        ];
        for (name, text) in texts {
            let one = parse(&text).unwrap();
            for threads in [2, 3, 8, 16] {
                let mut search = 0;
                let cuts = cuts(&text, threads, &mut search);
                assert!(search <= threads * WINDOW, "{name}, {threads} threads: {search}");
                let mut work = 0;
                assert!(parse_cut(&text, &cuts, &mut work).unwrap() == one, "{name}, {threads} threads");
                assert!(work <= 4 * text.len(), "{name}, {threads} threads: {work} for {}", text.len());
            }
        }
    }
}
