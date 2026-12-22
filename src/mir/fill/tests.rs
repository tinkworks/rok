//! Filling in: against the same programs without type parameters, its limits, and MIR that breaks its rules.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use super::super::{Limits, Program, Run, Stop, decode, encode, parse, print, run, sample, validate, validate_calls};
use super::*;
use crate::target::Target;
use crate::testgen::Rng;

const SEEDS: u64 = 600;

fn limits() -> Limits {
    Limits { steps: 5_000_000, memory: 64 << 20 }
}

fn defs(p: &Program) -> Vec<DefId> {
    p.bodies.iter().map(|b| b.0).collect()
}

fn name(p: &Program) -> impl Fn(DefId) -> String {
    |d| p.names[d.0 as usize].clone()
}

fn instances(p: &Program) -> Instances {
    Instances::of(p, &defs(p), Bounds::default(), &name(p)).unwrap_or_else(|e| panic!("{e}\n{}", p.print()))
}

fn filled_run(p: &Program, instances: &Instances, limits: Limits) -> Run {
    run(&Filled { code: p, instances }, &Target::AARCH64_MACOS, limits, p.def("main").unwrap(), &[])
}

/// The error of a text, as its line and message.
fn wrong(text: &str) -> String {
    parse(text).map(|p| p.print()).unwrap_err().to_string()
}

/// A function in the text form: what is after its name, and what it says of other definitions, in no order.
fn parts(def: DefId, body: &Body, name: &dyn Fn(DefId) -> String) -> (String, Vec<String>) {
    let text = print(&[(def, body)], name);
    let mut items: Vec<String> = text.split_inclusive("\n\n").map(|i| i.trim().to_string()).collect();
    let own = items.iter().position(|i| i.starts_with("fn ") && i.ends_with('}')).unwrap();
    let whole = items.remove(own);
    // A name may have a `(` of no other kind.
    let after = whole[whole.find('(').unwrap()..].to_string();
    items.sort();
    (after, items)
}

fn put(def: DefId, out: &mut Vec<u8>) {
    out.push(u8::try_from(def.0).unwrap());
}

fn take(from: &mut &[u8]) -> Option<DefId> {
    let (&b, rest) = from.split_first()?;
    *from = rest;
    Some(DefId(b.into()))
}

#[test]
fn a_generic_program_does_the_same_as_the_one_written_by_hand() {
    let mut ends = [0; 2];
    let mut made = 0;
    for seed in 0..SEEDS {
        let (p, by_hand) = sample::generic(seed);
        for (p, (_, body)) in [&p, &by_hand].into_iter().flat_map(|p| p.bodies.iter().map(move |b| (p, b))) {
            assert_eq!(validate(body), Ok(()), "seed {seed}");
            assert_eq!(validate_calls(body, &|d| Code::body(p, d)), Ok(()), "seed {seed}\n{}", p.print());
        }
        let instances = instances(&p);
        // Every instance, and no other. Each is the function that was written by hand.
        let names: Vec<&str> = instances.made().iter().map(|m| &*m.name).collect();
        let bodies = by_hand.bodies.iter().map(|b| &*by_hand.names[b.0.0 as usize]);
        let mut want: Vec<&str> = bodies.filter(|n| n.contains('<')).collect();
        want.sort_unstable();
        assert_eq!(names, want, "seed {seed}");
        assert_eq!(instances.missing(), []);
        for m in instances.made() {
            made += 1;
            let def = by_hand.def(&m.name).unwrap();
            let twin = Code::body(&by_hand, def).unwrap();
            assert_eq!(validate(&m.body), Ok(()), "seed {seed}: {}", m.name);
            let (own, says) = parts(m.key.def, &m.body, &name(&p));
            let (want, items) = parts(def, twin, &name(&by_hand));
            assert_eq!(own, want, "seed {seed}: {}\n{}", m.name, p.print());
            assert!(items.iter().all(|i| says.contains(i)), "seed {seed}: {items:?}, not {says:?}");
            // Beside them are only the structs that something is given, with theirs. By hand, they are part of a name.
            for more in says.iter().filter(|i| !items.contains(i)) {
                let own_name = more.strip_prefix("struct ").unwrap().split(" {").next().unwrap();
                assert!(own.contains(own_name) || says.iter().any(|i| i != more && i.contains(own_name)), "seed {seed}: {more}");
            }
            assert_eq!(decode(&encode(&m.body, &put), &take).as_ref(), Some(&m.body));
        }

        let (found, want) =
            (filled_run(&p, &instances, limits()), run(&by_hand, &Target::AARCH64_MACOS, limits(), by_hand.def("main").unwrap(), &[]));
        assert_eq!(String::from_utf8_lossy(&found.output), String::from_utf8_lossy(&want.output), "seed {seed}\n{}", p.print());
        match (found.result, want.result) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a, b);
                ends[0] += 1;
            }
            (Err(Stop::Panic { why, def, node }), Err(Stop::Panic { why: other, def: twin, node: at })) => {
                assert_eq!((why, node), (other, at), "seed {seed}");
                assert_eq!(by_hand.names[twin.0 as usize].split('<').next().unwrap(), p.names[def.0 as usize]);
                ends[1] += 1;
            }
            (a, b) => panic!("seed {seed}: {a:?}, not {b:?}\n{}", p.print()),
        }
    }
    assert!(ends[0] > 200 && ends[1] > 30 && made > 1000, "returned and stopped: {ends:?}, instances: {made}");
}

#[test]
fn generic_text_and_bytes_read_back_as_the_same_mir() {
    for seed in 0..SEEDS {
        let (p, _) = sample::generic(seed);
        let text = p.print();
        let back = parse(&text).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{text}"));
        for (new, old) in back.bodies.iter().zip(&p.bodies) {
            assert_eq!(new, old, "seed {seed}\n{text}");
        }
        assert_eq!(back, p);
        for (_, body) in &p.bodies {
            assert_eq!(decode(&encode(body, &put), &take).as_ref(), Some(body));
        }
    }
}

#[test]
fn the_order_changes_neither_names_nor_bytes() {
    let mut rng = Rng(3);
    let mut several = 0;
    for seed in 0..200 {
        let (p, _) = sample::generic(seed);
        let one = instances(&p);
        let mut roots = defs(&p);
        for i in (1..roots.len()).rev() {
            roots.swap(i, rng.below(i + 1));
        }
        let other = Instances::in_order(&p, &roots, Bounds::default(), &name(&p)).unwrap();
        // From one function after another too: an instance's name in one body has other numbers than in another.
        let mut alone = HashMap::new();
        for root in roots {
            for m in Instances::of(&p, &[root], Bounds::default(), &name(&p)).unwrap().made {
                let bytes = encode(&m.body, &put);
                assert_eq!(*alone.entry(m.name.clone()).or_insert_with(|| bytes.clone()), bytes, "seed {seed}: {}", m.name);
            }
        }
        let all = |i: &Instances| i.made().iter().map(|m| (m.name.clone(), encode(&m.body, &put))).collect::<Vec<_>>();
        assert_eq!(all(&one), all(&other), "seed {seed}");
        assert_eq!(all(&one).into_iter().collect::<HashMap<_, _>>(), alone);
        assert_eq!(one.made().iter().map(|m| &m.name).collect::<HashSet<_>>().len(), one.made().len(), "each is made once");
        for m in one.made() {
            assert_eq!(one.get(&m.key).unwrap().name, m.name);
        }
        several += usize::from(one.made().len() > 2);
    }
    assert!(several > 50, "{several}");
}

/// A code that counts how often each function is read.
struct Counted<'p>(&'p Program, RefCell<HashMap<DefId, usize>>);

impl Code for Counted<'_> {
    fn body(&self, def: DefId) -> Option<&Body> {
        *self.1.borrow_mut().entry(def).or_default() += 1;
        Code::body(self.0, def)
    }
}

#[test]
fn an_instance_that_many_ask_for_is_made_once() {
    use std::fmt::Write;
    let mut text = "fn f<T0>(_0: T0) -> T0 {\n  return _0\n}\n".to_string();
    for i in 0..50 {
        // The type has another number in each of them.
        write!(
            text,
            "fn a{i}(_0: [u8; {}]) {{\n  live _1: [i64; 2]\n  _1 = fill 1i64\n  live _2: [i64; 2]\n  _2 = call f<[i64; 2]>(_1)\n  return\n}}\n",
            i + 1
        )
        .unwrap();
    }
    let p = parse(&text).unwrap();
    let code = Counted(&p, RefCell::default());
    let made = Instances::of(&code, &defs(&p), Bounds::default(), &name(&p)).unwrap();
    assert_eq!(made.made().iter().map(|m| &*m.name).collect::<Vec<_>>(), ["f<[i64; 2]>"]);
    // Once to see that it has type parameters, and once to fill them in.
    assert_eq!(code.1.borrow()[&p.def("f").unwrap()], 2);
}

#[test]
fn the_file_runs_and_is_as_it_is_printed() {
    let text = include_str!("../../../tests/mir/generic.mir");
    let p = parse(text).unwrap_or_else(|e| panic!("{e}"));
    let i = instances(&p);
    let run = filled_run(&p, &i, limits());
    assert_eq!(run.result, Ok(Vec::new()));
    assert_eq!(String::from_utf8(run.output).unwrap(), "5\n4\n2\n8\n");
    assert_eq!(
        i.made().iter().map(|m| &*m.name).collect::<Vec<_>>(),
        ["first<i64>", "first_of_both<i64>", "pick<i64>", "swap<i64, Pair<i64, u8>>", "swap<i64, i64>"]
    );
    // What it is printed as says what each instance of a struct is made of, and is a program itself.
    let printed = p.print();
    assert!(printed.contains("struct Pair<Pair<i64, u8>, i64> {Pair<i64, u8>, i64}\n"), "{printed}");
    let from = |t: &str| t[t.find("fn swap").unwrap()..].to_string();
    assert_eq!(from(&printed), from(text));
    assert_eq!(parse(&printed).unwrap().print(), printed);
}

#[test]
fn a_mistake_in_a_generic_text_is_found() {
    let f = "fn f<T0>(_0: T0) -> T0 {\n  return _0\n}\n";
    let main = |line: &str| wrong(&format!("struct S<T0> {{T0}}\n{f}fn main() {{\n  {line}\n  return\n}}\n"));
    assert_eq!(main("%0 = call f(1i64)"), "line 6: `f` has 1 type parameters, and is given 0");
    assert_eq!(main("%0 = call f<i64, i64>(1i64)"), "line 6: `f` has 1 type parameters, and is given 2");
    assert_eq!(main("%0 = call f<bool>(1i64)"), "line 6: i64 where bool is needed");
    assert_eq!(main("%0 = call f<T0>(1i64)"), "line 6: there is no type parameter `T0` here");
    assert_eq!(main("%0 = call f<str>(\"a\")"), "line 5: a definition is given a type that can't be stored");
    assert_eq!(main("live _0: S"), "line 6: `S` has 1 type parameters, and is given 0");
    assert_eq!(main("live _0: S<&i64>"), "line 5: a definition is given a type that can't be stored");
    assert_eq!(wrong("fn g<T0>() {\n  live _0: T1\n  return\n}\n"), "line 2: there is no type parameter `T1` here");
    assert_eq!(wrong("fn g<T0>() -> T0 {\n  live _0: T0\n  return _0\n}\n"), "line 3: _0 is read and may hold nothing");
    // A type parameter is no value, whatever it may turn out to be.
    assert_eq!(wrong("fn g<T0>(_0: &T0) {\n  %0 = load _0.*\n  discard %0\n  return\n}\n"), "line 2: T0 is no type of a value");
    assert_eq!(wrong("fn g<T0>(_0: T0) {\n  print_i64 _0\n  return\n}\n"), "line 2: T0 where i64 is needed");
    // Definitions.
    assert_eq!(wrong("struct T0 {i64}\n"), "line 1: `T0` is a type parameter");
    assert_eq!(wrong("struct S<T0> {T0}\nstruct S {i64}\n"), "line 2: `S` is defined twice");
    assert_eq!(wrong("struct S<T0> {T0}\nstruct S<T0> {i64}\n"), "line 2: `S` is defined twice");
    assert_eq!(wrong("struct S<i64> {i64}\nstruct S<i64> {i64}\n"), "line 2: `S<i64>` is defined twice");
    assert_eq!(wrong("struct S<i64> {i64}\nstruct S<i64, u8> {i64}\n"), "line 2: `S` is another kind of definition above");
    assert_eq!(wrong("fn g<i64>() {\n  return\n}\n"), "line 1: only a function with all its type parameters has a body");
    assert_eq!(wrong("struct S<> {i64}\n"), "line 1: `S` has no types between `<` and `>`, or more than 256");
    assert_eq!(wrong("fn g<u8>();\nfn main() {\n  call g<i64>()\n  return\n}\n"), "line 3: nothing says what `g<i64>` is");
    assert_eq!(
        wrong("struct S<u8> {u8}\nfn main() {\n  live _0: S<i64>\n  return\n}\n"),
        "line 3: a definition that is given types isn't known"
    );
    // A function that is only declared, for some types, isn't what it is.
    assert_eq!(
        wrong(&format!("fn f<i64>(i64) -> u64;\n{f}fn main() {{\n  %0 = call f<i64>(1i64)\n  discard %0\n  return\n}}\n")),
        "line 6: definition 0 is called as something it isn't"
    );
}

/// Changes types and what is given.
type Change<'c> = dyn Fn(&mut Vec<TypeData>, &mut Vec<Box<[Ty]>>) + 'c;

/// Changes to a body with type parameters and to one that names an instance, each of which breaks a rule.
#[test]
fn each_planted_fault_is_refused() {
    let text = "struct P<T0, T1> {T0, T1}
struct U {i64}
fn g<T0, T1>(_0: T0) -> T0 {
  return _0
}
fn f<T0, T1>(_0: T0, _1: P<T1, U>, _2: &T1) -> T0 {
  live _3: T0
  _3 = call g<T0, P<T1, U>>(_0)
  live _4: P<P<T1, U>, U>
  live _5: T1
  _5 = copy _2.*
  return _3
}
";
    let p = parse(text).unwrap();
    let body = Code::body(&p, p.def("f").unwrap()).unwrap();
    let said = |change: &dyn Fn(&mut Body)| {
        let mut b = body.clone();
        change(&mut b);
        assert_eq!(decode(&encode(&b, &put), &take), None);
        validate(&b).unwrap_err().why
    };
    let rebuilt = |change: &Change<'_>| {
        said(&|b| {
            let (mut made, mut args) = (b.types.made().to_vec(), b.types.arg_lists().to_vec());
            change(&mut made, &mut args);
            b.types = Types::from_made(made, args);
        })
    };
    let param = |made: &[TypeData], n| made.iter().position(|t| t.kind == TypeKind::Param(n)).unwrap();
    let scalar = Ty::I64;
    assert_eq!(said(&|b| b.type_params = 1), "the function has no type parameter 1");
    assert_eq!(said(&|b| b.type_params = 257), "there are more than 256 type parameters");
    assert_eq!(said(&|b| b.type_params = u32::MAX), "there are more than 256 type parameters");
    assert_eq!(
        rebuilt(&|made, _| {
            let i = param(made, 1);
            made[i].kind = TypeKind::Param(9);
        }),
        "the function has no type parameter 9"
    );
    assert_eq!(
        rebuilt(&|made, _| {
            let i = param(made, 1);
            made[i].kind = TypeKind::Param(0);
        }),
        "a type is in the table twice"
    );
    assert_eq!(rebuilt(&|_, args| args.push(args[0].clone())), "types that a definition is given are in the table twice");
    assert_eq!(rebuilt(&|_, args| args.push([scalar].into())), "what a definition is given is never used");
    assert_eq!(rebuilt(&|_, args| args.truncate(1)), "a definition is given another number of types");
    assert_eq!(rebuilt(&|_, args| args[0] = [].into()), "a definition is given no types, or too many");
    assert_eq!(rebuilt(&|_, args| args[0] = vec![scalar; 257].into()), "a definition is given no types, or too many");
    assert_eq!(rebuilt(&|_, args| args[0] = [scalar].into()), "a definition is given another number of types");
    assert_eq!(rebuilt(&|_, args| args[0][0] = Ty::STR), "a definition is given a type that can't be stored");
    assert_eq!(rebuilt(&|_, args| args[0][0] = Ty::from_number(u32::MAX)), "a definition is given a type that can't be stored");
    // Made of itself.
    assert_eq!(
        rebuilt(&|made, args| {
            let own = made.iter().position(|t| matches!(t.kind, TypeKind::Struct(of) if of.args.index() == Some(0))).unwrap();
            args[0] = [Ty::made(own); 2].into();
        }),
        "what a definition is given nests too deep or names too many types"
    );
    assert_eq!(said(&|b| b.structs.retain(|s| s.of.args.is_none())), "a struct isn't in the table");
    assert_eq!(said(&|b| b.structs.iter_mut().for_each(|s| s.of.args = Args::NONE)), "a struct is in the table twice");
    assert_eq!(
        said(&|b| {
            let Called::Fn(of) = &mut b.callees[0].of;
            of.args = Args::NONE;
        }),
        "what a definition is given is never used"
    );
    // A type parameter with marks.
    assert_eq!(
        rebuilt(&|made, _| {
            let i = param(made, 1);
            made[i].marks = crate::check::Marks::from_bits(1);
        }),
        "a type parameter has marks"
    );
}

/// A caller that was made for another form of what it calls.
#[test]
fn a_call_with_another_number_of_types_is_refused() {
    let read = |params: &str, given: &str| {
        parse(&format!("fn f<{params}>(_0: T0) {{\n  return\n}}\nfn g(_0: i64) {{\n  call f<{given}>(_0)\n  return\n}}\n")).unwrap()
    };
    let (one, two) = (read("T0", "i64"), read("T0, T1", "i64, u8"));
    let check = |caller: &Program, callee: &Program| {
        let of = callee.def("f").unwrap();
        assert_eq!(caller.def("f"), Some(of));
        validate_calls(Code::body(caller, caller.def("g").unwrap()).unwrap(), &|d| Code::body(callee, d)).map_err(|e| e.why)
    };
    assert_eq!((check(&one, &one), check(&two, &two)), (Ok(()), Ok(())));
    for (caller, callee) in [(&one, &two), (&two, &one)] {
        assert!(check(caller, callee).unwrap_err().ends_with("is called as something it isn't"));
    }
}

/// Bytes that are changed anywhere are refused, or are a valid body. Whatever that is given or gives, nothing hangs or
/// panics.
#[test]
fn damaged_generic_bytes_are_refused_or_are_valid() {
    let mut rng = Rng(11);
    let (mut taken, mut refused, mut unfit) = (0, 0, 0);
    let bounds = Bounds { instances: 200, entries: 100_000 };
    for seed in 0..100 {
        let (mut p, _) = sample::generic(seed);
        for i in 0..p.bodies.len() {
            let bytes = encode(&p.bodies[i].1, &put);
            for _ in 0..60 {
                let mut bytes = bytes.clone();
                // Most of what this is about is at the start.
                let most = if rng.chance(50) { bytes.len().min(80) } else { bytes.len() };
                let at = rng.below(most);
                match rng.below(3) {
                    0 => bytes[at] ^= 1 << rng.below(8),
                    1 => bytes[at] = bytes[rng.below(bytes.len())],
                    _ => drop(bytes.remove(at)),
                }
                let Some(body) = decode(&bytes, &take) else {
                    refused += 1;
                    continue;
                };
                taken += 1;
                assert_eq!(encode(&body, &put), bytes, "it has two forms");
                let old = std::mem::replace(&mut p.bodies[i].1, body);
                match Instances::of(&p, &defs(&p), bounds, &|d| p.names.get(d.0 as usize).cloned().unwrap_or(format!("d{}", d.0))) {
                    Ok(i) => _ = filled_run(&p, &i, Limits { steps: 100_000, memory: 1 << 20 }),
                    Err(_) => unfit += 1,
                }
                p.bodies[i].1 = old;
            }
        }
    }
    assert!(taken > 500 && refused > 5000 && unfit > 20, "{taken} taken, {refused} refused, {unfit} unfit");
}

// Limits.

#[test]
fn a_struct_that_contains_itself_through_what_it_is_given_is_refused() {
    let using = |structs: &str, ty: &str| {
        let text = format!("{structs}\nfn main() {{\n  live _0: {ty}\n  return\n}}\n");
        parse(&text).map(|p| p.bodies[0].1.structs.len()).map_err(|e| e.message)
    };
    let itself = Err("a struct contains itself through what it is given".to_string());
    assert_eq!(using("struct A<T0> {T0}\nstruct B {A<B>}", "B"), itself);
    assert_eq!(using("struct A<T0> {T0}\nstruct B {A<B>}", "A<B>"), itself);
    assert_eq!(using("struct A<T0> {[B<T0>; 2]}\nstruct B<T0> {i64, A<T0>}", "A<u8>"), itself);
    // It grows on the way.
    let grows = Err("the types that a definition is given nest too deep or name too many types".to_string());
    assert_eq!(using("struct A<T0> {i64}\nstruct B<T0> {B<A<T0>>}", "B<u8>"), grows);
    assert_eq!(using("struct A<T0> {i64}\nstruct B<T0> {A<B<A<T0>>>}", "B<u8>"), grows);
    assert_eq!(using("struct A<T0, T1> {i64}\nstruct B<T0> {A<B<A<T0, T0>>, i64>}", "B<u8>"), grows);
    // In more ways than anyone could wait for: each step puts one more around one of eight.
    let around = |i: usize| (0..8).map(|j| if i == j { format!("A<T{j}>") } else { format!("T{j}") }).collect::<Vec<_>>().join(", ");
    let ways: Vec<String> = (0..8).map(|i| format!("A<B<{}>>", around(i))).collect();
    let many = format!("struct A<T0> {{i64}}\nstruct B<T0, T1, T2, T3, T4, T5, T6, T7> {{{}}}", ways.join(", "));
    assert!(using(&many, "B<u8, u8, u8, u8, u8, u8, u8, u8>").is_err());
    // One that only names itself is no trouble.
    assert_eq!(using("struct Id<T0> {i64}\nstruct Node<T0> {T0, Id<Node<T0>>}", "Node<u8>"), Ok(2));
}

#[test]
fn what_grows_without_end_is_an_error_with_the_calls_that_lead_there() {
    let text = "struct List<T0> {i64}
fn f<T0>() {
  call f<List<T0>>() @7
  return
}
fn main() {
  call f<u8>() @5
  return
}
";
    let p = parse(text).unwrap();
    let e = Instances::of(&p, &defs(&p), Bounds::default(), &name(&p)).unwrap_err();
    assert_eq!((e.why, e.calls.len(), e.left_out), (Unfit::Given, 16, 18));
    assert_eq!((&*e.calls[0].name, e.calls[0].node), ("main", NodeId(5)));
    assert_eq!((&*e.calls[2].name, e.calls[2].node), ("f<List<u8>>", NodeId(7)));
    let said =
        "the types that a definition is given nest too deep or name too many types, called in main, then in f<u8>, then in f<List<u8>>";
    assert!(e.to_string().starts_with(said), "{e}");

    // Twice as many names at each step.
    let p = parse(&text.replace("List<T0> {", "List<T0, T1> {").replace("List<T0>>", "List<T0, T0>>")).unwrap();
    let e = Instances::of(&p, &defs(&p), Bounds::default(), &name(&p)).unwrap_err();
    assert_eq!((e.why, e.calls.len()), (Unfit::Given, 9));
}

#[test]
fn a_type_that_nests_too_deep_once_it_is_filled_in_is_an_error() {
    let deep = |n: usize, of: &str| format!("{}{of}{}", "[".repeat(n), "; 1]".repeat(n));
    let given = deep(30, "i64");
    for (n, fits) in [(100, true), (240, false)] {
        let text = format!("fn f<T0>(_0: &{}) {{\n  return\n}}\n", deep(n, "T0"))
            + &format!("fn g(_0: {given}) {{\n  call h<{given}>(_0)\n  return\n}}\nfn h<T0>(_0: T0) {{\n  return\n}}\n");
        let p = parse(&text).unwrap();
        let g = Code::body(&p, p.def("g").unwrap()).unwrap();
        let Called::Fn(of) = g.callees[0].of;
        let key = Key { def: p.def("f").unwrap(), ..Key::of(g, of).unwrap() };
        let made = fill(Code::body(&p, key.def).unwrap(), &key);
        assert_eq!(made.map(|_| ()), if fits { Ok(()) } else { Err(Unfit::Type) }, "{n}");
    }
}

#[test]
fn a_layout_that_does_not_fit_is_an_error() {
    let huge = u64::MAX / 8;
    let text = format!(
        "struct S<T0> {{[T0; {huge}], T0}}
fn f<T0>(_0: T0) {{
  live _1: [S<T0>; 9]
  return
}}
fn main() {{
  call f<i64>(1i64)
  return
}}
"
    );
    let p = parse(&text).unwrap();
    let i = instances(&p);
    let run = filled_run(&p, &i, limits());
    assert!(matches!(run.result, Err(Stop::Memory { .. } | Stop::Wrong { .. })), "{:?}", run.result);
    let made = &i.made()[0].body;
    assert!(super::super::Layouts::new(made, &Target::AARCH64_MACOS).is_none());
    // A type parameter has none.
    let body = Code::body(&p, p.def("f").unwrap()).unwrap();
    assert!(super::super::Layouts::new(body, &Target::AARCH64_MACOS).is_none());
}

/// A program with `n` instances, each called by the one before it or all by `main`.
fn many(n: usize, chain: bool) -> Program {
    use std::fmt::Write;
    // The type of a number in base 8: digits as arrays of arrays.
    let ty = |i: usize| format!("[[[[[u8; {}]; {}]; {}]; {}]; {}]", i & 7, i >> 3 & 7, i >> 6 & 7, i >> 9 & 7, i >> 12);
    let mut text = String::from("fn f<T0>() {\n  return\n}\n");
    if chain {
        for i in 0..n {
            let next = if i + 1 < n { format!("  call g{}<T0>()\n", i + 1) } else { String::new() };
            write!(text, "fn g{i}<T0>() {{\n{next}  return\n}}\n").unwrap();
        }
        text.push_str("fn main() {\n  call g0<i64>()\n  return\n}\n");
    } else {
        text.push_str("fn main() {\n");
        (0..n).for_each(|i| writeln!(text, "  call f<{}>()", ty(i)).unwrap());
        text.push_str("  return\n}\n");
    }
    parse(&text).unwrap()
}

#[test]
fn thousands_of_instances_are_made_or_are_too_many() {
    let p = many(5000, false);
    let i = instances(&p);
    assert_eq!(i.made().len(), 5000);
    let run = filled_run(&p, &i, limits());
    assert_eq!(run.result, Ok(Vec::new()));
    let less = |bounds| Instances::of(&p, &defs(&p), bounds, &name(&p)).unwrap_err();
    let all = Bounds::default();
    let e = less(Bounds { instances: 4999, ..all });
    assert_eq!((e.why, e.calls.len()), (Unfit::Instances, 1));
    assert_eq!(less(Bounds { entries: 1000, ..all }).why, Unfit::Entries);

    // Each in the one before it: no recursion, and a chain of calls that is cut in the middle.
    let p = many(3000, true);
    assert_eq!(instances(&p).made().len(), 3000);
    let e = Instances::of(&p, &defs(&p), Bounds { instances: 2999, ..all }, &name(&p)).unwrap_err();
    assert_eq!((e.why, e.calls.len() + e.left_out), (Unfit::Instances, 3000));
    assert!(e.calls.len() == 16 && e.to_string().contains("calls left out"), "{e}");
}

#[test]
fn an_instance_that_does_not_fit_is_refused() {
    let p = parse("struct S<T0> {T0}\nfn f<T0, T1>(_0: S<T1>) {\n  return\n}\nfn g(_0: S<i64>) {\n  return\n}\nfn h<T0>(_0: S<T0>) {\n  call k<S<T0>, u8>()\n  return\n}\nfn k<T0, T1>();\n").unwrap();
    let body = |n: &str| Code::body(&p, p.def(n).unwrap()).unwrap();
    let TypeKind::Struct(s) = body("g").types.kind(body("g").locals[0].ty) else { panic!() };
    let one = Key::of(body("g"), s).unwrap();
    assert_eq!(one.name(&name(&p)), "S<i64>");
    assert_eq!(fill(body("f"), &one), Err(Unfit::Count));
    assert_eq!(fill(body("g"), &one), Err(Unfit::Count));
    // One with a parameter in it is no instance yet.
    let Called::Fn(of) = body("h").callees[0].of;
    assert_eq!(Key::of(body("h"), of), Err(Unfit::Open));
    // A function without a body is one that is missing.
    let made = Instances::of(&p, &defs(&p), Bounds::default(), &name(&p)).unwrap();
    assert!(made.made().is_empty() && made.missing().is_empty(), "nothing calls it with types that are known");
    // A function never runs before its parameters are filled in.
    let run = run(&p, &Target::AARCH64_MACOS, limits(), p.def("f").unwrap(), &[]);
    assert!(matches!(run.result, Err(Stop::Wrong { .. })), "{:?}", run.result);
}
