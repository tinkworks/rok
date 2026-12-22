//! What a body must be before a later stage may read it: every type settled, no error, a size for every value, and
//! no way to its end without the value that the function returns. The checker sees to it; this looks again, so
//! that a mistake there ends as an error and never as wrong machine code. It reads the finished body and shares
//! no rule with the checker.

use super::body::{BinOp, Body, ExprId, ExprKind};
use super::code::{Code, Diagnostic, Place};
use super::infer::open;
use super::signature::{Sig, SigKind};
use super::types::{Ty, TypeKind};
use crate::syntax::NodeId;

const UNSETTLED: &str = "a type was never settled";
const UNREPORTED: &str = "an error was never reported";
const UNSTORABLE: &str = "a type is made of one that can't be stored";
const UNSIZED: &str = "a value has no size";
const NO_VALUE: &str = "a value that is needed is never given";

/// The first thing that is wrong with a body in which nothing was reported, `sig` being its function's.
pub(super) fn flaw(body: &Body, sig: &Sig) -> Option<Diagnostic> {
    let (at, what) = declared(body).or_else(|| expressions(body, sig))?;
    let message = format!("the compiler made a mistake here, so this function isn't compiled: please report it ({what})");
    Some(Diagnostic::new(Code::Internal, at, message))
}

type Found = Option<(Place, &'static str)>;

fn wrong(ty: Ty) -> Option<&'static str> {
    match ty {
        _ if open(ty) => Some(UNSETTLED),
        Ty::ERROR => Some(UNREPORTED),
        _ => None,
    }
}

fn is_slice(body: &Body, ty: Ty) -> bool {
    // Most are of one of the fixed types.
    ty > Ty::STR && matches!(body.types.kind(ty), TypeKind::Slice { .. })
}

/// The types that others are made of, and those of the variables.
fn declared(body: &Body) -> Found {
    let inner = |ty: Ty| wrong(ty).or_else(|| (!body.types.kind(ty).storable()).then_some(UNSTORABLE));
    let made = body.types.more.iter().find_map(|t| match t.kind {
        TypeKind::Array { elem, .. } | TypeKind::Slice { elem } => inner(elem),
        TypeKind::Ref { to, .. } if !is_slice(body, to) => inner(to),
        _ => None,
    });
    let of = |ty: Ty| wrong(ty).or_else(|| is_slice(body, ty).then_some(UNSIZED));
    made.map(|what| (Place::ITEM, what)).or_else(|| body.locals.iter().find_map(|l| of(l.ty).map(|what| (Place::whole(l.node), what))))
}

/// Whether an expression is looked at for what it is, and not only for its type.
fn has_rule(kind: ExprKind) -> bool {
    use ExprKind::{Block, Break, Continue, Error, Let, Loop, Return, While};
    matches!(kind, Error | Block { .. } | Let { .. } | While { .. } | Loop { .. } | Break(_) | Continue | Return(_))
}

/// The first expression that is in this one. All between the two are in it too.
pub(super) fn first(body: &Body, of: usize) -> usize {
    let mut at = of;
    loop {
        let mut least = at;
        body.parts(body.exprs()[at].kind, |p| least = least.min(p.index()));
        if least == at {
            return at;
        }
        at = least;
    }
}

/// Each expression's type, and where control goes: what has the type `!` must never come to its end, and neither must
/// the function without its value.
fn expressions(body: &Body, sig: &Sig) -> Found {
    let SigKind::Fn { ret, .. } = sig.kind else { return Some((Place::ITEM, "a body without a function")) };
    // A slice is only ever a place that a reference is made to or that is indexed. Each expression is part of
    // one other, after it, so as many are used so as there are.
    let mut slices: Vec<NodeId> = Vec::new();
    // Of each expression, whether control never comes out of it, once there is one; and how many of these are not
    // yet part of another. There are none for most of a body, and then nothing is to be followed.
    let mut never: Vec<bool> = Vec::new();
    let mut waiting = 0usize;
    // The `break`s that control reaches and whose loop hasn't come yet.
    let mut breaks: Vec<usize> = Vec::new();
    for (i, e) in body.exprs().iter().enumerate() {
        // Nearly all: of a fixed type that has values, with no rule of its own, and nothing around that never ends.
        let fixed = Ty::UNIT <= e.ty && e.ty <= Ty::STR;
        if fixed && waiting == 0 && slices.is_empty() && !has_rule(e.kind) {
            continue;
        }
        let error = matches!(e.kind, ExprKind::Error).then_some(UNREPORTED);
        if let Some(what) = error.or_else(|| wrong(e.ty)) {
            return Some((Place::whole(e.node), what));
        }
        if !slices.is_empty()
            && let ExprKind::Index { base, .. } | ExprKind::Ref { to: base, .. } = e.kind
            && is_slice(body, body.expr(base).ty)
        {
            slices.pop();
        }
        if is_slice(body, e.ty) {
            slices.push(e.node);
        }
        let of = |e: ExprId| never.get(e.index()) == Some(&true);
        let ok = match e.kind {
            ExprKind::Block { value: Some(v), .. } => body.expr(v).ty == e.ty,
            ExprKind::Block { value: None, .. } => e.ty == Ty::UNIT || e.ty == Ty::NEVER,
            ExprKind::Let { local, init } => body.locals[local.0 as usize].ty != Ty::NEVER || init.is_some_and(of),
            ExprKind::Return(value) => matches!(value.map_or(Ty::UNIT, |v| body.expr(v).ty), ty if ty == ret || ty == Ty::NEVER),
            _ => true,
        };
        let mut inside = 0usize;
        if waiting > 0 {
            body.parts(e.kind, |p| inside += usize::from(of(p)));
            waiting = waiting.saturating_sub(inside);
        }
        let any = inside > 0;
        // Whether a `break` before `end` leaves this loop. It takes all that are in it.
        let mut left = |end: usize| {
            if breaks.is_empty() {
                return false;
            }
            let start = first(body, i);
            let inside = breaks.iter().rposition(|&b| b < start).map_or(0, |at| at + 1);
            let left = breaks.get(inside).is_some_and(|&b| b < end);
            breaks.truncate(inside);
            left
        };
        let stops = match e.kind {
            ExprKind::Break(_) => {
                if !any {
                    breaks.push(i);
                }
                true
            }
            ExprKind::Return(_) | ExprKind::Continue => true,
            ExprKind::Loop { .. } => !left(i),
            // If its condition never ends, only a `break` in that leaves it.
            ExprKind::While { cond, .. } => !left(cond.index() + 1) && of(cond),
            ExprKind::If { cond, then, other } => any && (of(cond) || (of(then) && other.is_some_and(of))),
            ExprKind::Binary { op: BinOp::And | BinOp::Or, left, .. } => of(left),
            // One is only read after its `let`, which is looked at itself.
            ExprKind::Local(_) => e.ty == Ty::NEVER,
            _ => any,
        };
        if !ok || (e.ty == Ty::NEVER && !stops) {
            return Some((Place::whole(e.node), NO_VALUE));
        }
        if stops {
            never.resize(i, false);
            never.push(true);
            waiting += 1;
        }
    }
    if let Some(&n) = slices.first() {
        return Some((Place::whole(n), UNSIZED));
    }
    let root = body.expr(body.root);
    (root.ty != ret && root.ty != Ty::NEVER).then_some((Place::whole(root.node), NO_VALUE))
}
