//! Tokens to a tree, by recursive descent with precedence climbing. The grammar is in docs/syntax.md.
//!
//! Nodes are pushed when they finish, so a parent comes after its children (postorder) and an
//! operator can wrap the operand already parsed without moving anything. The parser never stops at an
//! error: it records it, skips or wraps what it can't place in an `Error` node, and goes on, so every
//! token ends up in the tree.

use super::tree::Node;
use super::{Diagnostic, Kind, Span, Tokens};

/// How deep expressions, types and blocks may nest before the parser stops descending. Past it the
/// next token goes in an `Error` node: random input can nest a million parentheses, and the stack can't.
pub(super) const MAX_DEPTH: u32 = 256;

pub(super) struct Parser<'t> {
    kinds: &'t [Kind],
    starts: &'t [u32],
    /// The current token: never trivia, at most `eof`.
    pos: usize,
    /// One past the last token consumed: where a node that consumed nothing goes.
    last_end: usize,
    eof: usize,
    depth: u32,
    pub(super) nodes: Vec<Node>,
    pub(super) diagnostics: Vec<Diagnostic>,
    /// A node index didn't fit in `u32`.
    pub(super) overflow: bool,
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

fn starts_expr(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Int
            | Kind::Float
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
    )
}

fn starts_item(kind: Kind) -> bool {
    matches!(kind, Kind::FnKw | Kind::StructKw)
}

/// Tokens a failed expression or type leaves for its caller instead of wrapping them as errors.
fn recovers(kind: Kind) -> bool {
    starts_item(kind)
        || matches!(kind, Kind::Eof | Kind::Semi | Kind::Comma | Kind::RParen | Kind::RBracket | Kind::RBrace | Kind::LBrace | Kind::Eq)
}

impl<'t> Parser<'t> {
    pub(super) fn new(tokens: &'t Tokens) -> Self {
        let eof = tokens.kinds.len().saturating_sub(1);
        // About one node for every two tokens in code.
        let nodes = Vec::with_capacity(tokens.kinds.len().checked_div(2).unwrap_or(0));
        let mut p = Parser {
            kinds: &tokens.kinds,
            starts: &tokens.starts,
            pos: 0,
            last_end: 0,
            eof,
            depth: 0,
            nodes,
            diagnostics: Vec::new(),
            overflow: false,
        };
        p.skip_trivia();
        p
    }

    pub(super) fn file(&mut self) {
        while !self.at(Kind::Eof) {
            match self.current() {
                Kind::FnKw => self.fn_item(),
                Kind::StructKw => self.struct_item(),
                _ => self.error_until(starts_item, "expected an item: `fn` or `struct`"),
            }
        }
        let first = self.index(0);
        let end = self.index(self.kinds.len());
        self.nodes.push(Node { kind: Kind::File, start: 0, end, first });
    }

    // Cursor.

    fn current(&self) -> Kind {
        self.kinds.get(self.pos).copied().unwrap_or(Kind::Eof)
    }

    fn at(&self, kind: Kind) -> bool {
        self.current() == kind
    }

    /// The `n`th token after the current one, trivia skipped.
    fn nth(&self, mut n: usize) -> Kind {
        let mut i = self.pos;
        while n > 0 && i < self.eof {
            i = i.saturating_add(1);
            if !self.kinds.get(i).copied().unwrap_or(Kind::Eof).is_trivia() {
                n = n.saturating_sub(1);
            }
        }
        self.kinds.get(i).copied().unwrap_or(Kind::Eof)
    }

    fn skip_trivia(&mut self) {
        while self.kinds.get(self.pos).is_some_and(|k| k.is_trivia()) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn bump(&mut self) {
        if self.pos < self.eof {
            self.pos = self.pos.saturating_add(1);
            self.last_end = self.pos;
            self.skip_trivia();
        }
    }

    fn eat(&mut self, kind: Kind) -> bool {
        let here = self.at(kind);
        if here {
            self.bump();
        }
        here
    }

    fn expect(&mut self, kind: Kind, message: &'static str) {
        if !self.eat(kind) {
            self.error(message);
        }
    }

    // Nodes.

    fn index(&mut self, i: usize) -> u32 {
        u32::try_from(i).unwrap_or_else(|_| {
            self.overflow = true;
            u32::MAX
        })
    }

    fn start(&self) -> Mark {
        Mark { node: self.nodes.len(), token: self.pos }
    }

    /// Ends the node begun at `m`. One that consumed nothing is empty, right after the last token
    /// consumed, so that it stays inside its parent.
    fn finish(&mut self, m: Mark, kind: Kind) {
        let (mut start, end) = if self.last_end > m.token { (m.token, self.last_end) } else { (self.last_end, self.last_end) };
        if let Some(first) = self.nodes.get(m.node) {
            start = start.min(first.start as usize);
        }
        let node = Node { kind, start: self.index(start), end: self.index(end), first: self.index(m.node) };
        self.nodes.push(node);
    }

    fn error(&mut self, message: &'static str) {
        let start = self.starts.get(self.pos).copied().unwrap_or(0);
        let end = self.starts.get(self.pos.saturating_add(1)).copied().unwrap_or(start);
        self.diagnostics.push(Diagnostic { span: Span { start, end }, message });
    }

    /// Records an error and puts the current token in an `Error` node.
    fn error_token(&mut self, message: &'static str) {
        self.error(message);
        let m = self.start();
        self.bump();
        self.finish(m, Kind::Error);
    }

    /// Records an error and puts tokens in one `Error` node up to one that `stop` accepts.
    fn error_until(&mut self, stop: fn(Kind) -> bool, message: &'static str) {
        self.error(message);
        let m = self.start();
        self.bump();
        while !self.at(Kind::Eof) && !stop(self.current()) {
            self.bump();
        }
        self.finish(m, Kind::Error);
    }

    /// Goes one level deeper, or, past `MAX_DEPTH`, wraps the current token as an error and refuses.
    fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            if self.at(Kind::Eof) {
                self.error("nested too deeply");
            } else {
                self.error_token("nested too deeply");
            }
            return false;
        }
        self.depth = self.depth.saturating_add(1);
        true
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// `open elem (, elem)* ,? close`, the open token current. Wraps what can't start an element as an
    /// error, and stops early at a token that `stop` accepts.
    fn list(&mut self, close: Kind, starts: fn(Kind) -> bool, stop: fn(Kind) -> bool, elem: fn(&mut Self), message: &'static str) {
        self.bump();
        while !self.at(close) && !self.at(Kind::Eof) && !stop(self.current()) {
            if !starts(self.current()) {
                self.error_token(message);
                continue;
            }
            elem(self);
            if self.at(close) {
                break;
            }
            if !self.eat(Kind::Comma) {
                self.error("expected `,`");
                if !starts(self.current()) {
                    break;
                }
            }
        }
        self.expect(close, close_message(close));
    }

    // Items.

    fn fn_item(&mut self) {
        let m = self.start();
        self.bump();
        self.expect(Kind::Ident, "expected a function name");
        if self.at(Kind::LParen) {
            let p = self.start();
            self.list(
                Kind::RParen,
                |k| matches!(k, Kind::Ident | Kind::MutKw),
                |k| starts_item(k) || matches!(k, Kind::LBrace | Kind::RBrace | Kind::Semi),
                Self::param,
                "expected a parameter",
            );
            self.finish(p, Kind::ParamList);
        } else {
            self.error("expected `(`");
        }
        if self.at(Kind::Arrow) {
            let r = self.start();
            self.bump();
            self.ty();
            self.finish(r, Kind::RetType);
        }
        if self.at(Kind::LBrace) {
            self.block();
        } else {
            self.error("expected a function body");
        }
        self.finish(m, Kind::Fn);
    }

    fn param(&mut self) {
        let m = self.start();
        self.eat(Kind::MutKw);
        self.expect(Kind::Ident, "expected a parameter name");
        self.expect(Kind::Colon, "expected `:`");
        self.ty();
        self.finish(m, Kind::Param);
    }

    fn struct_item(&mut self) {
        let m = self.start();
        self.bump();
        self.expect(Kind::Ident, "expected a struct name");
        if self.at(Kind::LBrace) {
            let f = self.start();
            self.list(Kind::RBrace, |k| k == Kind::Ident, starts_item, Self::field_def, "expected a field");
            self.finish(f, Kind::FieldList);
        } else {
            self.error("expected `{`");
        }
        self.finish(m, Kind::Struct);
    }

    fn field_def(&mut self) {
        let m = self.start();
        self.bump();
        self.expect(Kind::Colon, "expected `:`");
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
                        self.expect(Kind::RBracket, "expected `]`");
                        self.finish(m, Kind::ArrayType);
                    } else {
                        self.expect(Kind::RBracket, "expected `]` or `;`");
                        self.finish(m, Kind::SliceType);
                    }
                } else {
                    self.bump();
                    self.eat(Kind::MutKw);
                    self.ty();
                    self.finish(m, Kind::RefType);
                }
                self.leave();
            }
            k if recovers(k) => self.error("expected a type"),
            _ => self.error_token("expected a type"),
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
                    self.error("expected `}`");
                    break;
                }
                Kind::Semi => {
                    let s = self.start();
                    self.bump();
                    self.finish(s, Kind::EmptyStmt);
                }
                Kind::LetKw => self.let_stmt(),
                k if starts_expr(k) => self.expr_stmt(),
                _ => self.error_token("expected a statement"),
            }
        }
        self.leave();
        self.finish(m, Kind::Block);
    }

    fn let_stmt(&mut self) {
        let m = self.start();
        self.bump();
        self.eat(Kind::MutKw);
        self.expect(Kind::Ident, "expected a name");
        if self.eat(Kind::Colon) {
            self.ty();
        }
        if self.eat(Kind::Eq) {
            self.expr();
        }
        self.expect(Kind::Semi, "expected `;`");
        self.finish(m, Kind::LetStmt);
    }

    /// An expression as a statement. One that ends in a block (`if`, `while`, `loop`, `{}`) needs no `;`
    /// and ends there, as in Rust; one before the `}` without a `;` is the block's value.
    fn expr_stmt(&mut self) {
        let m = self.start();
        if matches!(self.current(), Kind::IfKw | Kind::WhileKw | Kind::LoopKw | Kind::LBrace) {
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
            self.error("expected `;`");
            self.finish(m, Kind::ExprStmt);
        }
    }

    // Expressions.

    fn expr(&mut self) {
        self.expr_bp(0, Structs::Allowed);
    }

    fn condition(&mut self) {
        self.expr_bp(0, Structs::Forbidden);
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

    /// A prefix operator and its operand, or a postfix expression. False if nothing parsed.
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
                        "expected an argument",
                    );
                    self.finish(a, Kind::ArgList);
                    self.finish(m, Kind::CallExpr);
                }
                Kind::LBracket => {
                    self.bump();
                    self.expr();
                    self.expect(Kind::RBracket, "expected `]`");
                    self.finish(m, Kind::IndexExpr);
                }
                Kind::Dot => {
                    self.bump();
                    if !self.eat(Kind::Ident) && !self.eat(Kind::Int) {
                        self.error("expected a field name");
                    }
                    self.finish(m, Kind::FieldExpr);
                }
                _ => return true,
            }
        }
    }

    fn atom(&mut self, structs: Structs) -> bool {
        let m = self.start();
        match self.current() {
            Kind::Int | Kind::Float | Kind::TrueKw | Kind::FalseKw => {
                self.bump();
                self.finish(m, Kind::Literal);
            }
            Kind::Ident if structs == Structs::Allowed && self.nth(1) == Kind::LBrace => self.struct_expr(),
            Kind::Ident => {
                self.bump();
                self.finish(m, Kind::NameExpr);
            }
            Kind::LParen => {
                self.bump();
                self.expr();
                self.expect(Kind::RParen, "expected `)`");
                self.finish(m, Kind::ParenExpr);
            }
            Kind::LBracket => self.array(),
            Kind::LBrace => self.block(),
            Kind::IfKw => self.if_expr(),
            Kind::WhileKw => {
                self.bump();
                self.condition();
                self.body();
                self.finish(m, Kind::WhileExpr);
            }
            Kind::LoopKw => {
                self.bump();
                self.body();
                self.finish(m, Kind::LoopExpr);
            }
            Kind::ContinueKw => {
                self.bump();
                self.finish(m, Kind::ContinueExpr);
            }
            Kind::BreakKw | Kind::ReturnKw => {
                let kind = if self.at(Kind::BreakKw) { Kind::BreakExpr } else { Kind::ReturnExpr };
                self.bump();
                if starts_expr(self.current()) && !(structs == Structs::Forbidden && self.at(Kind::LBrace)) {
                    self.expr_bp(0, structs);
                }
                self.finish(m, kind);
            }
            k if recovers(k) => {
                self.error("expected an expression");
                return false;
            }
            _ => {
                self.error_token("expected an expression");
                return false;
            }
        }
        true
    }

    fn body(&mut self) {
        if self.at(Kind::LBrace) {
            self.block();
        } else {
            self.error("expected `{`");
        }
    }

    /// `if c {} else if d {} else {}`. The chain is a loop, not recursion, so that a long one can't
    /// overflow the stack: each `else if` is an `IfExpr` inside the one before, finished last to first.
    fn if_expr(&mut self) {
        let mut marks = vec![self.start()];
        loop {
            self.bump();
            self.condition();
            self.body();
            if !self.eat(Kind::ElseKw) {
                break;
            }
            if self.at(Kind::IfKw) {
                marks.push(self.start());
                continue;
            }
            self.body();
            break;
        }
        while let Some(m) = marks.pop() {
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
            self.expect(Kind::RBracket, "expected `]`");
            self.finish(m, Kind::ArrayRepeatExpr);
            return;
        }
        while self.eat(Kind::Comma) {
            if self.at(Kind::RBracket) {
                break;
            }
            self.expr();
        }
        self.expect(Kind::RBracket, "expected `,` or `]`");
        self.finish(m, Kind::ArrayExpr);
    }

    /// `Name { field: value, shorthand }`, the name current and `{` next.
    fn struct_expr(&mut self) {
        let m = self.start();
        self.bump();
        self.list(Kind::RBrace, |k| k == Kind::Ident, starts_item, Self::field_init, "expected a field");
        self.finish(m, Kind::StructExpr);
    }

    fn field_init(&mut self) {
        let m = self.start();
        self.bump();
        if self.eat(Kind::Colon) {
            self.expr();
        }
        self.finish(m, Kind::FieldInit);
    }
}

fn close_message(close: Kind) -> &'static str {
    match close {
        Kind::RParen => "expected `)`",
        Kind::RBracket => "expected `]`",
        _ => "expected `}`",
    }
}
