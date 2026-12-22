//! Blocks, statements and expressions, by precedence climbing.

use super::items::starts_unbuilt_item;
use super::patterns::goes_on;
use super::{Kind, Mark, Parser, Problem, recovers, starts_item, starts_name};

/// Whether a struct literal may start here: not in an `if` or `while` condition, where `{` opens the body.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Structs {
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
pub(super) const RANGE: u8 = 3;

pub(super) fn starts_expr(kind: Kind) -> bool {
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

impl Parser<'_> {
    // Statements.

    /// `{ stmt* expr? }`, the `{` current.
    pub(super) fn block(&mut self) {
        let m = self.start();
        if !self.enter() {
            return;
        }
        self.bump();
        let by_line = std::mem::replace(&mut self.by_line, false);
        loop {
            match self.current() {
                Kind::RBrace => {
                    self.bump();
                    break;
                }
                Kind::Eof | Kind::EnumKw | Kind::FnKw | Kind::StructKw => {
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
        self.by_line = by_line;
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
            self.whole_expr();
        }
        if !self.at(Kind::Semi) && self.at_match() {
            self.match_expr();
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
        self.whole_expr();
        if self.eat(Kind::Semi) {
            self.finish(m, Kind::ExprStmt);
        } else if !self.at(Kind::RBrace) && self.at_match() {
            self.match_expr();
            if self.eat(Kind::Semi) || !self.at(Kind::RBrace) {
                self.finish(m, Kind::ExprStmt);
            }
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

    pub(super) fn expr(&mut self) {
        self.expr_bp(0, Structs::Allowed);
    }

    /// A whole expression where a `match` may be written by habit. What is `match & x {` begins its arms and not a struct
    /// literal, unless a field and its `:` follow, as in `match - S { a: 1 }.a` with a variable named `match`.
    pub(super) fn whole_expr(&mut self) {
        let habit = self.at(Kind::Ident)
            && matches!(self.nth(1), Kind::Amp | Kind::Minus | Kind::Star)
            && self.word() == Some(b"match")
            && !(self.nth(2) == Kind::Ident
                && self.nth(3) == Kind::LBrace
                && self.nth(4) == Kind::Ident
                && self.nth(5) == Kind::Colon
                && self.nth(6) != Kind::Colon);
        self.expr_bp(0, if habit { Structs::Forbidden } else { Structs::Allowed });
    }

    /// An expression between two brackets, where a line break ends nothing.
    fn expr_in_brackets(&mut self) {
        let outer = std::mem::replace(&mut self.by_line, false);
        self.expr();
        self.by_line = outer;
    }

    /// The condition of an `if` or a `while`, as [`Parser::condition`]: it may be a `let`.
    fn if_condition(&mut self) -> bool {
        if self.at(Kind::LetKw) { self.let_condition() } else { self.condition() }
    }

    /// The condition of an `if`, a `while` or a clause. Whether it has a struct literal without its parentheses,
    /// which may have taken the `{` of what follows.
    pub(super) fn condition(&mut self) -> bool {
        // Conditions nest, in the struct literal too: each has its own.
        let outer = std::mem::replace(&mut self.bare, false);
        self.expr_bp(0, Structs::Forbidden);
        std::mem::replace(&mut self.bare, outer)
    }

    pub(super) fn expr_bp(&mut self, min: u8, structs: Structs) {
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
                Kind::LParen | Kind::LBracket if self.arm_ends_before(0) => return true,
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
                    self.expr_in_brackets();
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
            Kind::Ident if structs == Structs::Allowed && self.nth(1) == Kind::LBrace && !self.arm_ends_before(1) => self.struct_expr(),
            Kind::Ident if structs == Structs::Forbidden && self.nth(1) == Kind::LBrace && self.bare_struct() => self.struct_expr(),
            Kind::Ident => {
                self.bump();
                self.finish(m, Kind::NameExpr);
            }
            Kind::LParen => {
                self.bump();
                self.expr_in_brackets();
                self.expect(Kind::RParen, Problem::MissingRParen);
                self.finish(m, Kind::ParenExpr);
            }
            Kind::LBracket => self.array(),
            Kind::LBrace => self.block(),
            Kind::IfKw => self.if_expr(),
            Kind::WhileKw => {
                self.bump();
                let struct_literal = self.if_condition();
                self.body(struct_literal);
                self.finish(m, Kind::WhileExpr);
            }
            Kind::WhenKw if !self.used_as_name() => self.when_expr(),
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
        // Each looks one token past one that isn't the last, so never past the end of a piece. `::` is no field's `:`.
        let bare = self.nth(2) == Kind::Ident && self.nth(3) == Kind::Colon && self.nth(4) != Kind::Colon;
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
            let struct_literal = self.if_condition();
            self.body(struct_literal);
            // `else ->` is the last arm of the `when` around it.
            if !self.at(Kind::ElseKw) || self.nth(1) == Kind::Arrow {
                break;
            }
            self.bump();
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
        let outer = std::mem::replace(&mut self.by_line, false);
        self.elements();
        self.by_line = outer;
    }

    fn elements(&mut self) {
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

    pub(super) fn field_init(&mut self) {
        let m = self.start();
        self.name(Problem::FieldName);
        if self.eat(Kind::Colon) {
            self.expr();
        }
        self.finish(m, Kind::FieldInit);
    }

    // What isn't built yet: each form is one error and, whole, one `Error` node. The step that builds a form takes its
    // case out of here (docs/syntax.md, "Not built yet").

    /// `for` and `with`: up to the end of the block.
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
            Kind::ForKw | Kind::WithKw if !self.used_as_name() => self.unbuilt_block(),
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
            // `a && let b = c`.
            Kind::LetKw if matches!(self.pos.checked_sub(1).and_then(|p| self.kinds.get(p)), Some(Kind::AmpAmp | Kind::PipePipe)) => {
                self.let_joined();
            }
            _ => {
                self.error_token(Problem::ExpectedExpression);
                return false;
            }
        }
        true
    }

    /// An expression, if one starts here.
    fn operand(&mut self, min: u8, structs: Structs) {
        // A `-` on the next line goes on with an arm, as it does with any other value.
        let ended = self.arm_ends_before(0) && !goes_on(self.current());
        if starts_expr(self.current()) && !ended && !(structs == Structs::Forbidden && self.at(Kind::LBrace)) {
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
}
