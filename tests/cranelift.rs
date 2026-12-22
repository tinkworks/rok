//! The Cranelift back end (docs/cranelift.md) against the MIR's interpreter, on x86-64 Linux: the same programs print
//! the same, and stop at the same place for the same reason. A release build wraps on overflow where the interpreter
//! stops, so a program's expected end is the interpreter's with `checked_` `add`, `sub`, `mul`, `neg`, `shl` and `shr`
//! made `wrapping_`.
//!
//! rok's linker writes no ELF yet, so a program is written as an object and linked by the system's `cc` with a runtime
//! in C (tests/cranelift/harness.rs). Several programs share one executable, which runs the one it is asked for. The
//! MIR's own generated programs are run in src/codegen/cranelift/tests.rs.

#![cfg(all(target_arch = "x86_64", target_os = "linux"))]

use std::fs;
use std::path::{Path, PathBuf};

use harness::{Ended, TRAPPED, differences, executed, folder};
use program::Rng;
use rok::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin};
use rok::codegen::cranelift::{Cranelift, DataRef, Error, X86_64_LINUX};
use rok::mir::{Code as _, Limits, Program, Stop, Why, parse, run};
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

#[test]
fn fib_sieve_structs_slices_exits_and_hello_print_what_the_interpreter_prints() {
    let programs = [file("hello"), file("fib"), file("sieve"), file("structs"), file("exits"), lowered(SHAPES)];
    let wrong = differences("files", &programs).wrong;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let exe = folder().join("files");
    let printed: Vec<String> = (0..programs.len()).map(|i| executed(&exe, i).output).collect();
    assert_eq!(printed[..3], ["Hello, world!\n", "6765\n", "1229\n"]);
    assert_eq!(printed[5], "175\n283\n285\n15\ndone\n");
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
    let wrong = differences("stops", &programs).wrong;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let exe = folder().join("stops");
    for (i, (_, said)) in cases.iter().enumerate() {
        let ended = executed(&exe, i);
        assert_eq!(ended.how, TRAPPED, "{ended:?}");
        assert!(ended.errors.contains(said) && ended.errors.ends_with(&format!(" of p{i}.main\n")), "{ended:?}");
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
    let wrong = differences("wraps", &programs).wrong;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let exe = folder().join("wraps");
    for (i, (_, printed)) in wraps.iter().enumerate() {
        assert_eq!(executed(&exe, i), Ended { output: format!("{printed}\n"), errors: String::new(), how: 0 });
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
