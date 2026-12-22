//! What each expression may write to, worked out before any is lowered: an operand is a variable's content as it is
//! when the operation runs, so one that a later operand may write to is copied first.

use super::Refused;
use crate::check::{Body, ExprId, ExprKind, Ty};

/// Something is assigned to in it.
pub(super) const ASSIGNS: u8 = 1;
/// Something is called in it, which may write through a reference.
pub(super) const CALLS: u8 = 2;

/// Fills `writes`, by expression, with what may happen in it, and `changed`, by variable, with what may write to
/// that variable: nothing, for most.
pub(super) fn scan(body: &Body, writes: &mut Vec<u8>, changed: &mut Vec<u8>) -> Result<(), Refused> {
    writes.clear();
    changed.clear();
    changed.resize(body.locals.len(), 0);
    for e in body.exprs() {
        if e.ty == Ty::ERROR || e.kind == ExprKind::Error {
            return Err(Refused::NoType(e.node));
        }
        let of = |e: ExprId| writes[e.index()];
        let all = |list: &[ExprId]| list.iter().fold(0, |x, &e| x | of(e));
        let is = match e.kind {
            ExprKind::Error
            | ExprKind::Int { .. }
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Local(_)
            | ExprKind::Continue
            | ExprKind::Break(None)
            | ExprKind::Return(None)
            | ExprKind::Let { init: None, .. } => 0,
            ExprKind::Ref { mutable, to } => {
                if mutable {
                    change(body, to, ASSIGNS | CALLS, changed);
                }
                of(to)
            }
            ExprKind::Field { base: x, .. }
            | ExprKind::Deref(x)
            | ExprKind::Coerce(x)
            | ExprKind::Unary { of: x, .. }
            | ExprKind::Repeat { value: x }
            | ExprKind::Convert { of: x, .. }
            | ExprKind::Let { init: Some(x), .. }
            | ExprKind::Loop { body: x, .. }
            | ExprKind::Break(Some(x))
            | ExprKind::Return(Some(x)) => of(x),
            ExprKind::Index { base: a, index: b } | ExprKind::Binary { left: a, right: b, .. } | ExprKind::While { cond: a, body: b } => {
                of(a) | of(b)
            }
            ExprKind::Assign { to, value } | ExprKind::AssignOp { to, value, .. } => {
                change(body, to, ASSIGNS, changed);
                of(to) | of(value) | ASSIGNS
            }
            ExprKind::Call { args, .. } => all(body.list(args)) | CALLS,
            ExprKind::CallBuiltin { args, .. } | ExprKind::Array { elems: args } => all(body.list(args)),
            ExprKind::Struct { inits } => body.inits(inits).iter().fold(0, |x, i| x | of(i.value)),
            ExprKind::Block { stmts, value } => all(body.list(stmts)) | value.map_or(0, of),
            ExprKind::If { cond, then, other } => of(cond) | of(then) | other.map_or(0, of),
        };
        writes.push(is);
    }
    Ok(())
}

/// Notes what may write to the variable that a place is a part of, if it is in one and not behind a reference.
fn change(body: &Body, mut place: ExprId, by: u8, changed: &mut [u8]) {
    loop {
        match body.expr(place).kind {
            ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => place = base,
            ExprKind::Local(l) => return changed[l.0 as usize] |= by,
            _ => return,
        }
    }
}
