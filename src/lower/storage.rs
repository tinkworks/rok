//! How long storage lasts, on the typed body: which values that a `let` borrows live as long as its variable, and
//! whether a reference may outlive what it refers to. Borrow checking will report the second at the use that is
//! wrong; until lowering comes after it, this refuses by where things are written, whatever order they run in.

use crate::check::{BinOp, Body, ExprId, ExprKind, LocalId, Ty, TypeKind};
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
    let is_ref = |e: ExprId| matches!(body.types.kind(body.expr(e).ty), TypeKind::Ref { .. });
    let (ends, homes) = ends(body);
    let mut lasts = Lasts::new(exprs.len() + body.locals.len());
    let variable = |l: LocalId| exprs.len() + l.0 as usize;
    // What a variable is given, if that is a reference.
    let given = |kind: ExprKind| {
        let (l, value) = match kind {
            ExprKind::Let { local, init: Some(value) } => (local, value),
            ExprKind::Assign { to, value } => {
                let ExprKind::Local(l) = body.expr(to).kind else { return None };
                (l, value)
            }
            _ => return None,
        };
        is_ref(value).then_some((l, value))
    };
    for (i, e) in exprs.iter().enumerate() {
        let gives_ref = matches!(body.types.kind(e.ty), TypeKind::Ref { .. });
        if let Some((l, value)) = given(e.kind) {
            lasts.follows(variable(l), value.index());
        }
        match e.kind {
            ExprKind::Local(l) if gives_ref => lasts.follows(i, variable(l)),
            ExprKind::Local(l) => lasts.is(i, homes[l.0 as usize]),
            ExprKind::Field { base: x, .. }
            | ExprKind::Index { base: x, .. }
            | ExprKind::Deref(x)
            | ExprKind::Coerce(x)
            | ExprKind::Ref { to: x, .. } => lasts.follows(i, x.index()),
            _ if e.ty == Ty::NEVER => {}
            ExprKind::Block { value: Some(v), .. } if gives_ref => lasts.follows(i, v.index()),
            ExprKind::If { then, other: Some(other), .. } if gives_ref => {
                lasts.follows(i, then.index());
                lasts.follows(i, other.index());
            }
            ExprKind::Loop { breaks, .. } if gives_ref => {
                for &b in body.list(breaks) {
                    if let ExprKind::Break(Some(v)) = body.expr(b).kind {
                        lasts.follows(i, v.index());
                    }
                }
            }
            // It may come from any reference that the function was given.
            ExprKind::Call { args, .. } if gives_ref => {
                body.list(args).iter().filter(|&&a| is_ref(a)).for_each(|a| lasts.follows(i, a.index()));
            }
            ExprKind::CallBuiltin { .. } if gives_ref => {}
            _ => lasts.is(i, ends[i]),
        }
    }
    let lasts = lasts.settle();

    // A reference has to outlast `end`.
    let leaves = |v: ExprId, end: u32| (is_ref(v) && lasts[v.index()] <= end).then(|| body.expr(v).node);
    let wrong = exprs.iter().enumerate().find_map(|(i, e)| match e.kind {
        ExprKind::Return(Some(v)) => leaves(v, NEVER - 1),
        ExprKind::Block { value: Some(v), .. } => leaves(v, index(i)),
        ExprKind::Loop { breaks, .. } => body.list(breaks).iter().find_map(|&b| {
            let ExprKind::Break(Some(v)) = body.expr(b).kind else { return None };
            leaves(v, index(i))
        }),
        kind => given(kind).and_then(|(l, v)| leaves(v, homes[l.0 as usize].saturating_sub(1))),
    });
    // Whatever the function's value is wrapped in, a parameter ends with it.
    wrong.or_else(|| leaves(body.root, NEVER - 1))
}

/// Of a reference, the end of what it refers to; of a place, its own; of any other value, that of the temporary it
/// would be put in. Each is the soonest of those it follows, found in one walk however they follow each other.
struct Lasts {
    own: Vec<u32>,
    /// The first of those that follow each, in `follow`.
    first: Vec<u32>,
    /// One that follows, and the next.
    follow: Vec<(u32, u32)>,
}

impl Lasts {
    fn new(n: usize) -> Lasts {
        Lasts { own: vec![NEVER; n], first: vec![NEVER; n], follow: Vec::new() }
    }

    fn is(&mut self, i: usize, end: u32) {
        self.own[i] = end;
    }

    fn follows(&mut self, i: usize, what: usize) {
        self.follow.push((index(i), self.first[what]));
        self.first[what] = index(self.follow.len() - 1);
    }

    fn settle(self) -> Vec<u32> {
        let mut known: Vec<u32> = (0..index(self.own.len())).filter(|&i| self.own[i as usize] != NEVER).collect();
        // The soonest first, so that the first to reach one is what it is.
        known.sort_unstable_by_key(|&i| self.own[i as usize]);
        let mut lasts = vec![NEVER; self.own.len()];
        let mut todo = Vec::new();
        for start in known {
            let end = self.own[start as usize];
            todo.push(start);
            while let Some(i) = todo.pop() {
                let last = &mut lasts[i as usize];
                if *last != NEVER {
                    continue;
                }
                *last = end;
                let mut next = self.first[i as usize];
                while let Some(&(i, after)) = self.follow.get(next as usize) {
                    todo.push(i);
                    next = after;
                }
            }
        }
        lasts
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
            // What these need ends before what they decide begins.
            ExprKind::If { cond: x, .. }
            | ExprKind::While { cond: x, .. }
            | ExprKind::Binary { op: BinOp::And | BinOp::Or, right: x, .. } => ends[x.index()] = index(x.index()),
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
