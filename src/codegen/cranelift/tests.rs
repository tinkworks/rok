//! What the artifact holds, and the generated programs of src/mir/sample.rs here and in the interpreter.
//! tests/cranelift.rs has the rest.

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use std::path::PathBuf;

use super::*;
use crate::artifact::{Origin, RelocKind};
use crate::mir::parse;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use crate::mir::{
    Arg, BinOp, Builder, CmpOp, Defs, Fit, Instance, Label, Limits, LocalId, Overflow, Program, Proj, Stop, Why, is_value, run,
};

// The generator belongs to the MIR's own tests. What it takes from the module it is in, it finds here.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[expect(clippy::duplicate_mod, reason = "it is private to the MIR's tests")]
#[path = "../../mir/sample.rs"]
mod sample;

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[path = "../../../tests/cranelift/harness.rs"]
mod harness;

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap()
}

/// `CARGO_TARGET_TMPDIR`, which cargo gives only to integration tests: `tmp` in the target folder. That is the one above
/// the profile's, which holds this test in its `deps`, or in `build` where the build folder is laid out by package.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn tmp() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let within = exe.ancestors().find(|p| p.ends_with("deps") || p.ends_with("build")).expect("a test runs from a profile's folder");
    within.parent().and_then(|profile| profile.parent()).unwrap().join("tmp")
}

/// Each function of a program, compiled into one store.
fn compiled(text: &str) -> (Artifacts, Vec<(String, Made)>) {
    let p = parse(text).unwrap();
    let mut store = Artifacts::new(X86_64_LINUX);
    let mut back = Cranelift::new(&store).unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
    let made =
        p.bodies.iter().map(|(def, body)| (p.names[def.0 as usize].clone(), back.function(&mut store, symbols, *def, body).unwrap()));
    let made = made.collect();
    (store, made)
}

const HELLO_FIB: &str = "fn fib(_0: i64) -> i64 {
  %0 = lt _0, 2i64 @1
  if %0 {
    return _0 @2
  }
  %1 = checked_sub _0, 1i64 @3
  %2 = call fib(%1) @4
  %3 = checked_sub _0, 2i64 @5
  %4 = call fib(%3) @6
  %5 = checked_add %2, %4 @7
  return %5 @8
}

fn main() {
  print \"Hello\" @9
  %0 = call fib(20i64) @10
  print_i64 %0 @11
  return
}
";

#[test]
fn calls_and_data_are_relocations_by_symbol() {
    let (store, made) = compiled(HELLO_FIB);
    let [(_, fib), (_, main)] = &made[..] else { panic!("{made:?}") };
    let (fib_code, main_code) = (store.get(fib.id).unwrap(), store.get(main.id).unwrap());
    let names = |a: &crate::artifact::Artifact<'_>| a.calls().map(|s| store.name(s).to_string()).collect::<Vec<_>>();
    assert_eq!(names(&fib_code), ["fib", "fib"]);
    assert!(fib_code.calls_itself() && fib.constants.is_empty());
    assert!(fib_code.relocs.iter().all(|r| r.kind == RelocKind::Call && r.addend == 0));
    assert_eq!(names(&main_code), ["rok.rt.print", "fib", "rok.rt.print_i64"]);
    // The string, by its distance from the field, which ends `lea`: `[rip + disp32]`.
    let data: Vec<_> = main_code.relocs.iter().filter(|r| r.kind != RelocKind::Call).collect();
    let [&Reloc { offset, kind: RelocKind::PcRel32, target, addend: -4 }] = data[..] else { panic!("{data:?}") };
    let lea = &main_code.bytes[offset as usize - 2..offset as usize];
    assert!(lea[0] == 0x8d && lea[1] & 0xc7 == 0x05, "lea r, [rip + disp32]: {:x?}", main_code.bytes);
    let text = store.iter().find(|a| a.symbol == target).unwrap();
    assert_eq!((text.kind, text.bytes), (ArtifactKind::ReadOnlyData, &b"Hello"[..]));
    assert_eq!(main.constants.iter().map(|&id| store.get(id).unwrap().symbol).collect::<Vec<_>>(), [target]);

    // `push rbp; mov rbp, rsp` first: the record is the return address and the caller's rbp.
    for a in [fib_code, main_code] {
        assert_eq!(a.bytes[..4], [0x55, 0x48, 0x89, 0xe5], "{:x?}", a.bytes);
        let prologue = a.prologue.unwrap();
        assert_eq!(prologue.frame_at, 4);
        assert!(prologue.end >= prologue.frame_at && a.frame_size >= 16 && a.frame_size % 16 == 0, "{a:?}");
    }
    // Each place in the code says which node of the definition it comes from, in order.
    let nodes: Vec<u32> = fib_code.source_map.iter().map(|m| m.source).collect();
    // The comparison of node 1 is part of the branch of node 2.
    assert!(nodes.contains(&2) && nodes.contains(&4) && nodes.contains(&7), "{nodes:?}");
    assert!(fib_code.source_map.iter().all(|m| m.of == fib_code.symbol));
}

#[test]
fn a_failed_check_names_the_definition_and_calls_the_runtime() {
    let (store, made) = compiled("fn main() {\n  %0 = checked_div 7i64, 0i64 @5\n  print_i64 %0\n  return\n}\n");
    let main = store.get(made[0].1.id).unwrap();
    let calls: Vec<_> = main.calls().map(|s| store.name(s)).collect();
    assert!(calls.contains(&"rok.rt.panic.divide"), "{calls:?}");
    // Its name, as `quick` writes it: the length in four bytes, then the text.
    let data = main.relocs.iter().filter(|r| r.kind == RelocKind::PcRel32);
    let names: Vec<_> = data.map(|r| store.iter().find(|a| a.symbol == r.target).unwrap().bytes).collect();
    assert!(names.contains(&&b"\x04\0\0\0main"[..]), "{names:?}");
    assert_eq!(made[0].1.constants.len(), 1);
}

#[test]
fn what_it_has_no_code_for_is_refused() {
    let p = parse("fn main() {\n  live _0: i32x4\n  _0 = 1i32x4\n  return\n}\n").unwrap();
    let mut store = Artifacts::new(X86_64_LINUX);
    let mut back = Cranelift::new(&store).unwrap();
    let symbols = &mut |store: &mut Artifacts, _: DefId| store.intern("main", Origin::Rok);
    assert_eq!(back.function(&mut store, symbols, p.bodies[0].0, &p.bodies[0].1), Err(Error::Unsupported("vectors")));
    assert!(store.is_empty());
    let other = Artifacts::new(crate::target::Target::AARCH64_MACOS);
    assert_eq!(Cranelift::new(&other).unwrap_err(), Error::Unsupported("this target"));
}

/// What is made by filling type parameters in has operations on values that the front end never makes, and calls name what
/// is given. None of it has code yet, and none gets wrong code.
#[test]
fn what_is_or_was_generic_is_refused() {
    let refused = |text: &str| {
        let p = parse(text).unwrap();
        let mut store = Artifacts::new(X86_64_LINUX);
        let mut back = Cranelift::new(&store).unwrap();
        let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
        match back.function(&mut store, symbols, p.bodies[0].0, &p.bodies[0].1) {
            Err(Error::Unsupported(what)) => what,
            other => panic!("{other:?}\n{text}"),
        }
    };
    assert_eq!(refused("fn f<T0>() {\n  return\n}\n"), "a function whose type parameters aren't filled in");
    assert_eq!(refused("fn g<T0>();\nfn f() {\n  call g<i64>()\n  return\n}\n"), "calls of a function that is given types");
    let into = "fn g() -> i64;\nfn f() {\n  live _0: i64\n  _0 = call g()\n  return\n}\n";
    assert_eq!(refused(into), "a call whose value goes to a local by itself");
    let copy = "fn f(_0: [i64; 2]) {\n  live _1: i64\n  _1 = copy _0.[0u64]\n  return\n}\n".replace("_0.[", "_0[");
    assert_eq!(refused(&copy), "a copy of a value from place to place");
}

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn no_generated_function_with_type_parameters_gets_code() {
    let mut refused = 0;
    for seed in 0..200 {
        let (p, _) = sample::generic(seed);
        let mut store = Artifacts::new(X86_64_LINUX);
        let mut back = Cranelift::new(&store).unwrap();
        for (def, body) in p.bodies.iter().filter(|(_, b)| b.type_params > 0) {
            let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
            let made = back.function(&mut store, symbols, *def, body);
            assert_eq!(made, Err(Error::Unsupported("a function whose type parameters aren't filled in")), "seed {seed}");
            refused += 1;
        }
        assert!(store.is_empty());
    }
    assert!(refused >= 200, "{refused}");
}

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn the_samples_of_the_mir_do_the_same_here_and_in_the_interpreter() {
    // Two executables, one after the other: on threads of its own, the test would take processors from the others that
    // run beside it in CI. 300 programs take about 4 s in a debug build here, and four times that in CI.
    let found: Vec<_> = (0..2u64)
        .map(|batch| {
            let mut programs = Vec::new();
            for seed in batch * 150..(batch + 1) * 150 {
                // The generator makes vectors too, which this back end refuses. Their lanes away, the program is one
                // like the others.
                let text = sample::program(seed).print();
                programs.extend(parse(&text.replace("i32x4", "i32")).ok());
            }
            harness::differences(&format!("samples{batch}"), &programs)
        })
        .collect();
    let wrong: Vec<_> = found.iter().flat_map(|f| &f.wrong).collect();
    let (returned, stopped) = found.iter().fold((0, 0), |(r, s), f| (r + f.returned, s + f.stopped));
    let shortest = wrong.iter().min_by_key(|w| w.len());
    assert!(wrong.is_empty(), "{} are wrong, such as {}", wrong.len(), shortest.unwrap());
    // Both kinds of end are common: a stop in a release build is a division, an index or a conversion.
    assert!(returned > 170 && stopped > 45, "{returned} returned and {stopped} stopped");
}

/// The code of the first function of a program, or why it has none.
fn first(text: &str) -> Result<Vec<u8>, Error> {
    let p = parse(text).unwrap();
    let mut store = Artifacts::new(X86_64_LINUX);
    let mut back = Cranelift::new(&store).unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
    let made = back.function(&mut store, symbols, p.bodies[0].0, &p.bodies[0].1)?;
    Ok(store.get(made.id).unwrap().bytes.to_vec())
}

#[test]
fn a_release_build_refuses_debug() {
    let made = first("fn main() {\n  debug 1i64\n  return\n}\n");
    assert_eq!(made, Err(Error::Debug));
    assert!(made.unwrap_err().to_string().contains("`debug`"));
}

#[test]
fn a_refused_function_leaves_nothing_to_the_next() {
    let refused = parse("fn main() {\n  debug 1i64\n  return\n}\n").unwrap();
    let fine = parse("fn main() {\n  return\n}\n").unwrap();
    let mut store = Artifacts::new(X86_64_LINUX);
    let mut back = Cranelift::new(&store).unwrap();
    for (p, ok) in [(&refused, false), (&fine, true), (&refused, false), (&refused, false), (&fine, true)] {
        let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
        assert_eq!(back.function(&mut store, symbols, p.bodies[0].0, &p.bodies[0].1).is_ok(), ok);
    }
}

/// `main` with a local of `ty`, filled with `value`.
fn with_local(ty: &str, value: &str) -> String {
    format!("fn main() {{\n  live _0: {ty}\n  _0 = fill {value}\n  return\n}}\n")
}

#[test]
fn a_frame_larger_than_a_page_touches_each_page() {
    // `mov dword ptr [rsp], 0`, which each probe is, unrolled or in a loop.
    const PROBE: [u8; 7] = [0xc7, 0x04, 0x24, 0, 0, 0, 0];
    let probed = |bytes: u32| first(&with_local(&format!("[u8; {bytes}]"), "1u8")).unwrap().windows(7).any(|w| w == PROBE);
    assert!(probed(3 * 4096) && probed(1 << 20));
    assert!(!probed(1024));
}

#[test]
fn a_frame_too_large_is_said_to_be() {
    // Over Cranelift's 1 GiB, over what a slot holds, and one that fits.
    assert_eq!(first(&with_local("[u8; 2147483648]", "1u8")), Err(Error::FrameTooLarge));
    assert_eq!(first(&with_local("[u8; 5000000000]", "1u8")), Err(Error::FrameTooLarge));
    assert!(first(&with_local("[u8; 100000]", "1u8")).is_ok());
    assert_eq!(Error::FrameTooLarge.to_string(), "a function's frame is too large: its locals need more than 1 GiB of stack");
}

#[test]
fn a_field_further_than_an_offset_reaches_is_too_large() {
    let copy = |field: &str| {
        let text = format!("struct T {{[u8; {field}], [i64; 4]}}\nfn f(_0: &mut T, _1: &T) {{\n  _0.*.1 = copy _1.*.1\n  return\n}}\n");
        first(&text)
    };
    assert_eq!(copy("2147483640"), Err(Error::TooLarge));
    assert!(copy("2147483000").is_ok());
}
