//! Items: functions, structs, enums, and those that aren't built yet.

use super::{Kind, Parser, Problem, starts_item, starts_name};

/// Where an item may start after what is none.
pub(super) fn ends_garbage(kind: Kind) -> bool {
    starts_item(kind) || starts_unbuilt_item(kind)
}

/// The words that start an item of a kind that isn't built yet, or stand before one.
pub(super) fn starts_unbuilt_item(kind: Kind) -> bool {
    matches!(kind, Kind::ConstKw | Kind::ExternKw | Kind::ImplKw | Kind::PubKw | Kind::TraitKw | Kind::TypeKw | Kind::UseKw)
}

impl Parser<'_> {
    pub(super) fn fn_item(&mut self) {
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

    pub(super) fn struct_item(&mut self) {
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

    /// `enum Name { Case, Case(part: type) }`. Whether two cases have one name, and how one begins, is for the checker.
    pub(super) fn enum_item(&mut self) {
        self.unchecked = true;
        let m = self.start();
        self.bump();
        self.name(Problem::EnumName);
        if self.at(Kind::LBrace) {
            let c = self.start();
            self.list(Kind::RBrace, starts_name, starts_item, Self::case_def, Problem::ExpectedCase);
            self.finish(c, Kind::CaseList);
        } else {
            self.error(Problem::MissingLBrace);
        }
        self.finish(m, Kind::Enum);
    }

    fn case_def(&mut self) {
        let m = self.start();
        self.name(Problem::CaseName);
        if matches!(self.current(), Kind::LParen | Kind::LBrace) {
            let p = self.start();
            let close = if self.at(Kind::LParen) {
                Kind::RParen
            } else {
                // `Card { number: i64 }`, as Rust has it too.
                self.error(Problem::MissingLParen);
                Kind::RBrace
            };
            self.list(
                close,
                |k| starts_name(k) || matches!(k, Kind::Amp | Kind::AmpAmp | Kind::LBracket | Kind::LParen),
                |k| starts_item(k) || matches!(k, Kind::LBrace | Kind::RBrace | Kind::Semi),
                Self::part_def,
                Problem::ExpectedPart,
            );
            self.finish(p, Kind::PartList);
        }
        self.finish(m, Kind::CaseDef);
    }

    fn part_def(&mut self) {
        let m = self.start();
        if starts_name(self.current()) && self.nth(1) == Kind::Colon {
            self.name(Problem::FieldName);
            self.bump();
        } else {
            self.error(Problem::UnnamedPart);
        }
        self.ty();
        if self.pos == m.token {
            // A reserved word that begins no type: a part takes a token at least, or the list would never end.
            self.error_token(Problem::ReservedWord);
        }
        self.finish(m, Kind::FieldDef);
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
    pub(super) fn at_unbuilt_item(&self) -> bool {
        starts_unbuilt_item(self.current())
            || self.modifier()
            || matches!(self.word(), Some(b"macro" | b"property" | b"model")) && self.nth(1) == Kind::Ident
    }

    /// An item up to the end of its block or its `;`, or to the next item if it has neither.
    #[cold]
    #[inline(never)]
    pub(super) fn unbuilt_item(&mut self) {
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
}
