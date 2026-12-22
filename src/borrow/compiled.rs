//! Rule 6 of docs/borrow.md in what runs: the value that an argument has when an earlier or a later one is borrowed, read, copied or
//! changed. The same programs run in the MIR's interpreter and, compiled by `quick`, in the emulator of aarch64.

use super::written::{START, written};
use crate::artifact::{Artifacts, Origin};
use crate::codegen::arm64::runtime::{self, Rt};
use crate::codegen::quick::Quick;
use crate::link::{DEFAULT_SPARE, Image, Options};
use crate::lower::tests::{db, function};
use crate::mir::{Code as _, Limits, run};
use crate::query::{DefId, Namespace, View};
use crate::target::Target;

#[expect(dead_code, reason = "the linker's tests use the rest")]
#[expect(clippy::duplicate_mod, reason = "it belongs to the tests of the linker and of the back ends")]
#[path = "../../tests/emulator/mod.rs"]
mod emulator;

use emulator::{Ended, How, Writes};

/// What `main` prints, both ways.
fn printed(view: View<'_>) -> String {
    let functions: Vec<DefId> =
        view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied()).filter(|&d| view.def_key(d).ns == Namespace::Value).collect();
    let main = function(view, "main");
    let ran = run(&view, &Target::AARCH64_MACOS, Limits { steps: 1_000_000, memory: 8 << 20 }, main, &[]);
    assert_eq!(ran.result, Ok(Vec::new()));

    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store).unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(view.def_key(def).name, Origin::Rok);
    for &def in &functions {
        quick.function(&mut store, symbols, def, view.body(def).unwrap()).unwrap();
    }
    let symbol = store.intern("main", Origin::Rok).unwrap();
    runtime::add_to(&mut store, symbol, quick.used()).unwrap();
    let entry = store.intern(Rt::Start.name(), Origin::Rok).unwrap();
    let ids: Vec<_> = store.ids().collect();
    let options = Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 1 };
    let image = Image::link(&[&store], &ids, &options).unwrap().0;
    let ended = emulator::execute(image.bytes(), Writes::ALL, |_, _| {});
    let output = String::from_utf8(ran.output).unwrap();
    assert_eq!(ended, Ended { output: output.clone().into(), errors: Vec::new(), how: How::Exit(0) });
    output
}

/// Whether borrow checking accepts all of it.
fn accepted(view: View<'_>) -> bool {
    view.files().iter().flat_map(|&f| view.items(f).defs.iter()).all(|&d| !view.borrow_check(d).unwrap().broken)
}

const COMMON: &str = "\
struct P { a: i64, b: i64, c: [i64; 3] }
struct Big { h: i64, rest: [i64; 12] }
struct Two { a: i64, b: i64 }
fn add(x: &mut i64, y: i64) -> i64 { *x += y; *x }
fn after(y: i64, x: &mut i64, z: i64) -> i64 { *x = 50; y * 10 + z }
fn all(p: &mut P, q: P, n: i64) -> i64 { p.a = 70; p.c[2] = 80; q.a * 100 + q.c[2] * 10 + n }
fn big(p: &mut Big, q: Big, n: i64) -> i64 { p.h = 70; p.rest[11] = 80; q.h * 100 + q.rest[11] * 10 + n }
fn small(p: &mut Two, q: Two) -> i64 { p.a = 70; p.b = 80; q.a * 10 + q.b }
fn push(xs: &mut [i64], n: i64, v: i64) -> i64 { xs[n - 1] = v; xs[0] = 9; n }
fn get(x: &i64) -> i64 { *x }
";

#[test]
fn an_argument_has_the_value_that_it_had_when_its_turn_came() {
    for (body, want) in [
        // Read before and after the `&mut`: always what was there before the call.
        ("let mut x = 3; print_i64(add(&mut x, x)); print_i64(x);", "6 6"),
        ("let mut x = 3; print_i64(after(x, &mut x, x + get(&x))); print_i64(x);", "36 50"),
        ("let mut x = 3; let r = &mut x; print_i64(add(r, *r * 2)); print_i64(x);", "9 9"),
        ("let mut xs = [1, 2, 3]; print_i64(add(&mut xs[1], xs[1] + xs.len())); print_i64(xs[1]);", "7 7"),
        ("let mut xs = [1, 2, 3]; print_i64(push(&mut xs, xs.len(), xs[0])); print_i64(xs[2] * 10 + xs[0]);", "3 19"),
        // Structs that go in registers, in memory and by an address: the callee has a copy, and writes to the variable.
        ("let mut t = Two { a: 1, b: 2 }; print_i64(small(&mut t, t)); print_i64(t.a + t.b);", "12 150"),
        ("let mut p = P { a: 1, b: 2, c: [3, 4, 5] }; print_i64(all(&mut p, p, p.a)); print_i64(p.a + p.c[2]);", "151 150"),
        ("let mut o = P { a: 1, b: 2, c: [3, 4, 5] }; let p = &mut o; print_i64(all(p, *p, p.b)); print_i64(p.a + p.c[2]);", "152 150"),
        ("let mut o = Big { h: 1, rest: [5; 12] }; print_i64(big(&mut o, o.copy(), o.h)); print_i64(o.h + o.rest[11]);", "151 150"),
        // A copy is made when its turn comes, and what changes the variable later doesn't change that.
        ("let mut x = 3; print_i64(after(x, &mut 1, { x = 4; x })); print_i64(x);", "34 4"),
        ("let mut x = 3; let mut y = 0; print_i64(after(x, &mut y, add(&mut x, 1))); print_i64(x + y);", "34 54"),
        (
            "let mut p = P { a: 1, b: 2, c: [3, 4, 5] }; print_i64(all(&mut P { a: 0, b: 0, c: [0; 3] }, p, { p.a = 7; p.a })); print_i64(p.a);",
            "157 7",
        ),
        // The place is found where it is written.
        ("let mut xs = [1, 2, 3]; let mut i = 0; print_i64(add(&mut xs[i], { i = 2; xs[i] })); print_i64(xs[0] * 10 + xs[2]);", "4 43"),
        ("let mut x = 1; let mut y = 2; let mut r = &mut x; print_i64(add(r, { r = &mut y; *r })); *r = 5; print_i64(x * 10 + y);", "3 35"),
        // On the way out nothing is called.
        ("let mut x = 1; loop { let _ = add(&mut x, if x > 5 { break } else { x }); } print_i64(x);", "8"),
        ("let mut x = 1; while x < 9 { let _ = add(&mut x, if x > 1 && x < 5 { x = x + 5; continue } else { x }); } print_i64(x);", "14"),
        // An element is borrowed while the length is read.
        ("let mut xs = [1, 2, 3]; let r = &mut xs[2]; *r = xs.len() * 2; *r += 1; print_i64(xs[2]);", "7"),
        ("let xs: &mut [i64] = alloc_array(4); let r = &mut xs[0]; while xs.len() > *r { *r += 1; } print_i64(xs[0]);", "4"),
    ] {
        let mut db = db(&[format!("{COMMON}fn main() {{ {body} }}")]);
        let view = db.sync();
        assert!(accepted(view), "{body}");
        assert_eq!(printed(view).trim_end().replace('\n', " "), want, "{body}");
    }
}

/// What is accepted of the random programs prints the same both ways, for each way through its conditions.
#[test]
fn random_programs_do_the_same_compiled() {
    let mut main = String::new();
    for i in 0..8 {
        main += &format!("print_i64(start({}, {}, {}, {}));\n", i & 1 != 0, i & 2 != 0, i & 4 != 0, i % 4);
    }
    let mut ran = 0;
    for seed in 0..1500 {
        let mut db = db(&[format!("{}{START}fn main() {{\n{main}}}\n", written(seed))]);
        let view = db.sync();
        if accepted(view) {
            printed(view);
            ran += 1;
        }
    }
    assert!(ran > 50, "{ran}");
}
