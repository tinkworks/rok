//! How long storage lasts, on the typed body: which values that a `let` borrows live as long as its variable, and
//! whether a reference may outlive what it refers to. Borrow checking will report the second at the use that is
//! wrong; until lowering comes after it, this refuses by where things are written, whatever order they run in.

use crate::check::{Body, ExprId, ExprKind, Ty, TypeKind};
use crate::syntax::NodeId;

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

/// The end of what outlasts the function: what a parameter refers to, or memory of its own.
const NEVER: u32 = u32::MAX;

/// Where a reference is kept that may outlive what it refers to: in a variable whose block goes on longer, or as the
/// value of a block, a loop or the function.
///
/// Storage ends with a statement or a block, and is named by that one's index: whatever is around it has a larger
/// one. A variable's reference is as short-lived as any that the variable is ever given.
pub(super) fn outlived(body: &Body) -> Option<NodeId> {
    let exprs = body.exprs();
    let is_ref = |ty| matches!(body.types.kind(ty), TypeKind::Ref { .. });
    let (ends, homes) = ends(body);
    let mut kept = vec![NEVER; body.locals.len()];
    // Of a reference, the end of what it refers to; of a place, its own; of any other value, that of the
    // temporary it would be put in.
    let mut lasts = vec![NEVER; exprs.len()];
    loop {
        let mut settled = true;
        for (i, e) in exprs.iter().enumerate() {
            let of = |e: ExprId| lasts[e.index()];
            let leaves = |v: ExprId, end: u32| is_ref(body.expr(v).ty) && of(v) <= end;
            let mut given = None;
            let last = match e.kind {
                ExprKind::Local(l) if is_ref(e.ty) => kept[l.0 as usize],
                ExprKind::Local(l) => homes[l.0 as usize],
                ExprKind::Field { base: x, .. }
                | ExprKind::Index { base: x, .. }
                | ExprKind::Deref(x)
                | ExprKind::Coerce(x)
                | ExprKind::Ref { to: x, .. } => of(x),
                ExprKind::Let { local, init: Some(value) } => {
                    given = Some((local, value));
                    NEVER
                }
                ExprKind::Assign { to, value } => {
                    if let ExprKind::Local(l) = body.expr(to).kind {
                        given = Some((l, value));
                    }
                    NEVER
                }
                ExprKind::Return(Some(v)) if leaves(v, NEVER - 1) => return Some(body.expr(v).node),
                ExprKind::Block { value: Some(v), .. } if leaves(v, index(i)) => return Some(body.expr(v).node),
                ExprKind::Loop { breaks, .. } if is_ref(e.ty) => {
                    let mut last = NEVER;
                    for &b in body.list(breaks) {
                        let ExprKind::Break(Some(v)) = body.expr(b).kind else { continue };
                        if leaves(v, index(i)) {
                            return Some(body.expr(v).node);
                        }
                        last = last.min(of(v));
                    }
                    last
                }
                _ if e.ty == Ty::NEVER => NEVER,
                ExprKind::Block { value: Some(v), .. } if is_ref(e.ty) => of(v),
                ExprKind::If { then, other: Some(other), .. } if is_ref(e.ty) => of(then).min(of(other)),
                // It may come from any reference that the function was given.
                ExprKind::Call { args, .. } if is_ref(e.ty) => {
                    body.list(args).iter().filter(|&&a| is_ref(body.expr(a).ty)).fold(NEVER, |last, &a| last.min(of(a)))
                }
                ExprKind::CallBuiltin { .. } if is_ref(e.ty) => NEVER,
                _ => ends[i],
            };
            if let Some((l, value)) = given.filter(|&(_, v)| is_ref(body.expr(v).ty)) {
                let (l, last) = (l.0 as usize, of(value));
                if last < homes[l] {
                    return Some(body.expr(value).node);
                }
                if last < kept[l] {
                    kept[l] = last;
                    settled = false;
                }
            }
            lasts[i] = last;
        }
        if settled {
            return None;
        }
    }
}

/// By expression, the end of a temporary that it would be put in, and by variable, the variable's.
fn ends(body: &Body) -> (Vec<u32>, Vec<u32>) {
    let exprs = body.exprs();
    let root = index(body.root.index());
    let (mut ends, mut homes) = (vec![root; exprs.len()], vec![root; body.locals.len()]);
    let mut longer = Vec::new();
    // From the outside in.
    for (i, e) in exprs.iter().enumerate().rev() {
        let end = ends[i];
        body.parts(e.kind, |p| ends[p.index()] = end);
        match e.kind {
            ExprKind::Block { stmts, value } => {
                for &s in body.list(stmts) {
                    ends[s.index()] = index(s.index());
                    if let ExprKind::Let { local, .. } = body.expr(s).kind {
                        homes[local.0 as usize] = index(i);
                    }
                }
                if let Some(value) = value {
                    ends[value.index()] = index(i);
                }
            }
            ExprKind::Let { local, init: Some(init) } => {
                let mut values = Vec::new();
                extended(body, init, &mut values);
                longer.extend(values.into_iter().map(|v| (v, homes[local.0 as usize])));
            }
            _ => {}
        }
    }
    // What such a value is made of is still the statement's.
    for (value, end) in longer {
        ends[value.index()] = end;
    }
    (ends, homes)
}

fn index(i: usize) -> u32 {
    u32::try_from(i).expect("a definition has fewer than 2^32 of anything")
}
