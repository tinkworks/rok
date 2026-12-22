//! Which values that a `let` borrows live as long as its variable, on the typed body. The rule is docs/borrow.md's,
//! "Which values a `let` keeps", which borrow checking follows with code of its own.

use crate::check::{Body, ExprId, ExprKind};

/// The values without a variable that live as long as the variable a `let` makes of `init`, in order: Rust's rule for
/// extended temporaries. They are what `&` is of, if that `&` is the value itself or ends a block or an `if` that is,
/// and what such a place is a part of: `&5`, `&S { … }.x`, `&*&5`, `if c { &1 } else { &2 }`, but not `f(&5)`.
pub(super) fn extended(body: &Body, init: ExprId, out: &mut Vec<ExprId>) {
    let first = out.len();
    let mut todo = vec![init];
    while let Some(e) = todo.pop() {
        match body.expr(e).kind {
            ExprKind::Coerce(x) | ExprKind::Block { value: Some(x), .. } => todo.push(x),
            ExprKind::If { then, other: Some(other), .. } => todo.extend([then, other]),
            ExprKind::Ref { to, .. } => out.extend(place_of(body, to)),
            _ => {}
        }
    }
    out[first..].sort_unstable();
}

/// The value that a place is a part of, if that is in no variable and not behind a reference made elsewhere.
fn place_of(body: &Body, mut place: ExprId) -> Option<ExprId> {
    loop {
        place = match body.expr(place).kind {
            ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
            ExprKind::Local(_) => return None,
            ExprKind::Deref(mut of) => {
                while let ExprKind::Coerce(x) = body.expr(of).kind {
                    of = x;
                }
                let ExprKind::Ref { to, .. } = body.expr(of).kind else { return None };
                to
            }
            _ => return Some(place),
        };
    }
}
