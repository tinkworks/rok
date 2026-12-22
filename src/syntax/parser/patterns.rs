//! `when`, its arms and their patterns, and the `let` of an `if let`.
//!
//! An arm ends at a line break, which means nothing anywhere else. So [`Parser::by_line`] says whether the current token
//! is in an arm and in no bracket inside it: there a `(`, a `[` or a `{` that begins a line starts the next arm, and
//! what else may go on with a value, such as a `-`, goes on with it.

use super::exprs::{RANGE, Structs, starts_expr};
use super::{Kind, Mark, Parser, Problem, starts_item, starts_name};

/// What an arm can't begin with, for on the next line it goes on with the value of the arm above.
pub(super) fn goes_on(kind: Kind) -> bool {
    matches!(kind, Kind::Amp | Kind::AmpAmp | Kind::Minus | Kind::Pipe | Kind::PipePipe | Kind::Star)
}

impl Parser<'_> {
    /// `when x { pattern -> value … }`, or without the `x` conditions in place of patterns.
    #[inline(never)]
    pub(super) fn when_expr(&mut self) {
        self.unchecked = true;
        let m = self.start();
        // A statement, the end of a block or the value of another arm may be a `when` that does something and gives
        // nothing, which needs no `else`: only its type tells, so that is the checker's to say.
        let before = self.pos.checked_sub(1).and_then(|p| self.kinds.get(p));
        let may_be_unit = matches!(before, Some(Kind::Semi | Kind::LBrace | Kind::RBrace | Kind::Arrow));
        self.bump();
        let has_value = !self.at(Kind::LBrace);
        let struct_literal = if self.at(Kind::LetKw) {
            // A `let` here is a refusal: what it would name could be read in every arm.
            self.error(Problem::ExpectedExpression);
            self.skip_while(|p| !matches!(p.current(), Kind::LBrace | Kind::Semi));
            false
        } else {
            has_value && self.condition()
        };
        if self.at(Kind::LBrace) {
            self.arms(has_value, has_value || may_be_unit);
        } else if !struct_literal {
            self.missing(Problem::MissingLBrace);
        }
        self.finish(m, Kind::WhenExpr);
    }

    /// `complete` if nothing needs to be said of a missing `else`.
    fn arms(&mut self, has_value: bool, complete: bool) {
        let m = self.start();
        self.bump();
        let outer = std::mem::replace(&mut self.by_line, true);
        let (mut otherwise, mut wrong) = (false, false);
        loop {
            match self.current() {
                Kind::RBrace => {
                    if !(complete || otherwise || wrong) {
                        self.error(Problem::MissingElse);
                    }
                    self.bump();
                    break;
                }
                k if k == Kind::Eof || starts_item(k) => {
                    self.error(Problem::MissingRBrace);
                    break;
                }
                k => {
                    if otherwise {
                        self.error(Problem::ArmAfterElse);
                    }
                    otherwise |= k == Kind::ElseKw;
                    let errors = self.diagnostics.len();
                    self.arm(has_value);
                    wrong |= self.diagnostics.len() > errors;
                }
            }
        }
        self.by_line = outer;
        self.finish(m, Kind::ArmList);
    }

    /// One arm, and what is wrong behind it up to the end of its line. It takes one token at least, or [`Self::arms`]
    /// would never end: what can't begin one is skipped, up to a `->`, which is taken, or past the first token of the line.
    fn arm(&mut self, has_value: bool) {
        let expected = if has_value { Problem::ExpectedPattern } else { Problem::ExpectedCondition };
        let (m, errors) = (self.start(), self.diagnostics.len());
        if matches!(self.current(), Kind::Comma | Kind::Semi | Kind::RBracket | Kind::RParen) {
            self.error(if matches!(self.current(), Kind::Comma | Kind::Semi) { Problem::ArmSeparator } else { expected });
            self.skip();
            self.skip_line();
            return self.finish(m, Kind::Error);
        }
        if !self.eat(Kind::ElseKw) {
            self.arm_start(has_value);
        }
        let mut arrow = self.arrow();
        if !arrow {
            // A pattern goes up to a `->`, whatever is in it.
            if self.diagnostics.len() == errors {
                self.error(Problem::MissingArrow);
            }
            self.skip_pattern(false);
            arrow = self.arrow();
        }
        if arrow {
            self.whole_expr();
        } else {
            self.skip_line();
        }
        debug_assert!(self.pos > m.token, "an arm of no tokens");
        self.finish(m, Kind::Arm);
        self.end_arm();
    }

    /// An arm's patterns and their `if`, or its condition.
    fn arm_start(&mut self, has_value: bool) {
        if self.word() == Some(b"_") && self.nth(1) == Kind::Arrow {
            self.error(Problem::AnyArm);
        } else if goes_on(self.current()) {
            let pipe = self.at(Kind::Pipe);
            self.error(if pipe { Problem::LeadingPipe } else { Problem::ArmOperator });
            if pipe {
                self.error_token(Problem::LeadingPipe);
            }
        }
        if !has_value {
            if starts_expr(self.current()) || self.at(Kind::ErrorToken) {
                // An `=` ends it: a condition assigns nothing, and `=>` is meant.
                self.expr_bp(RANGE, Structs::Allowed);
            } else {
                self.error(Problem::ExpectedCondition);
                self.skip_from_here(false);
            }
            return;
        }
        self.patterns(true);
        if self.at(Kind::IfKw) {
            let g = self.start();
            self.bump();
            self.expr_bp(RANGE, Structs::Allowed);
            self.finish(g, Kind::Guard);
        }
    }

    /// Takes the `->` of an arm, or a `=>` that stands for it.
    fn arrow(&mut self) -> bool {
        // An `=` is never the last token of a piece, so the one behind it is there.
        if self.at(Kind::Eq) && self.nth(1) == Kind::Gt {
            self.error(Problem::FatArrow);
            let m = self.start();
            self.bump();
            self.bump();
            self.finish(m, Kind::Error);
            return true;
        }
        self.eat(Kind::Arrow)
    }

    /// What stands between the end of an arm and the end of its line is one mistake. An `else` may be there, since
    /// with a `->` behind it it can't be anything but an arm.
    fn end_arm(&mut self) {
        let ends = matches!(self.current(), Kind::RBrace | Kind::Eof) || starts_item(self.current()) || self.begins_text_line();
        if ends && !self.at(Kind::Arrow) || self.at(Kind::ElseKw) && self.nth(1) == Kind::Arrow {
            return;
        }
        if self.at_match() {
            return self.match_expr();
        }
        self.missing(if self.at(Kind::Arrow) { Problem::ArmGoesOn } else { Problem::ArmSeparator });
        self.skip_line();
    }

    /// Whether the current token is the first of its line.
    #[inline]
    fn begins_text_line(&self) -> bool {
        self.tokens.breaks_line(self.text, self.pos)
    }

    /// Whether a line break before the token `n` after this one ends an arm there.
    #[inline]
    pub(super) fn arm_ends_before(&self, n: usize) -> bool {
        self.by_line && self.tokens.breaks_line(self.text, self.pos.saturating_add(n))
    }

    /// Puts what is left of a line, with whatever is in brackets that it opens, in an `Error` node.
    fn skip_line(&mut self) {
        self.skip_while(|p| !p.begins_text_line());
    }

    /// Puts what can't be in a pattern in an `Error` node: up to where one may go on, or in the parts of a case to the
    /// next part.
    fn skip_pattern(&mut self, part: bool) {
        self.skip_until_arrow(part, self.pos.saturating_sub(1));
    }

    /// The same, but the current token may be the first of its line.
    fn skip_from_here(&mut self, part: bool) {
        self.skip_until_arrow(part, self.pos);
    }

    fn skip_until_arrow(&mut self, part: bool, line: usize) {
        self.skip_while(|p| {
            let ends = match p.current() {
                Kind::Eq => p.nth(1) == Kind::Gt,
                Kind::Comma | Kind::Pipe => part,
                Kind::Arrow | Kind::Semi => true,
                _ => !part && p.pos > line && p.begins_text_line(),
            };
            !ends
        });
    }

    /// Takes tokens while `more` says so of one that is in no bracket opened since. A bracket that closes none ends it, and
    /// so does an item. Nothing taken gives no node.
    fn skip_while(&mut self, more: impl Fn(&Self) -> bool) {
        let m = self.start();
        let mut open = 0usize;
        while !self.at(Kind::Eof) && !starts_item(self.current()) {
            match self.current() {
                Kind::RParen | Kind::RBracket | Kind::RBrace if open == 0 => break,
                _ if open == 0 && !more(self) => break,
                Kind::LParen | Kind::LBracket | Kind::LBrace => open = open.saturating_add(1),
                Kind::RParen | Kind::RBracket | Kind::RBrace => open = open.saturating_sub(1),
                _ => {}
            }
            self.skip();
        }
        if self.pos > m.token {
            self.finish(m, Kind::Error);
        }
    }

    /// `pattern (| pattern)*`; `top` at the start of an arm.
    fn patterns(&mut self, top: bool) {
        let m = self.start();
        self.pattern(top);
        if !self.at(Kind::Pipe) {
            return;
        }
        while self.eat(Kind::Pipe) {
            self.pattern(top);
        }
        self.finish(m, Kind::OrPat);
    }

    fn pattern(&mut self, top: bool) {
        if !self.enter() {
            return;
        }
        let m = self.start();
        match self.current() {
            Kind::Ident => self.name_pattern(m),
            Kind::TrueKw | Kind::FalseKw | Kind::NoneKw | Kind::Int => {
                self.bump();
                self.finish(m, Kind::LiteralPat);
            }
            Kind::Minus if self.nth(1) == Kind::Int => {
                self.bump();
                self.bump();
                self.finish(m, Kind::LiteralPat);
            }
            Kind::LParen => {
                self.bump();
                let outer = std::mem::replace(&mut self.by_line, false);
                self.patterns(false);
                self.by_line = outer;
                self.expect(Kind::RParen, Problem::MissingRParen);
                self.finish(m, Kind::ParenPat);
            }
            _ => {
                self.error(Problem::ExpectedPattern);
                self.skip_from_here(!top);
            }
        }
        self.leave();
    }

    /// `_`, a new variable, or a case: with a capital first letter, after its enum's name or with parts.
    fn name_pattern(&mut self, m: Mark) {
        let mut kind = match self.word() {
            Some(b"_") => Kind::AnyPat,
            Some([b'A'..=b'Z', ..]) => Kind::CasePat,
            _ => Kind::NamePat,
        };
        self.bump();
        while self.at(Kind::Dot) {
            self.bump();
            self.name(Problem::CaseName);
            kind = Kind::CasePat;
        }
        if self.at(Kind::LParen) && !self.arm_ends_before(0) {
            let p = self.start();
            self.list(
                Kind::RParen,
                |k| starts_pattern(k) || starts_expr(k),
                |k| starts_item(k) || matches!(k, Kind::Arrow | Kind::Semi | Kind::RBrace),
                Self::part_pattern,
                Problem::ExpectedPattern,
            );
            self.finish(p, Kind::PatList);
            kind = Kind::CasePat;
        }
        self.finish(m, kind);
    }

    fn part_pattern(&mut self) {
        self.patterns(false);
        // `number: n`, `1..5` and the like.
        if !starts_pattern(self.current()) && starts_or_joins(self.current()) {
            self.error(Problem::ExpectedPattern);
            self.skip_pattern(true);
        }
    }

    /// `let mut name = value`, and what people write there from other languages.
    #[inline(never)]
    pub(super) fn let_condition(&mut self) -> bool {
        self.unchecked = true;
        let m = self.start();
        self.bump();
        self.eat(Kind::MutKw);
        if starts_name(self.current()) {
            self.name(Problem::VariableName);
        }
        if !self.at(Kind::Eq) {
            // `Some(x)`, or nothing but a name.
            self.missing(Problem::LetPattern);
            self.skip_while(|p| !matches!(p.current(), Kind::Eq | Kind::LBrace | Kind::Semi));
        }
        let mut struct_literal = false;
        if self.eat(Kind::Eq) {
            let outer = std::mem::replace(&mut self.bare, false);
            self.expr_bp(BELOW_AND, Structs::Forbidden);
            struct_literal = std::mem::replace(&mut self.bare, outer);
        }
        self.finish(m, Kind::LetCond);
        if matches!(self.current(), Kind::AmpAmp | Kind::PipePipe) {
            self.let_joined();
        }
        struct_literal
    }

    /// What is joined with an `if let`, up to the `{`.
    pub(super) fn let_joined(&mut self) {
        self.error(Problem::LetJoined);
        self.skip_while(|p| !matches!(p.current(), Kind::LBrace | Kind::Semi));
    }

    /// The first token of what was read as one expression before a `{`, else the one before this.
    fn match_word(&self) -> usize {
        let read = self.nodes.last().filter(|_| self.at(Kind::LBrace));
        read.map_or(self.pos.saturating_sub(1), |n| n.start as usize)
    }

    /// Whether what was just read is `match` with its value behind it, or both, as in the call `match (x)` and the
    /// difference `match -x`.
    #[cold]
    #[inline(never)]
    pub(super) fn at_match(&self) -> bool {
        if self.tokens.breaks_line(self.text, self.pos) {
            return false;
        }
        self.word_at(self.match_word()) == Some(b"match") && starts_expr(self.current())
    }

    /// The rest of a `match`, after its name or its call: one error at its name.
    pub(super) fn match_expr(&mut self) {
        self.error_at(self.match_word(), Problem::MatchExpr);
        let m = self.start();
        self.skip_while(|p| !matches!(p.current(), Kind::LBrace | Kind::Semi));
        if self.at(Kind::LBrace) {
            self.skip_braces();
        }
        self.finish(m, Kind::Error);
    }

    /// Takes a `{` and what is in it, with the `}`.
    fn skip_braces(&mut self) {
        let m = self.start();
        self.bump();
        self.skip_while(|_| true);
        self.eat(Kind::RBrace);
        self.finish(m, Kind::Error);
    }
}

/// Binds tighter than `&&` and `||`.
const BELOW_AND: u8 = 7;

fn starts_pattern(kind: Kind) -> bool {
    matches!(kind, Kind::Ident | Kind::Int | Kind::LParen | Kind::Minus | Kind::NoneKw | Kind::TrueKw | Kind::FalseKw)
}

fn starts_or_joins(kind: Kind) -> bool {
    starts_expr(kind) || matches!(kind, Kind::Colon | Kind::DotDot | Kind::Eq | Kind::IfKw)
}
