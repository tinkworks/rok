//! Tokens to a tree, by recursive descent with precedence climbing. The grammar is in docs/syntax.md.
//!
//! Nodes are pushed when they finish, so a parent comes after its children (postorder) and an
//! operator can wrap the operand already parsed without moving anything. The parser never stops at an
//! error: it records it, skips or wraps what it can't place in an `Error` node, and goes on, so every
//! token ends up in the tree.

use super::code::{Code, Problem};
use super::tree::Node;
use super::{Diagnostic, Kind, Tokens};

/// How deep expressions, types and blocks may nest before the parser stops descending. Past it the
/// next token goes in an `Error` node: random input can nest a million parentheses, and the stack can't.
pub(super) const MAX_DEPTH: u32 = 256;

pub(super) struct Parser<'t> {
    kinds: &'t [Kind],
    tokens: &'t Tokens,
    /// The text the tokens' spans are in, a piece's own if it is one, read only where a string has an error.
    text: &'t [u8],
    /// How many of the tokens' errors end before the last string looked at.
    passed: usize,
    /// The current token, at most `eof`. Everything before it is consumed.
    pos: usize,
    /// The last token: `Eof`, or the `fn` or `struct` that starts the next piece, seen but not taken.
    eof: usize,
    depth: u32,
    /// The last token was taken though it isn't `Eof`: it belongs to the next piece of the text.
    pub(super) overran: bool,
    pub(super) nodes: Vec<Node>,
    pub(super) diagnostics: Vec<Diagnostic>,
    /// One more than the last token with an error of the parser, or 0.
    reported: usize,
    /// The condition being read has a struct literal without its parentheses: `condition`.
    bare: bool,
    /// The operand being read is a range's: another `..` belongs to the same mistake, and has no error of its own.
    in_range: bool,
    /// The marks of an `else if` chain, kept between chains so that an `if` allocates nothing.
    if_marks: Vec<Mark>,
}

#[derive(Clone, Copy)]
struct Mark {
    node: usize,
    token: usize,
}

/// Whether a struct literal may start here: not in an `if` or `while` condition, where `{` opens the body.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Structs {
    Allowed,
    Forbidden,
}

/// Left and right binding power of a binary operator; right below left is right-associative.
fn infix(kind: Kind) -> Option<(u8, u8)> {
    Some(match kind {
        Kind::Eq
        | Kind::PlusEq
        | Kind::MinusEq
        | Kind::StarEq
        | Kind::SlashEq
        | Kind::PercentEq
        | Kind::AmpEq
        | Kind::PipeEq
        | Kind::CaretEq
        | Kind::ShlEq
        | Kind::ShrEq => (2, 1),
        Kind::PipePipe => (3, 4),
        Kind::AmpAmp => (5, 6),
        Kind::EqEq | Kind::Neq | Kind::Lt | Kind::Le | Kind::Gt | Kind::Ge => (7, 8),
        Kind::Pipe => (9, 10),
        Kind::Caret => (11, 12),
        Kind::Amp => (13, 14),
        Kind::Shl | Kind::Shr => (15, 16),
        Kind::Plus | Kind::Minus => (17, 18),
        Kind::Star | Kind::Slash | Kind::Percent => (19, 20),
        _ => return None,
    })
}

const PREFIX: u8 = 21;

/// What binds tighter than `..`: all but an assignment.
const RANGE: u8 = 3;

fn starts_expr(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Int
            | Kind::Float
            | Kind::Str
            | Kind::TrueKw
            | Kind::FalseKw
            | Kind::Ident
            | Kind::LParen
            | Kind::LBracket
            | Kind::LBrace
            | Kind::IfKw
            | Kind::WhileKw
            | Kind::LoopKw
            | Kind::BreakKw
            | Kind::ContinueKw
            | Kind::ReturnKw
            | Kind::Minus
            | Kind::Bang
            | Kind::Star
            | Kind::Amp
            | Kind::AmpAmp
            // Not built yet.
            | Kind::Char
            | Kind::FStr
            | Kind::FStrStart
            | Kind::DotDot
            | Kind::Pipe
            | Kind::PipePipe
            | Kind::ForKw
            | Kind::MoveKw
            | Kind::NoneKw
            | Kind::SelfKw
            | Kind::SelfTypeKw
            | Kind::ThrowKw
            | Kind::WhenKw
            | Kind::WithKw
    )
}

fn starts_item(kind: Kind) -> bool {
    matches!(kind, Kind::FnKw | Kind::StructKw)
}

/// Where an item may start after what is none.
fn ends_garbage(kind: Kind) -> bool {
    starts_item(kind) || starts_unbuilt_item(kind)
}

/// Tokens a failed expression or type leaves for its caller instead of wrapping them as errors.
fn recovers(kind: Kind) -> bool {
    starts_item(kind)
        || matches!(kind, Kind::Eof | Kind::Semi | Kind::Comma | Kind::RParen | Kind::RBracket | Kind::RBrace | Kind::LBrace | Kind::Eq)
}

/// What an error in a contract doesn't skip: the body, the return type and whatever ends the item.
fn ends_clause(kind: Kind) -> bool {
    starts_item(kind) || matches!(kind, Kind::LBrace | Kind::Arrow | Kind::Eof)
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
            nodes,
            diagnostics: Vec::new(),
            reported: 0,
            bare: false,
            in_range: false,
            if_marks: Vec::new(),
        }
    }

    /// Parses items up to the last token. The caller adds the `File` node.
    pub(super) fn items(&mut self) {
        while self.pos < self.eof {
            match self.current() {
                Kind::FnKw => self.fn_item(),
                Kind::StructKw => self.struct_item(),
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

    #[cold]
    #[inline(never)]
    fn type_after_unknown(&mut self) {
        self.unknown(Problem::ExpectedType);
        if matches!(self.current(), Kind::Ident | Kind::LBracket | Kind::Amp | Kind::AmpAmp) {
            self.ty();
        }
    }

    /// As `unary`. Apart from it, and not calling it, so that the compiler still inlines the way to an atom.
    #[cold]
    #[inline(never)]
    fn operand_after_unknown(&mut self, structs: Structs) -> bool {
        self.unknown(Problem::ExpectedExpression);
        // Not a `{`: in a condition it opens the body.
        if !starts_expr(self.current()) || self.at(Kind::LBrace) {
            return false;
        }
        self.expr_bp(PREFIX, structs);
        !self.statement_swallowed()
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

    // Items.

    fn fn_item(&mut self) {
        let m = self.start();
        self.bump();
        self.name(Problem::FunctionName);
        if self.at(Kind::LParen) {
            let p = self.start();
            self.list(
                Kind::RParen,
                |k| starts_name(k) || matches!(k, Kind::MutKw | Kind::Amp),
                |k| starts_item(k) || matches!(k, Kind::LBrace | Kind::RBrace | Kind::Semi),
                Self::param,
                Problem::ExpectedParameter,
            );
            self.finish(p, Kind::ParamList);
        } else {
            self.error(Problem::MissingLParen);
        }
        if self.at(Kind::Arrow) {
            self.ret_type();
        }
        if self.at(Kind::LBrace) {
            self.block();
        } else if self.at_clause() {
            self.contract();
            if self.at(Kind::LBrace) {
                self.block();
            } else {
                self.missing(Problem::MissingBody);
            }
        } else if self.kinds.get(self.pos.wrapping_sub(2)) == Some(&Kind::Arrow) && self.at_clause_word(self.pos.wrapping_sub(1)) {
            // `-> requires a > 0 {`: the clause's word was read as the type.
            self.skip_in_contract(Problem::TypeBeforeContract);
            if self.at(Kind::LBrace) {
                self.block();
            }
        } else {
            self.error(Problem::MissingBody);
        }
        self.finish(m, Kind::Fn);
    }

    fn ret_type(&mut self) {
        let m = self.start();
        self.bump();
        self.ty();
        self.finish(m, Kind::RetType);
    }

    // Contracts.

    /// The clause that the current token starts, if a clause may start here. The words aren't keywords: the
    /// lexer gives a name, and only where no name can follow is it asked whether it is one of them.
    fn clause_word(&self) -> Option<Kind> {
        self.clause_word_at(self.pos)
    }

    fn clause_word_at(&self, token: usize) -> Option<Kind> {
        match self.word_at(token)? {
            b"requires" => Some(Kind::Requires),
            b"ensures" => Some(Kind::Ensures),
            _ => None,
        }
    }

    /// Whether a clause starts here, those that aren't built yet included: `needs`, `throws` and `where`.
    fn at_clause(&self) -> bool {
        matches!(self.current(), Kind::ThrowsKw | Kind::WhereKw) || self.at_clause_word(self.pos)
    }

    /// Whether this name is the word of a clause, where one may start.
    fn at_clause_word(&self, token: usize) -> bool {
        self.word_at(token) == Some(b"needs") || self.clause_word_at(token).is_some()
    }

    /// The clauses after a signature, up to the body. A name can't go on with a condition, so the word of
    /// the next clause ends this one. Kept out of `fn_item`: most functions have none.
    #[inline(never)]
    fn contract(&mut self) {
        let mut ensured = false;
        loop {
            if let Some(kind) = self.clause_word() {
                if ensured && kind == Kind::Requires {
                    self.error(Problem::RequiresAfterEnsures);
                }
                ensured |= kind == Kind::Ensures;
                let m = self.start();
                self.bump();
                // A `{` here is the body's.
                if starts_expr(self.current()) && !self.at(Kind::LBrace) {
                    self.condition();
                } else {
                    self.skip_in_contract(Problem::ExpectedCondition);
                }
                self.finish(m, kind);
            } else if self.at_clause() {
                self.unbuilt_clause();
            } else if self.at(Kind::Arrow) {
                self.error(Problem::ReturnTypeAfterClause);
                self.ret_type();
            } else if self.at_struct_fields() {
                self.error(Problem::BareStructLiteral);
                let m = self.start();
                self.list(Kind::RBrace, starts_name, starts_item, Self::field_init, Problem::ExpectedField);
                self.finish(m, Kind::Error);
            } else if ends_clause(self.current()) || self.unfinished_string().is_some() {
                return;
            } else if self.at(Kind::Comma) {
                self.skip_in_contract(Problem::ConditionWithoutClause);
            } else {
                self.skip_in_contract(Problem::ExpectedClause);
            }
        }
    }

    /// `needs`, `throws` or `where`, up to the next clause that is built or the body.
    fn unbuilt_clause(&mut self) {
        self.error(Problem::NotBuilt);
        let m = self.start();
        self.bump();
        while !self.at(Kind::LBrace) && !self.at(Kind::Eof) && !self.at_item() && self.clause_word().is_none() {
            self.skip();
        }
        self.finish(m, Kind::Error);
    }

    /// `{ x:` after a name, which no body starts with: the fields of a struct literal. A token that isn't a
    /// piece's last has one after it, so this doesn't look past the end.
    fn at_struct_fields(&self) -> bool {
        self.at(Kind::LBrace)
            && self.kinds.get(self.pos.wrapping_sub(1)) == Some(&Kind::Ident)
            && self.nth(1) == Kind::Ident
            && self.nth(2) == Kind::Colon
    }

    /// Records an error and skips to what may follow a contract.
    fn skip_in_contract(&mut self, problem: Problem) {
        if ends_clause(self.current()) {
            self.missing(problem);
        } else {
            self.error_until(ends_clause, problem);
        }
    }

    fn param(&mut self) {
        let m = self.start();
        self.eat(Kind::MutKw);
        if matches!(self.current(), Kind::Amp | Kind::SelfKw) {
            if self.self_param() {
                return;
            }
            self.error_token(Problem::ExpectedParameter);
            if !starts_name(self.current()) {
                return;
            }
        }
        self.name(Problem::ParameterName);
        self.expect(Kind::Colon, Problem::MissingColon);
        self.ty();
        self.finish(m, Kind::Param);
    }

    fn struct_item(&mut self) {
        let m = self.start();
        self.bump();
        self.name(Problem::StructName);
        if self.at(Kind::LBrace) {
            let f = self.start();
            self.list(Kind::RBrace, starts_name, starts_item, Self::field_def, Problem::ExpectedField);
            self.finish(f, Kind::FieldList);
        } else {
            self.error(Problem::MissingLBrace);
        }
        self.finish(m, Kind::Struct);
    }

    fn field_def(&mut self) {
        let m = self.start();
        if self.at(Kind::PubKw) && self.nth(1) != Kind::Colon {
            self.error_token(Problem::NotBuilt);
        }
        self.name(Problem::FieldName);
        self.expect(Kind::Colon, Problem::MissingColon);
        self.ty();
        self.finish(m, Kind::FieldDef);
    }

    // Types.

    fn ty(&mut self) {
        match self.current() {
            Kind::Ident => {
                let m = self.start();
                self.bump();
                self.finish(m, Kind::NameType);
                if matches!(self.current(), Kind::Question | Kind::Ident | Kind::LBracket | Kind::Amp | Kind::AmpAmp) {
                    self.type_goes_on(m);
                }
            }
            Kind::LBracket | Kind::Amp | Kind::AmpAmp => {
                if !self.enter() {
                    return;
                }
                let m = self.start();
                if self.eat(Kind::LBracket) {
                    self.ty();
                    if self.eat(Kind::Semi) {
                        self.expr();
                        self.expect(Kind::RBracket, Problem::MissingRBracket);
                        self.finish(m, Kind::ArrayType);
                    } else {
                        self.expect(Kind::RBracket, Problem::MissingRBracketOrSemi);
                        self.finish(m, Kind::SliceType);
                    }
                } else {
                    self.bump();
                    self.eat(Kind::MutKw);
                    self.ty();
                    self.finish(m, Kind::RefType);
                }
                self.leave();
                if self.at(Kind::Question) {
                    self.unbuilt_type(m, self.pos);
                }
            }
            Kind::FnKw if self.at_fn_type() => self.unbuilt_type(self.start(), self.pos),
            Kind::LParen => self.type_in_parens(),
            k if k.is_reserved() => self.reserved_type(),
            k if recovers(k) => self.error(Problem::ExpectedType),
            Kind::ErrorToken => self.type_after_unknown(),
            _ => self.error_token(Problem::ExpectedType),
        }
    }

    // Statements.

    /// `{ stmt* expr? }`, the `{` current.
    fn block(&mut self) {
        let m = self.start();
        if !self.enter() {
            return;
        }
        self.bump();
        loop {
            match self.current() {
                Kind::RBrace => {
                    self.bump();
                    break;
                }
                Kind::Eof | Kind::FnKw | Kind::StructKw => {
                    self.error(Problem::MissingRBrace);
                    break;
                }
                Kind::Semi => {
                    let s = self.start();
                    self.bump();
                    self.finish(s, Kind::EmptyStmt);
                }
                Kind::LetKw => self.let_stmt(),
                k if starts_expr(k) => self.expr_stmt(),
                k if starts_unbuilt_item(k) && !self.used_as_name() => self.unbuilt_item(),
                k if k.is_reserved() => self.expr_stmt(),
                _ => self.error_token(Problem::ExpectedStatement),
            }
        }
        self.leave();
        self.finish(m, Kind::Block);
    }

    fn let_stmt(&mut self) {
        let m = self.start();
        self.bump();
        self.eat(Kind::MutKw);
        self.name(Problem::VariableName);
        if self.eat(Kind::Colon) {
            self.ty();
        }
        if self.eat(Kind::Eq) {
            self.expr();
        }
        self.expect(Kind::Semi, Problem::MissingSemicolon);
        self.finish(m, Kind::LetStmt);
    }

    /// An expression as a statement. One that ends in a block (`if`, `while`, `loop`, `{}`) needs no `;`
    /// and ends there, as in Rust; one before the `}` without a `;` is the block's value.
    fn expr_stmt(&mut self) {
        let m = self.start();
        let block_like =
            |k| matches!(k, Kind::IfKw | Kind::WhileKw | Kind::LoopKw | Kind::LBrace | Kind::WhenKw | Kind::ForKw | Kind::WithKw);
        if block_like(self.current()) && !(self.current().is_reserved() && self.used_as_name()) {
            self.atom(Structs::Allowed);
            if self.eat(Kind::Semi) || !self.at(Kind::RBrace) {
                self.finish(m, Kind::ExprStmt);
            }
            return;
        }
        self.expr();
        if self.eat(Kind::Semi) {
            self.finish(m, Kind::ExprStmt);
        } else if !self.at(Kind::RBrace) {
            // `requires a > 0;` in a body: the word was read as a name. With a line break after it, it is one.
            let gap = self.tokens.trivia_before(self.pos);
            let clause = self.pos == m.token.saturating_add(1)
                && self.clause_word_at(m.token).is_some()
                && self.text.get(gap.start as usize..gap.end as usize).is_some_and(|gap| !gap.contains(&b'\n'));
            self.missing(if clause { Problem::MisplacedClause } else { Problem::MissingSemicolon });
            self.finish(m, Kind::ExprStmt);
        }
    }

    // Expressions.

    fn expr(&mut self) {
        self.expr_bp(0, Structs::Allowed);
    }

    /// The condition of an `if`, a `while` or a clause. Whether it has a struct literal without its parentheses,
    /// which may have taken the `{` of what follows.
    fn condition(&mut self) -> bool {
        // Conditions nest, in the struct literal too: each has its own.
        let outer = std::mem::replace(&mut self.bare, false);
        self.expr_bp(0, Structs::Forbidden);
        std::mem::replace(&mut self.bare, outer)
    }

    fn expr_bp(&mut self, min: u8, structs: Structs) {
        if !self.enter() {
            return;
        }
        let m = self.start();
        if self.unary(structs) {
            while let Some((left, right)) = infix(self.current()) {
                if left < min {
                    break;
                }
                self.bump();
                self.expr_bp(right, structs);
                self.finish(m, Kind::BinExpr);
            }
        }
        self.leave();
    }

    /// A prefix operator and its operand, or a postfix expression. False if nothing can follow it: nothing
    /// parsed, or an unfinished string swallowed the statement's end.
    fn unary(&mut self, structs: Structs) -> bool {
        let kind = match self.current() {
            Kind::Minus | Kind::Bang | Kind::Star => Kind::PrefixExpr,
            Kind::Amp | Kind::AmpAmp => Kind::RefExpr,
            _ => return self.postfix(structs),
        };
        let m = self.start();
        self.bump();
        if kind == Kind::RefExpr {
            self.eat(Kind::MutKw);
        }
        self.expr_bp(PREFIX, structs);
        self.finish(m, kind);
        true
    }

    /// An atom followed by calls, indexing and field accesses.
    fn postfix(&mut self, structs: Structs) -> bool {
        let m = self.start();
        if !self.atom(structs) {
            return false;
        }
        loop {
            match self.current() {
                Kind::LParen => {
                    let a = self.start();
                    self.list(
                        Kind::RParen,
                        starts_expr,
                        |k| starts_item(k) || matches!(k, Kind::Semi | Kind::RBrace),
                        Self::expr,
                        Problem::ExpectedArgument,
                    );
                    self.finish(a, Kind::ArgList);
                    self.finish(m, Kind::CallExpr);
                }
                Kind::LBracket => {
                    self.bump();
                    self.expr();
                    self.expect(Kind::RBracket, Problem::MissingRBracket);
                    self.finish(m, Kind::IndexExpr);
                }
                Kind::Dot => {
                    self.bump();
                    if !self.eat(Kind::Ident) && !self.eat(Kind::Int) {
                        self.no_name(Problem::FieldName);
                    }
                    self.finish(m, Kind::FieldExpr);
                }
                Kind::Question | Kind::Bang | Kind::DotDot if self.unbuilt_postfix(m, structs) => {}
                _ => return true,
            }
        }
    }

    /// `?` after an expression, `..`, or `!(` right after one, as in `assert!(x)`, whose `(` is a call's. False,
    /// with nothing taken, if it is another `!`. A `..` binds as loosely as an assignment: once ranges are built it
    /// belongs with the operators, but as an error it costs less here.
    #[cold]
    #[inline(never)]
    fn unbuilt_postfix(&mut self, m: Mark, structs: Structs) -> bool {
        if self.at(Kind::DotDot) {
            self.unbuilt_range(m, structs);
            return true;
        }
        let gap = self.tokens.trivia_before(self.pos);
        if self.at(Kind::Bang) && (gap.start != gap.end || self.nth(1) != Kind::LParen) {
            return false;
        }
        self.error(Problem::NotBuilt);
        if !self.eat(Kind::Bang) {
            // `x??` is one mistake, not two.
            while self.eat(Kind::Question) {}
        }
        self.finish(m, Kind::Error);
        true
    }

    fn atom(&mut self, structs: Structs) -> bool {
        let m = self.start();
        match self.current() {
            Kind::Int | Kind::Float | Kind::TrueKw | Kind::FalseKw => {
                self.bump();
                self.finish(m, Kind::Literal);
            }
            Kind::Str => {
                self.bump();
                self.finish(m, Kind::Literal);
                // The next line's `(` or `*` doesn't go on with a statement that has ended.
                return !self.statement_swallowed();
            }
            Kind::Ident if structs == Structs::Allowed && self.nth(1) == Kind::LBrace => self.struct_expr(),
            Kind::Ident if structs == Structs::Forbidden && self.nth(1) == Kind::LBrace && self.bare_struct() => self.struct_expr(),
            Kind::Ident => {
                self.bump();
                self.finish(m, Kind::NameExpr);
            }
            Kind::LParen => {
                self.bump();
                self.expr();
                self.expect(Kind::RParen, Problem::MissingRParen);
                self.finish(m, Kind::ParenExpr);
            }
            Kind::LBracket => self.array(),
            Kind::LBrace => self.block(),
            Kind::IfKw => self.if_expr(),
            Kind::WhileKw => {
                self.bump();
                let struct_literal = self.condition();
                self.body(struct_literal);
                self.finish(m, Kind::WhileExpr);
            }
            Kind::LoopKw => {
                self.bump();
                self.body(false);
                self.finish(m, Kind::LoopExpr);
            }
            Kind::ContinueKw => {
                self.bump();
                self.finish(m, Kind::ContinueExpr);
            }
            Kind::BreakKw | Kind::ReturnKw => {
                let kind = if self.at(Kind::BreakKw) { Kind::BreakExpr } else { Kind::ReturnExpr };
                self.bump();
                self.operand(0, structs);
                self.finish(m, kind);
            }
            k if recovers(k) => {
                self.error(Problem::ExpectedExpression);
                return false;
            }
            Kind::ErrorToken => return self.operand_after_unknown(structs),
            _ => return self.unbuilt_atom(structs),
        }
        true
    }

    /// Whether the name and `{` here, in a condition, are a struct literal without its parentheses, which is
    /// then an error: no statement starts with a name and a `:`. `S {}` and `S { a }` can't be told from a body.
    #[inline(never)]
    fn bare_struct(&mut self) -> bool {
        // Each looks one token past one that isn't the last, so never past the end of a piece.
        let bare = self.nth(2) == Kind::Ident && self.nth(3) == Kind::Colon;
        if bare {
            self.error(Problem::BareStructLiteral);
            self.bare = true;
        }
        bare
    }

    /// A block, which isn't missed if the condition before it is `bare`.
    fn body(&mut self, bare: bool) {
        if self.at(Kind::LBrace) {
            self.block();
        } else if !bare {
            self.missing(Problem::MissingLBrace);
        }
    }

    /// `if c {} else if d {} else {}`. The chain is a loop, not recursion, so that a long one can't
    /// overflow the stack: each `else if` is an `IfExpr` inside the one before, finished last to first.
    fn if_expr(&mut self) {
        let base = self.if_marks.len();
        self.if_marks.push(self.start());
        loop {
            self.bump();
            let struct_literal = self.condition();
            self.body(struct_literal);
            if !self.eat(Kind::ElseKw) {
                break;
            }
            if self.at(Kind::IfKw) {
                self.if_marks.push(self.start());
                continue;
            }
            self.body(false);
            break;
        }
        while self.if_marks.len() > base
            && let Some(m) = self.if_marks.pop()
        {
            self.finish(m, Kind::IfExpr);
        }
    }

    /// `[a, b, c]` or `[x; n]`.
    fn array(&mut self) {
        let m = self.start();
        self.bump();
        if self.eat(Kind::RBracket) {
            self.finish(m, Kind::ArrayExpr);
            return;
        }
        self.expr();
        if self.eat(Kind::Semi) {
            self.expr();
            self.expect(Kind::RBracket, Problem::MissingRBracket);
            self.finish(m, Kind::ArrayRepeatExpr);
            return;
        }
        while self.eat_comma() {
            if self.at(Kind::RBracket) {
                break;
            }
            self.expr();
        }
        self.expect(Kind::RBracket, Problem::MissingCommaOrRBracket);
        self.finish(m, Kind::ArrayExpr);
    }

    /// `Name { field: value, shorthand }`, the name current and `{` next.
    fn struct_expr(&mut self) {
        let m = self.start();
        self.bump();
        self.list(Kind::RBrace, starts_name, starts_item, Self::field_init, Problem::ExpectedField);
        self.finish(m, Kind::StructExpr);
    }

    fn field_init(&mut self) {
        let m = self.start();
        self.name(Problem::FieldName);
        if self.eat(Kind::Colon) {
            self.expr();
        }
        self.finish(m, Kind::FieldInit);
    }

    // What isn't built yet: each form is one error and, whole, one `Error` node. The step that builds a form takes its
    // case out of here (docs/syntax.md, "Not built yet").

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

    /// `pub`, `view` before `struct` and the like, `kernel` or `extern` before `fn`: a word that belongs to the item after it.
    fn modifier(&self) -> bool {
        self.at(Kind::PubKw)
            || self.at(Kind::ExternKw) && self.nth(1) == Kind::FnKw
            || match self.word() {
                Some(b"view") => matches!(self.nth(1), Kind::StructKw | Kind::EnumKw | Kind::TraitKw | Kind::TypeKw),
                Some(b"kernel") => self.nth(1) == Kind::FnKw,
                _ => false,
            }
    }

    /// Whether an item that isn't built yet starts here, where an item is expected.
    fn at_unbuilt_item(&self) -> bool {
        starts_unbuilt_item(self.current())
            || self.modifier()
            || matches!(self.word(), Some(b"macro" | b"property" | b"model")) && self.nth(1) == Kind::Ident
    }

    /// An `fn` or `struct` that starts an item here. Where a type may be, `fn (` is one, unless it begins a line: there it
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

    /// An item up to the end of its block or its `;`, or to the next item if it has neither.
    #[cold]
    #[inline(never)]
    fn unbuilt_item(&mut self) {
        self.error(Problem::NotBuilt);
        let m = self.start();
        while self.modifier() {
            self.bump();
        }
        if self.pos >= self.eof && !self.at(Kind::Eof) {
            // `pub` and the like on the line before the next piece's keyword, which belongs to this item.
            self.overran = true;
        } else {
            // The value of these may have a block, or be one.
            let to_semi = matches!(self.current(), Kind::ConstKw | Kind::TypeKw | Kind::UseKw);
            if !matches!(self.current(), Kind::RBrace | Kind::Eof) {
                self.skip();
            }
            self.skip_item(to_semi);
        }
        self.finish(m, Kind::Error);
    }

    fn skip_item(&mut self, to_semi: bool) {
        // Open braces, and open brackets of the other kinds.
        let (mut braces, mut others) = (0usize, 0usize);
        loop {
            match self.current() {
                Kind::Eof => return,
                Kind::LBrace => braces = braces.saturating_add(1),
                Kind::RBrace if braces == 0 => return,
                Kind::RBrace => {
                    braces = braces.saturating_sub(1);
                    if braces == 0 && others == 0 && !to_semi {
                        self.bump();
                        self.eat(Kind::Semi);
                        return;
                    }
                }
                Kind::LParen | Kind::LBracket => others = others.saturating_add(1),
                Kind::RParen | Kind::RBracket => others = others.saturating_sub(1),
                Kind::Semi if braces == 0 && others == 0 => {
                    self.bump();
                    return;
                }
                k if braces == 0 && (self.at_item() || starts_unbuilt_item(k) && self.begins_line()) => return,
                _ if self.pos >= self.eof => {
                    // The next piece's keyword, in a block that is still open.
                    self.overran = true;
                    return;
                }
                _ => {}
            }
            self.skip();
        }
    }

    /// `when`, `for` and `with`: up to the end of the block.
    fn unbuilt_block(&mut self) {
        self.error(Problem::NotBuilt);
        let m = self.start();
        self.bump();
        let (mut braces, mut others) = (0usize, 0usize);
        while !self.at(Kind::Eof) && !self.at_item() {
            let outside = braces == 0 && others == 0;
            match self.current() {
                Kind::LBrace => braces = braces.saturating_add(1),
                Kind::RBrace if braces == 0 => break,
                Kind::RBrace => {
                    braces = braces.saturating_sub(1);
                    if braces == 0 && others == 0 {
                        self.bump();
                        break;
                    }
                }
                Kind::LParen | Kind::LBracket => others = others.saturating_add(1),
                Kind::RParen | Kind::RBracket | Kind::Semi if outside => break,
                Kind::RParen | Kind::RBracket => others = others.saturating_sub(1),
                _ => {}
            }
            self.skip();
        }
        self.finish(m, Kind::Error);
    }

    /// The type begun at `m`, up to what can follow a type. `at` is the token that isn't built yet.
    #[cold]
    #[inline(never)]
    fn unbuilt_type(&mut self, m: Mark, at: usize) {
        self.error_at(at, Problem::NotBuilt);
        if self.at_fn_type() {
            self.bump();
        }
        self.skip_type(at);
        self.finish(m, Kind::Error);
    }

    /// `(T)`, as in `(&i64)?`, which isn't built yet. rok has no `()` and no `(A, B)`: there a type is missing.
    #[cold]
    #[inline(never)]
    fn type_in_parens(&mut self) {
        let (m, at) = (self.start(), self.pos);
        let several = self.skip_type(at);
        let inside = at.saturating_add(1);
        let empty = self.pos == inside || self.kinds.get(inside) == Some(&Kind::RParen);
        self.error_at(at, if several || empty { Problem::ExpectedType } else { Problem::NotBuilt });
        self.finish(m, Kind::Error);
    }

    /// Takes what a type that isn't built is made of, up to what can follow a type. Whether it has a `,` in just one
    /// pair of brackets, but for those of a list as in `(fn() needs Fs, Net)`.
    fn skip_type(&mut self, at: usize) -> bool {
        let (mut several, mut listed) = (false, false);
        let mut open = 0usize;
        while !self.at(Kind::Eof) && !self.at_item() {
            match self.current() {
                Kind::LParen | Kind::LBracket => open = open.saturating_add(1),
                Kind::RParen | Kind::RBracket if open > 0 => open = open.saturating_sub(1),
                Kind::LBrace | Kind::RBrace | Kind::Semi | Kind::Eq => break,
                Kind::RParen | Kind::RBracket | Kind::Comma | Kind::Pipe | Kind::ThrowsKw | Kind::WhereKw if open == 0 => break,
                _ if open == 0 && self.pos > at && self.at_clause() => break,
                Kind::Comma => several |= open == 1 && !listed,
                _ => listed |= self.at_clause(),
            }
            self.skip();
        }
        several
    }

    /// What may go on after a type: `T?`, or the type that `secret` was before.
    #[cold]
    #[inline(never)]
    fn type_goes_on(&mut self, m: Mark) {
        if self.at(Kind::Question) {
            self.unbuilt_type(m, self.pos);
        } else if self.word_at(m.token) == Some(b"secret") && !self.at_clause() {
            self.unbuilt_type(m, m.token);
        }
    }

    /// A type that starts with a reserved word.
    #[cold]
    #[inline(never)]
    fn reserved_type(&mut self) {
        match self.current() {
            Kind::DynKw | Kind::ImplKw | Kind::SelfTypeKw => self.unbuilt_type(self.start(), self.pos),
            // A clause without the type before it.
            Kind::ThrowsKw | Kind::WhereKw => self.error(Problem::ExpectedType),
            _ => self.error_token(Problem::ReservedWord),
        }
    }

    /// `self`, `&self` and `&mut self`, which only a method has. False, with nothing taken, if it isn't one.
    #[cold]
    #[inline(never)]
    fn self_param(&mut self) -> bool {
        let borrowed = usize::from(self.at(Kind::Amp));
        let mutable = usize::from(borrowed == 1 && self.nth(1) == Kind::MutKw);
        if self.nth(borrowed.saturating_add(mutable)) != Kind::SelfKw {
            return false;
        }
        self.error(Problem::NotBuilt);
        let m = self.start();
        for _ in 0..=borrowed.saturating_add(mutable) {
            self.bump();
        }
        if self.eat(Kind::Colon) {
            self.ty();
        }
        self.finish(m, Kind::Error);
        true
    }

    /// An atom that isn't built yet, a reserved word used as a name, or no atom at all, which is false.
    #[cold]
    #[inline(never)]
    fn unbuilt_atom(&mut self, structs: Structs) -> bool {
        let m = self.start();
        match self.current() {
            Kind::FStr | Kind::FStrStart => {
                self.error_token(Problem::NotBuilt);
                return !self.statement_swallowed();
            }
            Kind::Char | Kind::NoneKw | Kind::SelfKw => self.error_token(Problem::NotBuilt),
            Kind::SelfTypeKw => {
                self.error_token(Problem::NotBuilt);
                if self.at(Kind::LBrace) && structs == Structs::Allowed {
                    self.list(Kind::RBrace, starts_name, starts_item, Self::field_init, Problem::ExpectedField);
                    self.finish(m, Kind::Error);
                }
            }
            Kind::WhenKw | Kind::ForKw | Kind::WithKw if !self.used_as_name() => self.unbuilt_block(),
            Kind::ThrowKw if !self.used_as_name() => {
                self.error(Problem::NotBuilt);
                self.bump();
                self.operand(0, structs);
                self.finish(m, Kind::Error);
            }
            Kind::DotDot => self.unbuilt_range(m, structs),
            Kind::Pipe | Kind::PipePipe => self.unbuilt_closure(),
            Kind::MoveKw if matches!(self.nth(1), Kind::Pipe | Kind::PipePipe) => self.unbuilt_closure(),
            k if k.is_reserved() => self.error_token(Problem::ReservedWord),
            _ => {
                self.error_token(Problem::ExpectedExpression);
                return false;
            }
        }
        true
    }

    /// An expression, if one starts here.
    fn operand(&mut self, min: u8, structs: Structs) {
        if starts_expr(self.current()) && !(structs == Structs::Forbidden && self.at(Kind::LBrace)) {
            self.expr_bp(min, structs);
        }
    }

    /// `..` and what follows it, after the expression begun at `m` or at the start of one.
    #[cold]
    #[inline(never)]
    fn unbuilt_range(&mut self, m: Mark, structs: Structs) {
        if !self.in_range {
            self.error(Problem::NotBuilt);
        }
        let outer = std::mem::replace(&mut self.in_range, true);
        while self.eat(Kind::DotDot) {
            self.operand(RANGE, structs);
        }
        self.in_range = outer;
        self.finish(m, Kind::Error);
    }

    fn unbuilt_closure(&mut self) {
        self.error(Problem::NotBuilt);
        let m = self.start();
        self.eat(Kind::MoveKw);
        if !self.eat(Kind::PipePipe) {
            // A node of its own: `starts_item` in `edit.rs` finds an `fn (` in it by the first node that ends behind it.
            let parameters = self.start();
            self.bump();
            while !matches!(self.current(), Kind::Pipe | Kind::Semi | Kind::LBrace | Kind::RBrace | Kind::Eof) && !self.at_item() {
                self.skip();
            }
            self.eat(Kind::Pipe);
            self.finish(parameters, Kind::Error);
        }
        if self.at(Kind::Arrow) {
            self.ret_type();
        }
        self.operand(0, Structs::Allowed);
        self.finish(m, Kind::Error);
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

/// The words that start an item of a kind that isn't built yet, or stand before one.
fn starts_unbuilt_item(kind: Kind) -> bool {
    matches!(kind, Kind::ConstKw | Kind::EnumKw | Kind::ExternKw | Kind::ImplKw | Kind::PubKw | Kind::TraitKw | Kind::TypeKw | Kind::UseKw)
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
