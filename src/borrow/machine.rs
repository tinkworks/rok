//! Runs typed bodies and watches every access to memory, as Miri does for Rust: the judge of what borrow
//! checking accepts. It shares nothing with the checker but the typed body.
//!
//! Each piece of memory keeps, for each of its numbers, a stack of who may use it (Stacked Borrows, Jung et al.
//! 2020). Making a reference puts it on top. Changing something takes away all that is above who does it, and
//! reading takes away the `&mut`s above. Using a reference that was taken away is a broken rule.
//!
//! A `&mut` that is an argument is made in two steps, as Miri does for Rust's two-phase borrows: where it is written it is
//! one that only reads, and when the call begins it is made anew from what it was borrowed from.
//!
//! An array has its length in memory, before its elements, as if it could grow. So `x.len()` reads something that whoever may
//! change the whole array may change, and that isn't in any element.

use crate::check::{BinOp, Body, Builtin, ExprId, ExprKind, Instance, List, SigKind, Ty, TypeKind, Types, UnOp};
use crate::query::{DefId, View};
use crate::testgen::Rng;

/// A rule that a program broke while it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Broken {
    /// Memory used through a reference that something else made unusable, or changed through a `&`.
    Alias,
    /// Memory used after its variable, or its statement, ended.
    Gone,
    /// Something read that holds no value: never given one, or moved away.
    Empty,
    /// A variable that isn't `mut` changed, or borrowed as `&mut`.
    NotMut,
}

#[derive(Clone, Debug)]
enum V {
    Cells(Vec<Option<i64>>),
    Ref(R),
}

/// A part of some memory, and who asks for it.
#[derive(Clone, Copy, Debug)]
struct R {
    memory: usize,
    at: usize,
    len: usize,
    tag: u32,
}

struct Memory {
    cells: Vec<Option<i64>>,
    /// Who may use each: a tag, and whether it may change it.
    users: Vec<Vec<(u32, bool)>>,
    gone: bool,
    owner: u32,
}

enum Exit {
    Break(V),
    Continue,
    Return(V),
    /// The program stopped itself, or ran for long enough.
    Stopped,
    Broken(Broken),
}

type Ran<T> = Result<T, Exit>;

#[derive(Clone, Copy)]
enum Local {
    None,
    Memory(usize),
    Ref(Option<R>),
}

struct Frame<'v> {
    body: &'v Body,
    locals: Vec<Local>,
    given: Vec<bool>,
    /// Memory that ends with a block or a statement.
    ends: Vec<usize>,
    /// Memory of values that the `let`s being run keep.
    kept: Vec<usize>,
    /// The values that these are.
    long: Vec<ExprId>,
}

/// The values without a variable that a `let` keeps as long as its own: what the `&`s that its initializer comes
/// down to refer to.
fn kept(body: &Body, e: ExprId, out: &mut Vec<ExprId>) {
    match body.expr(e).kind {
        ExprKind::Block { value: Some(v), .. } => kept(body, v, out),
        ExprKind::Coerce(of) => kept(body, of, out),
        ExprKind::If { then, other: Some(other), .. } => {
            kept(body, then, out);
            kept(body, other, out);
        }
        ExprKind::Ref { mut to, .. } => loop {
            to = match body.expr(to).kind {
                ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
                ExprKind::Deref(of) | ExprKind::Coerce(of) | ExprKind::Ref { to: of, .. } => of,
                _ => return out.push(to),
            }
        },
        _ => {}
    }
}

pub(super) struct Machine<'v> {
    view: View<'v>,
    memory: Vec<Memory>,
    tags: u32,
    fuel: u32,
}

fn unit() -> V {
    V::Cells(Vec::new())
}

/// What is weakened, or `e`.
fn strong(body: &Body, mut e: ExprId) -> ExprId {
    while let ExprKind::Coerce(of) = body.expr(e).kind {
        e = of;
    }
    e
}

fn number(v: &V) -> i64 {
    match v {
        V::Cells(c) => c[0].expect("only what holds a value is read"),
        V::Ref(_) => panic!("a reference is no number"),
    }
}

fn one(x: i64) -> V {
    V::Cells(vec![Some(x)])
}

impl<'v> Machine<'v> {
    /// Runs a function on small numbers and `bool`s that follow from `seed`, and on memory of its own for each
    /// reference it takes. `None` if it broke no rule.
    pub(super) fn run(view: View<'v>, def: DefId, seed: u64) -> Option<Broken> {
        let mut m = Machine { view, memory: Vec::new(), tags: 0, fuel: 3000 };
        let body = view.type_check(def).unwrap().body().unwrap();
        // The first three `bool`s are the seed's lowest bits, so eight seeds have them all.
        let mut bools = (0..64).map(|i| i64::from(seed >> i & 1 != 0));
        let mut rng = Rng(seed);
        let mut some = || [0, 1, 1, 2, 3][rng.below(5)];
        let mut args = Vec::new();
        for l in &body.locals[..body.params as usize] {
            args.push(match body.types.kind(l.ty) {
                TypeKind::Ref { to, .. } => {
                    let cells = m.filled(&body.types, to, &mut some);
                    V::Ref(m.allocate(cells))
                }
                _ if l.ty == Ty::BOOL => one(bools.next().unwrap()),
                _ => V::Cells(m.filled(&body.types, l.ty, &mut some)),
            });
        }
        match m.call(def, args) {
            Err(Exit::Broken(b)) => Some(b),
            _ => None,
        }
    }

    /// A value of this type, its numbers from `some`.
    fn filled(&self, types: &Types, ty: Ty, some: &mut dyn FnMut() -> i64) -> Vec<Option<i64>> {
        match types.kind(ty) {
            TypeKind::Scalar(_) => vec![Some(some())],
            TypeKind::Array { elem, len } => {
                let mut cells = vec![Some(i64::try_from(len).unwrap())];
                (0..len).for_each(|_| cells.extend(self.filled(types, elem, some)));
                cells
            }
            TypeKind::Struct(Instance { def, .. }) => {
                let sig = self.view.signature(def).unwrap();
                sig.fields().iter().flat_map(|f| self.filled(&sig.types, f.ty, some)).collect()
            }
            _ => Vec::new(),
        }
    }

    fn size(&self, types: &Types, ty: Ty) -> usize {
        match types.kind(ty) {
            TypeKind::Scalar(_) => 1,
            TypeKind::Array { elem, len } => 1 + self.size(types, elem) * usize::try_from(len).unwrap(),
            TypeKind::Struct(Instance { def, .. }) => {
                let sig = self.view.signature(def).unwrap();
                sig.fields().iter().map(|f| self.size(&sig.types, f.ty)).sum()
            }
            _ => 0,
        }
    }

    /// How many bytes a value takes, and what its address is a multiple of, as docs/borrow.md counts them.
    fn bytes(&self, types: &Types, ty: Ty) -> (u64, u64) {
        match types.kind(ty) {
            _ if ty == Ty::BOOL => (1, 1),
            TypeKind::Array { elem, len } => {
                let (size, align) = self.bytes(types, elem);
                (size * len, align)
            }
            TypeKind::Struct(Instance { def, .. }) => {
                let sig = self.view.signature(def).unwrap();
                let (size, align) = sig.fields().iter().fold((0u64, 1), |(at, most), f| {
                    let (size, align) = self.bytes(&sig.types, f.ty);
                    (at.next_multiple_of(align) + size, align.max(most))
                });
                (size.next_multiple_of(align), align)
            }
            _ => (8, 8),
        }
    }

    fn moved(&self, types: &Types, ty: Ty) -> bool {
        matches!(types.kind(ty), TypeKind::Struct(_) | TypeKind::Array { .. }) && self.bytes(types, ty).0 > 64
    }

    fn tag(&mut self) -> u32 {
        self.tags += 1;
        self.tags
    }

    fn allocate(&mut self, cells: Vec<Option<i64>>) -> R {
        let owner = self.tag();
        let (memory, len) = (self.memory.len(), cells.len());
        self.memory.push(Memory { users: vec![vec![(owner, true)]; len], cells, gone: false, owner });
        R { memory, at: 0, len, tag: owner }
    }

    /// Every access goes through here.
    fn touch(&mut self, r: R, change: bool) -> Ran<()> {
        let m = &mut self.memory[r.memory];
        if m.gone {
            return Err(Exit::Broken(Broken::Gone));
        }
        for users in &mut m.users[r.at..r.at + r.len] {
            let Some(i) = users.iter().rposition(|u| u.0 == r.tag && (u.1 || !change)) else {
                return Err(Exit::Broken(Broken::Alias));
            };
            if change {
                users.truncate(i + 1);
            } else {
                let mut n = 0;
                users.retain(|u| {
                    n += 1;
                    n <= i + 1 || !u.1
                });
            }
        }
        Ok(())
    }

    fn read(&mut self, r: R) -> Ran<Vec<Option<i64>>> {
        self.touch(r, false)?;
        let cells = self.memory[r.memory].cells[r.at..r.at + r.len].to_vec();
        if cells.contains(&None) { Err(Exit::Broken(Broken::Empty)) } else { Ok(cells) }
    }

    fn write(&mut self, r: R, v: V) -> Ran<()> {
        self.touch(r, true)?;
        let V::Cells(cells) = v else { panic!("a reference is never stored") };
        self.memory[r.memory].cells[r.at..r.at + r.len].copy_from_slice(&cells);
        Ok(())
    }

    /// A new reference to what `r` refers to.
    fn refer(&mut self, r: R, mutable: bool) -> Ran<R> {
        self.touch(r, mutable)?;
        let tag = self.tag();
        for users in &mut self.memory[r.memory].users[r.at..r.at + r.len] {
            users.push((tag, mutable));
        }
        Ok(R { tag, ..r })
    }

    fn end(&mut self, f: &mut Frame<'v>, from: usize) {
        for m in f.ends.drain(from..) {
            self.memory[m].gone = true;
        }
    }

    fn call(&mut self, def: DefId, args: Vec<V>) -> Ran<V> {
        let checked = self.view.type_check(def).unwrap();
        let body = checked.body().unwrap();
        let n = body.locals.len();
        let mut f =
            Frame { body, locals: vec![Local::None; n], given: vec![false; n], ends: Vec::new(), kept: Vec::new(), long: Vec::new() };
        for (i, a) in args.into_iter().enumerate() {
            f.given[i] = true;
            f.locals[i] = match a {
                V::Ref(r) => {
                    let mutable = matches!(body.types.kind(body.locals[i].ty), TypeKind::Ref { mutable: true, .. });
                    Local::Ref(Some(self.refer(r, mutable)?))
                }
                V::Cells(cells) => {
                    let r = self.allocate(cells);
                    f.ends.push(r.memory);
                    Local::Memory(r.memory)
                }
            };
        }
        let out = self.eval(&mut f, body.root);
        let kept = std::mem::take(&mut f.kept);
        f.ends.extend(kept);
        self.end(&mut f, 0);
        match out {
            Err(Exit::Return(V::Ref(r))) | Ok(V::Ref(r)) if self.memory[r.memory].gone => Err(Exit::Broken(Broken::Gone)),
            Err(Exit::Return(v)) => Ok(v),
            out => out,
        }
    }

    fn whole(&self, memory: usize) -> R {
        let m = &self.memory[memory];
        R { memory, at: 0, len: m.cells.len(), tag: m.owner }
    }

    /// Where a place is, and the variable that it is a part of, if it is one.
    fn place(&mut self, f: &mut Frame<'v>, e: ExprId) -> Ran<(R, Option<usize>)> {
        let ty = f.body.expr(e).ty;
        match f.body.expr(e).kind {
            ExprKind::Local(l) => match f.locals[l.0 as usize] {
                Local::Memory(m) => Ok((self.whole(m), Some(l.0 as usize))),
                _ => panic!("a variable that is a reference is no place here"),
            },
            ExprKind::Deref(of) => match f.body.expr(of).kind {
                ExprKind::Local(l) => match f.locals[l.0 as usize] {
                    Local::Ref(Some(r)) => Ok((r, None)),
                    _ => Err(Exit::Broken(Broken::Empty)),
                },
                _ => match self.eval(f, of)? {
                    V::Ref(r) => Ok((r, None)),
                    V::Cells(_) => panic!("only a reference is dereferenced"),
                },
            },
            ExprKind::Field { base, index } => {
                let (r, l) = self.place(f, base)?;
                let TypeKind::Struct(Instance { def, .. }) = f.body.types.kind(f.body.expr(base).ty) else { panic!("a field of a struct") };
                let sig = self.view.signature(def).unwrap();
                let before: usize = sig.fields()[..index as usize].iter().map(|x| self.size(&sig.types, x.ty)).sum();
                Ok((R { at: r.at + before, len: self.size(&f.body.types, ty), ..r }, l))
            }
            ExprKind::Index { base, index } => {
                let (r, l) = self.place(f, base)?;
                let index = number(&self.eval(f, index)?);
                let len = self.size(&f.body.types, ty);
                let start = usize::try_from(index).ok().and_then(|i| i.checked_mul(len)).map(|at| at + 1).filter(|at| at + len <= r.len);
                Ok((R { at: r.at + start.ok_or(Exit::Stopped)?, len, ..r }, l))
            }
            _ => {
                let V::Cells(cells) = self.eval(f, e)? else { panic!("a reference is no place") };
                let r = self.allocate(cells);
                if f.long.contains(&e) { &mut f.kept } else { &mut f.ends }.push(r.memory);
                Ok((r, None))
            }
        }
    }

    fn assign(&mut self, f: &mut Frame<'v>, place: ExprId, at: Option<(R, Option<usize>)>, v: V) -> Ran<()> {
        if let ExprKind::Local(l) = f.body.expr(place).kind {
            let i = l.0 as usize;
            if f.given[i] && !f.body.locals[i].mutable {
                return Err(Exit::Broken(Broken::NotMut));
            }
            f.given[i] = true;
            if let V::Ref(r) = v {
                f.locals[i] = Local::Ref(Some(r));
                return Ok(());
            }
        } else if at.is_some_and(|(_, l)| l.is_some_and(|l| !f.body.locals[l].mutable)) {
            return Err(Exit::Broken(Broken::NotMut));
        } else if let Some((r, Some(_))) = at {
            // A part of something needs the whole.
            let whole = self.whole(r.memory);
            if self.memory[whole.memory].cells.contains(&None) {
                return Err(Exit::Broken(Broken::Empty));
            }
        }
        self.write(at.expect("only a reference has no place").0, v)
    }

    fn cells(&mut self, f: &mut Frame<'v>, all: impl Iterator<Item = ExprId>) -> Ran<Vec<Option<i64>>> {
        let mut out = Vec::new();
        for e in all {
            let V::Cells(cells) = self.eval(f, e)? else { panic!("a reference is never stored") };
            out.extend(cells);
        }
        Ok(out)
    }

    fn statements(&mut self, f: &mut Frame<'v>, stmts: List) -> Ran<()> {
        for &s in f.body.list(stmts) {
            let n = f.ends.len();
            let is_let = if let ExprKind::Let { local, .. } = f.body.expr(s).kind { Some(local.0 as usize) } else { None };
            let (long, before) = (f.long.len(), f.kept.len());
            if let ExprKind::Let { init: Some(init), .. } = f.body.expr(s).kind {
                kept(f.body, init, &mut f.long);
            }
            let ran = self.eval(f, s);
            f.long.truncate(long);
            let values = f.kept.split_off(before);
            if let Err(out) = ran {
                f.ends.extend(values);
                return Err(out);
            }
            // A `let`'s variable is the last that it makes, and stays.
            let kept = is_let.and_then(|l| if let Local::Memory(m) = f.locals[l] { Some(m) } else { None });
            if kept.is_some() {
                f.ends.pop();
            }
            self.end(f, n);
            f.ends.extend(kept);
            f.ends.extend(values);
        }
        Ok(())
    }

    /// The reference that a variable holds, if this is the name of one.
    fn named(f: &Frame<'v>, e: ExprId) -> Ran<Option<R>> {
        let ExprKind::Local(l) = f.body.expr(e).kind else { return Ok(None) };
        match f.locals[l.0 as usize] {
            Local::Ref(Some(r)) => Ok(Some(r)),
            _ => Err(Exit::Broken(Broken::Empty)),
        }
    }

    /// An argument. If it is a `&mut` that is made here, it only reads until the call begins, when it is made again from the
    /// second.
    fn argument(&mut self, f: &mut Frame<'v>, e: ExprId) -> Ran<(V, Option<R>)> {
        if !matches!(f.body.types.kind(f.body.expr(e).ty), TypeKind::Ref { mutable: true, .. }) {
            return Ok((self.eval(f, e)?, None));
        }
        let of = strong(f.body, e);
        let from = match (f.body.expr(of).kind, Self::named(f, of)?) {
            (_, Some(r)) => r,
            (ExprKind::Ref { to, .. }, _) => {
                let (r, l) = self.place(f, to)?;
                if l.is_some_and(|l| !f.body.locals[l].mutable) {
                    return Err(Exit::Broken(Broken::NotMut));
                }
                if self.memory[r.memory].cells[r.at..r.at + r.len].contains(&None) {
                    return Err(Exit::Broken(Broken::Empty));
                }
                r
            }
            _ => return Ok((self.eval(f, e)?, None)),
        };
        Ok((V::Ref(self.refer(from, false)?), Some(from)))
    }

    #[expect(clippy::too_many_lines, clippy::many_single_char_names, reason = "one arm for each kind of expression")]
    fn eval(&mut self, f: &mut Frame<'v>, e: ExprId) -> Ran<V> {
        self.fuel = self.fuel.checked_sub(1).ok_or(Exit::Stopped)?;
        let body = f.body;
        let ty = body.expr(e).ty;
        let mutable = matches!(body.types.kind(ty), TypeKind::Ref { mutable: true, .. });
        Ok(match body.expr(e).kind {
            ExprKind::Int { value, negative } => {
                let x = i64::from_ne_bytes(value.to_ne_bytes());
                one(if negative { x.wrapping_neg() } else { x })
            }
            ExprKind::Bool(b) => one(i64::from(b)),
            ExprKind::Local(l) if matches!(f.locals[l.0 as usize], Local::Ref(_)) => {
                let Local::Ref(Some(r)) = f.locals[l.0 as usize] else { return Err(Exit::Broken(Broken::Empty)) };
                V::Ref(if mutable { self.refer(r, true)? } else { r })
            }
            ExprKind::Local(_) | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Deref(_) => {
                let (r, _) = self.place(f, e)?;
                let cells = self.read(r)?;
                if self.moved(&body.types, ty) {
                    self.write(r, V::Cells(vec![None; r.len]))?;
                }
                V::Cells(cells)
            }
            ExprKind::Ref { mutable, to } => {
                let (r, l) = self.place(f, to)?;
                if mutable && l.is_some_and(|l| !body.locals[l].mutable) {
                    return Err(Exit::Broken(Broken::NotMut));
                }
                if self.memory[r.memory].cells[r.at..r.at + r.len].contains(&None) {
                    return Err(Exit::Broken(Broken::Empty));
                }
                V::Ref(self.refer(r, mutable)?)
            }
            ExprKind::Coerce(of) => {
                let r = match body.expr(of).kind {
                    ExprKind::Local(l) => match f.locals[l.0 as usize] {
                        Local::Ref(Some(r)) => r,
                        _ => return Err(Exit::Broken(Broken::Empty)),
                    },
                    _ => match self.eval(f, of)? {
                        V::Ref(r) => r,
                        V::Cells(_) => panic!("only a reference is weakened"),
                    },
                };
                V::Ref(self.refer(r, mutable)?)
            }
            ExprKind::Unary { op, of } => {
                let x = number(&self.eval(f, of)?);
                one(if op == UnOp::Neg { x.wrapping_neg() } else { i64::from(x == 0) })
            }
            ExprKind::Convert { of, .. } => self.eval(f, of)?,
            ExprKind::Binary { op, left, right } => {
                let x = number(&self.eval(f, left)?);
                match op {
                    BinOp::And if x == 0 => return Ok(one(0)),
                    BinOp::Or if x != 0 => return Ok(one(1)),
                    _ => {}
                }
                one(binary(op, x, number(&self.eval(f, right)?)))
            }
            ExprKind::Assign { to, value } => {
                let is_ref = matches!(body.types.kind(body.expr(to).ty), TypeKind::Ref { .. });
                let at = if is_ref { None } else { Some(self.place(f, to)?) };
                let v = self.eval(f, value)?;
                self.assign(f, to, at, v)?;
                unit()
            }
            ExprKind::AssignOp { op, to, value } => {
                let at = self.place(f, to)?;
                let x = self.read(at.0)?[0].expect("it holds a value");
                let y = number(&self.eval(f, value)?);
                self.assign(f, to, Some(at), one(binary(op, x, y)))?;
                unit()
            }
            ExprKind::Call { def, args } => {
                let mut all = Vec::new();
                for &a in body.list(args) {
                    all.push(self.argument(f, a)?);
                }
                // The call begins, and with it the `&mut`s.
                let mut values = Vec::new();
                for (v, from) in all {
                    values.push(match (v, from) {
                        (V::Ref(r), Some(from)) => {
                            self.touch(r, false)?;
                            V::Ref(self.refer(from, true)?)
                        }
                        (v, _) => v,
                    });
                }
                self.call(def, values)?
            }
            ExprKind::CallBuiltin { which: Builtin::Copy, args } => {
                let V::Ref(r) = self.eval(f, body.list(args)[0])? else { panic!("it takes a reference") };
                V::Cells(self.read(r)?)
            }
            ExprKind::CallBuiltin { which: Builtin::Len, args } => {
                let of = strong(body, body.list(args)[0]);
                let r = match (body.expr(of).kind, Self::named(f, of)?) {
                    (_, Some(r)) => r,
                    (ExprKind::Ref { to, .. }, _) => self.place(f, to)?.0,
                    _ => match self.eval(f, of)? {
                        V::Ref(r) => r,
                        V::Cells(_) => panic!("it takes a reference"),
                    },
                };
                V::Cells(self.read(R { len: 1, ..r })?)
            }
            ExprKind::CallBuiltin { which, args } => {
                let x = self.cells(f, body.list(args).iter().copied())?;
                if which == Builtin::AllocArray {
                    let len = usize::try_from(x[0].unwrap()).ok().filter(|&n| n < 100).ok_or(Exit::Stopped)?;
                    {
                        let mut cells = vec![Some(0); len + 1];
                        cells[0] = x[0];
                        V::Ref(self.allocate(cells))
                    }
                } else {
                    unit()
                }
            }
            ExprKind::Struct { inits } => {
                let SigKind::Struct { fields } = (match body.types.kind(ty) {
                    TypeKind::Struct(Instance { def, .. }) => &self.view.signature(def).unwrap().kind,
                    _ => panic!("a struct"),
                }) else {
                    panic!("a struct")
                };
                let mut parts = vec![Vec::new(); fields.len()];
                for i in body.inits(inits) {
                    parts[i.field as usize] = self.cells(f, std::iter::once(i.value))?;
                }
                V::Cells(parts.concat())
            }
            ExprKind::Array { elems } => {
                let mut cells = vec![Some(i64::try_from(elems.len()).unwrap())];
                cells.extend(self.cells(f, body.list(elems).iter().copied())?);
                V::Cells(cells)
            }
            ExprKind::Repeat { value } => {
                let x = self.cells(f, std::iter::once(value))?;
                let TypeKind::Array { len, .. } = body.types.kind(ty) else { panic!("an array") };
                let mut cells = vec![Some(i64::try_from(len).unwrap())];
                cells.extend(x.repeat(usize::try_from(len).unwrap()));
                V::Cells(cells)
            }
            ExprKind::Block { stmts, value } => {
                let n = f.ends.len();
                let out = self.statements(f, stmts).and_then(|()| value.map_or_else(|| Ok(unit()), |v| self.eval(f, v)));
                self.end(f, n);
                out?
            }
            ExprKind::Let { local, init } => {
                let i = local.0 as usize;
                let v = init.map(|x| self.eval(f, x)).transpose()?;
                f.given[i] = v.is_some();
                f.locals[i] = match v {
                    Some(V::Ref(r)) => Local::Ref(Some(r)),
                    None if matches!(body.types.kind(body.locals[i].ty), TypeKind::Ref { .. }) => Local::Ref(None),
                    v => {
                        let cells = match v {
                            Some(V::Cells(cells)) => cells,
                            _ => vec![None; self.size(&body.types, body.locals[i].ty)],
                        };
                        let memory = self.allocate(cells).memory;
                        f.ends.push(memory);
                        Local::Memory(memory)
                    }
                };
                unit()
            }
            ExprKind::If { cond, then, other } => match (number(&self.eval(f, cond)?) != 0, other) {
                (true, _) => self.eval(f, then)?,
                (false, Some(other)) => self.eval(f, other)?,
                (false, None) => unit(),
            },
            ExprKind::While { cond, body } => {
                while number(&self.eval(f, cond)?) != 0 {
                    match self.eval(f, body) {
                        Ok(_) | Err(Exit::Continue) => {}
                        Err(Exit::Break(_)) => break,
                        Err(out) => return Err(out),
                    }
                }
                unit()
            }
            ExprKind::Loop { body, .. } => loop {
                match self.eval(f, body) {
                    Ok(_) | Err(Exit::Continue) => {}
                    Err(Exit::Break(v)) => break v,
                    Err(out) => return Err(out),
                }
            },
            ExprKind::Break(v) => return Err(Exit::Break(v.map_or_else(|| Ok(unit()), |v| self.eval(f, v))?)),
            ExprKind::Continue => return Err(Exit::Continue),
            ExprKind::Return(v) => return Err(Exit::Return(v.map_or_else(|| Ok(unit()), |v| self.eval(f, v))?)),
            ExprKind::Error | ExprKind::Str(_) => panic!("no test program has one"),
        })
    }
}

/// The numbers don't matter, so nothing overflows.
fn binary(op: BinOp, x: i64, y: i64) -> i64 {
    match op {
        BinOp::Add => x.wrapping_add(y),
        BinOp::Sub => x.wrapping_sub(y),
        BinOp::Eq => i64::from(x == y),
        BinOp::Lt => i64::from(x < y),
        BinOp::Gt => i64::from(x > y),
        BinOp::And | BinOp::Or => i64::from(y != 0),
        _ => panic!("no test program has {op:?}"),
    }
}
