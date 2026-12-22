//! Tests of the whole of MIR: the text, the rules and the interpreter on the same programs.
#![expect(clippy::many_single_char_names, clippy::too_many_lines, reason = "tables of small cases")]

use std::collections::HashSet;
use std::fmt::Debug;
use std::mem::{Discriminant, discriminant};

use super::*;
use crate::target::Target;
use crate::testgen::Rng;

const SEEDS: u64 = 400;

fn main_of(p: &Program, limits: Limits) -> Run {
    run(p, &Target::AARCH64_MACOS, limits, p.def("main").unwrap(), &[])
}

fn small() -> Limits {
    Limits { steps: 200_000, memory: 1 << 20 }
}

fn output(text: &str) -> String {
    let p = parse(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let run = main_of(&p, Limits::default());
    assert_eq!(run.result, Ok(Vec::new()));
    String::from_utf8(run.output).unwrap()
}

/// The error of a text, as its line and message.
fn wrong(text: &str) -> String {
    parse(text).map(|p| p.print()).unwrap_err().to_string()
}

// The text form.

macro_rules! file {
    ($name:literal) => {
        include_str!(concat!("../../tests/mir/", $name, ".mir"))
    };
}

const FILES: &[(&str, &str)] = &[
    (file!("hello"), "Hello, world!\n"),
    (file!("fib"), "6765\n"),
    (file!("sieve"), "1229\n"),
    (file!("structs"), "13\n3\n7\n1\n"),
    (file!("exits"), "8\n-1\n"),
];

/// A text without its comments.
fn code(text: &str) -> String {
    text.split_inclusive('\n').filter(|l| !l.starts_with("//")).collect()
}

#[test]
fn the_files_run_and_are_as_they_are_printed() {
    for (text, want) in FILES {
        assert_eq!(output(text), *want);
        assert_eq!(parse(text).unwrap().print(), code(text));
    }
}

#[test]
fn what_is_printed_reads_back_as_the_same_mir() {
    let mut seen: HashSet<Discriminant<Op>> = HashSet::new();
    for seed in 0..SEEDS {
        let p = sample::program(seed);
        let text = p.print();
        let back = parse(&text).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{text}"));
        for (new, old) in back.bodies.iter().zip(&p.bodies) {
            assert_eq!(new, old, "seed {seed}\n{text}");
        }
        assert_eq!(back, p);
        seen.extend(p.bodies.iter().flat_map(|b| &b.1.insts).map(|i| discriminant(&i.op)));
    }
    assert_eq!(seen.len(), 31, "the samples have every operation");
}

/// `debug` keeps the place, beside the output, of each value it shows, also in a program that stops later.
#[test]
fn debug_is_read_written_and_run() {
    let text = "fn f(_0: str) {\n  debug _0 @3\n  return\n}\nfn main() {\n  debug 18446744073709551615u64 @1\n  call f(\"a\\nb\")\n  \
                print \"out\"\n  debug -1i64\n  debug false @2\n  %0 = checked_neg -9223372036854775808i64\n  discard %0\n  return\n}\n";
    let p = parse(text).unwrap();
    assert_eq!(parse(&p.print()).unwrap().print(), p.print());
    let ran = main_of(&p, Limits::default());
    assert_eq!((ran.result.is_err(), ran.output.as_slice()), (true, &b"out\n"[..]));
    let want = "debug at node 1 of main: 18446744073709551615\ndebug at node 3 of f: a\nb\n\
                debug at node 0 of main: -1\ndebug at node 2 of main: false\n";
    assert_eq!(String::from_utf8(ran.debugged.lines(|d| &p.names[d.0 as usize])).unwrap(), want);
}

#[test]
fn a_mistake_in_a_text_is_found_on_its_line() {
    let body = |lines: &str| wrong(&format!("fn main() {{\n{lines}\n}}\n"));
    assert_eq!(body("  return\n  return"), "line 3: this is never reached");
    assert_eq!(body("  print_i64 %0\n  return"), "line 2: %0 isn't made before this");
    assert_eq!(body("  print_i64 7\n  return"), "line 2: `7` is no operand; a number is written with its type, as `7i64`");
    assert_eq!(body("  %0 = not 300u8\n  return"), "line 2: 300 doesn't fit");
    assert_eq!(body("  live _0: i64\n  print_i64 _0\n  return"), "line 3: _0 is read and may hold nothing");
    assert_eq!(body("  print true\n  return"), "line 2: bool where str is needed");
    assert_eq!(body("  debug 1u8\n  return"), "line 2: u8 where i64 is needed");
    assert_eq!(body("  break '0"), "line 2: no loop around this is named '0");
    assert_eq!(body("  } else {\n  return"), "line 2: expected `fn` or `struct`, found `else`");
    assert_eq!(body("  print \"a\n  return"), "line 2: a string doesn't end");
    assert_eq!(wrong("struct A {[B; 2]}\nstruct B {A}\n"), "line 2: `A` contains itself");
    assert_eq!(wrong("fn f();\nfn f();\n"), "line 2: `f` is defined twice");
    assert_eq!(wrong("fn f(i64) {\n"), "line 1: a function doesn't end");
}

#[test]
fn any_damage_to_a_text_is_an_error_or_valid_mir() {
    let mut rng = Rng(1);
    for (text, _) in FILES {
        for _ in 0..60 {
            let mut chars: Vec<char> = text.chars().collect();
            let at = rng.below(chars.len());
            let to = (at + rng.below(6)).min(chars.len());
            let new: Vec<char> =
                rng.pick(&["", "}", "{", "%0", "_9999999999", "_1", "'0", "\"", "é", "[", " 1i64x999 ", "exits 9"]).chars().collect();
            chars.splice(at..to, new);
            let text: String = chars.into_iter().collect();
            if let Ok(p) = parse(&text)
                && p.def("main").is_some()
            {
                main_of(&p, small());
            }
        }
    }
}

// The rules.

/// Changes to a body, each of which breaks a rule whatever the body is.
fn broken(b: &Body) -> Vec<(String, Body)> {
    fn add(all: &mut Vec<(String, Body)>, b: &Body, what: &dyn Debug, change: impl FnOnce(&mut Body)) {
        let mut b = b.clone();
        change(&mut b);
        all.push((format!("{what:?}"), b));
    }
    let mut all = Vec::new();
    let nowhere = u32::MAX;
    for (i, inst) in b.insts.iter().enumerate() {
        let id = InstId(index(i));
        let mut put = |op: Op| add(&mut all, b, &(id, inst.op, "as", op), |b| b.insts[i].op = op);
        let bad =
            [Use::Value(id), Use::Value(InstId(id.0 + 1)), Use::Copy(LocalId(1 << 20)), Use::Const(ConstId(1 << 20))].map(Operand::new);
        let next = |p: PlaceId| [PlaceId(p.0 + 1), PlaceId(nowhere)];
        for bad in bad {
            match inst.op {
                Op::Set { to, .. } => put(Op::Set { to, value: bad }),
                Op::Store { to, .. } => put(Op::Store { to, value: bad }),
                Op::Fill { to, .. } => put(Op::Fill { to, value: bad }),
                Op::Coerce { ty, .. } => put(Op::Coerce { ty, value: bad }),
                Op::Len { .. } => put(Op::Len { of: bad }),
                Op::Bounds { index, len } => {
                    put(Op::Bounds { index: bad, len });
                    put(Op::Bounds { index, len: bad });
                }
                Op::Binary { op, overflow, ty, left, right } => {
                    put(Op::Binary { op, overflow, ty, left: bad, right });
                    put(Op::Binary { op, overflow, ty, left, right: bad });
                }
                Op::Compare { op, ty, left, right } => {
                    put(Op::Compare { op, ty, left: bad, right });
                    put(Op::Compare { op, ty, left, right: bad });
                }
                Op::Neg { overflow, ty, .. } => put(Op::Neg { overflow, ty, of: bad }),
                Op::Not { ty, .. } => put(Op::Not { ty, of: bad }),
                Op::Convert { fit, ty, .. } => put(Op::Convert { fit, ty, of: bad }),
                Op::Discard { .. } => put(Op::Discard { value: bad }),
                Op::If { other, end, .. } => put(Op::If { cond: bad, other, end }),
                Op::BreakUnless { of, .. } => put(Op::BreakUnless { cond: bad, of }),
                Op::Return { .. } => put(Op::Return { value: Some(bad) }),
                Op::Exit { exit, .. } => put(Op::Exit { exit, value: Some(bad) }),
                _ => {}
            }
        }
        for ty in [Ty::UNIT, Ty::ERROR, Ty::NEVER, Ty::from_number(nowhere)] {
            match inst.op {
                Op::Load { from, .. } => put(Op::Load { ty, from }),
                Op::Ref { place, .. } => put(Op::Ref { ty, place }),
                Op::Coerce { value, .. } => put(Op::Coerce { ty, value }),
                Op::Binary { op, overflow, left, right, .. } => put(Op::Binary { op, overflow, ty, left, right }),
                Op::Compare { op, left, right, .. } => put(Op::Compare { op, ty, left, right }),
                Op::Neg { overflow, of, .. } => put(Op::Neg { overflow, ty, of }),
                Op::Not { of, .. } => put(Op::Not { ty, of }),
                Op::Convert { fit, of, .. } => put(Op::Convert { fit, ty, of }),
                Op::CallBuiltin { which, ty: old, args } if ty != old => put(Op::CallBuiltin { which, ty, args }),
                _ => {}
            }
        }
        for to in [0, id.0, id.0 + 1, nowhere].map(InstId) {
            match inst.op {
                Op::If { cond, other, end } => {
                    if to != other {
                        put(Op::If { cond, other: to, end });
                    }
                    if to != end {
                        put(Op::If { cond, other, end: to });
                    }
                }
                Op::Loop { end } if to != end => put(Op::Loop { end: to }),
                Op::OnExit { exit, end, to: l } if to != end => put(Op::OnExit { exit, end: to, to: l }),
                Op::Else { of } if to != of => put(Op::Else { of: to }),
                Op::End { of } if to != of => put(Op::End { of: to }),
                Op::Break { of } if !matches!(b.op(to), Some(Op::Loop { .. })) && to != of => put(Op::Break { of: to }),
                Op::Continue { of } if !matches!(b.op(to), Some(Op::Loop { .. })) && to != of => put(Op::Continue { of: to }),
                _ => {}
            }
        }
        match inst.op {
            Op::Live(l) => put(Op::Live(LocalId(l.0 + 1))),
            Op::Dead(l) => {
                put(Op::Dead(LocalId(l.0 + 1)));
                put(Op::Live(l));
            }
            Op::Load { ty, from } => {
                for from in next(from) {
                    put(Op::Load { ty, from });
                }
            }
            Op::Store { to, value } => {
                for to in next(to) {
                    put(Op::Store { to, value });
                }
            }
            Op::Ref { ty, place } => {
                for place in next(place) {
                    put(Op::Ref { ty, place });
                }
            }
            Op::Copy { to, from } => {
                put(Op::Copy { to: from, from: to });
                for from in next(from) {
                    put(Op::Copy { to, from });
                }
            }
            Op::Make { to, parts } => {
                put(Op::Make { to: LocalId(nowhere), parts });
                put(Op::Make { to, parts: ArgsId(parts.0 + 1) });
            }
            Op::Call { callee, args } => {
                put(Op::Call { callee: CalleeId(nowhere), args });
                put(Op::Call { callee, args: ArgsId(args.0 + 1) });
                put(Op::CallInto { callee, args, to: LocalId(0) });
            }
            Op::CallInto { callee, args, to } => {
                // What was generic may give a value, which a region that is left needn't use.
                if !is_value(&b.types, b.callees[callee.index()].ret) {
                    put(Op::Call { callee, args });
                }
                put(Op::CallInto { callee, args: ArgsId(nowhere), to });
            }
            Op::OnExit { exit, end, to } => {
                put(Op::OnExit { exit: exit + 1, end, to });
                put(Op::OnExit { exit, end, to: to.map_or(Some(LocalId(0)), |_| None) });
            }
            Op::Exit { value, .. } => {
                put(Op::Exit { exit: 0, value });
                put(Op::Exit { exit: u16::try_from(b.exits.len).unwrap() + 1, value });
            }
            // Where a region ends, something would have to be between.
            Op::Break { .. } | Op::Continue { .. } | Op::Return { .. } => put(Op::Else { of: id }),
            _ => {}
        }
        let once = matches!(inst.op, Op::Live(_) | Op::Dead(_) | Op::Else { .. } | Op::End { .. } | Op::Return { .. } | Op::Exit { .. });
        if once {
            add(&mut all, b, &(id, "twice"), |b| b.insts.insert(i, *inst));
        }
    }
    for i in 0..b.locals.len() {
        add(&mut all, b, &(i, "addressed"), |b| b.locals[i].addressed ^= true);
        add(&mut all, b, &(i, "crosses a call"), |b| b.locals[i].crosses_call ^= true);
        add(&mut all, b, &(i, "no type"), |b| b.locals[i].ty = Ty::UNIT);
        if i >= b.params as usize {
            add(&mut all, b, &(i, "node"), |b| b.locals[i].node.0 += 1);
        }
    }
    for i in 0..b.places.len() {
        add(&mut all, b, &(i, "of no local"), |b| b.places[i].local = LocalId(nowhere));
        add(&mut all, b, &(i, "steps later"), |b| b.places[i].steps.start += 1);
        add(&mut all, b, &(i, "steps too many"), |b| b.places[i].steps.len = nowhere);
    }
    for i in 0..b.steps.len() {
        add(&mut all, b, &(i, "no such field"), |b| b.steps[i] = Step::Field(nowhere));
        if b.steps[i] == Step::Deref {
            add(&mut all, b, &(i, "no reference"), |b| b.steps[i] = Step::Index(Operand::new(Use::Copy(LocalId(0)))));
        }
    }
    for i in 0..b.args.len() {
        add(&mut all, b, &(i, "an argument from nowhere"), |b| b.args[i] = Operand::new(Use::Copy(LocalId(1 << 20))));
    }
    for i in 0..b.consts.len() {
        add(&mut all, b, &(i, "a constant of no type"), |b| b.consts[i].ty = Ty::UNIT);
        if b.consts[i].ty == Ty::BOOL {
            add(&mut all, b, &(i, "neither true nor false"), |b| b.consts[i].bits = 2);
        }
        if b.consts[i].ty == Ty::STR {
            add(&mut all, b, &(i, "no string"), |b| b.consts[i].bits = b.strings.len() as u64);
        }
    }
    for i in 0..b.callees.len() {
        add(&mut all, b, &(i, "exits more"), |b| b.callees[i].exits.len += 1);
        add(&mut all, b, &(i, "params more"), |b| b.callees[i].params.len += 1);
    }
    for i in 0..b.structs.len() {
        add(&mut all, b, &(i, "another struct"), |b| b.structs[i].of.def = DefId(nowhere));
        add(&mut all, b, &(i, "a struct given types"), |b| b.structs[i].of.args = Args::from_number(nowhere));
        add(&mut all, b, &(i, "fields more"), |b| b.structs[i].fields.len += 1);
    }
    add(&mut all, b, &"no operations", |b| b.insts.clear());
    add(&mut all, b, &"no last operation", |b| b.insts.truncate(b.insts.len() - 1));
    add(&mut all, b, &"too many parameters", |b| b.params = nowhere);
    add(&mut all, b, &"a type nobody uses", |b| _ = b.types.add_kind(TypeKind::Array { elem: Ty::BOOL, len: 12345 }));
    add(&mut all, b, &"a string nobody uses", |b| b.strings.push("".into()));
    add(&mut all, b, &"a constant nobody uses", |b| b.consts.push(Const { ty: Ty::BOOL, bits: 0 }));
    add(&mut all, b, &"an argument nobody uses", |b| b.args.push(Operand::new(Use::Copy(LocalId(0)))));
    add(&mut all, b, &"a step nobody uses", |b| b.steps.push(Step::Deref));
    add(&mut all, b, &"a local that never begins", |b| {
        b.locals.push(Local { ty: Ty::I64, node: NodeId(0), addressed: false, crosses_call: false });
    });
    all
}

#[test]
fn what_the_builder_makes_is_valid_and_any_one_change_to_it_is_refused() {
    let mut tried = 0;
    let files = FILES.iter().map(|(text, _)| parse(text).unwrap());
    let generic = (0..60).map(sample::generic).flat_map(|(p, by_hand)| [p, by_hand]);
    for p in (0..60).map(sample::program).chain(files).chain(generic) {
        for (_, body) in &p.bodies {
            assert_eq!(validate(body), Ok(()));
            assert_eq!(validate_calls(body, &|d| Code::body(&p, d)), Ok(()));
            for (what, b) in broken(body) {
                tried += 1;
                assert!(validate(&b).is_err(), "{what} is taken in\n{}", p.print());
            }
        }
    }
    assert!(tried > 10_000, "{tried}");
}

#[test]
fn a_rule_is_kept_or_named() {
    let body = |lines: &str| wrong(&format!("struct S {{i64}}\nfn n() exits 1;\nfn main() {{\n  {}\n}}\n", lines.replace("; ", "\n")));
    // Values.
    assert_eq!(body("%0 = not true; discard %0; discard %0; return"), "line 6: the value of operation 0 is used twice");
    assert_eq!(body("%0 = not true; if true {; discard %0; }; return"), "line 6: the value of operation 0 is used in another region");
    assert_eq!(body("if true {; %0 = not true; }; return"), "line 6: a value is never used");
    // Storage.
    assert_eq!(body("live _0: i64; live _1: i64; dead _0; return"), "line 6: _0 isn't the last local begun in this region");
    assert_eq!(body("if true {; live _0: i64; }; return"), "line 6: a local is live at the end of its region");
    assert_eq!(body("live _0: i64; _0 = 1i64; dead _0; print_i64 _0; return"), "line 7: _0 is used outside its storage");
    // What a local holds.
    assert_eq!(body("live _0: i64; if true {; _0 = 1i64; }; print_i64 _0; return"), "line 8: _0 is read and may hold nothing");
    assert_eq!(body("live _0: S; _0.0 = 1i64; return"), "line 5: _0 is read and may hold nothing");
    assert_eq!(body("live _0: S; _0 = make(1i64); live _1: S; _1 = move _0; _1 = _0; return"), "line 8: _0 is read and may hold nothing");
    // Exits.
    assert_eq!(body("call n(); return"), "line 5: exit 1 of 1 isn't handled after the call");
    assert_eq!(body("call n(); on_exit 1 {; }; return"), "line 6: the end of what handles an exit is reached");
    assert_eq!(body("on_exit 1 {; return; }; return"), "line 4: no call is before this");
    assert_eq!(body("exit 1"), "line 4: the function has no exit 1");
    let exits = |lines: &str| wrong(&format!("fn n() exits (_, i64);\nfn main() exits (_, i64) {{\n{}\n}}\n", lines.replace("; ", "\n")));
    assert_eq!(exits("exit 2"), "line 3: exit 2 without the value it carries");
    assert_eq!(exits("exit 1, 5i64"), "line 3: exit 1 carries nothing");
    assert_eq!(exits("exit 2, true"), "line 3: bool where i64 is needed");
    assert_eq!(exits("call n(); on_exit 1, _0: i64 {; return; }"), "line 4: exit 1 carries nothing");
    assert_eq!(exits("call n(); on_exit 1 {; return; }; on_exit 2 {; return; }; return"), "line 7: what exit 2 carries goes nowhere");
    assert_eq!(exits("call n(); on_exit 1 {; return; }; on_exit 2, _0: bool {; return; }; return"), "line 7: i64 where bool is needed");
    let after = "call n(); on_exit 1 {; return; }; on_exit 2, _0: i64 {; return; }; print_i64 _0; return";
    assert_eq!(exits(after), "line 10: _0 is used outside its storage");
    // Places.
    let array = |i: &str| body(&format!("live _0: [i64;4]; _0 = fill 1i64; %0 = load _0[{i}]; print_i64 %0; return"));
    assert_eq!(array("4u64"), "line 6: element 4 of an array of 4");
    assert_eq!(array("18446744073709551615u64"), "line 6: element 18446744073709551615 of an array of 4");
    assert_eq!(body("print \"a\""), "line 3: the function's end is reached");
    assert_eq!(wrong("fn f(_0: &i64) {\n  _0.* = 1i64\n  return\n}\n"), "line 2: a place behind a `&` is written to");
    assert_eq!(wrong("fn f(_0: &i64) {\n  %0 = ref mut _0.*\n  discard %0\n  return\n}\n"), "line 2: a `&mut` into what is behind a `&`");
}

/// What one function says of another is checked where it is called.
#[test]
fn a_function_is_called_as_what_it_is() {
    let p = parse("fn f(_0: i64) exits (_, i64) {\n  exit 2, _0\n}\nfn main() {\n  return\n}\n").unwrap();
    for (says, ok) in [("fn f(i64) exits (_, i64);", true), ("fn f(i64) exits 2;", false), ("fn f(i64) exits (_, u64);", false)] {
        let named = if says.contains("(_") { format!(", _0: {}", if says.contains("u64") { "u64" } else { "i64" }) } else { String::new() };
        let text = format!(
            "{says}\nfn main() {{\n  print \"\"\n  call f(1i64)\n  on_exit 1 {{\n return\n }}\n  on_exit 2{named} {{\n return\n }}\n  return\n}}\n"
        );
        let caller = parse(&text).unwrap();
        let found = validate_calls(&caller.bodies[0].1, &|d| Code::body(&p, d));
        let want = Invalid { at: Some(InstId(1)), why: "definition 0 is called as something it isn't".into() };
        assert_eq!(found, if ok { Ok(()) } else { Err(want) }, "{says}");
    }
}

/// Structs of one field each, and the types these are of.
struct Chain(Vec<Ty>, Types);
impl Defs for Chain {
    fn types(&self, _: DefId) -> Option<&Types> {
        Some(&self.1)
    }
    fn part(&self, def: DefId, i: usize) -> Option<Ty> {
        self.0.get(def.0 as usize).copied().filter(|_| i == 0)
    }
    fn ret(&self, _: DefId) -> Ty {
        Ty::UNIT
    }
}

/// Neither depth nor size makes a table or the validator take more than its share.
#[test]
fn what_is_deep_or_long_is_no_trouble() {
    const N: u32 = 10_000;
    // Structs in each other, the outermost first, on a stack smaller than a worker's.
    let mut types = Types::default();
    let outer = types.add_kind(TypeKind::Struct(DefId(0).into()));
    let mut fields: Vec<Ty> = (1..N).map(|i| types.add_kind(TypeKind::Struct(DefId(i).into()))).collect();
    fields.push(Ty::I64);
    let defs = Chain(fields, types.clone());
    let made = move || {
        let mut b = Builder::new();
        let ty = b.ty(&types, outer, &defs);
        b.param(ty, NodeId(0));
        b.finish()
    };
    let body = std::thread::Builder::new().stack_size(256 << 10).spawn(made).unwrap().join().unwrap();
    assert_eq!((body.structs.len(), body.structs[0].of.def, body.fields(Ty::made(0))), (N as usize, DefId(N - 1), Some(&[Ty::I64][..])));

    // An `else if` for every number, each with a local, is as deep as it is long.
    let mut b = Builder::new();
    let x = b.param(Ty::I64, NodeId(0));
    for i in 0..50_000 {
        let l = b.local(Ty::I64);
        b.set(l, Arg::i64(i));
        let is = b.compare(CmpOp::Eq, Arg::Copy(x), Arg::Copy(l));
        b.dead(l);
        b.begin_if(is);
        b.print_i64(Arg::Copy(x));
        b.begin_else();
    }
    (0..50_000).for_each(|_| b.end());
    assert_eq!(validate(&b.finish()), Ok(()));

    // As many loops in each other as locals around them would take the square of that.
    let mut b = Builder::new();
    let nested = |b: &mut Builder, n: u32| {
        (0..n).for_each(|_| _ = b.param(Ty::I64, NodeId(0)));
        (0..n).for_each(|_| _ = b.begin_loop());
        (0..n).for_each(|_| b.end());
        b.take()
    };
    assert_eq!(validate(&nested(&mut b, 1000)), Ok(()));
    let too_deep = validate(&nested(&mut b, 40_000)).unwrap_err();
    assert!(too_deep.is_limit());
    let why = too_deep.why;
    assert_eq!(why, "too many locals are live in regions nested too deep");
}

/// A program that a debug build can't check is no mistake of whoever lowered it.
#[test]
#[cfg(debug_assertions)]
fn a_body_too_large_to_check_is_an_error() {
    let mut b = Builder::new();
    for i in 0..40_000 {
        let l = b.local(Ty::I64);
        b.set(l, Arg::i64(i));
    }
    let loops: Vec<_> = (0..1000).map(|_| b.begin_loop()).collect();
    loops.iter().rev().for_each(|&l| {
        b.break_(l);
        b.end();
    });
    assert!(b.try_finish().unwrap_err().is_limit());
    // The builder is empty again.
    assert_eq!(b.try_finish().unwrap().insts.len(), 1);
}

/// What a local holds is followed through loops, exactly: a turn may take it away if the next puts something back
/// before it is read.
#[test]
fn a_loop_may_take_what_it_gives_back() {
    let turn = |lines: &str| {
        let lines = lines.replace("; ", "\n");
        parse(&format!(
            "struct S {{i64}}\nfn f(_0: S, _1: bool) {{\nlive _2: S\n_2 = _0\nlive _3: S\nloop '0 {{\n{lines}\n}}\nreturn\n}}\n"
        ))
        .map(|_| ())
        .map_err(|e| e.message)
    };
    assert_eq!(turn("_3 = move _2; _2 = _0; break '0 unless _1"), Ok(()));
    assert_eq!(turn("_2 = _0; _3 = move _2; break '0 unless _1"), Ok(()), "put back before it is read");
    assert_eq!(turn("if _1 {; _3 = move _2; break '0; }"), Ok(()), "there is no next turn");
    let lost = |x: &str| Err(format!("{x} is read in a turn of a loop after another may have left it with nothing"));
    assert_eq!(turn("_3 = move _2; break '0 unless _1"), lost("_2"));
    assert_eq!(turn("if _1 {; _3 = move _2; continue '0; }; break '0"), lost("_2"));
    // From an inner loop to the start of the outer one.
    assert_eq!(turn("break '0 unless _1; loop '1 {; _3 = move _2; continue '0; }"), lost("_2"));
    assert_eq!(turn("loop '1 {; _3 = move _2; break '0; }"), Ok(()));
    assert_eq!(turn("loop '1 {; _3 = _2; _3 = move _2; break '1; }; _2 = _0; break '0 unless _1"), Ok(()));
    assert_eq!(turn("loop '1 {; _3 = _2; break '1; }; _3 = move _2; break '0 unless _1"), lost("_2"));
    // After the loop, what a turn before the last took is gone, though the last one didn't take it.
    let after = |lines: &str| {
        let lines = lines.replace("; ", "\n");
        parse(&format!("struct S {{i64}}\nfn f(_0: S, _1: bool) {{\nlive _2: S\nlive _3: S\n_2 = _0\n{lines}\n_3 = _2\nreturn\n}}\n"))
            .map(|_| ())
            .map_err(|e| e.message)
    };
    let nothing = Err("_2 is read and may hold nothing".to_string());
    assert_eq!(after("loop '0 {; break '0 unless _1; _2 = _0; _3 = move _2; }"), nothing);
    assert_eq!(after("loop '0 {; break '0 unless _1; _3 = move _2; _2 = _0; }"), Ok(()));
    assert_eq!(after("loop '0 {; loop '1 {; break '0 unless _1; _2 = _0; _3 = move _2; }; }"), nothing);
}

#[test]
fn code_that_is_never_reached_is_not_made() {
    let mut b = Builder::new();
    let l = b.begin_loop();
    b.break_(l);
    b.begin_if(Arg::bool(true));
    let x = b.local(Ty::I64);
    let v = b.load(x, &[]);
    let text = b.text("dead");
    b.print(text);
    b.begin_else();
    b.print_i64(v);
    b.end();
    b.dead(x);
    assert!(!b.reachable());
    b.end();
    assert!(b.reachable());
    let body = b.finish();
    assert_eq!(body.insts.len(), 4, "{body:?}");
    assert!(body.locals.is_empty() && body.strings.is_empty());
}

// The interpreter.

#[test]
fn every_sample_ends_and_does_the_same_each_time() {
    let mut ends = [0; 2];
    for seed in 0..SEEDS {
        let p = sample::program(seed);
        let run = main_of(&p, Limits { steps: 5_000_000, memory: 64 << 20 });
        match run.result {
            Ok(_) => ends[0] += 1,
            Err(Stop::Panic { .. }) => ends[1] += 1,
            other => panic!("seed {seed}: {other:?}\n{}", p.print()),
        }
        assert_eq!(main_of(&p, Limits { steps: 5_000_000, memory: 64 << 20 }), run);
        // Given less, it stops where that ends, having done the same up to there.
        let half = main_of(&p, Limits { steps: run.steps / 2, memory: 64 << 20 });
        assert!(run.steps < 2 || matches!(half.result, Err(Stop::Steps { .. })));
        assert!(run.output.starts_with(&half.output));
    }
    assert!(ends[0] > 100 && ends[1] > 20, "returned and stopped: {ends:?}");
}

/// Bytes that are changed anywhere are refused, or are a valid body that has no other form. Whatever that does, it
/// doesn't bring the compiler down.
#[test]
fn damaged_bytes_are_refused_or_are_valid() {
    let put = |def: DefId, out: &mut Vec<u8>| out.push(u8::try_from(def.0).unwrap());
    let take = |from: &mut &[u8]| {
        let (&b, rest) = from.split_first()?;
        *from = rest;
        Some(DefId(b.into()))
    };
    let mut rng = Rng(9);
    let (mut taken, mut refused) = (0, 0);
    for seed in 0..100 {
        let mut p = sample::program(seed);
        for i in 0..p.bodies.len() {
            let bytes = encode(&p.bodies[i].1, &put);
            assert_eq!(decode(&bytes, &take).as_ref(), Some(&p.bodies[i].1));
            for _ in 0..60 {
                let mut bytes = bytes.clone();
                for _ in 0..=rng.below(2) {
                    let at = rng.below(bytes.len());
                    match rng.below(4) {
                        0 => bytes[at] ^= 1 << rng.below(8),
                        1 => bytes[at] = rng.next().to_le_bytes()[0],
                        2 => drop(bytes.remove(at)),
                        _ => drop(bytes.splice(at..at, [255, 255, 255, 255, 15])),
                    }
                }
                let Some(body) = decode(&bytes, &take) else {
                    refused += 1;
                    continue;
                };
                taken += 1;
                assert_eq!(encode(&body, &put), bytes, "it has two forms");
                let old = std::mem::replace(&mut p.bodies[i].1, body);
                p.print();
                main_of(&p, small());
                p.bodies[i].1 = old;
            }
        }
    }
    assert!(taken > 500 && refused > 5000, "{taken} taken, {refused} refused");
}

/// Arithmetic as a tree, worked out by Rust's own operators and by the interpreter.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    reason = "one macro for every type of number, and bits of one as another"
)]
mod arithmetic {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(super) enum Num {
        I64(i64),
        U64(u64),
        I32(i32),
        U8(u8),
    }

    enum Tree {
        Leaf(Num),
        Binary(BinOp, Overflow, Box<Tree>, Box<Tree>),
        Neg(Overflow, Box<Tree>),
        Not(Box<Tree>),
        Convert(Fit, usize, Box<Tree>),
    }

    fn tree(rng: &mut Rng, kind: usize, depth: usize) -> Tree {
        let next = |rng: &mut Rng, kind| Box::new(tree(rng, kind, depth + 1));
        let overflow = Overflow::ALL[usize::from(rng.chance(60))];
        match rng.below(10) {
            0..=5 if depth < 5 => {
                let op = BinOp::ALL[rng.below(BinOp::ALL.len())];
                let (l, r) = (next(rng, kind), next(rng, kind));
                Tree::Binary(op, overflow, l, r)
            }
            6 if depth < 5 => Tree::Neg(overflow, next(rng, kind)),
            7 if depth < 5 => Tree::Not(next(rng, kind)),
            8 if depth < 5 => {
                let from = (kind + 1 + rng.below(3)) % 4;
                Tree::Convert(Fit::ALL[rng.below(3)], kind, next(rng, from))
            }
            _ => {
                let x = [rng.next(), rng.next() | 1 << 63, rng.below(9) as u64, u64::MAX, 1 << 63, 1 << 31][rng.below(6)];
                Tree::Leaf(match kind {
                    0 => Num::I64(x as i64),
                    1 => Num::U64(x),
                    2 => Num::I32(x as i32),
                    _ => Num::U8(x as u8),
                })
            }
        }
    }

    fn eval(t: &Tree) -> Result<Num, Why> {
        macro_rules! by_kind {
            ($x:expr, $v:ident => $e:expr) => {
                match $x {
                    Num::I64($v) => Num::I64($e),
                    Num::U64($v) => Num::U64($e),
                    Num::I32($v) => Num::I32($e),
                    Num::U8($v) => Num::U8($e),
                }
            };
        }
        macro_rules! binary {
            ($op:expr, $stops:expr, $l:expr, $r:expr; $($kind:ident)*) => {
                match ($l, $r) {
                    $((Num::$kind(a), Num::$kind(b)) => {
                        let by = u32::try_from(b).ok().filter(|&b| b < a.count_zeros() + a.count_ones());
                        let (value, why) = match $op {
                            BinOp::Add => (if $stops { a.checked_add(b) } else { Some(a.wrapping_add(b)) }, Why::Overflow),
                            BinOp::Sub => (if $stops { a.checked_sub(b) } else { Some(a.wrapping_sub(b)) }, Why::Overflow),
                            BinOp::Mul => (if $stops { a.checked_mul(b) } else { Some(a.wrapping_mul(b)) }, Why::Overflow),
                            BinOp::Div | BinOp::Rem if b == 0 => (None, Why::DivideByZero),
                            BinOp::Div => (if $stops { a.checked_div(b) } else { Some(a.wrapping_div(b)) }, Why::DivideOverflow),
                            BinOp::Rem => (if $stops { a.checked_rem(b) } else { Some(a.wrapping_rem(b)) }, Why::DivideOverflow),
                            // Every type here has a power of two of bits, so the low bits of the amount are its remainder.
                            BinOp::Shl => (if $stops { by.map(|n| a << n) } else { Some(a.wrapping_shl(b as u32)) }, Why::Shift),
                            BinOp::Shr => (if $stops { by.map(|n| a >> n) } else { Some(a.wrapping_shr(b as u32)) }, Why::Shift),
                            BinOp::And => (Some(a & b), Why::Overflow),
                            BinOp::Or => (Some(a | b), Why::Overflow),
                            BinOp::Xor => (Some(a ^ b), Why::Overflow),
                        };
                        value.map(Num::$kind).ok_or(why)
                    })*
                    _ => unreachable!("a tree has one type on both sides"),
                }
            };
        }
        Ok(match t {
            Tree::Leaf(n) => *n,
            Tree::Binary(op, overflow, l, r) => {
                let (l, r) = (eval(l)?, eval(r)?);
                return binary!(*op, *overflow == Overflow::Stops, l, r; I64 U64 I32 U8);
            }
            Tree::Neg(Overflow::Stops, of) => by_kind!(eval(of)?, x => x.checked_neg().ok_or(Why::Overflow)?),
            Tree::Neg(Overflow::Wraps, of) => by_kind!(eval(of)?, x => x.wrapping_neg()),
            Tree::Not(of) => by_kind!(eval(of)?, x => !x),
            Tree::Convert(fit, kind, of) => {
                let x = match eval(of)? {
                    Num::I64(x) => i128::from(x),
                    Num::U64(x) => i128::from(x),
                    Num::I32(x) => i128::from(x),
                    Num::U8(x) => i128::from(x),
                };
                macro_rules! convert {
                    ($t:ty) => {
                        match fit {
                            Fit::Stops => <$t>::try_from(x).map_err(|_| Why::Conversion)?,
                            Fit::Wraps => x as $t,
                            Fit::Clamps => x.clamp(<$t>::MIN.into(), <$t>::MAX.into()) as $t,
                        }
                    };
                }
                match kind {
                    0 => Num::I64(convert!(i64)),
                    1 => Num::U64(convert!(u64)),
                    2 => Num::I32(convert!(i32)),
                    _ => Num::U8(convert!(u8)),
                }
            }
        })
    }

    fn types(b: &mut Builder, kind: usize) -> Ty {
        let scalar = |kind, bits| TypeKind::Scalar(crate::check::Scalar { kind, bits, lanes: 1 });
        match kind {
            0 => Ty::I64,
            1 => Ty::U64,
            2 => b.kind(scalar(ScalarKind::Signed, 32)),
            _ => b.kind(scalar(ScalarKind::Unsigned, 8)),
        }
    }

    fn build(b: &mut Builder, t: &Tree) -> Arg {
        match t {
            Tree::Leaf(n) => {
                let (kind, bits) = match *n {
                    Num::I64(x) => (0, x as u64),
                    Num::U64(x) => (1, x),
                    Num::I32(x) => (2, x as u64),
                    Num::U8(x) => (3, x.into()),
                };
                Arg::Bits(types(b, kind), bits)
            }
            Tree::Binary(op, overflow, l, r) => {
                let (l, r) = (build(b, l), build(b, r));
                b.binary(*op, *overflow, l, r)
            }
            Tree::Neg(overflow, of) => {
                let of = build(b, of);
                b.neg(*overflow, of)
            }
            Tree::Not(of) => {
                let of = build(b, of);
                b.not(of)
            }
            Tree::Convert(fit, kind, of) => {
                let of = build(b, of);
                let ty = types(b, *kind);
                b.convert(*fit, of, ty)
            }
        }
    }

    #[test]
    fn the_interpreter_agrees_with_rust_on_generated_arithmetic() {
        let mut rng = Rng(5);
        let mut b = Builder::new();
        let mut stopped = HashSet::new();
        let mut returned = 0;
        for i in 0..20_000 {
            let kind = rng.below(4);
            let t = tree(&mut rng, kind, 0);
            let ty = types(&mut b, kind);
            b.returns(ty);
            let v = build(&mut b, &t);
            b.ret(Some(v));
            let p = Program { names: vec!["f".into()], bodies: vec![(DefId(0), b.finish())] };
            let found = run(&p, &Target::AARCH64_MACOS, Limits::default(), DefId(0), &[]).result;
            match eval(&t) {
                Ok(n) => {
                    let want = match n {
                        Num::I64(x) => x.to_le_bytes().to_vec(),
                        Num::U64(x) => x.to_le_bytes().to_vec(),
                        Num::I32(x) => x.to_le_bytes().to_vec(),
                        Num::U8(x) => vec![x],
                    };
                    returned += 1;
                    assert_eq!(found, Ok(want), "{i}\n{}", p.print());
                }
                Err(want) => {
                    assert!(matches!(found, Err(Stop::Panic { why, .. }) if why == want), "{i}: {found:?}, not {want:?}\n{}", p.print());
                    stopped.insert(want.message());
                }
            }
        }
        assert!(returned > 5000 && stopped.len() == 5, "{returned} {stopped:?}");
    }
}

/// Every way a program stops itself, at the node of the operation that did.
#[test]
fn a_stop_says_why_and_where() {
    let stop = |lines: &str| {
        let text = format!("fn f(_0: i64) {{\n{}\nreturn\n}}\nfn main() {{\ncall f(-1i64) @3\nreturn\n}}\n", lines.replace("; ", "\n"));
        let p = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        match main_of(&p, small()).result {
            Err(Stop::Panic { why, def, node }) => (why, def.0, node.0),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(stop("%0 = checked_add _0, -9223372036854775808i64 @7; discard %0"), (Why::Overflow, 0, 7));
    assert_eq!(stop("%0 = wrapping_div _0, 0i64 @8; discard %0"), (Why::DivideByZero, 0, 8));
    assert_eq!(stop("%0 = checked_div -9223372036854775808i64, _0 @8; discard %0"), (Why::DivideOverflow, 0, 8));
    assert_eq!(stop("%0 = checked_rem -9223372036854775808i64, _0 @8; discard %0"), (Why::DivideOverflow, 0, 8));
    assert_eq!(stop("%0 = checked_shl 1i64, 64u64 @9; discard %0"), (Why::Shift, 0, 9));
    assert_eq!(stop("%0 = checked_shr 1i64, _0 @9; discard %0"), (Why::Shift, 0, 9));
    assert_eq!(stop("%0 = checked_convert _0 to u64 @10; discard %0"), (Why::Conversion, 0, 10));
    assert_eq!(stop("%0 = bounds _0, 5u64 @11; discard %0"), (Why::Bounds { index: u64::MAX, len: 5 }, 0, 11));
    assert_eq!(stop("%0 = alloc_array _0 to &mut [i64] @12; discard %0"), (Why::ArrayLength, 0, 12));
    assert_eq!(stop("%0 = alloc_array 4611686018427387904i64 to &mut [i64] @12; discard %0"), (Why::ArrayLength, 0, 12));
}

/// The smallest number of a signed type with `bits`, divided by -1 with `op` in the form `how`, given as arguments or,
/// with `constant`, the -1 written in the operation. `main` prints the result as an `i64`.
fn least_by_minus_one(bits: u16, how: Overflow, op: BinOp, constant: bool) -> String {
    let least = -(1i128 << (bits - 1));
    let right = if constant { format!("-1i{bits}") } else { "_1".to_owned() };
    let (how, op) = (how.name(), op.name());
    let (widen, result) = if bits < 64 { ("%1 = wrapping_convert %0 to i64\n", "%1") } else { ("", "%0") };
    format!(
        "fn f(_0: i{bits}, _1: i{bits}) -> i64 {{\n%0 = {how}_{op} _0, {right} @5\n{widen}return {result}\n}}\n\
         fn main() {{\n%0 = call f({least}i{bits}, -1i{bits}) @3\nprint_i64 %0\nreturn\n}}\n"
    )
}

/// It has no answer, so it stops in the checked form with a reason of its own, for every signed width, and wraps in the
/// wrapping form. An addition that doesn't fit still says `Overflow`.
#[test]
fn the_smallest_number_divided_by_minus_one_stops_with_its_own_reason() {
    for bits in [8, 16, 32, 64] {
        for (op, constant) in [BinOp::Div, BinOp::Rem].into_iter().flat_map(|op| [(op, false), (op, true)]) {
            let text = least_by_minus_one(bits, Overflow::Stops, op, constant);
            let p = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
            let stop = Stop::Panic { why: Why::DivideOverflow, def: p.def("f").unwrap(), node: NodeId(5) };
            assert_eq!(main_of(&p, small()).result, Err(stop), "{text}");
            let wrapped = if op == BinOp::Div { -(1i128 << (bits - 1)) } else { 0 };
            assert_eq!(output(&least_by_minus_one(bits, Overflow::Wraps, op, constant)), format!("{wrapped}\n"), "{text}");
        }
    }
    let add = "fn main() {\n%0 = checked_add 9223372036854775807i64, 1i64 @4\ndiscard %0\nreturn\n}\n";
    let p = parse(add).unwrap();
    assert!(matches!(main_of(&p, small()).result, Err(Stop::Panic { why: Why::Overflow, .. })));
    assert_eq!(Why::DivideOverflow.message(), "the smallest number of its type is divided by -1");
}

/// A release build wraps on overflow, but `div` and `rem` stay checked: what they stop at has no answer. A back end that
/// made them wrapping would break this.
#[test]
fn a_release_build_keeps_div_and_rem_checked() {
    for &op in BinOp::ALL {
        let stays = matches!(op, BinOp::Div | BinOp::Rem);
        assert_eq!(op.in_release(Overflow::Stops), if stays { Overflow::Stops } else { Overflow::Wraps }, "{}", op.name());
        assert_eq!(op.in_release(Overflow::Wraps), Overflow::Wraps, "{}", op.name());
    }
    // What a release build makes of the operation still stops, for every signed width.
    for op in [BinOp::Div, BinOp::Rem] {
        for bits in [8, 16, 32, 64] {
            let p = parse(&least_by_minus_one(bits, op.in_release(Overflow::Stops), op, false)).unwrap();
            assert!(matches!(main_of(&p, small()).result, Err(Stop::Panic { why: Why::DivideOverflow, .. })), "{bits}");
        }
    }
}

#[test]
fn a_program_that_never_ends_is_stopped() {
    let run_of = |text: &str| main_of(&parse(text).unwrap(), small()).result;
    let at = |stop, node| (stop, NodeId(node));
    let place = |r| match r {
        Err(Stop::Steps { node, .. }) => at("steps", node.0),
        Err(Stop::Memory { node, .. }) => at("memory", node.0),
        other => panic!("{other:?}"),
    };
    assert_eq!(place(run_of("fn main() {\nloop '0 { @4\n} @4\n}\n")), at("steps", 4));
    // A stack as deep as memory, and no deeper than that of the compiler's thread.
    assert_eq!(place(run_of("fn main() {\ncall main() @5\nreturn\n}\n")), at("memory", 5));
    assert_eq!(place(run_of("fn main() {\nloop '0 {\n%0 = alloc_array 1000i64 to &mut [i64] @6\ndiscard %0\n}\n}\n")), at("memory", 6));
    assert_eq!(place(run_of("fn main() {\nloop '0 {\nprint \"0123456789012345678901234567890123456789\" @7\n}\n}\n")), at("memory", 7));
    // Work on many bytes is many steps.
    let fill = "fn main() {\nlive _0: [u8; 1000000]\nloop '0 {\n_0 = fill 1u8 @8\n}\n}\n"
        .replace("live _0: [u8; 1000000]", "live _0: [i64; 100000]")
        .replace("1u8", "1i64");
    assert_eq!(place(run_of(&fill)), at("steps", 8));
}

/// A turn of a loop that is left early ends its locals: their memory is given back.
#[test]
fn a_loop_that_goes_on_early_keeps_no_memory() {
    let text = "fn main() {
  live _0: i64
  _0 = 0i64
  loop '0 {
    %0 = lt _0, 1000i64
    break '0 unless %0
    %1 = checked_add _0, 1i64
    _0 = %1
    live _1: [i64; 1000]
    _1 = fill 1i64
    %2 = lt _0, 999i64
    if %2 {
      continue '0
    }
    dead _1
  }
  print_i64 _0
  return
}
";
    let run = main_of(&parse(text).unwrap(), Limits { steps: 10_000_000, memory: 20_000 });
    assert_eq!((run.result, run.output), (Ok(Vec::new()), b"1000\n".to_vec()));
}

#[test]
fn values_have_the_bytes_of_the_target() {
    let text = "struct Mixed {u8, i32, bool, u8}
fn make(_0: u8, _1: Mixed) -> [Mixed; 2] {
  live _2: Mixed
  _2 = make(_0, -2i32, true, 9u8)
  live _3: [Mixed; 2]
  _3 = make(_2, _1)
  return _3
}
fn lanes(_0: i32x4) -> i32x4 {
  %0 = wrapping_mul _0, 3i32x4
  %1 = checked_add %0, _0
  return %1
}
fn reference(_0: i64) -> &i64 {
  %0 = ref _0
  return %0
}
";
    let p = parse(text).unwrap();
    let call = |name: &str, args: &[&[u8]]| run(&p, &Target::AARCH64_MACOS, Limits::default(), p.def(name).unwrap(), args).result;
    let given = [1, 0, 0, 0, 4, 0, 0, 0, 0, 8, 0, 0];
    let made = [7, 0, 0, 0, 254, 255, 255, 255, 1, 9, 0, 0];
    assert_eq!(call("make", &[&[7], &given]), Ok([made, given].concat()), "what is between the fields is zero");
    let bytes = |x: [i32; 4]| x.map(i32::to_le_bytes).concat();
    assert_eq!(call("lanes", &[&bytes([1, -2, 300, 0])]), Ok(bytes([4, -8, 1200, 0])));
    let wide = call("lanes", &[&bytes([0, 0, 0, 1 << 29])]);
    assert!(matches!(wide, Err(Stop::Panic { why: Why::Overflow, .. })), "{wide:?}");
    assert!(matches!(call("reference", &[&[0; 8]]), Err(Stop::Wrong { .. })));
    assert!(matches!(call("make", &[&[7]]), Err(Stop::Wrong { .. })));
    // An argument is as a program would have made it.
    let dirty = [1, 9, 9, 9, 4, 0, 0, 0, 0, 8, 9, 9];
    assert_eq!(call("make", &[&[7], &dirty]), Ok([made, given].concat()));
    let neither = [1, 0, 0, 0, 4, 0, 0, 0, 2, 8, 0, 0];
    assert!(matches!(call("make", &[&[7], &neither]), Err(Stop::Wrong { .. })));
}

/// An exit carries what is no value too, through a function between, and out of the first function.
#[test]
fn an_exit_carries_a_value() {
    let text = "struct E {i64, bool}
fn fails(_0: i64) -> i64 exits (E) {
  %0 = lt _0, 0i64
  if %0 {
    live _1: E
    _1 = make(_0, true)
    exit 1, _1
  }
  return _0
}
fn between(_0: i64) -> i64 exits (E) {
  %0 = call fails(_0)
  on_exit 1, _1: E {
    _1.1 = false
    exit 1, _1
  }
  return %0
}
fn main() {
  live _0: i64
  _0 = 3i64
  loop '0 {
    _0 = _0
    %0 = call between(_0)
    on_exit 1, _1: E {
      %1 = load _1.0
      print_i64 %1
      break '0
    }
    print_i64 %0
    %2 = checked_sub _0, 2i64
    _0 = %2
  }
  return
}
";
    assert_eq!(output(text), "3\n1\n-1\n");
    let p = parse(text).unwrap();
    let left = run(&p, &Target::AARCH64_MACOS, small(), p.def("between").unwrap(), &[&(-7i64).to_le_bytes()]);
    assert_eq!((left.result, left.carried), (Err(Stop::Exit(1)), [(-7i64).to_le_bytes(), [0; 8]].concat()));
}

/// The rules for what operands and places are read in which order, where it can be seen.
#[test]
fn what_is_written_is_what_was_read_before() {
    // A swap in one operation, and a call that writes over its own argument.
    let text = "struct P {i64, i64}
fn turned(_0: P) -> P {
  %0 = load _0.1
  %1 = load _0.0
  _0 = make(%0, %1)
  return _0
}
fn main() {
  live _0: P
  _0 = make(1i64, 2i64)
  _0 = call turned(_0)
  %0 = load _0.0
  print_i64 %0
  live _1: [P; 2]
  _1 = fill _0
  _0 = make(5i64, 6i64)
  _1[1u64] = _0
  _0 = copy _1[0u64]
  %1 = load _0.0
  print_i64 %1
  %2 = load _1[1u64].1
  print_i64 %2
  return
}
";
    assert_eq!(output(text), "2\n2\n6\n");
}

#[test]
fn a_body_is_small() {
    assert_eq!((size_of::<Op>(), size_of::<Inst>(), size_of::<Step>(), size_of::<Operand>()), (16, 20, 8, 4));
}

/// The calls that haven't returned come with a stop, those in the middle of a long list left out.
#[test]
fn a_stop_says_which_calls_led_to_it() {
    let text = |call: &str| {
        format!(
            "fn main() {{\ncall a(0i64) @1\nreturn\n}}\nfn a(_0: i64) {{\n%0 = checked_add _0, 1i64\ncall {call}(%0) @2\nreturn\n}}\nfn b(_0: i64) {{\n%0 = lt _0, 1000i64\nif %0 {{\ncall a(_0) @3\n}}\n%1 = checked_div 1i64, 0i64 @4\nreturn\n}}\nfn c(i64);\n"
        )
    };
    let calls = |r: &Run| r.calls.iter().map(|c| (c.def.0, c.node.0, c.times)).collect::<Vec<_>>();
    // Two that call each other: 1 + 999 * 2 + 1 calls.
    let r = main_of(&parse(&text("b")).unwrap(), Limits::default());
    assert_eq!(r.result, Err(Stop::Panic { why: Why::DivideByZero, def: DefId(2), node: NodeId(4) }));
    assert_eq!((r.calls.len(), r.calls_left_out), (MAX_CALLS, 2000 - 16));
    assert_eq!(calls(&r)[..3], [(0, 1, 1), (1, 2, 1), (2, 3, 1)]);
    assert_eq!(calls(&r)[14..], [(2, 3, 1), (1, 2, 1)]);
    // One that calls itself is one entry.
    let r = main_of(&parse(&text("a")).unwrap(), Limits { steps: 3000, ..Limits::default() });
    assert!(matches!(r.result, Err(Stop::Steps { .. })));
    assert!(calls(&r).len() == 2 && r.calls[1].times > 100 && r.calls_left_out == 0, "{:?}", r.calls);
    // One of those left out can stand for many calls: `a` goes 5 deep each time before it goes on with `b`.
    let nested = "fn main() {\ncall a(99i64) @1\nreturn\n}\nfn a(_0: i64) {\n%0 = checked_rem _0, 5i64\n%1 = eq %0, 0i64\n\
                  if %1 {\ncall b(_0) @2\nreturn\n}\n%2 = checked_sub _0, 1i64\ncall a(%2) @3\nreturn\n}\n\
                  fn b(_0: i64) {\n%0 = checked_div 1i64, _0 @4\n%1 = checked_sub _0, 1i64\ncall a(%1) @5\nreturn\n}\n";
    let r = main_of(&parse(nested).unwrap(), Limits::default());
    assert_eq!(r.result, Err(Stop::Panic { why: Why::DivideByZero, def: DefId(2), node: NodeId(4) }));
    // `main`, and 20 times 4 calls of `a` in `a`, one of `b`, and one of `a` in `b` but for the last.
    let all = 1 + 20 * 5 + 19;
    assert_eq!(calls(&r)[..4], [(0, 1, 1), (1, 3, 4), (1, 2, 1), (2, 5, 1)]);
    assert_eq!(r.calls.iter().map(|c| c.times).sum::<u64>() + r.calls_left_out, all);
    assert!(r.calls_left_out > 60, "{}", r.calls_left_out);
    // A call of what has no body is in the list.
    let r = main_of(&parse(&text("c")).unwrap(), Limits::default());
    assert_eq!((r.result.clone(), calls(&r)), (Err(Stop::NoBody(DefId(3))), vec![(0, 1, 1), (1, 2, 1)]));
    assert_eq!(calls(&main_of(&parse("fn main() {\nreturn\n}\n").unwrap(), Limits::default())), []);
}
