//! The `quick` back end (docs/codegen.md) against the MIR's interpreter: the same programs in the interpreter, in the
//! emulator on any host, and on a Mac on the processor too. They print the same, and stop at the same place for the same reason.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[expect(dead_code, reason = "tests/codegen.rs uses the rest")]
mod crashes;
#[expect(dead_code, reason = "the linker's tests use the rest")]
mod emulator;
#[expect(dead_code, reason = "written for the linker's tests, which use the rest")]
mod program;
mod trouble;

use crashes::Crashes;
use emulator::{Ended, How, Writes};
use program::Rng;
use rok::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin};
use rok::codegen::arm64::reg::{X19, X20};
use rok::codegen::arm64::runtime::{self, Rt};
use rok::codegen::quick::{Error, Home, Quick};
use rok::link::{DEFAULT_SPARE, Image, Options};
use rok::mir::{Code as _, Limits, Program, Stop, Why, parse, run};
use rok::query::{Db, DefId};
use rok::target::Target;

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

/// How the interpreter ends it, if the program itself does.
fn interpreted(p: &Program) -> Result<Ended, Stop> {
    let limits = Limits { steps: 1_000_000, memory: 64 << 20 };
    let ran = run(p, &Target::AARCH64_MACOS, limits, p.def("main").unwrap(), &[]);
    let mut errors = ran.debugged.lines(|d| p.names[d.0 as usize].clone());
    match ran.result {
        Ok(_) => Ok(Ended { output: ran.output, errors, how: How::Exit(0) }),
        Err(Stop::Panic { why, def, node }) => {
            errors.extend_from_slice(format!("panic: {} at node {} of {}\n", said(why), node.0, p.names[def.0 as usize]).as_bytes());
            Ok(Ended { output: ran.output, errors, how: How::Trap(1) })
        }
        Err(e) => Err(e),
    }
}

/// The program's functions in a store.
fn compiled(p: &Program) -> Result<(Artifacts, Quick), Error> {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store)?;
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
    for (def, body) in &p.bodies {
        quick.function(&mut store, symbols, *def, body)?;
    }
    Ok((store, quick))
}

fn built(p: &Program) -> Image {
    let (mut store, quick) = compiled(p).unwrap_or_else(|e| panic!("{e}\n{}", p.print()));
    let main = store.intern("main", Origin::Rok).unwrap();
    runtime::add_to(&mut store, main, quick.used()).unwrap();
    let entry = store.intern(Rt::Start.name(), Origin::Rok).unwrap();
    let ids: Vec<ArtifactId> = store.ids().collect();
    let options = Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 1 };
    let (image, _) = Image::link(&[&store], &ids, &options).unwrap();
    image
}

/// Runs it in the emulator, and checks that every call that returns keeps what the convention says it does.
fn emulated(image: &Image) -> Ended {
    let mut calls: Vec<(u64, [u64; 32])> = Vec::new();
    let mut last = (0, [0; 32]);
    emulator::execute(image.bytes(), Writes::ALL, |pc, cpu| {
        if calls.last().is_some_and(|(back, before)| *back == pc && before[31] == cpu.x[31]) {
            let (_, before) = calls.pop().unwrap();
            assert_eq!(cpu.x[19..30], before[19..30], "at {pc:#x}");
        }
        // A call is what sets the link register to the next instruction.
        if cpu.x[30] == last.0 + 4 && pc != last.0 + 4 && last.1[31] == cpu.x[31] {
            calls.push((last.0 + 4, last.1));
        }
        last = (pc, cpu.x);
    })
}

/// The programs of tests/mir, but for those with type parameters, which there is no code for yet.
fn files() -> Vec<(String, Program)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mir");
    let mut all: Vec<_> = fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect();
    all.sort();
    let name = |p: &PathBuf| p.file_stem().unwrap().to_str().unwrap().to_owned();
    let all = all.iter().map(|p| (name(p), parse(&fs::read_to_string(p).unwrap()).unwrap()));
    all.filter(|(_, p)| p.bodies.iter().all(|(_, b)| b.type_params == 0)).collect()
}

/// The MIR of a program that has no error, from its text.
fn lowered(text: &str) -> Program {
    let mut db = Db::new();
    db.set_source("main.rok", text.to_string()).unwrap();
    let view = db.sync();
    let defs: Vec<DefId> = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied()).collect();
    for &def in &defs {
        assert_eq!(view.type_check(def).unwrap().diagnostics, [], "{text}");
    }
    let bodies: Vec<_> = defs.iter().filter_map(|&d| Some((d, view.body(d)?))).collect();
    parse(&rok::mir::print(&bodies, &|d| view.def_key(d).name.to_string())).unwrap()
}

const LEN: &str = "fn sum(xs: &[i64]) -> i64 {
    let mut total = 0;
    let mut i = 0;
    while i < xs.len() {
        total += xs[i];
        i += 1;
    }
    total
}
fn main() {
    let a = [1, 2, 3, 4];
    let b: &mut [i64] = alloc_array(a.len() * 2);
    b[b.len() - 1] = 5;
    print_i64(sum(&a) * 100 + sum(b));
    let _ = sum(b);
    print_i64([a, a].len());
}
";

const COPY: &str = "struct S { a: [i64; 20], b: i64 }
fn change(s: &mut S) -> S {
    let before = s.copy();
    s.a[19] = 7;
    s.b = s.b.copy() + 1;
    before
}
fn main() {
    let mut s = S { a: [3; 20], b: 1 };
    let row = s.a.copy();
    let before = change(&mut s);
    print_i64(row[19] * 100 + before.a[19] * 10 + s.a[19]);
    print_i64(before.b * 10 + s.b);
    let _ = change(&mut s);
    print_i64(s.copy().b);
}
";

/// `.len()`, `.copy()` and `let _ = …`, from their text.
#[test]
fn len_and_copy_do_the_same_in_the_emulator() {
    for (text, output) in [(LEN, "1005\n2\n"), (COPY, "337\n12\n3\n")] {
        let p = lowered(text);
        let expected = Ended { output: output.into(), errors: Vec::new(), how: How::Exit(0) };
        assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected));
    }
}

/// The smallest number of each signed width divided by -1: checked, it stops with a reason of its own, not as an
/// overflow, both when the -1 is an argument and when it is written in the operation; wrapping, it gives the bits.
#[test]
fn the_smallest_number_divided_by_minus_one_stops_in_the_emulator() {
    let mut stops = 0;
    for bits in [8, 16, 32, 64] {
        let least = -(1i128 << (bits - 1));
        for (how, op, right) in ["checked", "wrapping"]
            .into_iter()
            .flat_map(|how| ["div", "rem"].map(|op| (how, op)))
            .flat_map(|(how, op)| [(how, op, "_1".to_owned()), (how, op, format!("-1i{bits}"))])
        {
            let (widen, result) = if bits < 64 { ("%1 = wrapping_convert %0 to i64\n", "%1") } else { ("", "%0") };
            let text = format!(
                "fn f(_0: i{bits}, _1: i{bits}) -> i64 {{\n%0 = {how}_{op} _0, {right} @5\n{widen}return {result}\n}}\n\
                 fn main() {{\n%0 = call f({least}i{bits}, -1i{bits}) @3\nprint_i64 %0\nreturn\n}}\n"
            );
            let p = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
            let ended = interpreted(&p).unwrap();
            let expected = if how == "checked" {
                stops += 1;
                Ended { output: Vec::new(), errors: b"panic: smallest number divided by -1 at node 5 of f\n".to_vec(), how: How::Trap(1) }
            } else {
                let wrapped = if op == "div" { least } else { 0 };
                Ended { output: format!("{wrapped}\n").into(), errors: Vec::new(), how: How::Exit(0) }
            };
            assert_eq!((&ended, &emulated(&built(&p))), (&expected, &expected), "{text}");
        }
    }
    assert_eq!(stops, 16);
    // An overflow still says so.
    let p = parse("fn main() {\n%0 = checked_add 9223372036854775807i64, 1i64 @4\ndiscard %0\nreturn\n}\n").unwrap();
    let expected = Ended { output: Vec::new(), errors: b"panic: integer overflow at node 4 of main\n".to_vec(), how: How::Trap(1) };
    assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected));
}

/// `debug` of each type that it takes, at the ends of its range, from a register, a constant and memory. It is no part of the
/// output, and what comes after a value stays in its register or place.
#[test]
fn debug_shows_the_same_in_the_emulator() {
    let mut text =
        "fn show(_0: i64, _1: u64, _2: bool, _3: str) {\ndebug _0 @1\ndebug _1 @2\ndebug _2 @3\ndebug _3 @70000\nreturn\n}\n".to_owned();
    text += "fn main() {\nlive _0: [u64; 2]\n_0 = fill 18446744073709551615u64\n%0 = load _0[1u64]\ndebug %0 @7\n";
    let mut want = "debug at node 7 of main: 18446744073709551615\n".to_owned();
    for (signed, unsigned, truth, shown) in [
        (i64::MIN, u64::MAX, true, ""),
        (i64::MAX, 1 << 63, false, "Grüße: 1\\n2"),
        (-1, (1 << 63) - 1, true, "x"),
        (0, 0, false, "x"),
        (10, u64::MAX - 5, true, "x"),
    ] {
        text += &format!("call show({signed}i64, {unsigned}u64, {truth}, \"{shown}\")\n");
        let shown = shown.replace("\\n", "\n");
        want += &format!("debug at node 1 of show: {signed}\ndebug at node 2 of show: {unsigned}\n");
        want += &format!("debug at node 3 of show: {truth}\ndebug at node 70000 of show: {shown}\n");
    }
    text += "print_i64 1i64\n%1 = checked_add 9223372036854775807i64, 1i64 @9\ndebug %1\nreturn\n}\n";
    want += "panic: integer overflow at node 9 of main\n";
    let p = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let expected = Ended { output: b"1\n".to_vec(), errors: want.into(), how: How::Trap(1) };
    assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected));
}

/// Every type that `debug` takes, between two lines of output.
const SHOWN: &str = "fn main() -> i64 {
    print(\"a\");
    debug(-12); debug(18446744073709551615u64); debug(true); debug(\"text\");
    print(\"b\");
    7
}
";

/// The program, and what it does if nobody gets its error output.
fn unseen() -> (Image, Ended) {
    let p = lowered(SHOWN);
    let ran = run(&p, &Target::AARCH64_MACOS, Limits { steps: 1000, memory: 1 << 20 }, p.def("main").unwrap(), &[]);
    assert_eq!((ran.result.is_ok(), ran.output.as_slice()), (true, &b"a\nb\n"[..]));
    let (mut store, quick) = compiled(&p).unwrap();
    let main = store.intern("main", Origin::Rok).unwrap();
    runtime::add_to_with_number(&mut store, main, 0, quick.used()).unwrap();
    let entry = store.intern(Rt::Start.name(), Origin::Rok).unwrap();
    let ids: Vec<ArtifactId> = store.ids().collect();
    let options = Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 1 };
    (Image::link(&[&store], &ids, &options).unwrap().0, Ended { output: ran.output, errors: Vec::new(), how: How::Exit(7) })
}

/// A line of `debug` that can't be written changes nothing else, nor does a panic's: that still stops the program.
#[test]
fn a_debug_that_cannot_be_written_changes_nothing_in_the_emulator() {
    let (image, expected) = unseen();
    let whole = emulator::execute(image.bytes(), Writes::ALL, |_, _| {});
    for most in [1, 3] {
        assert_eq!(emulator::execute(image.bytes(), Writes { most, ..Writes::ALL }, |_, _| {}), whole);
    }
    let stops = parse("fn main() {\ndebug 1i64\n%0 = checked_add 9223372036854775807i64, 1i64 @4\ndebug %0\nreturn\n}\n").unwrap();
    // An error, and a write of nothing.
    for error in [-1, 0] {
        let writes = Writes { errors: Some(error), ..Writes::ALL };
        assert_eq!(emulator::execute(image.bytes(), writes, |_, _| {}), expected);
        assert_eq!(emulator::execute(built(&stops).bytes(), writes, |_, _| {}).how, How::Trap(1));
    }
}

#[test]
fn every_file_does_the_same_in_the_emulator() {
    let files = files();
    assert!(files.len() >= 5);
    for (name, p) in &files {
        let ended = if name == "sieve" { interpreted_longer(p) } else { interpreted(p).unwrap() };
        assert_eq!(emulated(&built(p)), ended, "{name}");
        assert_eq!(ended.how, How::Exit(0), "{name}");
    }
}

/// `interpreted`, for what takes a few million steps.
fn interpreted_longer(p: &Program) -> Ended {
    let ran = run(p, &Target::AARCH64_MACOS, Limits::default(), p.def("main").unwrap(), &[]);
    assert!(ran.result.is_ok(), "{ran:?}");
    Ended { output: ran.output, errors: Vec::new(), how: How::Exit(0) }
}

/// Whether the emulator ends it otherwise than the interpreter, or anything panics on the way.
fn differs(text: &str) -> bool {
    let Ok(p) = parse(text) else { return false };
    if p.def("main").is_none_or(|main| p.bodies.iter().all(|b| b.0 != main)) {
        return false;
    }
    let Ok(expected) = interpreted(&p) else { return false };
    std::panic::catch_unwind(|| emulated(&built(&p))).ok() != Some(expected)
}

/// Programs that end, with how.
fn troubles(seeds: std::ops::Range<u64>) -> impl Iterator<Item = (u64, String, Program, Ended)> {
    seeds.filter_map(|seed| {
        let size = [3, 10, 40][usize::try_from(seed % 3).unwrap()];
        let text = trouble::program(&mut Rng(seed), size);
        let p = parse(&text).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{text}"));
        match interpreted(&p) {
            Ok(ended) => Some((seed, text, p, ended)),
            // It takes too long.
            Err(Stop::Steps { .. } | Stop::Memory { .. }) => None,
            Err(e) => panic!("seed {seed}: {e:?}\n{text}"),
        }
    })
}

/// A stop names a node, so each line that has one has its own: its number, from 0, which the generator keeps count of.
#[test]
fn every_line_of_a_troubled_program_has_its_own_node() {
    for seed in 0..300 {
        let text = trouble::program(&mut Rng(seed), 40);
        let nodes = text.lines().map(|l| l.rsplit_once(" @").map(|(_, node)| node.parse::<usize>().unwrap()));
        let wrong = nodes.enumerate().find(|(i, node)| node.is_some_and(|n| n != *i));
        assert_eq!(wrong, None, "seed {seed}:\n{text}");
    }
}

/// How many programs it makes, 1,500 or `ROK_TROUBLE`: for a longer search, `ROK_TROUBLE=100000 cargo test --release
/// --test quick trouble_do_the_same_in`.
///
/// In four tests, so that a slow machine has 30 s for each part and not for all: they took from 4 s to over 30 s in CI.
mod programs_that_aim_at_trouble_do_the_same_in_the_emulator {
    #[test]
    fn part_1() {
        super::same_in_the_emulator(0);
    }

    #[test]
    fn part_2() {
        super::same_in_the_emulator(1);
    }

    #[test]
    fn part_3() {
        super::same_in_the_emulator(2);
    }

    #[test]
    fn part_4() {
        super::same_in_the_emulator(3);
    }
}

/// One of four parts of the programs that aim at trouble.
fn same_in_the_emulator(part: u64) {
    let count = std::env::var("ROK_TROUBLE").ok().and_then(|n| n.parse().ok()).unwrap_or(1_500) / 4;
    let mut ends = [0; 2];
    for (seed, text, p, expected) in troubles(count * part..count * (part + 1)) {
        let ended = std::panic::catch_unwind(|| emulated(&built(&p)));
        if ended.as_ref().ok() != Some(&expected) {
            eprintln!("seed {seed} is wrong; making it smaller");
            let small = trouble::shrink(&text, &differs);
            let p = parse(&small).unwrap();
            let ended = std::panic::catch_unwind(|| emulated(&built(&p)));
            panic!("seed {seed}: {ended:?}\nand not {:?}\n{small}", interpreted(&p));
        }
        ends[usize::from(expected.how == How::Exit(0))] += 1;
    }
    println!("{} stopped and {} returned", ends[0], ends[1]);
    assert!(ends[0] > 25 && ends[1] > 125, "{ends:?}");
}

/// Makes every function of a program anew in stores that hold other things, on several threads.
#[test]
fn a_function_has_the_same_code_wherever_it_is_made() {
    let programs: Vec<Program> = troubles(0..60).map(|t| t.2).chain(files().into_iter().map(|f| f.1)).collect();
    let code = |first: usize| {
        let mut store = Artifacts::new(Target::AARCH64_MACOS);
        let mut quick = Quick::new(&mut store).unwrap();
        let mut all = vec![String::new(); programs.len()];
        for i in (0..programs.len()).map(|i| (i + first) % programs.len()) {
            let p = &programs[i];
            let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&p.names[def.0 as usize], Origin::Rok);
            for (def, body) in &p.bodies {
                let id = quick.function(&mut store, symbols, *def, body).unwrap();
                let a = store.get(id).unwrap();
                let relocs: Vec<_> = a.relocs.iter().map(|r| (r.offset, r.kind, store.name(r.target), r.addend)).collect();
                let marks: Vec<_> = a.source_map.iter().map(|m| (m.code, m.source, store.name(m.of))).collect();
                all[i] += &format!("{:?} {relocs:?} {marks:?} {:?} {:?} {}\n", a.bytes, a.prologue, a.epilogues, a.frame_size);
            }
        }
        all
    };
    let expected = code(0);
    std::thread::scope(|scope| {
        let threads: Vec<_> = (1..5)
            .map(|t| {
                scope.spawn({
                    let code = &code;
                    move || code(t * 13)
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), expected);
        }
    });
}

fn lines(count: usize, line: &dyn Fn(usize) -> String) -> String {
    (0..count).fold(String::new(), |all, i| all + &line(i))
}

/// An exit that carries more than the function returns, less, one word, and nothing; each leaves the caller's other locals alone.
#[test]
fn an_exit_carries_a_value_of_any_size() {
    let text = "struct Small {i64, i64, i64}
struct Large {[i64; 30], i64}
struct Two {i64, u8}
fn f(_0: i64) -> Small exits (Large, Two, i64, _) {
  %0 = eq _0, 1i64
  if %0 {
    live _1: [i64; 30]
    _1 = fill 11i64
    live _2: Large
    _2 = make(_1, 12i64)
    exit 1, _2
  }
  %1 = eq _0, 2i64
  if %1 {
    live _3: Two
    _3 = make(21i64, 22u8)
    exit 2, _3
  }
  %2 = eq _0, 3i64
  if %2 {
    exit 3, 31i64
  }
  %3 = eq _0, 4i64
  if %3 {
    exit 4
  }
  live _4: Small
  _4 = make(1i64, 2i64, _0)
  return _4
}
fn g(_0: i64) {
  live _1: [i64; 40]
  _1 = fill 7i64
  live _2: Small
  live _3: [i64; 40]
  _3 = fill 8i64
  loop '0 {
    _2 = call f(_0)
    on_exit 1, _4: Large {
      %0 = load _4.0[29u64]
      print_i64 %0
      %1 = load _4.1
      print_i64 %1
      break '0
    }
    on_exit 2, _5: Two {
      %2 = load _5.0
      print_i64 %2
      %3 = load _5.1
      %4 = checked_convert %3 to i64
      print_i64 %4
      break '0
    }
    on_exit 3, _6: i64 {
      print_i64 _6
      break '0
    }
    on_exit 4 {
      print \"nothing\"
      break '0
    }
    %5 = load _2.2
    print_i64 %5
    break '0
  }
  %6 = load _1[0u64]
  %7 = load _1[39u64]
  %8 = load _3[0u64]
  %9 = load _3[39u64]
  %10 = checked_mul %6, %7
  %11 = checked_mul %8, %9
  %12 = checked_add %10, %11
  print_i64 %12
  return
}
fn main() {
  call g(1i64)
  call g(2i64)
  call g(3i64)
  call g(4i64)
  call g(5i64)
  return
}
";
    let p = parse(text).unwrap();
    let output = b"11\n12\n113\n21\n22\n113\n31\n113\nnothing\n113\n5\n113\n".into();
    let expected = Ended { output, errors: Vec::new(), how: How::Exit(0) };
    assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected));
}

/// Both addresses come on the stack, so each takes a register before the loop.
#[test]
fn an_array_behind_an_address_is_filled_from_an_element_behind_another() {
    for (count, long) in [(3, 1), (9, 1), (9, 20)] {
        let text = format!(
            "struct V {{[i64; {long}], i64, i64}}
fn f(_0: i64, _1: i64, _2: i64, _3: i64, _4: i64, _5: i64, _6: i64, _7: i64, _8: [V; {count}], _9: V) -> i64 {{
  %1 = wrapping_add _0, _7
  %2 = wrapping_add _1, _6
  %3 = wrapping_add _2, _5
  _8 = fill _9
  %4 = load _8[2u64].2
  %5 = wrapping_mul %1, %2
  %6 = wrapping_mul %5, %3
  %7 = wrapping_add %4, %6
  return %7
}}
fn main() {{
  live _0: [i64; {long}]
  _0 = fill 1i64
  live _1: V
  _1 = make(_0, 2i64, 3i64)
  live _2: V
  _2 = make(_0, 5i64, 6i64)
  live _3: [V; {count}]
  _3 = fill _2
  %0 = call f(1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 7i64, 8i64, _3, _1)
  print_i64 %0
  return
}}
"
        );
        let p = parse(&text).unwrap();
        let expected = Ended { output: b"732\n".into(), errors: Vec::new(), how: How::Exit(0) };
        assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected), "{count} of {long}");
    }
}

/// A value that made room for a register inside the loop went to the frame in each turn, the second time as something else.
#[test]
fn values_wait_across_a_fill_that_needs_their_registers() {
    let values: String = lines(7, &|i| format!("%{i} = wrapping_add _0, {i}i64\n"));
    let sums: String = lines(7, &|i| format!("%s{i} = wrapping_mul _1, 10i64\n%t{i} = wrapping_add %s{i}, %{i}\n_1 = %t{i}\n"));
    let text = format!(
        "struct S {{i32, u16, i32}}\nstruct L {{[i64; 40]}}\nfn f(_0: i64) {{\nlive _1: i64\n_1 = 0i64\nlive _2: S\n_2 = make(1i32, 2u16, 3i32)\n\
         live _3: [i64; 40]\n_3 = fill 4i64\nlive _4: L\n_4 = make(_3)\n{values}live _5: [S; 50]\n_5 = fill _2\nlive _6: [L; 9]\n_6 = fill _4\n\
         {sums}print_i64 _1\n%x = load _5[49u64].2\n%y = checked_convert %x to i64\nprint_i64 %y\n%z = load _6[8u64].0[39u64]\n\
         print_i64 %z\nreturn\n}}\nfn main() {{\ncall f(1i64)\nreturn\n}}\n"
    );
    let p = parse(&text).unwrap();
    let expected = Ended { output: b"1234567\n3\n4\n".into(), errors: Vec::new(), how: How::Exit(0) };
    assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected));
}

/// The body is written again when a branch doesn't reach: 32 KiB for a check of one bit, and 1 MiB for the others.
#[test]
fn a_function_so_long_that_it_is_written_twice_does_the_same() {
    for count in [3_000, 90_000] {
        let filler: String = lines(count, &|i| format!("%a{i} = wrapping_mul _1, {}i64\n_1 = %a{i}\n", i % 7 + 3));
        let text = format!(
            "fn f(_0: i64, _1: i64) -> i64 {{\n%z = wrapping_neg _0\n%c = checked_convert %z to u64\ndiscard %c\n\
             %w = wrapping_add _1, 5i64\n%b = gt _1, 0i64\nif %b {{\n{filler}}}\n%d = wrapping_add %w, _1\nreturn %d\n}}\n\
             fn main() {{\n%0 = call f(-1i64, -4i64)\nprint_i64 %0\n%1 = call f(-1i64, 3i64)\nprint_i64 %1\n\
             %2 = call f(1i64, 3i64)\nprint_i64 %2\nreturn\n}}\n"
        );
        let p = parse(&text).unwrap();
        let ended = emulated(&built(&p));
        assert_eq!(Ok(&ended), interpreted(&p).as_ref());
        assert_eq!(ended.how, How::Trap(1));
    }
}

/// Each on its own, since a stop ends the program: numbers at the ends of their types, the right one in the instruction.
#[test]
fn arithmetic_with_a_constant_does_the_same_at_the_ends_of_every_type() {
    for ty in ["i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64"] {
        let bits: u32 = ty[1..].parse().unwrap();
        let ends: Vec<i128> = if ty.starts_with('i') {
            let most = (1i128 << (bits - 1)) - 1;
            vec![-most - 1, -most, -65, -64, -3, -1, 0, 1, 7, 64, 100, most - 1, most]
        } else {
            let most = (1i128 << bits) - 1;
            vec![0, 1, 2, 7, 64, 100, most / 2, most / 2 + 1, most - 1, most]
        };
        // Every power of two too, for a division.
        let powers = (0..bits).map(|k| 1i128 << k).filter(|p| p <= ends.last().unwrap());
        let right: Vec<i128> = ends.iter().copied().chain(powers).collect();
        for op in ["checked_add", "checked_sub", "checked_div", "checked_rem", "wrapping_div", "wrapping_rem"] {
            for (n, &y) in right.iter().enumerate() {
                if n >= ends.len() && !op.ends_with("div") && !op.ends_with("rem") {
                    continue;
                }
                // Those that go on in one program, each that stops in one of its own.
                let one = |x: i128| {
                    let (name, wide) = (x.to_string().replace('-', "m"), if ty == "i64" { "a" } else { "b" });
                    let convert = if ty == "i64" { String::new() } else { format!("%b{name} = wrapping_convert %a{name} to i64\n") };
                    format!("%a{name} = call f({x}{ty})\n{convert}print_i64 %{wide}{name}\n")
                };
                let text = |calls: &str| {
                    format!("fn f(_0: {ty}) -> {ty} {{\n%0 = {op} _0, {y}{ty}\nreturn %0\n}}\nfn main() {{\n{calls}return\n}}\n")
                };
                let mut goes_on = String::new();
                for &x in &ends {
                    let p = parse(&text(&one(x))).unwrap();
                    let expected = interpreted(&p).unwrap();
                    if expected.how == How::Exit(0) {
                        goes_on +=
                            &one(x).replace("%1", &format!("%b{x}").replace('-', "m")).replace("%0", &format!("%a{x}").replace('-', "m"));
                    } else {
                        assert_eq!(emulated(&built(&p)), expected, "{op} {x}, {y} of {ty}");
                    }
                }
                let p = parse(&text(&goes_on)).unwrap();
                assert_eq!(emulated(&built(&p)), interpreted(&p).unwrap(), "{op} by {y} of {ty}");
            }
        }
    }
}

/// The bytes of the only function that isn't `main`, up to its return.
fn path_of(text: &str) -> u32 {
    let (store, _) = compiled(&parse(text).unwrap()).unwrap();
    store.iter().next().unwrap().epilogues[0].end
}

/// Another use of the same element costs its load and what is done with it. After its index changes, it costs all of it again.
#[test]
fn an_element_is_checked_and_found_once() {
    let text = |uses: usize, between: &str| {
        let one = |n: usize| {
            format!("%l{n} = len _0\n%i{n} = bounds _1, %l{n}\n%x{n} = load _0.*[%i{n}].1\n%s{n} = wrapping_add _2, %x{n}\n_2 = %s{n}\n")
        };
        let uses: Vec<String> = (0..uses).map(one).collect();
        format!(
            "struct S {{i64, i64, i64}}\nfn f(_0: &[S], _1: u64) -> i64 {{\nlive _2: i64\n_2 = 0i64\n{}return _2\n}}\n",
            uses.join(between)
        )
    };
    assert_eq!(path_of(&text(3, "")), path_of(&text(2, "")) + 4 * 2);
    // The `xor`, the comparison and its branch, and two for the address.
    assert_eq!(path_of(&text(2, "%n = xor _1, 1u64\n_1 = %n\n")), path_of(&text(2, "")) + 4 * 5);
}

/// Reads the element of `$s` at an index, after a check at node `n`, and shows it.
fn checked_read(n: usize, index: &str, show: &dyn Fn(&str) -> String) -> String {
    format!("%l{n} = len $s\n%i{n} = bounds {index}, %l{n} @{n}\n%x{n} = load $s.*[%i{n}]\n{}", show(&format!("%x{n}")))
}

/// Bodies whose second access is outside, with the index they begin with. The first access has checked the same index
/// before something changed it or the length, against another length, or in code that isn't run. So its check says nothing
/// about the second.
///
/// `$s` and `$t` are slices of 5 and 3 elements, `$i` is the index and `$j` is 0.
fn repeated_checks(show: &dyn Fn(&str) -> String) -> Vec<(&'static str, u64, String)> {
    let get = |n: usize| checked_read(n, "$i", show);
    let (a, b) = (get(1), get(2));
    let first_in = |local: &str| format!("live {local}: u64\n{local} = $i\n{}dead {local}\n", checked_read(1, local, show));
    let second_in = |local: &str| format!("live {local}: u64\n{local} = 9u64\n{}dead {local}\n", checked_read(2, local, show));
    vec![
        ("the length changes", 4, format!("{a}$s = $t\n{b}")),
        ("the index changes", 1, format!("{a}%n = wrapping_add $i, 4u64\n$i = %n\n{b}")),
        ("the index changes in one arm", 1, format!("{a}%c = eq $j, 0u64\nif %c {{\n$i = 9u64\n}}\n{b}")),
        ("the length changes in one arm", 4, format!("{a}%c = eq $j, 0u64\nif %c {{\n$s = $t\n}}\n{b}")),
        (
            "checked before a loop, changed at its end",
            1,
            format!(
                "{a}loop '0 {{\n%c = lt $j, 3u64\nbreak '0 unless %c\n{b}%n = wrapping_add $i, 4u64\n$i = %n\n\
                 %m = wrapping_add $j, 1u64\n$j = %m\n}}\n"
            ),
        ),
        ("checked in the arm not taken, used after", 7, format!("%c = eq $j, 1u64\nif %c {{\n{a}}}\n{b}")),
        ("checked in the arm not taken, used in the other", 7, format!("%c = eq $j, 1u64\nif %c {{\n{a}}} else {{\n{b}}}\n")),
        ("checked in a loop left before it", 7, format!("loop '0 {{\n%c = lt $j, 0u64\nbreak '0 unless %c\n{a}break '0\n}}\n{b}")),
        (
            "used in the handler of an exit, checked after the call",
            7,
            format!("loop '0 {{\ncall leave(1u64)\non_exit 1 {{\n{b}break '0\n}}\n{a}break '0\n}}\n"),
        ),
        (
            "checked in the handler of an exit not taken",
            7,
            format!("loop '0 {{\ncall leave($j)\non_exit 1 {{\n{a}break '0\n}}\n{b}break '0\n}}\n"),
        ),
        (
            "changed in the handler of an exit, used after the loop",
            1,
            format!("{a}loop '0 {{\ncall leave(1u64)\non_exit 1 {{\n$i = 9u64\nbreak '0\n}}\nbreak '0\n}}\n{b}"),
        ),
        ("the index is a new local in the same register", 1, first_in("_4") + &second_in("_5")),
        ("the second index of a pair", 1, format!("{a}%t = bounds $j, 5u64\ndiscard %t\n$j = 9u64\n%u = bounds $j, 5u64 @2\ndiscard %u\n")),
        ("the other slice is shorter", 4, format!("{a}%m = len $t\n%k = bounds $i, %m @2\n%y = load $t.*[%k]\n{}", show("%y"))),
        ("the other number is smaller", 4, "%t = bounds $i, 5u64 @1\ndiscard %t\n%u = bounds $i, 3u64 @2\ndiscard %u\n".to_owned()),
    ]
}

/// With the parameters in several orders, so in several registers, and with a call for each value shown, which puts them in
/// registers that calls keep.
#[test]
fn an_earlier_check_never_replaces_one_that_is_needed() {
    for calls in [false, true] {
        let show = |v: &str| if calls { format!("call show({v})\n") } else { format!("print_i64 {v}\n") };
        for (name, index, body) in repeated_checks(&show) {
            for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1]] {
                let params = [("$s", "&[i64]", "%s"), ("$t", "&[i64]", "%t"), ("$i", "u64", &format!("{index}u64")), ("$j", "u64", "0u64")];
                let taken: Vec<_> = order.iter().enumerate().map(|(n, &k)| format!("_{n}: {}", params[k].1)).collect();
                let given: Vec<_> = order.iter().map(|&k| params[k].2).collect();
                let body = order.iter().enumerate().fold(body.clone(), |body, (n, &k)| body.replace(params[k].0, &format!("_{n}")));
                let last = if calls { show("1i64") } else { String::new() };
                let (taken, given) = (taken.join(", "), given.join(", "));
                let text = format!(
                    "fn show(_0: i64) {{\nprint_i64 _0\nreturn\n}}\n\
                     fn leave(_0: u64) exits (_) {{\n%0 = eq _0, 1u64\nif %0 {{\nexit 1\n}}\nreturn\n}}\n\
                     fn f({taken}) {{\n{body}{last}return\n}}\n\
                     fn main() {{\nlive _0: [i64; 5]\n_0 = fill 3i64\nlive _1: [i64; 3]\n_1 = fill 4i64\n%a = ref _0\n%b = ref _1\n\
                     %s = coerce %a to &[i64]\n%t = coerce %b to &[i64]\ncall f({given})\nreturn\n}}\n"
                );
                let p = parse(&text).unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
                let expected = interpreted(&p).unwrap();
                assert!(expected.errors.starts_with(b"panic: index out of bounds at node 2 "), "{name}: {expected:?}\n{text}");
                assert_eq!(emulated(&built(&p)), expected, "{name}, order {order:?}, calls: {calls}\n{text}");
            }
        }
    }
}

/// The same index in slices as long as each other, and in arrays of the frame whose elements have other sizes. The
/// addresses of parts of elements are remembered, until a call, so everything is printed at the end.
#[test]
fn an_earlier_address_never_replaces_another_elements() {
    let text = "struct Pair {i64, i64}
struct Wide {i64, i64, i64}
fn slices(_0: &[Wide], _1: &[Wide], _2: u64) {
  %0 = len _0
  %1 = bounds _2, %0
  %2 = load _0.*[%1].1
  _0 = _1
  %3 = len _0
  %4 = bounds _2, %3
  %5 = load _0.*[%4].1
  print_i64 %2
  print_i64 %5
  return
}
fn sizes(_0: u64) {
  live _1: Pair
  _1 = make(1i64, 5i64)
  live _2: [Pair; 4]
  _2 = fill _1
  live _3: Wide
  _3 = make(1i64, 7i64, 1i64)
  live _4: [Wide; 4]
  _4 = fill _3
  %0 = bounds _0, 4u64
  %1 = load _2[%0].1
  %2 = bounds _0, 4u64
  %3 = load _4[%2].1
  %4 = bounds _0, 4u64
  %5 = load _2[%4].1
  print_i64 %1
  print_i64 %3
  print_i64 %5
  return
}
fn main() {
  live _0: Wide
  _0 = make(1i64, 3i64, 1i64)
  live _1: Wide
  _1 = make(1i64, 4i64, 1i64)
  live _2: [Wide; 4]
  _2 = fill _0
  live _3: [Wide; 4]
  _3 = fill _1
  %0 = ref _2
  %1 = ref _3
  %2 = coerce %0 to &[Wide]
  %3 = coerce %1 to &[Wide]
  call slices(%2, %3, 2u64)
  call sizes(3u64)
  return
}
";
    let p = parse(text).unwrap();
    let expected = Ended { output: b"3\n4\n5\n7\n5\n".into(), errors: Vec::new(), how: How::Exit(0) };
    assert_eq!((interpreted(&p).unwrap(), emulated(&built(&p))), (expected.clone(), expected));
}

/// `fib` as docs/mir.md shows it.
#[test]
fn a_local_that_crosses_calls_is_in_a_register_they_keep() {
    let (_, fib) = files().into_iter().find(|f| f.0 == "fib").unwrap();
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store).unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&fib.names[def.0 as usize], Origin::Rok);
    let id = quick.function(&mut store, symbols, fib.bodies[0].0, &fib.bodies[0].1).unwrap();
    assert_eq!(quick.homes(), [Home::Register(X19)]);
    let a = store.get(id).unwrap();
    assert!(a.calls_itself() && !a.calls_indirectly && a.kind == ArtifactKind::Code);
    let p = a.prologue.unwrap();
    let path = a.epilogues[0].end - p.end;
    assert!((p.saved, a.frame_size) == (1, 48) && path <= 4 * 20, "{} instructions, {p:?}", path / 4);

    let two = parse("fn g();\nfn f(_0: &[i64]) -> u64 {\ncall g()\n%0 = len _0\nreturn %0\n}\n").unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&two.names[def.0 as usize], Origin::Rok);
    quick.function(&mut store, symbols, two.bodies[0].0, &two.bodies[0].1).unwrap();
    assert_eq!(quick.homes(), [Home::Registers(X19, X20)]);
}

/// Links it into a file of its own, runs that, and gives what it did. Tests run at the same time, so no two may use one name.
#[cfg(unix)]
fn native(name: &str, image: &Image) -> Ended {
    native_with(name, image, Stdio::piped())
}

/// The same with this as its error output.
#[cfg(unix)]
fn native_with(name: &str, image: &Image, errors: Stdio) -> Ended {
    use std::os::unix::process::ExitStatusExt as _;
    /// What `brk` ends a process with.
    const SIGTRAP: i32 = 5;
    const SIGPIPE: i32 = 13;
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("quick");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join(name);
    rok::link::write(&path, image).unwrap();
    let out = Command::new(&path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(errors).spawn().unwrap().wait_with_output().unwrap();
    let how = match (out.status.code(), out.status.signal()) {
        (Some(code), _) => How::Exit(code),
        (None, Some(SIGTRAP)) => How::Trap(1),
        // As a shell counts it.
        (None, Some(SIGPIPE)) => How::Exit(128 + SIGPIPE),
        _ => panic!("{name}: {}", out.status),
    };
    fs::remove_file(path).unwrap();
    Ended { output: out.stdout, errors: out.stderr, how }
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn hello_world_from_mir_runs_on_macos() {
    let (_, hello) = files().into_iter().find(|f| f.0 == "hello").unwrap();
    let ended = native("hello-world", &built(&hello));
    assert_eq!(ended, Ended { output: b"Hello, world!\n".into(), errors: Vec::new(), how: How::Exit(0) });
}

/// An error changes nothing. A pipe whose reader has gone ends the program, as with `print`: the system does that.
#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn a_debug_that_cannot_be_written_on_macos() {
    let (image, expected) = unseen();
    // A file that is open for reading only.
    let closed = fs::File::open("/dev/null").unwrap();
    assert_eq!(native_with("debug-closed", &image, closed.into()), expected);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let ended = Ended { output: b"a\n".to_vec(), how: How::Exit(128 + 13), ..expected };
    assert_eq!(native_with("debug-gone", &image, writer.into()), ended);
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn len_and_copy_do_the_same_on_macos() {
    for (name, text) in [("len", LEN), ("copy", COPY)] {
        let p = lowered(text);
        assert_eq!(native(name, &built(&p)), interpreted(&p).unwrap(), "{name}");
    }
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn every_file_does_the_same_on_macos() {
    for (name, p) in &files() {
        assert_eq!(native(&format!("file-{name}"), &built(p)), interpreted_longer(p), "{name}");
    }
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn programs_that_aim_at_trouble_do_the_same_on_macos() {
    let mut crashes = Crashes::new();
    let mut ran = 0;
    for (seed, text, p, expected) in troubles(0..400) {
        if crashes.allow(&expected) {
            assert_eq!(native(&format!("trouble{seed}"), &built(&p)), expected, "seed {seed}\n{text}");
            ran += 1;
        }
    }
    assert!(ran > 150, "{ran}");
}
