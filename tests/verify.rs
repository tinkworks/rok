//! rok programs exported to Lean (src/verify/), and Lean's verdict on them: it accepts the models, runs them on many
//! inputs and gets what the interpreter gets, and checks a proof about one. The tests that need Lean are skipped with
//! a message when the `lean` of the version docs/verify.md names isn't installed, as in CI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use rok::mir::{Code, Limits, Stop, Why, run, validate};
use rok::query::{Db, DefId, Namespace, View};
use rok::target::Target;
use rok::verify::{LEAN_VERSION, PRELUDE, SourceNames, export};

/// Functions of each kind the export covers: integers and `bool`, structs, `if`, `loop`, calls and recursion, every
/// way to stop, `&mut` parameters, arrays and slices.
const PROGRAM: &str = r"
struct Point {
    x: i64,
    y: i64,
}

fn fib(n: i64) -> i64 {
    if n < 2 {
        return n;
    }
    fib(n - 1) + fib(n - 2)
}

fn clamp(x: i64, low: i64, high: i64) -> i64 {
    if x < low {
        return low;
    }
    if x > high {
        return high;
    }
    x
}

// How many primes there are up to `n`.
fn sieve(n: i64) -> i64 {
    let composite: &mut [bool] = alloc_array(n + 1);
    let mut count = 0;
    let mut i = 2;
    while i <= n {
        if !composite[i] {
            count += 1;
            let mut j = i * i;
            while j <= n {
                composite[j] = true;
                j += i;
            }
        }
        i += 1;
    }
    count
}

fn arith(a: i64, b: i64) -> i64 {
    let q = a / b;
    let r = a % b;
    let s = (a << (b & 63)) >> 1;
    q * 3 - r + s
}

fn shift(a: i64, b: i64) -> i64 {
    a << b
}

fn narrow(a: i64) -> i64 {
    let u = u64(a);
    i64(u) + 1
}

fn pick(a: i64, i: i64) -> i64 {
    let xs = [a, a + 1, a * 2, 7];
    xs[i]
}

fn total(xs: &[i64]) -> i64 {
    let mut sum = 0;
    let mut i = 0;
    while i < xs.len() {
        sum += xs[i];
        i += 1;
    }
    sum
}

fn sum3(a: i64, b: i64) -> i64 {
    let xs = [a, b, a - b];
    total(&xs)
}

fn bump(p: &mut Point, by: i64) {
    p.x += by;
    let mut i = 0;
    loop {
        if i == by {
            return;
        }
        if i > 3 {
            break;
        }
        p.y = p.y * 2;
        i += 1;
    }
    p.y += 1;
}

fn moved(x: i64, by: i64) -> i64 {
    let mut p = Point { x: x, y: 1 };
    bump(&mut p, by);
    p.x - p.y
}

fn even(n: i64) -> bool {
    if n == 0 {
        return true;
    }
    odd(n - 1)
}

fn odd(n: i64) -> bool {
    if n == 0 {
        return false;
    }
    even(n - 1)
}

fn first_over(limit: i64) -> i64 {
    let mut i = 0;
    let mut found = 0 - 1;
    while i < 10 {
        let mut j = 0;
        while j < 10 {
            if i * j > limit {
                found = i * 10 + j;
                break;
            }
            j += 1;
        }
        if found >= 0 {
            break;
        }
        i += 1;
    }
    found
}
";

fn database(text: &str) -> Db {
    let mut db = Db::new();
    db.set_threads(1);
    db.set_source("verify.rok", text.to_string()).unwrap();
    db
}

fn functions(view: View<'_>) -> Vec<(String, DefId)> {
    let defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
    defs.filter(|&d| view.def_key(d).ns == Namespace::Value).map(|d| (view.def_key(d).name.to_string(), d)).collect()
}

/// The Lean text of every function of a program, which has to have no error.
fn model(view: View<'_>) -> String {
    let mut bodies = Vec::new();
    for (name, d) in functions(view) {
        let checked = view.type_check(d).unwrap();
        assert!(!checked.broken, "{name}: {:?}", checked.diagnostics);
        let body = view.mir(d).unwrap().body().unwrap_or_else(|| panic!("{name} has no MIR"));
        assert_eq!(validate(body), Ok(()));
        bodies.push((d, body));
    }
    export(&bodies, &SourceNames { view }).unwrap()
}

/// The `lean` to run, if it is the version the export is written for.
fn lean() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(|h| Path::new(&h).join(".elan/bin/lean"));
    let found = ["lean".into()].into_iter().chain(home).find(|p: &PathBuf| Command::new(p).arg("--version").output().is_ok());
    let Some(lean) = found else {
        eprintln!("skipped: no `lean` on PATH or in ~/.elan/bin; docs/verify.md says how to install Lean {LEAN_VERSION}");
        return None;
    };
    let version = String::from_utf8_lossy(&Command::new(&lean).arg("--version").output().unwrap().stdout).into_owned();
    if !version.contains(&format!("version {LEAN_VERSION}")) {
        eprintln!("skipped: the export is written for Lean {LEAN_VERSION}, and `{}` is {version}", lean.display());
        return None;
    }
    Some(lean)
}

/// Writes the prelude and `files` to a folder of their own and runs Lean on the last one; its output.
fn check(lean: &Path, test: &str, files: &[(&str, &str)]) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("verify").join(test);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Rok.lean"), PRELUDE).unwrap();
    let mut all = vec![("Rok", PRELUDE)];
    all.extend(files.iter().copied());
    let mut output = String::new();
    for (n, (name, text)) in all.iter().enumerate() {
        let source = dir.join(format!("{name}.lean"));
        std::fs::write(&source, text).unwrap();
        let mut cmd = Command::new(lean);
        cmd.env("LEAN_PATH", &dir).current_dir(&dir);
        if n + 1 < all.len() {
            cmd.arg("-o").arg(dir.join(format!("{name}.olean")));
        }
        let done = cmd.arg(&source).output().unwrap();
        output = String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "Lean refused {}:\n{output}\n{text}", source.display());
    }
    output
}

#[test]
fn the_export_is_the_same_each_time_and_names_what_the_source_names() {
    let mut db = database(PROGRAM);
    let first = model(db.sync());
    let mut again = database(PROGRAM);
    assert_eq!(model(again.sync()), first);
    for expected in [
        "def fib (n : i64) : M i64 := do",
        "def clamp (x low high : i64) : M i64 := do",
        "def bump (p : Point) («by» : i64) : M Point := do",
        "def sieve.loop0 (n : i64) (composite : Array Bool) (count i : i64) : M (Flow (Array Bool × i64 × i64) i64) := do",
        "structure Point where\n  x : i64\n  y : i64\n",
    ] {
        assert!(first.contains(expected), "{expected}\n\n{first}");
    }
    assert_eq!(first.matches("\ndef fib ").count(), 1, "{first}");
}

#[test]
fn lean_accepts_the_model_of_each_function() {
    let mut db = database(PROGRAM);
    let text = model(db.sync());
    let Some(lean) = lean() else { return };
    check(&lean, "accepts", &[("Model", &text)]);
}

/// What the interpreter says a call gives, as the prelude's `report` writes it.
fn interpreted(code: &dyn Code, def: DefId, args: &[i64]) -> String {
    let bytes: Vec<[u8; 8]> = args.iter().map(|a| a.to_le_bytes()).collect();
    let args: Vec<&[u8]> = bytes.iter().map(|b| &b[..]).collect();
    let done = run(code, &Target::AARCH64_MACOS, Limits::default(), def, &args);
    match done.result {
        Ok(bytes) if bytes.len() == 8 => format!("ok {}", i64::from_le_bytes(bytes.try_into().unwrap())),
        Ok(bytes) if bytes.len() == 1 => format!("ok {}", bytes[0] == 1),
        Ok(bytes) => panic!("a result of {} bytes", bytes.len()),
        Err(Stop::Panic { why, .. }) => format!(
            "stop Rok.Stop.{}",
            match why {
                Why::Overflow => "overflow".into(),
                Why::DivideByZero => "divideByZero".into(),
                Why::Shift => "shift".into(),
                Why::Conversion => "conversion".into(),
                Why::Bounds { index, len } => format!("bounds {index} {len}"),
                Why::ArrayLength => "arrayLength".into(),
            }
        ),
        Err(other) => panic!("the interpreter stopped: {other:?}"),
    }
}

/// `SplitMix64`, for inputs that are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Mostly small numbers, and the ends of the type.
    fn int(&mut self) -> i64 {
        const EDGES: [i64; 6] = [0, 1, -1, i64::MIN, i64::MAX, 63];
        let r = self.next();
        match r % 4 {
            0 => EDGES[usize::try_from(r / 4 % 6).unwrap()],
            1 => r.cast_signed(),
            _ => (r % 41).cast_signed() - 20,
        }
    }
}

#[test]
fn the_model_runs_as_the_interpreter_does_stops_included() {
    let mut db = database(PROGRAM);
    let view = db.sync();
    let text = model(view);
    let mut rng = Rng(19);
    let mut cases: Vec<(&str, Vec<i64>)> = Vec::new();
    cases.extend((-3..=20).map(|n| ("fib", vec![n])));
    cases.extend((-3..=300).step_by(7).map(|n| ("sieve", vec![n])));
    cases.push(("sieve", vec![i64::MAX]));
    for _ in 0..60 {
        let (a, b, c) = (rng.int(), rng.int(), rng.int());
        cases.extend([("clamp", vec![a, b, c]), ("arith", vec![a, b]), ("narrow", vec![a]), ("shift", vec![a, b % 70])]);
        cases.push(("pick", vec![a, b % 6]));
        cases.extend([("sum3", vec![a, b]), ("moved", vec![a, b % 8]), ("first_over", vec![b % 90])]);
    }
    cases.extend([("arith", vec![i64::MIN, -1]), ("arith", vec![5, 0]), ("arith", vec![1, 64]), ("even", vec![7])]);
    // Each function's inputs as one list of `Int`s, which Lean reads much faster than as many `#eval`s.
    let mut groups: Vec<(&str, Vec<Vec<i64>>)> = Vec::new();
    for (f, args) in cases {
        match groups.iter_mut().find(|(g, _)| *g == f) {
            Some((_, all)) => all.push(args),
            None => groups.push((f, vec![args])),
        }
    }
    let defs = functions(view);
    let mut checks = String::from("import Model\nopen Rok\n\n#eval do\n");
    let mut want = Vec::new();
    for (f, all) in &groups {
        let def = defs.iter().find(|(n, _)| n == f).unwrap().1;
        want.extend(all.iter().map(|args| format!("{f}{args:?}: {}", interpreted(&view, def, args))));
        let given: Vec<String> = (0..all[0].len()).map(|i| format!("(Word.wrap args[{i}]!)")).collect();
        let lists: Vec<String> = all.iter().map(|args| format!("{args:?}")).collect();
        writeln!(checks, "  for args in ([{}] : List (List Int)) do", lists.join(", ")).unwrap();
        writeln!(checks, "    IO.println (s!\"{f}{{args}}: \" ++ report ({f} {}))", given.join(" ")).unwrap();
    }
    let Some(lean) = lean() else { return };
    let got = check(&lean, "runs", &[("Model", &text), ("Runs", &checks)]);
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got.len(), want.len(), "{}", got.join("\n"));
    // Every way to stop is among them.
    for stop in ["overflow", "divideByZero", "shift", "conversion", "bounds", "arrayLength"] {
        assert!(want.iter().any(|w| w.contains(&format!("stop Rok.Stop.{stop}"))), "no case stops for {stop}");
    }
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(*g, w, "the model and the interpreter differ");
    }
}

#[test]
fn a_proof_that_clamp_gives_a_number_between_its_bounds_checks() {
    let mut db = database(PROGRAM);
    let text = model(db.sync());
    let proof = "\
import Model
open Rok

/-- Whenever `clamp` gives a result, and `low ≤ high`, the result is between them. It never stops, either. -/
theorem clamp_between (x low high : i64) (h : low ≤ high) :
    ∃ r, clamp x low high = pure r ∧ low ≤ r ∧ r ≤ high := by
  simp only [clamp]
  split
  · exact ⟨low, rfl, Word.le_def.2 (Int.le_refl _), h⟩
  · split
    · exact ⟨high, rfl, h, Word.le_def.2 (Int.le_refl _)⟩
    · rename_i h1 h2
      refine ⟨x, rfl, ?_, ?_⟩ <;> simp only [Word.lt_def, Word.le_def] at * <;> omega
";
    let Some(lean) = lean() else { return };
    let output = check(&lean, "proof", &[("Model", &text), ("Proof", proof)]);
    assert!(!output.contains("sorry"), "{output}");
}

/// What `find` of tests/mir/exits.mir and the structs of tests/mir/structs.mir give, called on numbers.
const WRAPPERS: &str = "
fn find_in(_0: i64, _1: i64, _2: i64, _3: i64, _4: i64) -> i64 {
  live _5: [i64; 4]
  _5 = make(_0, _1, _2, _3)
  %0 = ref _5
  %1 = coerce %0 to &[i64]
  %2 = call find(%1, _4)
  return %2
}

fn moved_x(_0: i64, _1: i64) -> i64 {
  live _2: Point
  _2 = make(_0, 7u8, 3i64)
  live _3: Point
  _3 = call moved(_2, _1)
  %0 = load _3.0
  return %0
}

fn pair_sum(_0: i64, _1: i64) -> i64 {
  live _2: Point
  _2 = make(_0, 1u8, _1)
  live _3: [Point; 2]
  _3 = make(_2, _2)
  live _4: Pair
  _4 = make(_2, _3, true)
  _4.1[0u64].2 = _1
  _4.1[1u64] = copy _4.0
  %0 = call sum(_4)
  return %0
}
";

#[test]
fn exits_and_structs_from_the_mir_text_run_in_lean_as_in_the_interpreter() {
    let without_main = |text: &str| text[..text.find("fn main()").unwrap()].to_string();
    let text = without_main(include_str!("mir/exits.mir")) + &without_main(include_str!("mir/structs.mir")) + WRAPPERS;
    let program = rok::mir::parse(&text).unwrap();
    let bodies: Vec<_> = program.bodies.iter().map(|(d, b)| (*d, b)).collect();
    let lean_text = export(&bodies, &program).unwrap();
    let mut rng = Rng(12);
    let mut checks = String::from("import Model\nopen Rok\n\n#eval do\n");
    let mut want = Vec::new();
    for (f, arity) in [("find_in", 5), ("moved_x", 2), ("pair_sum", 2)] {
        let def = program.def(f).unwrap();
        let mut all = Vec::new();
        for _ in 0..40 {
            let args: Vec<i64> = (0..arity).map(|_| if f == "find_in" { (rng.next() % 12).cast_signed() - 1 } else { rng.int() }).collect();
            want.push(format!("{f}{args:?}: {}", interpreted(&program, def, &args)));
            all.push(format!("{args:?}"));
        }
        let given: Vec<String> = (0..arity).map(|i| format!("(Word.wrap args[{i}]!)")).collect();
        writeln!(checks, "  for args in ([{}] : List (List Int)) do", all.join(", ")).unwrap();
        writeln!(checks, "    IO.println (s!\"{f}{{args}}: \" ++ report ({f} {}))", given.join(" ")).unwrap();
    }
    assert!(want.iter().any(|w| w.ends_with(": ok -1")) && want.iter().any(|w| w.contains("overflow")), "{want:?}");
    let Some(lean) = lean() else { return };
    let got = check(&lean, "exits", &[("Model", &lean_text), ("Runs", &checks)]);
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}
