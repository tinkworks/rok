//! Types.

use super::{Kind, Mark, Parser, Problem, recovers};

impl Parser<'_> {
    pub(super) fn ty(&mut self) {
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

    #[cold]
    #[inline(never)]
    fn type_after_unknown(&mut self) {
        self.unknown(Problem::ExpectedType);
        if matches!(self.current(), Kind::Ident | Kind::LBracket | Kind::Amp | Kind::AmpAmp) {
            self.ty();
        }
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
}
