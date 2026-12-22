//! A function's first line, from its parameters to its contract.

use super::exprs::starts_expr;
use super::{Kind, Parser, Problem, starts_item, starts_name};

/// What an error in a contract doesn't skip: the body, the return type and whatever ends the item.
fn ends_clause(kind: Kind) -> bool {
    starts_item(kind) || matches!(kind, Kind::LBrace | Kind::Arrow | Kind::Eof)
}

impl Parser<'_> {
    pub(super) fn param(&mut self) {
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

    pub(super) fn ret_type(&mut self) {
        let m = self.start();
        self.bump();
        self.ty();
        self.finish(m, Kind::RetType);
    }

    // Contracts.

    /// The clause that the current token starts, if a clause may start here. The words aren't keywords: the
    /// lexer gives a name, and only where no name can follow is it asked whether it is one of them.
    pub(super) fn clause_word(&self) -> Option<Kind> {
        self.clause_word_at(self.pos)
    }

    pub(super) fn clause_word_at(&self, token: usize) -> Option<Kind> {
        match self.word_at(token)? {
            b"requires" => Some(Kind::Requires),
            b"ensures" => Some(Kind::Ensures),
            _ => None,
        }
    }

    /// Whether a clause starts here, those that aren't built yet included: `needs`, `throws` and `where`.
    pub(super) fn at_clause(&self) -> bool {
        matches!(self.current(), Kind::ThrowsKw | Kind::WhereKw) || self.at_clause_word(self.pos)
    }

    /// Whether this name is the word of a clause, where one may start.
    pub(super) fn at_clause_word(&self, token: usize) -> bool {
        self.word_at(token) == Some(b"needs") || self.clause_word_at(token).is_some()
    }

    /// The clauses after a signature, up to the body. A name can't go on with a condition, so the word of
    /// the next clause ends this one. Kept out of `fn_item`: most functions have none.
    #[inline(never)]
    pub(super) fn contract(&mut self) {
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
    pub(super) fn skip_in_contract(&mut self, problem: Problem) {
        if ends_clause(self.current()) {
            self.missing(problem);
        } else {
            self.error_until(ends_clause, problem);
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
}
