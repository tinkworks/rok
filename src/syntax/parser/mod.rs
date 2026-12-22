//! Tokens to a tree, by recursive descent with precedence climbing. The grammar is in docs/syntax.md.
//!
//! Nodes are pushed when they finish, so a parent comes after its children (postorder) and an
//! operator can wrap the operand already parsed without moving anything. The parser never stops at an
//! error: it records it, skips or wraps what it can't place in an `Error` node, and goes on, so every
//! token ends up in the tree.

mod exprs;
mod first_line;
mod items;
mod patterns;
mod types;

use super::code::{Code, Problem};
use super::tree::Node;
use super::{Diagnostic, Kind, Tokens};
use items::ends_garbage;

/// How deep expressions, types and blocks may nest before the parser stops descending. Past it the
/// next token goes in an `Error` node: random input can nest a million parentheses, and the stack can't.
pub(super) const MAX_DEPTH: u32 = 256;

#[expect(clippy::struct_excessive_bools, reason = "each is one thing about where the parser is")]
pub(super) struct Parser<'t> {
    kinds: &'t [Kind],
    tokens: &'t Tokens,
    /// The text the tokens' spans are in, a piece's own if it is one, read only where a string has an error.
    text: &'t [u8],
    /// How many of the tokens' errors end before the last string looked at.
    passed: usize,
    /// The current token, at most `eof`. Everything before it is consumed.
    pos: usize,
    /// The last token: `Eof`, or the keyword that starts the next piece, seen but not taken.
    eof: usize,
    depth: u32,
    /// The last token was taken though it isn't `Eof`: it belongs to the next piece of the text.
    pub(super) overran: bool,
    /// There is a node that [is unchecked](Kind::is_unchecked).
    pub(super) unchecked: bool,
    pub(super) nodes: Vec<Node>,
    pub(super) diagnostics: Vec<Diagnostic>,
    /// One more than the last token with an error of the parser, or 0.
    reported: usize,
    /// The condition being read has a struct literal without its parentheses: `condition`.
    bare: bool,
    /// The operand being read is a range's: another `..` belongs to the same mistake, and has no error of its own.
    in_range: bool,
    /// In an arm of a `when`, and in no bracket inside it: a line break may end the expression (`patterns.rs`).
    by_line: bool,
    /// The marks of an `else if` chain, kept between chains so that an `if` allocates nothing.
    if_marks: Vec<Mark>,
}

#[derive(Clone, Copy)]
struct Mark {
    node: usize,
    token: usize,
}

fn starts_item(kind: Kind) -> bool {
    matches!(kind, Kind::EnumKw | Kind::FnKw | Kind::StructKw)
}

/// Tokens a failed expression or type leaves for its caller instead of wrapping them as errors.
fn recovers(kind: Kind) -> bool {
    starts_item(kind)
        || matches!(kind, Kind::Eof | Kind::Semi | Kind::Comma | Kind::RParen | Kind::RBracket | Kind::RBrace | Kind::LBrace | Kind::Eq)
}

impl<'t> Parser<'t> {
    pub(super) fn new(tokens: &'t Tokens, text: &'t str) -> Self {
        let eof = tokens.kinds.len().saturating_sub(1);
        // About three nodes for every four tokens in code; at most one more per token is rare. Reserving
        // a node per token costs address space, not memory, and saves copying the array as it grows.
        let nodes = Vec::with_capacity(tokens.kinds.len().saturating_add(1));
        Parser {
            kinds: &tokens.kinds,
            tokens,
            text: text.as_bytes(),
            passed: 0,
            pos: 0,
            eof,
            depth: 0,
            overran: false,
            unchecked: false,
            nodes,
            diagnostics: Vec::new(),
            reported: 0,
            bare: false,
            in_range: false,
            by_line: false,
            if_marks: Vec::new(),
        }
    }

    /// Parses items up to the last token. The caller adds the `File` node.
    pub(super) fn items(&mut self) {
        while self.pos < self.eof {
            match self.current() {
                Kind::FnKw => self.fn_item(),
                Kind::StructKw => self.struct_item(),
                Kind::EnumKw => self.enum_item(),
                _ if self.at_unbuilt_item() => self.unbuilt_item(),
                _ if self.clause_word().is_some() => self.error_until(ends_garbage, Problem::MisplacedClause),
                _ => self.error_until(ends_garbage, Problem::ExpectedItem),
            }
        }
    }

    // Cursor.

    #[inline]
    fn current(&self) -> Kind {
        self.kinds.get(self.pos).copied().unwrap_or(Kind::Eof)
    }

    #[inline]
    fn at(&self, kind: Kind) -> bool {
        self.current() == kind
    }

    /// The `n`th token after the current one. It may not be past the last token: in a piece of a text that is
    /// the next piece's keyword, and what one thread would see after it isn't known here (`pieces.rs`).
    #[inline]
    fn nth(&self, n: usize) -> Kind {
        debug_assert!(self.pos.saturating_add(n) <= self.eof, "looks past the end of a piece");
        self.kinds.get(self.pos.saturating_add(n).min(self.eof)).copied().unwrap_or(Kind::Eof)
    }

    #[inline]
    fn bump(&mut self) {
        if self.pos < self.eof {
            self.pos = self.pos.saturating_add(1);
        } else {
            // The last token stays. Taking a keyword that isn't this piece's has to be noticed, and only
            // `error_token` can, so that nothing else pays for the check.
            debug_assert!(self.overran || self.at(Kind::Eof), "took the next piece's keyword");
        }
    }

    #[inline]
    fn eat(&mut self, kind: Kind) -> bool {
        let here = self.at(kind);
        if here {
            self.bump();
        }
        here
    }

    fn expect(&mut self, kind: Kind, problem: Problem) {
        if !self.at(kind) {
            self.missing(problem);
        } else if !matches!(kind, Kind::RParen | Kind::RBracket | Kind::RBrace) || !self.statement_swallowed() {
            self.bump();
        }
    }

    /// The `,` before another element, unless the statement has ended.
    #[inline]
    fn eat_comma(&mut self) -> bool {
        self.at(Kind::Comma) && !self.statement_swallowed() && self.eat(Kind::Comma)
    }

    // Nodes.

    /// A token or node index as stored. Token indexes always fit, since a text is under 4 GiB; a node
    /// index that doesn't is caught once, at the end, by `Piece::into_tree`.
    #[inline]
    fn index(i: usize) -> u32 {
        u32::try_from(i).unwrap_or(u32::MAX)
    }

    #[inline]
    fn start(&self) -> Mark {
        Mark { node: self.nodes.len(), token: self.pos }
    }

    /// Ends the node begun at `m`: the tokens consumed since. One that consumed nothing is empty, before
    /// the current token, so that it stays inside its parent.
    #[inline]
    fn finish(&mut self, m: Mark, kind: Kind) {
        let node = Node { kind, start: Self::index(m.token), end: Self::index(self.pos), first: Self::index(m.node) };
        self.nodes.push(node);
    }

    /// Records an error at the current token, unless it has one: what else is missing before one token, as
    /// each bracket still open at the end of an item, is most likely the same mistake. An item starts by
    /// taking its keyword, so this never depends on the piece before.
    #[cold]
    #[inline(never)]
    fn error(&mut self, problem: Problem) {
        self.error_at(self.pos, problem);
    }

    fn error_at(&mut self, token: usize, problem: Problem) {
        let span = self.tokens.span(token);
        // A character no token has, a string with a reserved prefix, and what is wrong with a form that isn't built
        // yet have the lexer's error.
        let known = match self.tokens.kind(token) {
            Kind::ErrorToken => true,
            Kind::Str => self.text.get(span.start as usize) != Some(&b'"'),
            Kind::Char | Kind::FStr | Kind::FStrStart => {
                // The lexer's errors are in the order of their ends.
                let errors = &self.tokens.errors;
                let first = errors.partition_point(|d| d.span.end <= span.start);
                errors.get(first).is_some_and(|d| d.span.start < span.end)
            }
            _ => false,
        };
        let next = token.saturating_add(1);
        if !known && self.reported != next {
            self.reported = next;
            self.diagnostics.push(Diagnostic::new(span, problem));
        }
    }

    /// Records that something isn't there before the current token. Not right after an unfinished string,
    /// which has its error and may have swallowed it. This looks back over one token only, and an item takes
    /// its keyword before it misses anything, so a piece of a text never needs the one before it.
    #[cold]
    #[inline(never)]
    fn missing(&mut self, problem: Problem) {
        if self.unfinished_string().is_none() {
            self.error(problem);
        }
    }

    /// The text of the string that ends with the token before the current one, if its closing quote is missing.
    #[inline]
    fn unfinished_string(&mut self) -> Option<&'t [u8]> {
        if self.tokens.errors.is_empty() { None } else { self.find_unfinished_string() }
    }

    #[inline(never)]
    fn find_unfinished_string(&mut self) -> Option<&'t [u8]> {
        let errors = &self.tokens.errors;
        let last = self.pos.checked_sub(1)?;
        // The lexer's errors are in the order of their ends, and an unfinished string's ends with it. The
        // parser only goes forward, so it passes each error once.
        let span = self.tokens.span(last);
        while errors.get(self.passed).is_some_and(|d| d.span.end < span.end) {
            self.passed = self.passed.saturating_add(1);
        }
        let mut here = errors.get(self.passed..)?.iter().take_while(|d| d.span.end == span.end);
        let open = here.find(|d| d.code == Code::OpenString || d.ends_format_string())?;
        self.text.get(open.span.start as usize..open.span.end as usize)
    }

    /// Whether an unfinished string that was just read ends in `;`: its statement ended on that line.
    #[inline]
    fn statement_swallowed(&mut self) -> bool {
        self.unfinished_string().is_some_and(|s| s.trim_ascii_end().ends_with(b";"))
    }

    /// Records an error and puts the current token in an `Error` node.
    fn error_token(&mut self, problem: Problem) {
        self.error(problem);
        if self.pos >= self.eof && !self.at(Kind::Eof) {
            self.overran = true;
        }
        let m = self.start();
        self.skip();
        self.finish(m, Kind::Error);
    }

    /// Passes over characters no token has, which have their errors: what was expected may follow them.
    fn unknown(&mut self, problem: Problem) {
        while self.at(Kind::ErrorToken) {
            self.error_token(problem);
        }
    }

    /// Records an error and puts tokens in one `Error` node up to one that `stop` accepts.
    fn error_until(&mut self, stop: fn(Kind) -> bool, problem: Problem) {
        self.error(problem);
        let m = self.start();
        self.skip();
        while !self.at(Kind::Eof) && !stop(self.current()) {
            self.skip();
        }
        self.finish(m, Kind::Error);
    }

    /// Goes one level deeper, or, past `MAX_DEPTH`, wraps the current token as an error and refuses.
    #[inline]
    fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            if self.at(Kind::Eof) {
                self.error(Problem::TooDeep);
            } else {
                self.error_token(Problem::TooDeep);
            }
            return false;
        }
        self.depth = self.depth.saturating_add(1);
        true
    }

    #[inline]
    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// `open elem (, elem)* ,? close`, the open token current. Wraps what can't start an element as an
    /// error, and stops early at a token that `stop` accepts.
    fn list(&mut self, close: Kind, starts: fn(Kind) -> bool, stop: fn(Kind) -> bool, elem: fn(&mut Self), problem: Problem) {
        self.bump();
        let outer = std::mem::replace(&mut self.by_line, false);
        while !self.at(close) && !self.at(Kind::Eof) && !stop(self.current()) {
            if starts(self.current()) {
                elem(self);
            } else if !self.no_element(problem) {
                continue;
            }
            if self.at(close) {
                break;
            }
            if !self.eat_comma() {
                // What can't be an element ends the list: its bracket is missing, not a `,`. A character no token
                // has is passed over, and the element after it is still the list's.
                if self.statement_swallowed() || !(starts(self.current()) || self.at(Kind::ErrorToken)) {
                    break;
                }
                self.missing(Problem::MissingComma);
            }
        }
        self.by_line = outer;
        self.expect(close, missing_close(close));
    }

    /// Puts what can't start an element in an `Error` node. Whether it stands for one: a reserved word does.
    #[cold]
    #[inline(never)]
    fn no_element(&mut self, problem: Problem) -> bool {
        let reserved = self.current().is_reserved();
        self.error_token(if reserved { Problem::ReservedWord } else { problem });
        reserved
    }

    /// A name, or an error that it is missing or a reserved word. The word is taken as the name it was meant to be.
    #[inline]
    fn name(&mut self, problem: Problem) {
        if !self.eat(Kind::Ident) {
            self.no_name(problem);
        }
    }

    #[cold]
    #[inline(never)]
    fn no_name(&mut self, problem: Problem) {
        let old = matches!(
            self.current(),
            Kind::BreakKw
                | Kind::ContinueKw
                | Kind::ElseKw
                | Kind::FalseKw
                | Kind::IfKw
                | Kind::LetKw
                | Kind::LoopKw
                | Kind::MutKw
                | Kind::ReturnKw
                | Kind::TrueKw
                | Kind::WhileKw
        );
        // One of these is likelier to start what comes after a name that is missing, unless this follows it.
        let after_name = || matches!(self.nth(1), Kind::Colon | Kind::Eq | Kind::Comma | Kind::Semi | Kind::LParen | Kind::RParen);
        if self.current().is_reserved() || old && after_name() {
            self.error_token(Problem::ReservedWord);
        } else {
            self.missing(problem);
        }
    }

    /// Whether the reserved word here stands where only a name can: what follows it goes on with a value.
    fn used_as_name(&self) -> bool {
        matches!(
            self.nth(1),
            Kind::Eq
                | Kind::EqEq
                | Kind::Neq
                | Kind::PlusEq
                | Kind::MinusEq
                | Kind::StarEq
                | Kind::SlashEq
                | Kind::Plus
                | Kind::Colon
                | Kind::Comma
                | Kind::Semi
                | Kind::Dot
                | Kind::RParen
                | Kind::RBracket
                | Kind::RBrace
        )
    }

    /// The text of the current token if it is a name: a word that is special only in its place is one.
    fn word(&self) -> Option<&'t [u8]> {
        self.word_at(self.pos)
    }

    fn word_at(&self, token: usize) -> Option<&'t [u8]> {
        if self.kinds.get(token) != Some(&Kind::Ident) {
            return None;
        }
        let span = self.tokens.span(token);
        self.text.get(span.start as usize..span.end as usize)
    }

    /// An `fn`, `struct` or `enum` that starts an item here. Where a type may be, `fn (` is one, unless it begins a line: there it
    /// is an item, so that nobody has to look past the keyword that a piece of the text ends with.
    fn at_item(&self) -> bool {
        starts_item(self.current()) && !self.at_fn_type()
    }

    fn at_fn_type(&self) -> bool {
        self.at(Kind::FnKw) && !self.begins_line() && self.nth(1) == Kind::LParen
    }

    fn begins_line(&self) -> bool {
        let before = (self.tokens.span(self.pos).start as usize).checked_sub(1);
        before.is_none_or(|i| self.text.get(i) == Some(&b'\n'))
    }

    /// Takes a token that goes into an `Error` node, and with the start of an f-string all of it: no item starts at an
    /// `fn` in its braces, where the lexer isn't between two items either (`edit.rs`).
    fn skip(&mut self) {
        let format_string = self.at(Kind::FStrStart);
        self.bump();
        if format_string {
            self.rest_of_format_string();
        }
    }

    /// The rest of an f-string whose first token was just taken: to its end or, unfinished, its line's.
    fn rest_of_format_string(&mut self) {
        let mut open = 1usize;
        while open > 0 && !self.at(Kind::Eof) {
            let gap = self.tokens.trivia_before(self.pos);
            if self.text.get(gap.start as usize..gap.end as usize).is_some_and(|gap| gap.iter().any(|c| matches!(c, b'\n' | b'\r'))) {
                return;
            }
            match self.current() {
                Kind::FStrStart => open = open.saturating_add(1),
                Kind::FStrEnd => open = open.saturating_sub(1),
                _ => {}
            }
            self.bump();
        }
    }
}

/// A name, or a reserved word in the place of one.
fn starts_name(kind: Kind) -> bool {
    kind == Kind::Ident || kind.is_reserved()
}

fn missing_close(close: Kind) -> Problem {
    match close {
        Kind::RParen => Problem::MissingRParen,
        Kind::RBracket => Problem::MissingRBracket,
        _ => Problem::MissingRBrace,
    }
}
