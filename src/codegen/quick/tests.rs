//! The generated programs of src/mir/sample.rs, in the interpreter and in the emulator. tests/quick.rs has the rest.

use std::collections::HashMap;

use super::*;
use crate::artifact::Origin;
use crate::codegen::arm64::runtime::{self, Rt};
use crate::link::{DEFAULT_SPARE, Image, Options};
use crate::mir::{
    Arg, BinOp, Builder, CmpOp, Defs, Fit, Instance, Label, Limits, Overflow, Program, Proj, Run, Stop, Why, is_value, parse, run,
};
use crate::target::Target;
use crate::testgen::Rng;

#[expect(dead_code, reason = "the linker's tests use the rest")]
#[path = "../../../tests/emulator/mod.rs"]
mod emulator;

// The generator belongs to the MIR's own tests. What it takes from the module it is in, it finds here.
#[expect(clippy::duplicate_mod, reason = "it is private to the MIR's tests")]
#[path = "../../mir/sample.rs"]
mod sample;

// The one of tests/quick.rs.
#[path = "../../../tests/trouble/mod.rs"]
#[expect(dead_code, reason = "a failure is made small there")]
mod trouble;

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap()
}

use emulator::{Ended, How, Writes};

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

fn interpreted(p: &Program) -> Option<Ended> {
    let limits = Limits { steps: 5_000_000, memory: 64 << 20 };
    let Run { result, output, debugged, .. } = run(p, &Target::AARCH64_MACOS, limits, p.def("main").unwrap(), &[]);
    let mut errors = debugged.lines(|d| p.names[d.0 as usize].clone());
    match result {
        Ok(_) => Some(Ended { output, errors, how: How::Exit(0) }),
        Err(Stop::Panic { why, def, node }) => {
            errors.extend_from_slice(format!("panic: {} at node {} of {}\n", said(why), node.0, p.names[def.0 as usize]).as_bytes());
            Some(Ended { output, errors, how: How::Trap(1) })
        }
        Err(_) => None,
    }
}

/// A program, linked. It is made without the registers in `without`.
fn built(p: &Program, without: u32) -> Result<Image, Error> {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store)?;
    quick.state.without = without;
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
    for (def, body) in &p.bodies {
        quick.function(&mut store, symbols, *def, body)?;
    }
    let main = store.intern("main", Origin::Rok)?;
    runtime::add_to(&mut store, main, quick.used())?;
    let entry = store.intern(Rt::Start.name(), Origin::Rok)?;
    let ids: Vec<_> = store.ids().collect();
    let options = Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 1 };
    Ok(Image::link(&[&store], &ids, &options).unwrap().0)
}

#[test]
fn the_samples_of_the_mir_do_the_same_in_the_interpreter_and_the_emulator() {
    let mut ends = HashMap::new();
    let mut wrong = Vec::new();
    for seed in 0..3000 {
        // The generator makes vectors too, which this back end refuses. Their lanes away, the program is one like the others.
        let text = sample::program(seed).print();
        let mut text = text.replace("i32x4", "i32");
        if seed % 2 == 0 {
            // Both write a number, and here nearly all else is alike.
            text = text.replace("print_i64 ", "debug ");
        }
        let Ok(p) = parse(&text) else { continue };
        let Some(expected) = interpreted(&p) else { continue };
        let image = built(&p, 0).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{}", p.print()));
        let ended = emulator::execute(image.bytes(), Writes::ALL, |_, _| {});
        if ended != expected {
            wrong.push(format!("seed {seed}: {ended:?}, not {expected:?}\n{}", p.print()));
        }
        *ends.entry(ended.how == How::Exit(0)).or_insert(0) += 1;
    }
    let shortest = wrong.iter().min_by_key(|w| w.len());
    assert!(wrong.is_empty(), "{} are wrong, such as {}", wrong.len(), shortest.unwrap());
    assert!(ends[&true] > 1000 && ends[&false] > 200, "{ends:?}");
}

/// What is made by filling type parameters in has operations on values that the front end never makes. There is code that
/// does the same, or it is refused by name.
#[test]
fn what_was_generic_does_the_same_or_is_refused() {
    let (mut same, mut refused) = (0, 0);
    for seed in 0..1200 {
        let (generic, by_hand) = sample::generic(seed);
        for (def, body) in generic.bodies.iter().filter(|(_, b)| b.type_params > 0) {
            let alone = Program { names: generic.names.clone(), bodies: vec![(*def, body.clone())] };
            let mut store = Artifacts::new(Target::AARCH64_MACOS);
            let mut quick = Quick::new(&mut store).unwrap();
            let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&alone.names[def.0 as usize], Origin::Rok);
            let refused = Error::Unsupported("a function whose type parameters aren't filled in");
            assert_eq!(quick.function(&mut store, symbols, *def, body), Err(refused));
        }
        // Without vectors, which are refused too.
        let names = by_hand.names.iter().map(|n| n.replace(|c: char| !c.is_ascii_alphanumeric(), "_")).collect();
        let text = Program { names, bodies: by_hand.bodies }.print();
        if text.contains("i32x4") {
            continue;
        }
        let p = parse(&text).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{text}"));
        let Some(expected) = interpreted(&p) else { continue };
        match built(&p, 0) {
            Ok(image) => {
                assert_eq!(emulator::execute(image.bytes(), Writes::ALL, |_, _| {}), expected, "seed {seed}\n{text}");
                same += 1;
            }
            Err(e) => {
                assert_eq!(e, Error::Unsupported("a copy of a value from place to place"), "seed {seed}\n{text}");
                refused += 1;
            }
        }
    }
    assert!(same > 100 && refused > 0, "{same} the same, {refused} refused");
}

/// An operation's own operands can't go to the frame, so it must never hold as many registers as there are: it gets by with six.
#[test]
fn no_operation_needs_every_register() {
    let mut made = 0;
    for seed in 0..300 {
        let p = parse(&trouble::program(&mut Rng(seed), [3, 10, 40][usize::try_from(seed % 3).unwrap()])).unwrap();
        let Some(expected) = interpreted(&p) else { continue };
        let image = built(&p, 1 << 15).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{}", p.print()));
        assert_eq!(emulator::execute(image.bytes(), Writes::ALL, |_, _| {}), expected, "seed {seed}");
        made += 1;
    }
    assert!(made > 200, "{made}");
}

#[test]
fn what_it_has_no_code_for_is_refused() {
    let p = parse("fn main() {\n  live _0: i32x4\n  _0 = 1i32x4\n  return\n}\n").unwrap();
    assert_eq!(built(&p, 0).unwrap_err(), Error::Unsupported("vectors"));
}
