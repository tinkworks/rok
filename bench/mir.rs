//! MIR of the size of the generated 100k-line program (docs/mir.md): `cargo bench --bench mir`. See bench/README.md.
//!
//! Lowering doesn't exist yet, so each function of bench/program.rs is made with the builder, by the calls that
//! lowering its text would come to. Prints the size, and the minimum and median of each step on one thread. Then the same of
//! filling the type parameters of a function in, and of making its code.

use std::hint::black_box;
use std::time::{Duration, Instant};

use rok::artifact::{Artifacts, Origin};
use rok::check::{Space, Ty, TypeKind, Types};
use rok::codegen::quick::Quick;
use rok::mir::{
    Arg, BinOp, Body, Bounds, Builder, Called, CmpOp, Defs, InstId, Instances, Key, Limits, Op, Operand, Overflow, PlaceId, Proj, Step,
    Use, decode, encode, fill, parse, run, validate,
};
use rok::query::{DefId, StableHasher};
use rok::syntax::NodeId;
use rok::target::Target;

mod program;

const RUNS: usize = 100;

/// The program's functions: all have one signature.
struct Fns {
    types: Types,
    params: [Ty; 2],
}

impl Defs for Fns {
    fn types(&self, _: DefId) -> Option<&Types> {
        Some(&self.types)
    }

    fn part(&self, _: DefId, i: usize) -> Option<Ty> {
        self.params.get(i).copied()
    }

    fn ret(&self, _: DefId) -> Ty {
        Ty::I64
    }
}

/// `f{i}` of bench/program.rs, which calls `prev`. Nodes are numbered as they come, for their size in bytes.
fn lower(b: &mut Builder, fns: &Fns, i: i64, prev: DefId) -> Body {
    let stops = Overflow::Stops;
    let mut node = 0;
    let mut at = |b: &mut Builder| {
        node += 3;
        b.at(NodeId(node));
    };
    let [a, xs] = fns.params.map(|ty| {
        let ty = b.ty(&fns.types, ty, fns);
        b.param(ty, NodeId(1))
    });
    b.returns(Ty::I64);

    at(b);
    let x = b.local(Ty::I64);
    let tripled = b.binary(BinOp::Mul, stops, Arg::Copy(a), Arg::i64(3));
    let sum = b.binary(BinOp::Add, stops, tripled, Arg::i64(i));
    b.set(x, sum);

    at(b);
    let turn = b.begin_loop();
    let more = b.compare(CmpOp::Gt, Arg::Copy(x), Arg::i64(0));
    b.break_unless(more, turn);
    let element = |b: &mut Builder| {
        let i = b.binary(BinOp::Rem, stops, Arg::Copy(x), Arg::i64(4));
        let len = b.len(Arg::Copy(xs));
        [Proj::Deref, Proj::Index(b.bounds(i, len))]
    };
    at(b);
    let to = element(b);
    let from = element(b);
    let old = b.load(xs, &from);
    let new = b.binary(BinOp::Add, stops, old, Arg::Copy(x));
    b.store(xs, &to, new);
    at(b);
    let half = b.binary(BinOp::Div, stops, Arg::Copy(x), Arg::i64(2));
    let called = b.call(prev, fns, &[half, Arg::Copy(xs)]).expect("it returns a number");
    let less = b.binary(BinOp::Sub, stops, Arg::Copy(x), called);
    b.set(x, less);
    b.end();

    at(b);
    let zero = b.compare(CmpOp::Eq, Arg::Copy(x), Arg::i64(0));
    b.begin_if(zero);
    b.ret(Some(Arg::i64(1)));
    b.begin_else();
    b.ret(Some(Arg::Copy(x)));
    b.end();
    b.finish()
}

fn build(fns: &Fns, count: i64) -> Vec<Body> {
    let mut b = Builder::new();
    (0..count).map(|i| lower(&mut b, fns, i, DefId(u32::try_from(i.max(1) - 1).unwrap_or(0)))).collect()
}

/// A pass as a one-pass back end makes it: once over the operations, a home for each local when it begins and for each
/// value when it is made, given back when it is used. In place of machine code it counts instructions.
#[derive(Default)]
struct Walk {
    /// A register for each value, by operation, and for each local. `NO_REG`: in the frame.
    values: Vec<u8>,
    locals: Vec<u8>,
    /// Free registers: those a call may lose, and those it keeps.
    lost: u32,
    kept: u32,
    regions: Vec<(u32, u32)>,
    live: Vec<u32>,
    code: u64,
}

const NO_REG: u8 = 32;

fn take(free: &mut u32) -> u8 {
    let r = free.trailing_zeros();
    *free &= free.wrapping_sub(1);
    u8::try_from(r).unwrap_or(NO_REG)
}

impl Walk {
    /// Where an operand is. A value's register is free from here on.
    fn operand(&mut self, o: Operand) -> u8 {
        match o.get() {
            Use::Value(v) => {
                let r = self.values[v.index()];
                self.lost |= 1u32.checked_shl(r.into()).unwrap_or(0);
                r
            }
            Use::Copy(l) | Use::Move(l) => self.locals[l.index()],
            Use::Const(_) => {
                self.code += 1;
                NO_REG
            }
        }
    }

    fn place(&mut self, b: &Body, id: PlaceId) {
        let place = b.places[id.index()];
        for &s in b.steps(place).unwrap_or_default() {
            if let Step::Index(i) = s {
                self.operand(i);
            }
        }
        // Its type says how wide the load or store is.
        self.code += u64::from(b.place(id).is_some_and(|p| p.ty != Ty::UNIT));
    }

    fn local(&mut self, b: &Body, l: usize) {
        let local = b.locals[l];
        let home = match local {
            l if l.addressed => NO_REG,
            l if l.crosses_call => take(&mut self.kept),
            _ => take(&mut self.lost),
        };
        self.locals.push(home);
        self.live.push(u32::try_from(l).unwrap_or(0));
    }

    fn body(&mut self, b: &Body) {
        self.values.clear();
        self.values.resize(b.insts.len(), NO_REG);
        self.locals.clear();
        (self.lost, self.kept) = (0x7fff, 0x3ff << 19);
        (0..b.params as usize).for_each(|i| self.local(b, i));
        for (i, inst) in b.insts.iter().enumerate() {
            self.code += 1;
            match inst.op {
                Op::Live(l) => self.local(b, l.index()),
                Op::Dead(_) => drop(self.live.pop()),
                Op::Load { from, .. } => self.place(b, from),
                Op::Store { to, value } => {
                    self.place(b, to);
                    self.operand(value);
                }
                Op::Binary { left, right, .. } | Op::Compare { left, right, .. } | Op::Bounds { index: left, len: right } => {
                    self.operand(left);
                    self.operand(right);
                }
                Op::Set { value, .. } | Op::Len { of: value } | Op::BreakUnless { cond: value, .. } => drop(self.operand(value)),
                Op::If { cond, .. } => {
                    self.operand(cond);
                    self.regions.push((self.lost, self.kept));
                }
                Op::Loop { .. } => self.regions.push((self.lost, self.kept)),
                Op::Else { .. } => (self.lost, self.kept) = *self.regions.last().expect("a region is open"),
                Op::End { .. } => (self.lost, self.kept) = self.regions.pop().expect("a region is open"),
                Op::Call { callee, args } => {
                    let c = b.callees[callee.index()];
                    for &a in b.args(args, c.params.len as usize).unwrap_or_default() {
                        self.operand(a);
                    }
                }
                Op::Return { value: Some(v) } => drop(self.operand(v)),
                _ => {}
            }
            if b.value_ty(InstId(u32::try_from(i).unwrap_or(0))).is_some() {
                self.values[i] = take(&mut self.lost);
            }
        }
    }
}

fn time<T>(what: &str, runs: usize, mut f: impl FnMut() -> T) {
    let mut samples: Vec<Duration> = (0..runs + 3)
        .map(|_| {
            let t = Instant::now();
            let out = black_box(f());
            let took = t.elapsed();
            drop(out);
            took
        })
        .skip(3)
        .collect();
    samples.sort();
    println!("{what:<34} min {:>10.3?}  median {:>10.3?}", samples[0], samples[runs / 2]);
}

fn put(def: DefId, out: &mut Vec<u8>) {
    out.extend_from_slice(&def.0.to_le_bytes());
}

fn take_def(from: &mut &[u8]) -> Option<DefId> {
    let (head, rest) = from.split_first_chunk()?;
    *from = rest;
    Some(DefId(u32::from_le_bytes(*head)))
}

/// A function with a type parameter, of the size of those that docs/generics.md measured.
const REVERSE: &str = "fn reverse<T0>(_0: &mut [T0]) {
  live _1: u64
  _1 = 0u64
  live _2: u64
  %0 = len _0
  _2 = %0
  loop '0 {
    %1 = eq _2, 0u64
    if %1 {
      break '0
    }
    %2 = checked_sub _2, 1u64
    _2 = %2
    %3 = lt _1, _2
    break '0 unless %3
    live _3: T0
    %4 = len _0
    %5 = bounds _1, %4
    _3 = copy _0.*[%5]
    %6 = len _0
    %7 = bounds _1, %6
    %8 = len _0
    %9 = bounds _2, %8
    _0.*[%7] = copy _0.*[%9]
    %10 = len _0
    %11 = bounds _2, %10
    _0.*[%11] = _3
    dead _3
    %12 = checked_add _1, 1u64
    _1 = %12
  }
  return
}
";

/// What an instance costs: `count` of them, each of another struct of 32 bytes.
fn instances(count: usize) {
    use std::fmt::Write;
    let mut text = String::from("struct Pair<T0, T1> {T0, T1}\nstruct Id<T0> {T0}\n");
    text.push_str(REVERSE);
    for i in 0..count {
        writeln!(text, "struct S{i} {{u64, u64}}").expect("text takes it");
    }
    text.push_str("fn main() {\n");
    for i in 0..count {
        let ty = format!("Pair<S{i}, Id<S{i}>>");
        write!(text, "  live _{i}: &mut [{ty}]\n  %{i} = alloc_array 4i64 to &mut [{ty}]\n  _{i} = %{i}\n").expect("text takes it");
        writeln!(text, "  call reverse<{ty}>(_{i})").expect("text takes it");
    }
    text.push_str("  return\n}\n");
    let p = parse(&text).expect("it is valid");
    let body = |name: &str| rok::mir::Code::body(&p, p.def(name).expect("it is there")).expect("it has one");
    let (generic, main) = (body("reverse"), body("main"));
    let Called::Fn(of) = main.callees[0].of;
    let key = Key::of(main, of).expect("it can be given");
    println!("one instance: {} operations", generic.insts.len());
    time("one instance: fill", 10_000, || fill(generic, &key));
    let all = || Instances::of(&p, &[p.def("main").expect("it is there")], Bounds::default(), &|d| p.names[d.0 as usize].clone());
    let made = all().expect("they end");
    assert_eq!(made.made().len(), count);
    time(&format!("{count} instances: find and fill"), RUNS, || all().map(|i| i.made().len()));
    time(&format!("{count} instances: quick"), RUNS, || {
        let mut store = Artifacts::new(Target::AARCH64_MACOS);
        let mut quick = Quick::new(&mut store).expect("it can be made");
        for m in made.made() {
            let symbols = &mut |store: &mut Artifacts, _: DefId| store.intern(&m.name, Origin::Rok);
            quick.function(&mut store, symbols, m.key.def, &m.body).expect("there is code for it");
        }
        store
    });
}

fn main() {
    let text = program::program();
    let count = text.lines().filter(|l| l.starts_with("fn ")).count();
    let lines = text.lines().count();
    let count = i64::try_from(count).expect("it fits");

    let mut b = Builder::new();
    let to = b.kind(TypeKind::Slice { elem: Ty::I64 });
    let numbers = b.kind(TypeKind::Ref { space: Space::Host, mutable: true, to });
    let fns = Fns { types: b.types().clone(), params: [Ty::I64, numbers] };

    let bodies = build(&fns, count);
    let insts: usize = bodies.iter().map(|b| b.insts.len()).sum();
    let bytes: usize = bodies.iter().map(Body::bytes).sum();
    let stored: Vec<Vec<u8>> = bodies.iter().map(|b| encode(b, &put)).collect();
    let kept: usize = stored.iter().map(Vec::len).sum();
    println!("{lines} lines, {count} functions, {insts} operations");
    println!("in memory: {bytes} bytes, {} a line; stored: {kept} bytes, {} a line", bytes / lines, kept / lines);
    for b in &bodies {
        validate(b).expect("it is valid");
    }

    time("build", RUNS, || build(&fns, count));
    let mut walk = Walk::default();
    time("walk as a back end", RUNS, || {
        for b in &bodies {
            walk.body(b);
        }
        walk.code
    });
    time("validate", RUNS, || bodies.iter().filter(|b| validate(b).is_ok()).count());
    time("encode and hash", RUNS, || {
        let name = |b| StableHasher::new("mir").write_bytes(&encode(b, &put)).finish().0[0];
        bodies.iter().fold(0, |x, b| x ^ name(b))
    });
    time("decode and validate", RUNS, || stored.iter().filter_map(|s| decode(s, &take_def)).count());
    let mut one = Builder::new();
    time("one function: build", 10_000, || lower(&mut one, &fns, 1, DefId(0)));
    time("one function: walk", 10_000, || walk.body(&bodies[1]));

    let fib = parse(include_str!("../tests/mir/fib.mir")).expect("it is valid");
    let main = fib.def("main").expect("it has a main");
    let took = Instant::now();
    let ran = run(&fib, &Target::AARCH64_MACOS, Limits::default(), main, &[]);
    assert_eq!(ran.output, b"6765\n");
    println!("interpret fib(20): {} steps in {:.3?}", ran.steps, took.elapsed());

    instances(1000);
}
