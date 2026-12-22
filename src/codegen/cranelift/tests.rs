//! What the artifact holds, and the generated programs of src/mir/sample.rs here and in the interpreter.
//! tests/cranelift.rs has the rest.

use std::path::PathBuf;

use super::*;
use crate::artifact::{Origin, RelocKind};
use crate::mir::{Arg, BinOp, Builder, CmpOp, Defs, Fit, Label, Limits, LocalId, Overflow, Program, Proj, Stop, Why, is_value, parse, run};

// The generator belongs to the MIR's own tests. What it takes from the module it is in, it finds here.
#[expect(clippy::duplicate_mod, reason = "it is private to the MIR's tests")]
#[path = "../../mir/sample.rs"]
mod sample;

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[path = "../../../tests/cranelift/harness.rs"]
mod harness;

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

/// Each function of a program, compiled into one store, and what the artifact couldn't hold.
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
fn calls_are_relocations_by_symbol_and_data_is_given_beside_the_artifact() {
    let (store, made) = compiled(HELLO_FIB);
    let [(_, fib), (_, main)] = &made[..] else { panic!("{made:?}") };
    let (fib_code, main_code) = (store.get(fib.id).unwrap(), store.get(main.id).unwrap());
    let names = |a: &crate::artifact::Artifact<'_>| a.calls().map(|s| store.name(s).to_string()).collect::<Vec<_>>();
    assert_eq!(names(&fib_code), ["fib", "fib"]);
    assert!(fib_code.calls_itself() && fib.data.is_empty());
    assert_eq!(names(&main_code), ["rok.rt.print", "fib", "rok.rt.print_i64"]);
    assert!(main_code.relocs.iter().all(|r| r.kind == RelocKind::Call && r.addend == 0));
    // The string, by its distance: what `Artifact` has no relocation for yet.
    let [DataRef { offset, target, addend: -4 }] = main.data[..] else { panic!("{:?}", main.data) };
    assert!(offset < u32::try_from(main_code.bytes.len()).unwrap());
    let text = store.iter().find(|a| a.symbol == target).unwrap();
    assert_eq!((text.kind, text.bytes), (ArtifactKind::ReadOnlyData, &b"Hello"[..]));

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
    let names: Vec<_> = made[0].1.data.iter().map(|d| store.iter().find(|a| a.symbol == d.target).unwrap().bytes).collect();
    assert!(names.contains(&&b"\x04\0\0\0main"[..]), "{names:?}");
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

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn the_samples_of_the_mir_do_the_same_here_and_in_the_interpreter() {
    // Three batches side by side, each one executable. 600 programs take about 5 s of a processor in a debug build, so
    // the test stays well under nextest's 30 s beside the others in CI.
    let found: Vec<_> = std::thread::scope(|s| {
        let batches: Vec<_> = (0..3u64)
            .map(|batch| {
                s.spawn(move || {
                    let mut programs = Vec::new();
                    for seed in batch * 200..(batch + 1) * 200 {
                        // The generator makes vectors too, which this back end refuses. Their lanes away, the program is
                        // one like the others.
                        let text = sample::program(seed).print();
                        programs.extend(parse(&text.replace("i32x4", "i32")).ok());
                    }
                    harness::differences(&format!("samples{batch}"), &programs)
                })
            })
            .collect();
        batches.into_iter().map(|b| b.join().unwrap()).collect()
    });
    let wrong: Vec<_> = found.iter().flat_map(|f| &f.wrong).collect();
    let (returned, stopped) = found.iter().fold((0, 0), |(r, s), f| (r + f.returned, s + f.stopped));
    let shortest = wrong.iter().min_by_key(|w| w.len());
    assert!(wrong.is_empty(), "{} are wrong, such as {}", wrong.len(), shortest.unwrap());
    // Both kinds of end are common: a stop in a release build is a division, an index or a conversion.
    assert!(returned > 300 && stopped > 80, "{returned} returned and {stopped} stopped");
}
