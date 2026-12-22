//! Functions of rok and of MIR text run as a build would, and values taken apart, stored and made again.

use std::fmt::Write as _;

use super::*;
use crate::check::{Ty, TypeKind, Types};
use crate::mir::{Arg, Builder, Defs, parse};
use crate::query::{Db, Namespace};
use crate::testgen::Rng;

fn call(def: DefId, args: Vec<Value>) -> Call {
    Call { def, args, target: Target::AARCH64_MACOS, limits: LIMITS }
}

fn steps(steps: u64) -> Limits {
    Limits { steps, ..LIMITS }
}

/// Runs the function `f` of a program that has no error.
fn rok(text: &str, args: Vec<Value>, limits: Limits) -> Ran {
    let mut db = Db::new();
    db.set_threads(1);
    db.set_source("a.rok", text.to_string()).unwrap();
    let view = db.sync();
    let defs = view.items(view.file("a.rok").unwrap()).defs.clone();
    for &d in defs.iter() {
        assert_eq!(view.type_check(d).unwrap().diagnostics, [], "{text}");
    }
    let f = defs.iter().find(|&&d| view.def_key(d).ns == Namespace::Value && view.def_key(d).name == "f").unwrap();
    let ran = run(&view, &Call { limits, ..call(*f, args.clone()) });
    assert_eq!(ran, run(&view, &Call { limits, ..call(*f, args) }), "every run is the same");
    ran
}

fn mir(text: &str, args: Vec<Value>) -> Ran {
    let p = parse(text).unwrap();
    run(&p, &call(p.def("f").unwrap(), args))
}

fn show(v: &Value) -> String {
    v.show(&|_| "S", &|_, i| ["a", "b", "c"][usize::try_from(i).unwrap()], 200)
}

fn failed(ran: Ran) -> Failure {
    ran.result.expect_err("it has no value")
}

const CRC: &str = "fn f() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = entry(u64(i));
        i += 1;
    }
    table
}
fn entry(byte: u64) -> u64 {
    let mut x = byte;
    let mut bit = 0;
    while bit < 8 {
        if x & 1 == 1 { x = (x >> 1) ^ 0xEDB88320; } else { x = x >> 1; }
        bit += 1;
    }
    x
}
";

#[test]
fn a_table_is_what_rust_makes() {
    let value = rok(CRC, vec![], LIMITS).result.unwrap();
    let entry = |byte: u64| (0..8).fold(byte, |x, _| if x & 1 == 1 { x >> 1 ^ 0xEDB8_8320 } else { x >> 1 });
    let bytes: Vec<u8> = (0..256).flat_map(|b| entry(b).to_le_bytes()).collect();
    assert_eq!(value.bytes(), bytes);
    assert_eq!(value.whole().part(255).unwrap().kind(), Kind::Int(0x2D02_EF8D));
    assert!(value.whole().part(256).is_none());
}

#[test]
fn arguments_and_results_are_structs_arrays_and_numbers() {
    let text = "struct S { a: bool, b: [i64; 2], c: T }
struct T { a: u64, b: bool }
fn f(s: S, n: i64) -> S {
    let mut t = s;
    t.b[1] = t.b[0] * n;
    t.c.a = t.c.a + 1;
    S { a: !t.a, b: t.b, c: T { a: t.c.a, b: t.a } }
}
";
    let (s, t) = (DefId(0), DefId(1));
    let make = |a, b: [i64; 2], c, d| {
        let b = Value::array(Shape::I64, &b.map(Value::i64)).unwrap();
        Value::record(s, &[Value::bool(a), b, Value::record(t, &[Value::u64(c), Value::bool(d)]).unwrap()]).unwrap()
    };
    let given = make(true, [-7, 1], u64::MAX - 1, false);
    let result = rok(text, vec![given.clone(), Value::i64(3)], LIMITS).result.unwrap();
    assert_eq!(result, make(false, [-7, -21], u64::MAX, true));
    assert_eq!(show(&result), "S { a: false, b: [-7, -21], c: S { a: 18446744073709551615, b: true } }");
    // The wrong arguments are refused before anything runs.
    let why = |args: Vec<Value>| failed(rok(text, args, LIMITS)).why;
    assert_eq!(why(vec![given.clone()]), Cause::Arguments { takes: 2 });
    assert_eq!(why(vec![given.clone(), Value::u64(3)]), Cause::Argument(1));
    let other = Value::record(t, &[Value::bool(true), Value::bool(true)]).unwrap();
    assert_eq!(why(vec![other, Value::i64(3)]), Cause::Argument(0));
}

#[test]
fn what_stops_a_function_is_an_error_at_that_place_with_the_calls_that_led_there() {
    let text = "fn f(n: i64) -> i64 { g(n) + 1 }
fn g(n: i64) -> i64 {
    let a = [1, 2, 3];
    if n > 5 { h(n) } else { a[n] / (n - 1) }
}
fn h(n: i64) -> i64 { if n == 9 { 9223372036854775807 + n } else { h(n + 1) } }
";
    let run = |n| failed(rok(text, vec![Value::i64(n)], LIMITS));
    assert_eq!(run(1).why, Cause::Stopped(Why::DivideByZero));
    assert_eq!(run(-1).message(&|_| ""), "this can't be computed while compiling: index -1 is out of bounds, the length is 3");
    let deep = run(6);
    assert_eq!(deep.why, Cause::Stopped(Why::Overflow));
    let said: Vec<_> = deep.notes(&|d| ["f", "g", "h"][d.0 as usize]).into_iter().map(|n| n.2).collect();
    assert_eq!(said, ["`f` calls `g` here", "`g` calls `h` here", "`h` calls itself here, 3 times inside each other", "it stops here"]);
}

#[test]
fn an_endless_function_is_stopped() {
    let text = "fn f() -> i64 { g(1) }\nfn g(n: i64) -> i64 { let mut x = n; while true { x = x ^ 1; } x }\n";
    let ran = rok(text, vec![], steps(5000));
    assert_eq!(ran.steps, 5000);
    let why = failed(ran);
    assert_eq!((&why.why, why.calls.len(), why.at.unwrap().0), (&Cause::Steps(5000), 1, DefId(1)));
    // Two that call each other for ever.
    let text = "fn f() -> i64 { g(1) }\nfn g(n: i64) -> i64 { h(n) + 1 }\nfn h(n: i64) -> i64 { g(n) + 2 }\n";
    let why = failed(rok(text, vec![], LIMITS));
    assert_eq!(why.why, Cause::Depth(10_000));
    assert_eq!((why.calls.len(), why.calls_left_out), (mir::MAX_CALLS, 9_999 - mir::MAX_CALLS as u64));
    let notes = why.notes(&|d| ["f", "g", "h"][d.0 as usize]);
    assert_eq!(notes.iter().filter(|n| n.2.contains("are left out")).count(), 1, "{notes:?}");
    // And one that asks for all of it at once.
    let text = "fn f() -> i64 { let a: &mut [i64] = alloc_array(100000000); a[0] }";
    assert_eq!(failed(rok(text, vec![], LIMITS)).why, Cause::Memory(LIMITS.memory));
}

#[test]
fn a_function_may_go_as_deep_as_the_limit_and_no_deeper() {
    let text = "fn f(n: i64) -> i64 { if n == 0 { 0 } else { f(n - 1) + 1 } }\n";
    let go = |n, depth| rok(text, vec![Value::i64(n)], Limits { depth, ..LIMITS });
    assert_eq!(go(4, 5).result, Ok(Value::i64(4)));
    let why = failed(go(5, 5));
    assert_eq!((why.why.clone(), why.calls.len()), (Cause::Depth(5), 1));
    assert_eq!(why.calls[0].times, 4, "and the place where it was stopped");
    assert_eq!(failed(go(0, 0)).why, Cause::Depth(0));
    assert_eq!(go(9_999, LIMITS.depth).result, Ok(Value::i64(9_999)));
}

/// Taking a value out is work that counts: here, each of the elements is a byte with 5,000 parts that have no size.
#[test]
fn regression_parts_without_a_size_cannot_keep_the_compiler_busy() {
    let [fields, values] = ["E", "E {}"].map(|e| (0..5_000).fold(String::new(), |all, i| all + &format!("a{i}: {e}, ")));
    let text = format!("struct E {{}}\nstruct S {{ {fields}b: bool }}\nfn f() -> [S; 1000000] {{ [S {{ {values}b: true }}; 1000000] }}\n");
    let start = std::time::Instant::now();
    let ran = rok(&text, vec![], LIMITS);
    assert!(start.elapsed() < std::time::Duration::from_secs(60));
    assert_eq!((failed(ran.clone()).why, ran.steps), (Cause::Steps(LIMITS.steps), LIMITS.steps));
    let ran = rok(&text.replace("1000000", "10"), vec![], LIMITS);
    assert_eq!(ran.result.unwrap().bytes(), [1; 10]);
}

/// A type of numbers alone, but of too many, is told apart from one that no value has.
#[test]
fn a_type_of_too_many_parts_is_said_to_be_one() {
    let wide = |n: usize| {
        let [fields, values] = [": i64", ": 1"].map(|e| (0..n).fold(String::new(), |all, i| all + &format!("a{i}{e}, ")));
        format!("struct W {{ {fields} }}\nfn f() -> W {{ W {{ {values} }} }}\n")
    };
    // The struct is a part too.
    assert_eq!(rok(&wide(9_999), vec![], LIMITS).result.unwrap().bytes().len(), 8 * 9_999);
    let why = failed(rok(&wide(10_000), vec![], LIMITS));
    assert_eq!(why.why, Cause::TooManyParts);
    assert!(why.message(&|_| "").contains("more than 10000 parts"), "{}", why.message(&|_| ""));
    // One that a parameter has, and one that nests.
    let doubled =
        (1..15).fold("struct S0 { a: i64 }\n".to_string(), |all, i| all + &format!("struct S{i} {{ a: S{0}, b: S{0} }}\n", i - 1));
    let text = format!("{doubled}fn f(s: S14) -> i64 {{ let _ = &s; 1 }}\n");
    assert_eq!(failed(rok(&text, vec![Value::i64(1)], LIMITS)).why, Cause::TooManyParts);
}

/// What `decode` reads has zeros between the fields and after the last, or two equal values could differ in their bytes.
#[test]
fn bytes_between_the_fields_are_zero() {
    let put = |def: DefId, out: &mut Vec<u8>| out.extend(def.0.to_le_bytes());
    let take = |from: &mut &[u8]| {
        let (head, rest) = from.split_first_chunk()?;
        *from = rest;
        Some(DefId(u32::from_le_bytes(*head)))
    };
    let flags = Value::array(Shape::BOOL, &[Value::bool(true), Value::bool(true)]).unwrap();
    let inner = Value::record(DefId(1), &[Value::bool(true), Value::i64(-1)]).unwrap();
    for (fields, gaps) in [
        // Before a number, after the last field, before an array and before a struct.
        (vec![Value::bool(true), Value::i64(-1)], 7),
        (vec![Value::i64(-1), Value::bool(true)], 7),
        (vec![Value::bool(true), Value::array(Shape::I64, &[Value::i64(-1)]).unwrap()], 7),
        (vec![flags, inner], 6 + 7),
    ] {
        let value = Value::record(DefId(0), &fields).unwrap();
        let bytes = encode(&value, &put);
        assert_eq!(decode(&bytes, &take), Some(value.clone()));
        let start = bytes.len() - value.bytes().len();
        let zeros: Vec<_> = (0..value.bytes().len()).filter(|&i| value.bytes()[i] == 0).collect();
        assert_eq!(zeros.len(), gaps);
        for i in zeros {
            let mut other = bytes.clone();
            other[start + i] = 1;
            assert_eq!(decode(&other, &take), None, "byte {i} of {value:?}");
        }
    }
}

#[test]
fn nothing_outside_can_be_reached() {
    // Even if the print would not run.
    let text = "fn f(n: i64) -> i64 { if n > 0 { g(n); } n }\nfn g(n: i64) { if false { print_i64(n); } }\n";
    let why = failed(rok(text, vec![Value::i64(1)], LIMITS));
    assert_eq!((why.why.clone(), why.calls.len(), why.at.unwrap().0), (Cause::Prints(DefId(1)), 1, DefId(1)));
    assert_eq!(why.message(&|_| "g"), "this can't run while compiling: `g` prints");
    assert_eq!(rok(text, vec![Value::i64(0)], LIMITS).result, Ok(Value::i64(0)), "`g` isn't called");
    let why = failed(rok("fn f() { print(\"x\"); }", vec![], LIMITS));
    let shown = failed(rok("fn f() -> i64 { debug(1); 2 }", vec![], LIMITS));
    assert_eq!((shown.why, shown.at.is_some()), (Cause::Prints(DefId(0)), true));
    assert_eq!((why.why, why.at.is_some()), (Cause::Prints(DefId(0)), true));
    // What is left of the interpreter's own ways out.
    assert_eq!(failed(rok("fn f() { }", vec![], LIMITS)).why, Cause::NoValue);
    let slice = "fn f(a: &[i64]) -> &[i64] { a }";
    let mut db = Db::new();
    db.set_source("a.rok", slice.into()).unwrap();
    let why = failed(run(&db.sync(), &call(DefId(0), vec![Value::i64(1)]))).why;
    assert!(matches!(why, Cause::Argument(0) | Cause::NoBody(_)), "{why:?}");
    let missing = mir("fn f() -> i64 {\n %0 = call g()\n return %0\n}\nfn g() -> i64;\n", vec![]);
    let why = failed(missing);
    assert_eq!((why.why, why.calls.len()), (Cause::NoBody(DefId(1)), 1));
}

/// Structs whose fields' types are in one table.
#[derive(Default)]
struct World {
    b: Builder,
    structs: Vec<Vec<Ty>>,
    types: Types,
}

impl Defs for World {
    fn types(&self, _: DefId) -> Option<&Types> {
        Some(&self.types)
    }
    fn part(&self, def: DefId, i: usize) -> Option<Ty> {
        self.structs.get(def.0 as usize)?.get(i).copied()
    }
    fn ret(&self, _: DefId) -> Ty {
        Ty::UNIT
    }
}

impl World {
    /// A random value and its type.
    fn value(&mut self, rng: &mut Rng, depth: usize) -> (Ty, Value) {
        match rng.below(if depth == 0 { 3 } else { 7 }) {
            0 => (Ty::BOOL, Value::bool(rng.below(2) == 0)),
            1 => (Ty::I64, Value::i64(rng.next().cast_signed())),
            2 => (Ty::U64, Value::u64(rng.next() % 3)),
            3 | 4 => {
                let (elem, first) = self.value(rng, depth - 1);
                // Of the same value, or of the same shape with other numbers.
                let n = rng.below(5);
                let same = rng.below(2) == 0;
                let elems: Vec<_> = (0..n).map(|i| if same || i == 0 { first.clone() } else { changed(&first, rng) }).collect();
                let ty = self.b.kind(TypeKind::Array { elem, len: n as u64 });
                (ty, Value::array(first.shape().clone(), &elems).unwrap())
            }
            _ => {
                let fields: Vec<_> = (0..rng.below(6)).map(|_| self.value(rng, depth - 1)).collect();
                let def = DefId(u32::try_from(self.structs.len()).unwrap());
                self.structs.push(fields.iter().map(|f| f.0).collect());
                let values: Vec<_> = fields.into_iter().map(|f| f.1).collect();
                (self.b.kind(TypeKind::Struct(def.into())), Value::record(def, &values).unwrap())
            }
        }
    }
}

/// A value of the same shape with other numbers.
fn changed(v: &Value, rng: &mut Rng) -> Value {
    let parts = |rng: &mut Rng| v.whole().parts().map(|p| changed(&own(p), rng)).collect::<Vec<_>>();
    match v.shape() {
        Shape::Scalar(_) => match v.whole().kind() {
            Kind::Bool(b) => Value::bool(!b),
            _ if *v.shape() == Shape::I64 => Value::i64(rng.next().cast_signed()),
            _ => Value::u64(rng.next()),
        },
        Shape::Array { elem, .. } => Value::array((**elem).clone(), &parts(rng)).unwrap(),
        Shape::Struct { def, .. } => Value::record(*def, &parts(rng)).unwrap(),
    }
}

/// A part as a value of its own.
fn own(p: Part<'_>) -> Value {
    let parts = || p.parts().map(own).collect::<Vec<_>>();
    match (p.kind(), p.shape()) {
        (Kind::Bool(b), _) => Value::bool(b),
        (Kind::Int(x), s) if *s == Shape::I64 => Value::i64(x.try_into().unwrap()),
        (Kind::Int(x), _) => Value::u64(x.try_into().unwrap()),
        (Kind::Struct(def, _), _) => Value::record(def, &parts()).unwrap(),
        (Kind::Array(_), Shape::Array { elem, .. }) => Value::array((**elem).clone(), &parts()).unwrap(),
        (Kind::Array(_), _) => panic!("an array has an array's shape"),
    }
}

struct One(Body);

impl Code for One {
    fn body(&self, _: DefId) -> Option<&Body> {
        Some(&self.0)
    }
}

/// Any value is itself again after its bytes, its parts, and a function that takes it and gives it back.
#[test]
fn random_values_survive_everything() {
    let put = |def: DefId, out: &mut Vec<u8>| out.extend(def.0.to_le_bytes());
    let take = |from: &mut &[u8]| {
        let (head, rest) = from.split_first_chunk()?;
        *from = rest;
        Some(DefId(u32::from_le_bytes(*head)))
    };
    let mut large = 0;
    for seed in 0..600 {
        let mut rng = Rng(seed + 1);
        let mut w = World::default();
        let (ty, value) = w.value(&mut rng, 4);
        w.types = w.b.types().clone();
        w.b = Builder::new();
        large += usize::from(value.bytes().len() > 100);

        assert_eq!(own(value.whole()), value, "seed {seed}");
        let bytes = encode(&value, &put);
        assert_eq!(decode(&bytes, &take).as_ref(), Some(&value), "seed {seed}");
        assert!((0..bytes.len()).all(|n| decode(&bytes[..n], &take).is_none()), "seed {seed}");
        assert_eq!(decode(&[&bytes[..], &[0]].concat(), &take), None);
        // Whatever else is read is another value.
        for _ in 0..50 {
            let mut other = bytes.clone();
            let i = rng.below(other.len());
            other[i] ^= 1 << rng.below(8);
            if let Some(v) = decode(&other, &take) {
                assert!(v != value && encode(&v, &put) == other, "seed {seed}");
            }
        }

        // A function that returns its argument.
        let mut b = Builder::new();
        let own_ty = b.ty(&w.types, ty, &w);
        let p = b.param(own_ty, NodeId(0));
        b.returns(own_ty);
        b.ret(Some(Arg::Copy(p)));
        let body = One(b.finish());
        assert_eq!(run(&body, &call(DefId(0), vec![value.clone()])).result.as_ref(), Ok(&value), "seed {seed}");
    }
    assert!(large > 50, "{large}");
}

#[test]
fn a_long_value_is_cut_when_it_is_shown() {
    let zeros = Value::array(Shape::I64, &vec![Value::i64(0); 65_536]).unwrap();
    let mut want = "[".to_string();
    (0..7).for_each(|_| write!(want, "0, ").unwrap());
    assert_eq!(zeros.show(&|_| "", &|_, _| "", 20), want + "… 65529 more]");
    // Elements that take no room don't make it endless either.
    let nothing = Value::record(DefId(0), &[]).unwrap();
    let shape = Shape::Array { elem: std::sync::Arc::new(nothing.shape().clone()), len: u64::MAX };
    let many = Value::new(shape, Vec::new()).unwrap();
    assert_eq!(many.show(&|_| "N", &|_, _| "", 8), "[N {}, N {}, … 18446744073709551613 more]");
}
