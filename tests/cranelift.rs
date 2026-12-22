//! The Cranelift back end (docs/cranelift.md) against the MIR's interpreter, on x86-64 Linux: the same programs print
//! the same, and stop at the same place for the same reason. A release build wraps on overflow where the interpreter
//! stops, so a program's expected end is the interpreter's with `checked_` `add`, `sub`, `mul`, `neg`, `shl` and `shr`
//! made `wrapping_`.
//!
//! Each program is built as `rok build --release` builds it, with rok's runtime and ELF writer
//! (tests/cranelift/harness.rs), and runs as an executable of its own. The MIR's own generated programs are run in
//! src/codegen/cranelift/tests.rs.

#![cfg(all(target_arch = "x86_64", target_os = "linux", feature = "cranelift"))]

use std::fs;
use std::path::{Path, PathBuf};

use harness::{Ended, TRAPPED, built, differences, executed, folder, write_executable};
use program::Rng;
use rok::codegen::cranelift::{Failed, Parts, X86_64_LINUX, executable};
use rok::mir::{Body, Code as _, Limits, Program, Stop, Why, parse, run};
use rok::query::{Db, DefId};

#[path = "cranelift/harness.rs"]
mod harness;
#[expect(dead_code, reason = "written for the linker's tests, which use the rest")]
mod program;
#[expect(dead_code, reason = "tests/quick.rs makes a failure small with the rest")]
mod trouble;

fn tmp() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

fn file(name: &str) -> Program {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mir").join(format!("{name}.mir"));
    parse(&fs::read_to_string(path).unwrap()).unwrap()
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

/// Structs, arrays and slices: made, passed and returned by value, borrowed, indexed and changed through a reference.
const SHAPES: &str = "struct Point { x: i64, y: i64 }
struct Path { points: [Point; 3], open: bool }
fn length(p: &Path) -> i64 {
    let mut total = 0;
    let mut i = 0;
    while i < p.points.len() {
        total += p.points[i].x * p.points[i].x + p.points[i].y;
        i += 1;
    }
    total
}
fn moved(p: Point, by: i64) -> Point {
    Point { x: p.x + by, y: p.y - by }
}
fn sum(xs: &[i64]) -> i64 {
    let mut total = 0;
    let mut i = 0;
    while i < xs.len() {
        total += xs[i];
        i += 1;
    }
    total
}
fn main() {
    let a = Point { x: 1, y: 2 };
    let b = moved(a, 10);
    let mut path = Path { points: [a, b, moved(b, -3)], open: true };
    print_i64(length(&path));
    path.points[1].y = 100;
    print_i64(length(&path));
    let squares: &mut [i64] = alloc_array(10);
    let mut i = 0;
    while i < squares.len() {
        squares[i] = i * i;
        i += 1;
    }
    print_i64(sum(squares));
    let fixed = [4, 5, 6];
    print_i64(sum(&fixed));
    print(\"done\");
}
";

/// A rok program of tests/fixtures, with `large` made `small` so that the interpreter is quick.
fn fixture(text: &str, large: &str, small: &str) -> Program {
    assert!(text.contains(large));
    lowered(&text.replace(large, small))
}

#[test]
fn every_program_of_tests_mir_and_fib_and_sieve_in_rok_print_what_the_interpreter_prints() {
    let names = ["hello", "fib", "sieve", "structs", "exits", "collatz", "bodies"];
    let mut programs: Vec<Program> = names.iter().map(|name| file(name)).collect();
    programs.extend([
        lowered(SHAPES),
        fixture(include_str!("fixtures/fib.rok"), "fib(35)", "fib(20)"),
        fixture(include_str!("fixtures/sieve.rok"), "50_000_000", "100_000"),
    ]);
    let found = differences("files", &programs);
    assert!(found.wrong.is_empty(), "{}", found.wrong.join("\n"));
    let printed: Vec<String> = found.ended.into_iter().map(|e| e.unwrap().output).collect();
    assert_eq!(printed[..3], ["Hello, world!\n", "6765\n", "1229\n"]);
    assert_eq!(printed[7..], ["175\n283\n285\n15\ndone\n", "6765\n", "9592\n"]);
    assert!(printed.iter().all(|p| !p.is_empty()), "{printed:?}");
}

#[test]
fn the_executable_is_the_same_on_any_number_of_threads() {
    // Many functions, each with constants, some of them equal.
    let mut programs: Vec<Program> = (0..4).map(|seed| parse(&trouble::program(&mut Rng(seed), 40)).unwrap()).collect();
    programs.extend([file("bodies"), file("exits"), lowered(SHAPES)]);
    for p in &programs {
        let one = built(p, 1).unwrap();
        for threads in [2, 3, 8, 64] {
            assert!(built(p, threads).unwrap() == one, "{threads} threads\n{}", p.print());
        }
    }
}

/// A program whose `main` returns `n`, at node 7.
fn returning(n: i64) -> Vec<u8> {
    let p = parse(&format!("fn main() -> i64 {{\n  print \"before\"\n  return {n}i64 @7\n}}\n")).unwrap();
    let functions: Vec<(DefId, &Body)> = p.bodies.iter().map(|(def, body)| (*def, body)).collect();
    let name = |def: DefId| p.names[def.0 as usize].clone();
    executable(Parts { functions: &functions, name: &name, main: p.def("main").unwrap(), number: Some(7) }, 1).unwrap()
}

fn ran(name: &str, bytes: &[u8]) -> Ended {
    let exe = folder().join(format!("{name}-{}", std::process::id()));
    write_executable(&exe, bytes);
    let ended = executed(&exe);
    let _ = fs::remove_file(&exe);
    ended
}

#[test]
fn what_main_returns_is_the_exit_code_or_it_stops_the_program() {
    for n in [0, 1, 42, 255] {
        assert_eq!(
            ran("returns", &returning(n)),
            Ended { output: "before\n".into(), errors: String::new(), how: i32::try_from(n).unwrap() }
        );
    }
    // As in a dev build: what is no exit code stops the program at the node of `main`.
    for n in [256, -1, i64::MIN] {
        let errors = "panic: `main` returned a number that is no exit code (0 to 255) at node 7 of main\n".into();
        assert_eq!(ran("returns", &returning(n)), Ended { output: "before\n".into(), errors, how: TRAPPED }, "{n}");
    }
}

#[test]
fn a_function_without_code_is_named() {
    let p = parse("fn f() {\n  live _0: i32x4\n  _0 = 1i32x4\n  return\n}\nfn main() {\n  call f()\n  return\n}\n").unwrap();
    let Err(Failed::Functions(failed)) = built(&p, 2) else { panic!() };
    assert_eq!(failed.iter().map(|(def, _)| p.names[def.0 as usize].as_str()).collect::<Vec<_>>(), ["f"]);
}

/// Runs a shell's command line, with `$1` the program, which prints 2,000 bytes at once.
fn in_shell(name: &str, line: &str) -> (Ended, Vec<u8>) {
    let line_of = "x".repeat(1999);
    let p = parse(&format!("fn main() {{\n  print \"{line_of}\"\n  return\n}}\n")).unwrap();
    let dir = folder();
    let (exe, out) = (dir.join(format!("{name}-{}", std::process::id())), dir.join(format!("{name}-{}.out", std::process::id())));
    write_executable(&exe, &built(&p, 1).unwrap());
    let done = std::process::Command::new("sh").args(["-c", line, "sh"]).arg(&exe).arg(&out).output().unwrap();
    let how = done.status.code().unwrap_or_else(|| -std::os::unix::process::ExitStatusExt::signal(&done.status).unwrap_or(0));
    let ended = Ended { output: String::from_utf8(done.stdout).unwrap(), errors: String::from_utf8(done.stderr).unwrap(), how };
    let written = fs::read(&out).unwrap_or_default();
    let _ = (fs::remove_file(&exe), fs::remove_file(&out));
    (ended, written)
}

#[test]
fn a_write_that_fails_ends_the_program_with_74() {
    // A file may grow to 1,024 bytes: the first write takes as much, and the next fails, as `SIGXFSZ` is ignored.
    let (ended, written) =
        in_shell("part", r#"trap '' XFSZ; ulimit -f 2 2>/dev/null || exit 9; [ "$(ulimit -f)" = 2 ] || exit 9; "$1" > "$2""#);
    if ended.how == 9 {
        eprintln!("this shell can't limit a file to 1,024 bytes, so the write of a part isn't tried here");
        return;
    }
    let limit = written.len();
    assert!(limit == 1024 || limit == 2048, "{limit} bytes, {ended:?}");
    assert_eq!(ended, Ended { output: String::new(), errors: "error: the program's output can't be written\n".into(), how: 74 });
    assert!(written.iter().all(|&b| b == b'x'));
}

/// Runs the program under `strace`, which makes writes do what `inject` says instead (strace(1)). Linux restarts a write
/// that a signal interrupts when the program has no handler, and writes all to a file or a pipe unless it fails, so
/// nothing else can. `None` if strace isn't here, which is a failure where `ROK_ELF_RUNS` is `all`, as in CI.
fn injected(name: &str, inject: &str) -> Option<(Ended, Vec<u8>)> {
    let line =
        format!(r#"command -v strace >/dev/null || exit 9; strace -f -o /dev/null -e trace=write -e inject=write:{inject} "$1" > "$2""#);
    let (ended, written) = in_shell(name, &line);
    if ended.how != 9 {
        return Some((ended, written));
    }
    assert_ne!(std::env::var("ROK_ELF_RUNS").as_deref(), Ok("all"), "strace isn't here");
    eprintln!("strace isn't here, so what a write gives can't be changed");
    None
}

#[test]
fn a_write_that_a_signal_interrupts_is_tried_again_and_one_of_a_part_goes_on() {
    let all = [&[b'x'; 1999][..], b"\n"].concat();
    let fine = Ended { output: String::new(), errors: String::new(), how: 0 };
    // The first two writes fail as if a signal had come before they wrote anything.
    let Some(interrupted) = injected("interrupted", "error=EINTR:when=1..2") else { return };
    assert_eq!(interrupted, (fine.clone(), all.clone()));
    // The first write says it wrote 1,000 bytes, and wrote nothing: the rest follows, from there.
    let Some(part) = injected("part", "retval=1000:when=1") else { return };
    assert_eq!(part, (fine, all[1000..].to_vec()));
    // A write of nothing fails, or it could go on for ever.
    let Some(nothing) = injected("nothing", "retval=0:when=1") else { return };
    assert_eq!(nothing.0, Ended { output: String::new(), errors: "error: the program's output can't be written\n".into(), how: 74 });
}

/// One function `main` that runs `body` and prints `%r`.
fn stops(body: &str) -> String {
    format!("fn main() {{\n{body}\n  print_i64 %r\n  return\n}}\n")
}

#[test]
fn each_kind_of_stop_stops_at_its_place_and_overflow_wraps() {
    let cases = [
        // What has no answer stops in every build.
        (stops("  %r = checked_div 7i64, 0i64 @3"), "division by zero at node 3"),
        (stops("  %0 = checked_rem 7u32, 0u32 @4\n  %r = checked_convert %0 to i64"), "division by zero at node 4"),
        (stops("  %r = wrapping_div 7i64, 0i64 @5"), "division by zero at node 5"),
        (stops("  %r = checked_div -9223372036854775808i64, -1i64 @6"), "smallest number divided by -1 at node 6"),
        (stops("  %r = checked_rem -9223372036854775808i64, -1i64 @7"), "smallest number divided by -1 at node 7"),
        (stops("  %0 = checked_div -128i8, -1i8 @8\n  %r = checked_convert %0 to i64"), "smallest number divided by -1 at node 8"),
        (stops("  %0 = bounds 3i64, 3u64 @9\n  %r = wrapping_convert %0 to i64"), "index out of bounds at node 9"),
        (stops("  %0 = bounds -1i64, 3u64 @10\n  %r = wrapping_convert %0 to i64"), "index out of bounds at node 10"),
        // A narrow index is widened by its sign: -1 is past any length, and not 255.
        (stops("  %0 = bounds -1i8, 1000u64 @15\n  %r = wrapping_convert %0 to i64"), "index out of bounds at node 15"),
        (stops("  %0 = checked_convert 300i64 to u8 @11\n  %r = checked_convert %0 to i64"), "fit the type it is converted to at node 11"),
        (stops("  %0 = checked_convert -1i32 to u64 @12\n  %r = wrapping_convert %0 to i64"), "fit the type it is converted to at node 12"),
        (stops("  %r = checked_convert 18446744073709551615u64 to i64 @13"), "fit the type it is converted to at node 13"),
        (
            stops("  %0 = alloc_array -1i64 to &mut [i64] @14\n  %1 = len %0\n  %r = wrapping_convert %1 to i64"),
            "an array this large at node 14",
        ),
    ];
    let programs: Vec<Program> = cases.iter().map(|(text, _)| parse(text).unwrap()).collect();
    let found = differences("stops", &programs);
    assert!(found.wrong.is_empty(), "{}", found.wrong.join("\n"));
    for (i, (_, said)) in cases.iter().enumerate() {
        let ended = found.ended[i].clone().unwrap();
        assert_eq!(ended.how, TRAPPED, "{ended:?}");
        assert!(ended.errors.contains(said) && ended.errors.ends_with(" of main\n"), "{ended:?}");
    }

    // A release build wraps where the interpreter stops; the smallest number by -1 in the wrapping form is itself, and 0.
    let wraps = [
        (stops("  %r = checked_add 9223372036854775807i64, 1i64"), "-9223372036854775808"),
        (stops("  %0 = checked_mul 100i8, 3i8\n  %r = checked_convert %0 to i64"), "44"),
        (stops("  %r = checked_neg -9223372036854775808i64"), "-9223372036854775808"),
        (stops("  %0 = checked_sub 0u64, 1u64\n  %r = wrapping_convert %0 to i64"), "-1"),
        (stops("  %r = checked_shl 1i64, 65i64"), "2"),
        (stops("  %0 = checked_shr -128i8, 9u8\n  %r = checked_convert %0 to i64"), "-64"),
        (stops("  %r = checked_shl 1i64, -1i64"), "-9223372036854775808"),
        (stops("  %r = wrapping_div -9223372036854775808i64, -1i64"), "-9223372036854775808"),
        (stops("  %r = wrapping_rem -9223372036854775808i64, -1i64"), "0"),
        (stops("  %0 = clamping_convert -5i64 to u8\n  %r = checked_convert %0 to i64"), "0"),
        (stops("  %0 = clamping_convert 18446744073709551615u64 to i32\n  %r = checked_convert %0 to i64"), "2147483647"),
        // And a narrow index that is in bounds is itself.
        (stops("  %0 = bounds 7i8, 1000u64\n  %r = wrapping_convert %0 to i64"), "7"),
    ];
    let programs: Vec<Program> = wraps.iter().map(|(text, _)| parse(text).unwrap()).collect();
    let found = differences("wraps", &programs);
    assert!(found.wrong.is_empty(), "{}", found.wrong.join("\n"));
    for (i, (_, printed)) in wraps.iter().enumerate() {
        assert_eq!(found.ended[i].clone().unwrap(), Ended { output: format!("{printed}\n"), errors: String::new(), how: 0 });
    }
}

#[test]
fn programs_that_are_hard_for_a_back_end_do_the_same_here_and_in_the_interpreter() {
    // Making and reading them takes most of the time: 300 take 10 s in a debug build here, and CI is slower.
    let programs: Vec<Program> =
        (0..60).map(|seed| parse(&trouble::program(&mut Rng(seed), [3, 10, 40][usize::try_from(seed % 3).unwrap()])).unwrap()).collect();
    let found = differences("trouble", &programs);
    let shortest = found.wrong.iter().min_by_key(|w| w.len());
    assert!(found.wrong.is_empty(), "{} of {} are wrong, such as {}", found.wrong.len(), programs.len(), shortest.unwrap());
    assert!(found.returned + found.stopped > 50, "{found:?}");
}

/// An array whose bytes fit in an `i64` and that Linux has no memory for: `mmap` fails, and the program stops there.
#[test]
fn an_array_the_system_has_no_memory_for_stops_the_program() {
    let p = parse(&stops("  %0 = alloc_array 1152921504606846975i64 to &mut [i64] @3\n  %1 = len %0\n  %r = wrapping_convert %1 to i64"))
        .unwrap();
    let errors = "panic: no memory for an array this large at node 3 of main\n".into();
    assert_eq!(ran("no-memory", &built(&p, 1).unwrap()), Ended { output: String::new(), errors, how: TRAPPED });
}
