//! What each expression may write to, worked out before any is lowered: an operand is a variable's content as it is
//! when the operation runs, so one that a later operand may write to is copied first.

use crate::check::{Body, ExprId, ExprKind};

/// Something is assigned to in it.
pub(super) const ASSIGNS: u8 = 1;
/// Something is called in it, which may write through a reference.
pub(super) const CALLS: u8 = 2;
/// Of a variable: something in the body has its name, to read it or to write to it.
pub(super) const NAMED: u8 = 4;

/// Fills `writes`, by expression, with what may happen in it, and `changed`, by variable, with what may write to
/// that variable: nothing, for most; and whether it is [`NAMED`]. Whether the body makes a reference to anything.
pub(super) fn scan(body: &Body, writes: &mut Vec<u8>, changed: &mut Vec<u8>) -> bool {
    writes.clear();
    changed.clear();
    changed.resize(body.locals.len(), 0);
    let mut refers = false;
    for e in body.exprs() {
        let mut is = match e.kind {
            ExprKind::Ref { mutable, to } => {
                refers = true;
                if mutable {
                    change(body, to, ASSIGNS | CALLS, changed);
                }
                0
            }
            ExprKind::Assign { to, .. } | ExprKind::AssignOp { to, .. } => {
                change(body, to, ASSIGNS, changed);
                ASSIGNS
            }
            ExprKind::Call { .. } => CALLS,
            ExprKind::Local(l) => {
                changed[l.0 as usize] |= NAMED;
                0
            }
            _ => 0,
        };
        body.parts(e.kind, |p| is |= writes[p.index()]);
        writes.push(is);
    }
    refers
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
