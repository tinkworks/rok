//! What borrow checking says to the user: where the reference was made, where it is still needed, and what to
//! write instead.

use super::state::{How, Lost, Root};
use super::{COPIED_BYTES, Env, Found, Moves, moves};
use crate::check::{Ast, Body, Code, Diagnostic, ExprId, ExprKind, Fix, LocalId, Place};
use crate::query::Cycle;

struct Words<'r, 'a> {
    body: &'r Body,
    ast: Ast<'a>,
}

/// Why a value is moved.
struct Why {
    reason: String,
    copy: Option<Fix>,
}

/// The diagnostics, in the order of the text. The tree is read only if there is one.
pub(super) fn diagnostics<'a>(body: &Body, env: &mut impl Env<'a>, found: &[Found]) -> Result<Vec<Diagnostic>, Cycle> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let Some(ast) = env.ast()? else { return Ok(Vec::new()) };
    let words = Words { body, ast };
    let mut out = Vec::with_capacity(found.len());
    for f in found {
        out.push(match *f {
            Found::UsedAfterMove { local, at, moved } => {
                let why = words.why(moved, env)?;
                words.used_after_move(local, at, moved, &why)
            }
            Found::CantMove { at, repeated } => {
                let why = words.why(at, env)?;
                words.cant_move(at, repeated, &why)
            }
            _ => words.diagnostic(f),
        });
    }
    out.sort_by_key(|d| (ast.span(d.at).start, d.code));
    Ok(out)
}

/// What is said of a second place, which may come round only with the next turn of a loop.
fn later(first: ExprId, then: ExprId, say: &str) -> String {
    if then < first { format!("{say} here, the next time round the loop") } else { format!("{say} here") }
}

impl Words<'_, '_> {
    fn at(&self, e: ExprId) -> Place {
        Place::whole(self.body.expr(e).node)
    }

    fn defined(&self, local: LocalId) -> Place {
        Place::name(self.body.locals[local.0 as usize].node)
    }

    fn name(&self, local: LocalId) -> &str {
        self.ast.name(self.body.locals[local.0 as usize].node).unwrap_or_default()
    }

    /// A place as it is written, without the `&` before it; what is long isn't repeated.
    fn text(&self, e: ExprId) -> String {
        let e = if let ExprKind::Ref { to, .. } = self.body.expr(e).kind { to } else { e };
        let text = self.ast.source(self.at(e));
        if text.len() > 40 || text.contains('\n') { "this".into() } else { format!("`{text}`") }
    }

    /// Why the value of an expression is moved, and how to copy it if that can be done.
    fn why<'e>(&self, e: ExprId, env: &mut impl Env<'e>) -> Result<Why, Cycle> {
        let ty = self.body.expr(e).ty;
        let why = moves(&self.body.types, ty, env)?;
        let name = self.body.types.show(ty, &|def| env.name(def));
        Ok(match why {
            Some(Moves::Large(bytes)) => {
                let place = self.ast.source(self.at(e));
                let place = if let ExprKind::Deref(_) = self.body.expr(e).kind { format!("({place})") } else { place.into() };
                let bytes = bytes.map_or_else(|| "more than 2^64".into(), |b| b.to_string());
                let reason = format!("`{name}` takes {bytes} bytes, and only up to {COPIED_BYTES} are copied without asking");
                Why { reason, copy: Some(Fix::one(format!("write `{place}.copy()`"), self.at(e), format!("{place}.copy()"))) }
            }
            _ => Why { reason: format!("`{name}` owns memory, so it is never copied without asking"), copy: None },
        })
    }

    fn used_after_move(&self, local: LocalId, at: ExprId, moved: ExprId, why: &Why) -> Diagnostic {
        let name = self.name(local);
        let copy = if why.copy.is_some() { format!(", or copy it there with `{name}.copy()`") } else { String::new() };
        let message = format!("`{name}` was moved, so it holds nothing here: {}. Lend it there with `&{name}`{copy}", why.reason);
        let loops = if moved >= at { ", the last time round the loop" } else { "" };
        let mut d =
            Diagnostic::new(Code::UsedAfterMove, self.at(at), message).with(None, self.at(moved), format!("it is moved here{loops}"));
        d.fix.clone_from(&why.copy);
        d
    }

    fn cant_move(&self, at: ExprId, repeated: bool, why: &Why) -> Diagnostic {
        let message = if repeated {
            format!("`[x; n]` makes copies: {}. Write out the elements", why.reason)
        } else {
            let copy = if why.copy.is_some() { ", or copy it with `.copy()`" } else { "" };
            format!("this can't be moved out of the place it is in: {}. Lend it with `&`{copy}", why.reason)
        };
        let mut d = Diagnostic::new(Code::CantMove, self.at(at), message);
        d.fix.clone_from(&why.copy);
        d
    }

    fn diagnostic(&self, found: &Found) -> Diagnostic {
        match *found {
            Found::NotMut { local, at, borrowed } => {
                let name = self.name(local);
                let what = if borrowed { "borrowed as `&mut`" } else { "changed" };
                let message = format!("`{name}` isn't `mut`, so it can't be {what}: write `mut {name}` where it is defined");
                let mut d = Diagnostic::new(Code::NotMut, self.at(at), message).with(None, self.defined(local), "it is defined here");
                d.fix = Some(Fix::one(format!("write `mut {name}`"), self.defined(local), format!("mut {name}")));
                d
            }
            Found::BehindShared { local, at } => {
                let message = "this is behind a `&` reference, so it can't be changed: that takes a `&mut`";
                let d = Diagnostic::new(Code::BehindShared, self.at(at), message.into());
                match local {
                    Some(l) => d.with(None, self.defined(l), "this is the `&` reference"),
                    None => d,
                }
            }
            Found::NotGiven { local, at, ever } => {
                let name = self.name(local);
                let message = if ever {
                    format!("`{name}` may have no value here: give it one on every way that leads here")
                } else {
                    format!("`{name}` has no value yet: give it one before this")
                };
                Diagnostic::new(Code::NotGiven, self.at(at), message).with(None, self.defined(local), "it is defined here without one")
            }
            Found::UsedAfterMove { .. } | Found::CantMove { .. } => unreachable!("these ask why the value is moved"),
            Found::TooMany => {
                let message = "too many references are in use at once here to check them: split the function";
                Diagnostic::new(Code::TooManyBorrows, Place::ITEM, message.into())
            }
            Found::Rebound { local, at } => {
                let name = self.name(local);
                let message = format!("`{name}` is given another reference while this is using the one it had: do that before");
                Diagnostic::new(Code::StillBorrowed, self.at(at), message)
            }
            Found::ReturnsOwn { made, root } => Diagnostic::new(Code::ReturnsOwn, self.at(made), self.returns_own(root)),
            Found::Lost { lost, made, at, root, mutable, elements } => self.lost(lost, made, at, root, mutable, elements),
        }
    }

    fn returns_own(&self, root: Root) -> String {
        match root {
            Root::Local(l) => {
                let name = self.name(LocalId(l));
                format!("`{name}` ends with the function, so no reference to it can be returned: return its value")
            }
            Root::Heap(_) => "a function can only return a reference that comes from one of its parameters: \
                              make the array in the caller and pass it as a `&mut`"
                .into(),
            _ => "this value ends with the function, so no reference to it can be returned: return the value".into(),
        }
    }

    fn lost(&self, lost: Lost, made: ExprId, at: ExprId, root: Root, mutable: bool, elements: bool) -> Diagnostic {
        let what = self.text(lost.at);
        let kind = if mutable { "`&mut` reference" } else { "reference" };
        let (done, instead) = match lost.how {
            How::Scope => {
                let Root::Local(l) = root else {
                    let message = "this value ends with the block that its `let` is in, and the reference to it is needed after that: \
                                   put it in a variable before the block";
                    return self.outlived(made, at, message.into());
                };
                let name = self.name(LocalId(l));
                let message = format!(
                    "`{name}` ends with its block, and this reference to it is needed after that: define `{name}` before the block"
                );
                return self.outlived(made, at, message);
            }
            How::Statement => {
                let message = "this value ends with its statement, and the reference to it is needed after that: \
                               put it in a variable first, `let v = …;`, and use `&v`";
                return self.outlived(made, at, message.into());
            }
            How::Read => ("read", "read it into a variable before the reference is made"),
            How::Borrowed { .. } if elements && self.is_element(lost.at) => {
                ("borrowed", "two indexes may be equal, so use one element's reference up before the next is made")
            }
            How::Borrowed { mutable: true } => ("borrowed as `&mut`", "make this borrow after the last use of the other"),
            How::Borrowed { mutable: false } => ("borrowed", "make this borrow after the last use of the other"),
            How::Moved => ("moved", "move it after the last use of the reference"),
            How::Updated | How::Changed if mutable => ("changed", "change it through the reference, or after its last use"),
            How::Updated | How::Changed => ("changed", "change it after the last use of the reference"),
        };
        let message = format!("{what} is {done} while a {kind} to it is still needed: {instead}");
        Diagnostic::new(Code::StillBorrowed, self.at(lost.at), message).with(None, self.at(made), "the reference is made here").with(
            None,
            self.at(at),
            later(lost.at, at, "it is still needed"),
        )
    }

    fn outlived(&self, made: ExprId, at: ExprId, message: String) -> Diagnostic {
        Diagnostic::new(Code::Outlived, self.at(made), message).with(None, self.at(at), later(made, at, "the reference is used"))
    }

    /// Whether an expression refers to an element or a part of one.
    fn is_element(&self, e: ExprId) -> bool {
        let ExprKind::Ref { to: mut at, .. } = self.body.expr(e).kind else { return false };
        while let ExprKind::Field { base, .. } = self.body.expr(at).kind {
            at = base;
        }
        matches!(self.body.expr(at).kind, ExprKind::Index { .. })
    }
}
