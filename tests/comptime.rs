//! What a call gives while compiling (docs/comptime.md) against what the same call does in the program: random functions on
//! structs, arrays and numbers, in the interpreter and as code of the `quick` back end in the emulator, which any host runs.

use std::fmt::Write as _;

#[expect(dead_code, reason = "the linker's tests use the rest")]
mod emulator;
#[expect(dead_code, reason = "written for the linker's tests, which use the rest")]
mod program;

use emulator::{Ended, How, Writes};
use program::Rng;
use rok::artifact::{ArtifactId, Artifacts, Origin};
use rok::codegen::arm64::runtime::{self, Rt};
use rok::codegen::quick::Quick;
use rok::comptime::{Call, Cause, Failure, Kind, LIMITS, Part, Shape, Value};
use rok::link::{DEFAULT_SPARE, Image, Options};
use rok::mir::{Code as _, Why};
use rok::query::{Computed, Db, DefId, Namespace, View};
use rok::target::Target;

const FILE: &str = "main.rok";

#[derive(Clone)]
enum Ty {
    I64,
    U64,
    Bool,
    Array(Box<Ty>, usize),
    Struct(usize),
}

/// A program's structs, by the types of their fields, which are named `a`, `b` and so on.
struct Gen {
    rng: Rng,
    structs: Vec<Vec<Ty>>,
}

fn field(i: usize) -> char {
    char::from(b'a' + u8::try_from(i).unwrap())
}

impl Gen {
    fn ty(&mut self, depth: usize) -> Ty {
        match self.rng.below(if depth == 0 { 3 } else { 7 }) {
            0 => Ty::I64,
            1 => Ty::U64,
            2 => Ty::Bool,
            3 | 4 => Ty::Array(self.ty(depth - 1).into(), 1 + self.rng.below(4)),
            _ => {
                let fields = (0..self.rng.below(5)).map(|_| self.ty(depth - 1)).collect();
                self.structs.push(fields);
                Ty::Struct(self.structs.len() - 1)
            }
        }
    }

    fn name(ty: &Ty) -> String {
        match ty {
            Ty::I64 => "i64".into(),
            Ty::U64 => "u64".into(),
            Ty::Bool => "bool".into(),
            Ty::Array(elem, n) => format!("[{}; {n}]", Gen::name(elem)),
            Ty::Struct(i) => format!("S{i}"),
        }
    }

    /// Each number and `bool` in a value of this type, as an expression.
    fn leaves(&self, ty: &Ty, at: &str, out: &mut Vec<(String, Ty)>) {
        match ty {
            Ty::Array(elem, n) => (0..*n).for_each(|i| self.leaves(elem, &format!("{at}[{i}]"), out)),
            Ty::Struct(s) => {
                for (i, f) in self.structs[*s].iter().enumerate() {
                    self.leaves(f, &format!("{at}.{}", field(i)), out);
                }
            }
            _ => out.push((at.into(), ty.clone())),
        }
    }

    fn value(&mut self, ty: &Ty, def: &dyn Fn(&str) -> DefId) -> Value {
        match ty {
            Ty::I64 => Value::i64([-3, 0, 1, 2, 7, 1 << 40, i64::MAX, -i64::MAX][self.rng.below(8)]),
            Ty::U64 => Value::u64([0, 1, 5, 1 << 63, u64::MAX][self.rng.below(5)]),
            Ty::Bool => Value::bool(self.rng.below(2) == 0),
            Ty::Array(elem, n) => {
                let elems: Vec<_> = (0..*n).map(|_| self.value(elem, def)).collect();
                Value::array(elems[0].shape().clone(), &elems).unwrap()
            }
            Ty::Struct(i) => {
                let fields: Vec<_> = self.structs[*i].clone().iter().map(|f| self.value(f, def)).collect();
                Value::record(def(&format!("S{i}")), &fields).unwrap()
            }
        }
    }

    /// An expression of this type, made of `n`.
    fn made(&mut self, ty: &Ty) -> String {
        let k = self.rng.below(9);
        match ty {
            Ty::I64 => format!("n + {k}"),
            Ty::U64 => format!("u64(n % 50 + 4{k})"),
            Ty::Bool => format!("n > {k}"),
            Ty::Array(elem, n) => {
                let elems: Vec<_> = (0..*n).map(|_| self.made(elem)).collect();
                format!("[{}]", elems.join(", "))
            }
            Ty::Struct(i) => {
                let fields = self.structs[*i].clone();
                let fields: Vec<_> = fields.iter().enumerate().map(|(i, f)| format!("{}: {}", field(i), self.made(f))).collect();
                format!("S{i} {{ {} }}", fields.join(", "))
            }
        }
    }

    /// A leaf as an `i64`: a small one, most of the time.
    fn number(&mut self, (at, ty): &(String, Ty)) -> String {
        match ty {
            Ty::Bool => format!("(if {at} {{ 1 }} else {{ 0 }})"),
            _ if self.rng.below(40) == 0 => format!("i64({at})"),
            Ty::U64 => format!("i64({at} % 10)"),
            _ => format!("({at} % 10)"),
        }
    }

    /// The functions `g` and `f`, with the structs.
    fn functions(&mut self, params: &[Ty], ret: &Ty) -> String {
        let mut leaves = Vec::new();
        params.iter().enumerate().for_each(|(i, p)| self.leaves(p, &format!("p{i}"), &mut leaves));
        let mut body = "    let mut n = 1; let _ = n;\n".to_string();
        // Each parameter is used, also one that holds nothing.
        for i in 0..params.len() {
            writeln!(body, "    let _ = p{i}.copy();").unwrap();
        }
        let mut copies = 0;
        for _ in 0..3 + self.rng.below(6) {
            let k = 1 + self.rng.below(6);
            let leaf = if leaves.is_empty() { "n".into() } else { self.rng.below(leaves.len()).to_string() };
            let leaf = leaf.parse::<usize>().map_or(leaf, |i| self.number(&leaves[i].clone()));
            let line = match self.rng.below(12) {
                0 | 1 => format!("n += {leaf};"),
                2 => format!("n = n * {k} - {leaf};"),
                3 => format!("let mut i = 0; while i < {k} {{ if i % 2 == 0 {{ n += {leaf}; }} else {{ n = n * 3 ^ i; }} i += 1; }}"),
                4 => format!("n = g(n, {leaf});"),
                5 => format!("n = if n > {leaf} {{ g({k}, {k}) }} else {{ n >> {k} }};"),
                6 => format!("n = n * n * {leaf};"),
                7 => format!("n = n / ({leaf} + {k});"),
                8 => format!("n = [n, {k}, 3, {leaf}, 5, 6, 7, 8, 9][(n % 9 + 9) % {}];", 9 + self.rng.below(2)),
                9 => format!("n += i64(u64({leaf} + 9)) % (7 << {leaf} % 3 + 2);"),
                // A copy that changes, and an array from the heap.
                10 if !leaves.is_empty() => {
                    copies += 1;
                    let p = self.rng.below(params.len());
                    let (mut old, mut new) = (Vec::new(), Vec::new());
                    self.leaves(&params[p], &format!("p{p}"), &mut old);
                    self.leaves(&params[p], &format!("c{copies}"), &mut new);
                    let Some(i) = (!new.is_empty()).then(|| self.rng.below(new.len())) else { continue };
                    let to = self.made(&new[i].1);
                    let sum = format!("{} - {}", self.number(&new[i]), self.number(&old[i]));
                    format!("let mut c{copies} = p{p}.copy(); c{copies}{} = {to}; n += {sum};", &new[i].0[2..])
                }
                _ => format!("{{ let xs: &mut [i64] = alloc_array({k}); xs[{k} - 1] = {leaf}; n += h(xs); }}"),
            };
            writeln!(body, "    {line}").unwrap();
        }
        let ret_ty = Gen::name(ret);
        let same = params.iter().position(|p| Gen::name(p) == ret_ty).filter(|_| self.rng.below(3) == 0);
        let made = self.made(ret);
        let result = same.map_or_else(|| made.clone(), |p| format!("if n > 0 {{ p{p}.copy() }} else {{ {made} }}"));
        let mut text = String::new();
        for (i, s) in self.structs.iter().enumerate() {
            let fields: Vec<_> = s.iter().enumerate().map(|(i, f)| format!("{}: {}", field(i), Gen::name(f))).collect();
            writeln!(text, "struct S{i} {{ {} }}", fields.join(", ")).unwrap();
        }
        let params: Vec<_> = params.iter().enumerate().map(|(i, p)| format!("p{i}: {}", Gen::name(p))).collect();
        text += "fn g(n: i64, d: i64) -> i64 { if d <= 0 { n } else { g(n - d, d - 1) + 1 } }\n";
        text += "fn h(xs: &[i64]) -> i64 { let mut all = xs.len(); let mut i = 0; while i < xs.len() { all += xs[i]; i += 1; } all }\n";
        write!(text, "fn f({}) -> {ret_ty} {{\n{body}    {result}\n}}\n", params.join(", ")).unwrap();
        text
    }

    /// A `main` that calls `f` and prints each leaf of what it gives.
    fn main(&self, args: &[String], ret: &Ty) -> String {
        let mut leaves = Vec::new();
        self.leaves(ret, "r", &mut leaves);
        let name = if leaves.is_empty() { "_r" } else { "r" };
        let mut text = format!("fn main() {{\n    let {name} = f({});\n", args.join(", "));
        for (at, ty) in leaves {
            match ty {
                Ty::Bool => writeln!(text, "    print_i64(if {at} {{ 1 }} else {{ 0 }});"),
                Ty::U64 => writeln!(text, "    print_i64(i64({at} >> 1)); print_i64(i64({at} & 1));"),
                _ => writeln!(text, "    print_i64({at});"),
            }
            .unwrap();
        }
        text + "}\n"
    }
}

/// What `main` prints of a value.
fn printed(part: Part<'_>, out: &mut String) {
    match part.kind() {
        Kind::Int(x) if *part.shape() == Shape::U64 => write!(out, "{}\n{}\n", x >> 1, x & 1).unwrap(),
        Kind::Int(x) => writeln!(out, "{x}").unwrap(),
        Kind::Bool(b) => writeln!(out, "{}", u8::from(b)).unwrap(),
        Kind::Array(_) | Kind::Struct(..) => part.parts().for_each(|p| printed(p, out)),
    }
}

/// What the runtime says for a reason to stop.
fn said(why: Why) -> &'static str {
    match why {
        Why::Overflow => "integer overflow",
        Why::DivideByZero => "division by zero",
        Why::DivideOverflow => "smallest number divided by -1",
        Why::Shift => "shift by too many bits",
        Why::Conversion => "number doesn't fit the type it is converted to",
        Why::Bounds { .. } => "index out of bounds",
        Why::ArrayLength => "no memory for an array this large",
    }
}

fn defs(view: View<'_>) -> Vec<DefId> {
    view.items(view.file(FILE).unwrap()).defs.to_vec()
}

fn find(view: View<'_>, name: &str) -> DefId {
    let ns = if name.starts_with('S') { Namespace::Type } else { Namespace::Value };
    defs(view).into_iter().find(|&d| view.def_key(d).name == name && view.def_key(d).ns == ns).unwrap()
}

/// The program, compiled by `quick` and run.
fn emulated(view: View<'_>) -> Ended {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store).unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(view.def_key(def).name, Origin::Rok);
    for def in defs(view) {
        if let Some(body) = view.body(def) {
            quick.function(&mut store, symbols, def, body).unwrap();
        }
    }
    let main = store.intern("main", Origin::Rok).unwrap();
    runtime::add_to(&mut store, main, quick.used()).unwrap();
    let entry = store.intern(Rt::Start.name(), Origin::Rok).unwrap();
    let ids: Vec<ArtifactId> = store.ids().collect();
    let options = Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 1 };
    let (image, _) = Image::link(&[&store], &ids, &options).unwrap();
    emulator::execute(image.bytes(), Writes::ALL, |_, _| ())
}

/// How many programs it makes, 3,000 or `ROK_COMPTIME`. Those that reach a limit are passed over: the program itself has others.
#[test]
fn a_call_gives_while_compiling_what_it_gives_in_the_program() {
    let count = std::env::var("ROK_COMPTIME").ok().and_then(|n| n.parse().ok()).unwrap_or(3_000);
    let (mut returned, mut stopped, mut large, mut limited) = (0, 0, 0, 0);
    // The last one calls a function 2^40 deep.
    for seed in (0..count).chain((count <= 4576).then_some(4576)) {
        let mut g = Gen { rng: Rng(seed), structs: Vec::new() };
        let params: Vec<_> = (0..=g.rng.below(3)).map(|_| g.ty(3)).collect();
        let ret = if g.rng.below(4) == 0 { params[0].clone() } else { g.ty(4) };
        let functions = g.functions(&params, &ret);

        let mut db = Db::new();
        db.set_threads(1);
        db.set_source(FILE, functions.clone()).unwrap();
        let view = db.sync();
        let args: Vec<_> = params.iter().map(|p| g.value(p, &|name| find(view, name))).collect();
        // A value is shown as it is written, so it is its own literal.
        let literals: Vec<_> = args.iter().map(|a| view.show_value(a, usize::MAX)).collect();
        let text = functions + &g.main(&literals, &ret);
        let def = find(view, "f");
        db.set_source(FILE, text.clone()).unwrap();
        let id = db.call(Call { def, args, target: Target::AARCH64_MACOS, limits: LIMITS });
        let view = db.sync();
        for d in defs(view) {
            assert_eq!(view.type_check(d).unwrap().diagnostics, [], "seed {seed}:\n{text}");
            assert_eq!(view.borrow_check(d).unwrap().diagnostics, [], "seed {seed}:\n{text}");
        }

        let expected = match view.comptime(id).unwrap() {
            Computed(Ok(value)) => {
                returned += 1;
                large += u64::from(value.bytes().len() > 64);
                let mut output = String::new();
                printed(value.whole(), &mut output);
                Ended { output: output.into(), errors: Vec::new(), how: How::Exit(0) }
            }
            Computed(Err(Failure { why: Cause::Depth(_) | Cause::Steps(_) | Cause::Memory(_), .. })) => {
                limited += 1;
                continue;
            }
            Computed(Err(failure)) => {
                stopped += 1;
                let (Cause::Stopped(why), Some((def, node))) = (&failure.why, failure.at) else {
                    panic!("seed {seed}: {failure:?}\n{text}")
                };
                let errors = format!("panic: {} at node {} of {}\n", said(*why), node.0, view.def_key(def).name);
                Ended { output: Vec::new(), errors: errors.into(), how: How::Trap(1) }
            }
        };
        assert_eq!(emulated(view), expected, "seed {seed}:\n{text}");
    }
    println!("{returned} returned, {large} of them more than 64 bytes, {stopped} stopped and {limited} reached a limit");
    assert!(limited > 0 && limited <= 1 + count / 500, "{limited} reached a limit");
    assert!(returned > count / 3 && stopped > count / 20 && large > count / 20, "{returned}, {stopped}, {large}");
}
