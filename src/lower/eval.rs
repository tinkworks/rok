//! Runs a typed body as it is written, to test lowering and the interpreter against: a walk over the tree with
//! values that are trees too. It shares nothing with either but the types. What it says about when a variable or a
//! temporary ends is docs/mir.md's, so a reference that outlives one ends both.

use crate::check::{BinOp, Body, Builtin, Expr, ExprId, ExprKind, List, Sig, SigKind, Ty, TypeKind, Types, UnOp};
use crate::mir::Why;
use crate::query::{DefId, View};
use crate::syntax::NodeId;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum V {
    Unit,
    /// Of an integer or a `bool`, its bits.
    Bits(u64),
    Text(String),
    /// A struct's fields or an array's elements.
    Parts(Vec<V>),
    Ref(Place),
}

/// What a reference refers to: a variable, and the way to a part of it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    cell: usize,
    way: Vec<usize>,
    /// Of a slice.
    len: u64,
}

/// How a run ended, if not by returning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum End {
    Stop(Why, DefId, NodeId),
    /// A reference outlived what it refers to.
    Gone,
    /// It called a function that has no MIR.
    NoBody(DefId),
    /// It took too long, or too much.
    Limit,
}

enum Way {
    End(End),
    Break(V),
    Continue,
    Return(V),
}

type Do<T> = Result<T, Way>;

pub(super) struct Eval<'v> {
    view: View<'v>,
    cells: Vec<Option<V>>,
    pub(super) output: String,
    fuel: u32,
    depth: u32,
}

struct Frame<'v> {
    def: DefId,
    body: &'v Body,
    vars: Vec<usize>,
    /// Cells that end with a statement or a block, the last first.
    live: Vec<usize>,
}

const LARGEST: u64 = 1 << 12;

fn end<T>(end: End) -> Do<T> {
    Err(Way::End(end))
}

/// The number that these bits are.
pub(super) fn number(ty: Ty, bits: u64) -> i128 {
    if ty == Ty::I64 { i128::from(bits.cast_signed()) } else { i128::from(bits) }
}

/// The bits of a number, if it fits.
fn bits(ty: Ty, x: i128) -> Option<u64> {
    if ty == Ty::I64 { i64::try_from(x).ok().map(i64::cast_unsigned) } else { u64::try_from(x).ok() }
}

/// What an operator gives for two operands, the first and the result of type `ty`.
fn operate(op: BinOp, ty: Ty, a: u64, by: Ty, b: u64) -> Result<u64, Why> {
    let (x, y) = (number(ty, a), number(by, b));
    let whole = |x: Option<i128>| x.and_then(|x| bits(ty, x)).ok_or(Why::Overflow);
    match op {
        BinOp::Add => whole(Some(x + y)),
        BinOp::Sub => whole(Some(x - y)),
        BinOp::Mul => whole(x.checked_mul(y)),
        BinOp::Div | BinOp::Rem if y == 0 => Err(Why::DivideByZero),
        BinOp::Div => whole(Some(x / y)),
        BinOp::Rem => whole(Some(x / y)).and_then(|_| whole(Some(x % y))),
        BinOp::Shl | BinOp::Shr if !(0..64).contains(&y) => Err(Why::Shift),
        BinOp::Shl => Ok(a << y),
        BinOp::Shr => whole(Some(x >> y)),
        BinOp::BitAnd => Ok(a & b),
        BinOp::BitOr => Ok(a | b),
        BinOp::BitXor => Ok(a ^ b),
        BinOp::Eq => Ok(u64::from(x == y)),
        BinOp::Ne => Ok(u64::from(x != y)),
        BinOp::Lt => Ok(u64::from(x < y)),
        BinOp::Le => Ok(u64::from(x <= y)),
        BinOp::Gt => Ok(u64::from(x > y)),
        BinOp::Ge => Ok(u64::from(x >= y)),
        BinOp::And | BinOp::Or => unreachable!("it may not have a second operand"),
    }
}

impl<'v> Eval<'v> {
    pub(super) fn new(view: View<'v>) -> Self {
        Eval { view, cells: Vec::new(), output: String::new(), fuel: 5_000, depth: 0 }
    }

    /// Runs a function.
    pub(super) fn run(&mut self, def: DefId, args: Vec<V>) -> Result<V, End> {
        match self.call(def, args) {
            Ok(v) => Ok(v),
            Err(Way::End(e)) => Err(e),
            Err(_) => unreachable!("a function was left by a loop's way"),
        }
    }

    fn cell(&mut self, v: V) -> usize {
        self.cells.push(Some(v));
        self.cells.len() - 1
    }

    fn end(&mut self, f: &mut Frame<'v>, keep: usize) {
        for c in f.live.drain(keep..) {
            self.cells[c] = None;
        }
    }

    fn call(&mut self, def: DefId, args: Vec<V>) -> Do<V> {
        if self.view.mir(def).unwrap().body().is_none() {
            return end(End::NoBody(def));
        }
        if self.depth == 60 {
            return end(End::Limit);
        }
        let body = self.view.type_check(def).unwrap().body().unwrap();
        let vars: Vec<usize> = args.into_iter().map(|a| self.cell(a)).collect();
        let mut f = Frame { def, body, live: vars.clone(), vars };
        f.vars.resize(body.locals.len(), usize::MAX);
        self.depth += 1;
        let result = self.eval(&mut f, body.root);
        self.depth -= 1;
        self.end(&mut f, 0);
        match result {
            Err(Way::Return(v)) => Ok(v),
            other => other,
        }
    }

    /// Runs something, and ends what began in it however it is left.
    fn scope<T>(&mut self, f: &mut Frame<'v>, run: impl FnOnce(&mut Self, &mut Frame<'v>) -> Do<T>) -> Do<T> {
        let keep = f.live.len();
        let result = run(self, f);
        self.end(f, keep);
        result
    }

    fn bits(&mut self, f: &mut Frame<'v>, e: ExprId) -> Do<u64> {
        match self.eval(f, e)? {
            V::Bits(x) => Ok(x),
            other => panic!("{other:?} is no number"),
        }
    }

    fn all(&mut self, f: &mut Frame<'v>, list: List) -> Do<Vec<V>> {
        let body = f.body;
        body.list(list).iter().map(|&e| self.eval(f, e)).collect()
    }

    fn block(&mut self, f: &mut Frame<'v>, stmts: List, value: Option<ExprId>) -> Do<V> {
        let body = f.body;
        for &s in body.list(stmts) {
            if let ExprKind::Let { local, init } = body.expr(s).kind {
                let v = match init {
                    Some(init) => self.scope(f, |it, f| it.eval(f, init))?,
                    None => V::Unit,
                };
                let cell = self.cell(v);
                f.vars[local.0 as usize] = cell;
                f.live.push(cell);
            } else if let TypeKind::Slice { .. } = body.types.kind(body.expr(s).ty) {
                self.scope(f, |it, f| it.place(f, s))?;
            } else {
                self.scope(f, |it, f| it.eval(f, s))?;
            }
        }
        value.map_or(Ok(V::Unit), |v| self.eval(f, v))
    }

    fn turns(&mut self, f: &mut Frame<'v>, cond: Option<ExprId>, body: ExprId) -> Do<V> {
        loop {
            let turn = self.scope(f, |it, f| {
                if let Some(cond) = cond
                    && it.bits(f, cond)? == 0
                {
                    return Err(Way::Break(V::Unit));
                }
                it.eval(f, body)
            });
            match turn {
                Ok(_) | Err(Way::Continue) => {}
                Err(Way::Break(v)) => return Ok(v),
                Err(way) => return Err(way),
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "one rule for each kind of expression")]
    fn eval(&mut self, f: &mut Frame<'v>, e: ExprId) -> Do<V> {
        self.fuel = self.fuel.checked_sub(1).ok_or(Way::End(End::Limit))?;
        let Expr { node, ty, kind } = f.body.expr(e);
        let (body, def) = (f.body, f.def);
        let stop = |why| Way::End(End::Stop(why, def, node));
        let is = |e: ExprId| body.expr(e).ty;
        Ok(match kind {
            ExprKind::Error => panic!("an error is run"),
            ExprKind::Int { value, negative } => V::Bits(if negative { 0u64.wrapping_sub(value) } else { value }),
            ExprKind::Bool(x) => V::Bits(x.into()),
            ExprKind::Str(i) => V::Text(body.string(i).to_string()),
            ExprKind::Local(_) | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_) => {
                let p = self.place(f, e)?;
                self.at(&p)?.clone()
            }
            ExprKind::Ref { to, .. } => V::Ref(self.place(f, to)?),
            ExprKind::Coerce(of) => {
                let V::Ref(mut p) = self.eval(f, of)? else { panic!("no reference is coerced") };
                if let TypeKind::Ref { to, .. } = body.types.kind(is(of))
                    && let TypeKind::Array { len, .. } = body.types.kind(to)
                {
                    p.len = len;
                }
                V::Ref(p)
            }
            ExprKind::Unary { op, of } => {
                let x = self.bits(f, of)?;
                match op {
                    UnOp::Neg => V::Bits(bits(ty, -number(ty, x)).ok_or_else(|| stop(Why::Overflow))?),
                    UnOp::Not if ty == Ty::BOOL => V::Bits(1 - x),
                    UnOp::Not => V::Bits(!x),
                }
            }
            ExprKind::Convert { of, .. } => {
                let x = self.bits(f, of)?;
                V::Bits(bits(ty, number(is(of), x)).ok_or_else(|| stop(Why::Conversion))?)
            }
            ExprKind::Binary { op: op @ (BinOp::And | BinOp::Or), left, right } => {
                let first = self.bits(f, left)?;
                if (first == 1) == (op == BinOp::And) { self.eval(f, right)? } else { V::Bits(first) }
            }
            ExprKind::Binary { op, left, right } => {
                let (a, b) = (self.bits(f, left)?, self.bits(f, right)?);
                V::Bits(operate(op, is(left), a, is(right), b).map_err(stop)?)
            }
            ExprKind::Assign { to, value } => {
                // A whole variable is found without running anything.
                let p = self.place(f, to)?;
                let v = self.eval(f, value)?;
                *self.at(&p)? = v;
                V::Unit
            }
            ExprKind::AssignOp { op, to, value } => {
                let p = self.place(f, to)?;
                let V::Bits(old) = *self.at(&p)? else { panic!("no number is changed") };
                let by = self.bits(f, value)?;
                let new = operate(op, is(to), old, is(value), by).map_err(stop)?;
                *self.at(&p)? = V::Bits(new);
                V::Unit
            }
            ExprKind::Call { def, args } => {
                let args = self.all(f, args)?;
                self.call(def, args)?
            }
            ExprKind::CallBuiltin { which, args } => {
                let arg = self.all(f, args)?.remove(0);
                match (which, arg) {
                    (Builtin::Print, V::Text(s)) => self.output += &(s + "\n"),
                    (Builtin::PrintI64, V::Bits(x)) => self.output += &format!("{}\n", x.cast_signed()),
                    (Builtin::AllocArray, V::Bits(n)) => {
                        let TypeKind::Ref { to, .. } = body.types.kind(ty) else { panic!("no reference to an array") };
                        let TypeKind::Slice { elem } = body.types.kind(to) else { panic!("no slice") };
                        let n = u64::try_from(number(is(body.list(args)[0]), n)).map_err(|_| stop(Why::ArrayLength))?;
                        let (size, zero) = (size(self.view, &body.types, elem).0, zero(self.view, &body.types, elem));
                        if u128::from(size) * u128::from(n) > u128::from(i64::MAX.unsigned_abs()) {
                            return Err(stop(Why::ArrayLength));
                        }
                        if n > LARGEST {
                            return end(End::Limit);
                        }
                        let cell = self.cell(V::Parts((0..n).map(|_| zero.clone()).collect()));
                        return Ok(V::Ref(Place { cell, way: Vec::new(), len: n }));
                    }
                    (which, arg) => panic!("{which:?} of {arg:?}"),
                }
                V::Unit
            }
            ExprKind::Struct { inits } => {
                let inits = body.inits(inits);
                let mut parts = vec![V::Unit; inits.len()];
                for i in inits {
                    parts[i.field as usize] = self.eval(f, i.value)?;
                }
                V::Parts(parts)
            }
            ExprKind::Array { elems } => V::Parts(self.all(f, elems)?),
            ExprKind::Repeat { value } => {
                let v = self.eval(f, value)?;
                let TypeKind::Array { len, .. } = body.types.kind(ty) else { panic!("no array") };
                if len > LARGEST {
                    return end(End::Limit);
                }
                V::Parts((0..len).map(|_| v.clone()).collect())
            }
            ExprKind::Block { stmts, value } => self.scope(f, |it, f| it.block(f, stmts, value))?,
            ExprKind::Let { .. } => panic!("a `let` outside a block"),
            ExprKind::If { cond, then, other } => {
                if self.scope(f, |it, f| it.bits(f, cond))? == 1 {
                    self.eval(f, then)?
                } else {
                    other.map_or(Ok(V::Unit), |o| self.eval(f, o))?
                }
            }
            ExprKind::While { cond, body } => self.turns(f, Some(cond), body)?,
            ExprKind::Loop { body, .. } => self.turns(f, None, body)?,
            ExprKind::Break(v) => return Err(Way::Break(v.map_or(Ok(V::Unit), |v| self.eval(f, v))?)),
            ExprKind::Continue => return Err(Way::Continue),
            ExprKind::Return(v) => return Err(Way::Return(v.map_or(Ok(V::Unit), |v| self.eval(f, v))?)),
        })
    }

    fn place(&mut self, f: &mut Frame<'v>, e: ExprId) -> Do<Place> {
        let Expr { node, kind, .. } = f.body.expr(e);
        Ok(match kind {
            ExprKind::Local(l) => Place { cell: f.vars[l.0 as usize], way: Vec::new(), len: 0 },
            ExprKind::Field { base, index } => {
                let mut p = self.place(f, base)?;
                p.way.push(index as usize);
                p
            }
            ExprKind::Index { base, index } => {
                let mut p = self.place(f, base)?;
                let index = self.bits(f, index)?;
                let len = if let TypeKind::Array { len, .. } = f.body.types.kind(f.body.expr(base).ty) { len } else { p.len };
                if index >= len {
                    return end(End::Stop(Why::Bounds { index, len }, f.def, node));
                }
                p.way.push(usize::try_from(index).unwrap());
                p
            }
            ExprKind::Deref(of) => match self.eval(f, of)? {
                V::Ref(p) => p,
                other => panic!("{other:?} is no reference"),
            },
            _ => {
                let v = self.eval(f, e)?;
                let cell = self.cell(v);
                f.live.push(cell);
                Place { cell, way: Vec::new(), len: 0 }
            }
        })
    }

    fn at(&mut self, p: &Place) -> Do<&mut V> {
        let Some(mut v) = self.cells[p.cell].as_mut() else { return end(End::Gone) };
        for &i in &p.way {
            let V::Parts(parts) = v else { panic!("{v:?} has no parts") };
            v = &mut parts[i];
        }
        Ok(v)
    }
}

/// The types of a struct's fields.
fn fields(view: View<'_>, def: DefId) -> (&Sig, Vec<Ty>) {
    let sig = view.signature(def).unwrap();
    let SigKind::Struct { fields } = &sig.kind else { panic!("no struct") };
    (sig, fields.iter().map(|f| f.ty).collect())
}

/// A type's size and what its address is a multiple of.
fn size(view: View<'_>, types: &Types, ty: Ty) -> (u64, u64) {
    match types.kind(ty) {
        TypeKind::Scalar(_) if ty == Ty::BOOL => (1, 1),
        TypeKind::Scalar(_) => (8, 8),
        TypeKind::Array { elem, len } => {
            let (s, a) = size(view, types, elem);
            (s * len, a)
        }
        TypeKind::Struct(def) => {
            let (sig, tys) = fields(view, def);
            let (end, align) = tys.iter().fold((0u64, 1), |(at, align), &t| {
                let (s, a) = size(view, &sig.types, t);
                (at.next_multiple_of(a) + s, align.max(a))
            });
            (end.next_multiple_of(align), align)
        }
        _ => (0, 1),
    }
}

/// A value made of what `scalar` gives for each scalar in it.
pub(super) fn value(view: View<'_>, types: &Types, ty: Ty, scalar: &mut dyn FnMut(Ty) -> u64) -> V {
    match types.kind(ty) {
        TypeKind::Array { elem, len } => V::Parts((0..len).map(|_| value(view, types, elem, scalar)).collect()),
        TypeKind::Struct(def) => {
            let (sig, tys) = fields(view, def);
            V::Parts(tys.iter().map(|&t| value(view, &sig.types, t, scalar)).collect())
        }
        TypeKind::Unit => V::Unit,
        _ => V::Bits(scalar(ty)),
    }
}

fn zero(view: View<'_>, types: &Types, ty: Ty) -> V {
    value(view, types, ty, &mut |_| 0)
}

/// Adds the bytes that a value has on a target with 8-byte pointers.
pub(super) fn bytes(view: View<'_>, types: &Types, ty: Ty, v: &V, out: &mut Vec<u8>) {
    match (types.kind(ty), v) {
        (TypeKind::Array { elem, .. }, V::Parts(parts)) => parts.iter().for_each(|p| bytes(view, types, elem, p, out)),
        (TypeKind::Struct(def), V::Parts(parts)) => {
            let ((sig, tys), start) = (fields(view, def), out.len());
            let pad = |out: &mut Vec<u8>, align: u64| {
                let to = (out.len() - start).next_multiple_of(usize::try_from(align).unwrap());
                out.resize(start + to, 0);
            };
            for (&t, p) in tys.iter().zip(parts) {
                pad(out, size(view, &sig.types, t).1);
                bytes(view, &sig.types, t, p, out);
            }
            pad(out, size(view, types, ty).1);
        }
        (TypeKind::Unit, V::Unit) => {}
        (_, V::Bits(x)) if ty == Ty::BOOL => out.push(u8::try_from(*x).unwrap()),
        (_, V::Bits(x)) => out.extend_from_slice(&x.to_le_bytes()),
        (kind, v) => panic!("{v:?} is no {kind:?}"),
    }
}
