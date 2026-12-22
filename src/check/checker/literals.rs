//! Literals, and whether a number fits its type.

use super::Checker;
use crate::check::body::{Expr, ExprId, ExprKind};
use crate::check::code::{Code, Diagnostic, Place};
use crate::check::infer::INT;
use crate::check::types::{Ty, index};
use crate::check::{Env, literal};
use crate::syntax::{Kind, NodeId, unescape};

impl<'a, E: Env<'a>> Checker<'_, 'a, E> {
    pub(super) fn literal(&mut self, n: NodeId) -> ExprId {
        let t = self.ast.first_token(n);
        let text = self.ast.token_text(t);
        let bad = |c: &mut Self, code, message: String| {
            c.report(Diagnostic::new(code, Place::whole(n), message));
            c.error(n)
        };
        match self.ast.token(t) {
            Kind::TrueKw => self.push(n, Ty::BOOL, ExprKind::Bool(true), false),
            Kind::FalseKw => self.push(n, Ty::BOOL, ExprKind::Bool(false), false),
            Kind::Str => {
                let i = index(self.strings.len());
                self.strings.push(unescape(text).into());
                self.push(n, Ty::STR, ExprKind::Str(i), false)
            }
            Kind::Int => match literal::parse(text) {
                Ok((value, ty)) => {
                    let e = self.push(n, ty.unwrap_or(INT), ExprKind::Int { value, negative: false }, false);
                    if i64::try_from(value).is_err() {
                        self.unusual.push(e);
                    }
                    e
                }
                Err(literal::Bad::TooLarge) => bad(self, Code::LiteralOutOfRange, format!("`{text}` doesn't fit in 64 bits")),
                Err(literal::Bad::Suffix) => {
                    bad(self, Code::BadLiteral, format!("`{text}` isn't a number: only `i64` or `u64` can follow the digits"))
                }
                Err(literal::Bad::Digits) => bad(self, Code::BadLiteral, format!("`{text}` isn't a number in the base its prefix names")),
            },
            _ => bad(self, Code::BadLiteral, format!("`{text}`: there are no floating-point numbers yet")),
        }
    }

    pub(super) fn in_range(&mut self, e: ExprId) {
        let Expr { node, ty, kind: ExprKind::Int { value, negative } } = self.expr(e) else { return };
        let (fits, range) = match ty {
            Ty::U64 => (!negative || value == 0, "0 to 18446744073709551615"),
            Ty::I64 => (value <= i64::MIN.unsigned_abs() - u64::from(!negative), "-9223372036854775808 to 9223372036854775807"),
            _ => return,
        };
        if !fits {
            let message =
                format!("`{}{value}` doesn't fit {}, which goes from {range}", if negative { "-" } else { "" }, self.describe(ty));
            self.report(Diagnostic::new(Code::LiteralOutOfRange, Place::whole(node), message));
        }
    }
}
