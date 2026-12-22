//! rok programs exported to Lean (src/verify/), and Lean's verdict on them: it accepts the models, runs them on many
//! inputs and gets what the interpreter gets, and checks a proof about one. The tests that need Lean are skipped with
//! a message when the `lean` of the version docs/verify.md names isn't installed. With `ROK_LEAN_RUNS=all` in the
//! environment, as in CI when the change needs Lean (ci-verdict.toml), a missing one is a failure.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use rok::mir::{Code, Limits, LocalId, Stop, Why, run, validate};
use rok::query::{Db, DefId, Namespace, View};
use rok::target::Target;
use rok::verify::{LEAN_VERSION, Names, PRELUDE, SourceNames, export};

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

// A result and a `&mut` parameter.
fn add_to(a: &mut i64, by: i64) -> i64 {
    *a += by;
    *a
}

fn added(x: i64, by: i64) -> i64 {
    let mut y = x;
    let r = add_to(&mut y, by);
    r * 3 + y
}

// A length that is a constant.
fn zeros(i: i64) -> i64 {
    let xs: &mut [i64] = alloc_array(10);
    xs[i] = i;
    xs[i] + 1
}

fn two(a: &mut i64, b: &mut i64) -> i64 {
    *a = 1;
    *b = 2;
    *a
}

// Two `&mut` to fields that are apart.
fn apart(x: i64) -> i64 {
    let mut p = Point { x: x, y: 5 };
    let r = two(&mut p.x, &mut p.y);
    r * 100 + p.x * 10 + p.y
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
    model_with(view, &SourceNames { view })
}

fn model_with(view: View<'_>, names: &dyn Names) -> String {
    let mut bodies = Vec::new();
    for (name, d) in functions(view) {
        let checked = view.type_check(d).unwrap();
        assert!(!checked.broken, "{name}: {:?}", checked.diagnostics);
        let body = view.mir(d).unwrap().body().unwrap_or_else(|| panic!("{name} has no MIR"));
        assert_eq!(validate(body), Ok(()));
        bodies.push((d, body));
    }
    export(&bodies, names).unwrap()
}

/// The `lean` to run, if one of the version the export is written for is installed: the one that `ROK_LEAN` names, which
/// has to be right; else a toolchain that elan installed; else a `lean` on `PATH`, but not elan's, which may download a
/// toolchain. A test never does.
fn lean() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let named = set("ROK_LEAN");
    let must = named.is_some() || std::env::var_os("ROK_LEAN_RUNS").is_some_and(|v| v == "all");
    let toolchain = set("ELAN_HOME")
        .or_else(|| set("HOME").map(|h| h.join(".elan")))
        .map(|elan| elan.join(format!("toolchains/leanprover--lean4---v{LEAN_VERSION}/bin/lean")));
    let on_path = std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).map(|d| d.join("lean"));
    let elans = |p: &PathBuf| p.parent().and_then(|d| std::fs::metadata(d.join("elan")).ok()).is_some();
    let installed = || toolchain.into_iter().filter(|p| p.is_file()).chain(on_path.filter(|p| p.is_file() && !elans(p))).next();
    let why = match named.or_else(installed) {
        None => format!("no Lean {LEAN_VERSION} in ~/.elan/toolchains or on PATH; docs/verify.md says how to install it"),
        Some(lean) => {
            let out = Command::new(&lean).arg("--version").output().unwrap_or_else(|e| panic!("{}: {e}", lean.display()));
            let version = String::from_utf8_lossy(&out.stdout).into_owned();
            if version.contains(&format!("version {LEAN_VERSION},")) {
                return Some(lean);
            }
            format!("the export is written for Lean {LEAN_VERSION}, and `{}` is {version}", lean.display())
        }
    };
    assert!(!must, "{why}; ROK_LEAN or ROK_LEAN_RUNS asks to run every test with Lean");
    eprintln!("skipped: {why}");
    None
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
        "def add_to (a «by» : i64) : M (i64 × i64) := do",
        "alloc 8 (10 : i64)",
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

/// The whole text of the model of `PROGRAM`, which CI, without Lean, compares: a change to the export shows here, and
/// the tests above check the new text with Lean where it is installed.
#[test]
fn the_model_of_the_test_program_is_the_stored_one() {
    let mut db = database(PROGRAM);
    let text = model(db.sync());
    if text != include_str!("verify/model.lean") {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("verify");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.lean"), &text).unwrap();
        panic!("the model isn't tests/verify/model.lean: if the change is right, copy {} there", dir.join("model.lean").display());
    }
}

/// Names that Lean or its keywords already have, for functions, structs, fields and locals.
const NAMES: &str = r"
struct List {
    repeat: i64,
}

struct Option {
    matches: i64,
}

struct String {
    using: i64,
}

struct Task {
    meta: i64,
}

struct Stream {
    public: i64,
}

struct Repr {
    x: i64,
}

struct Signs {
    i64: i64,
    Task: i64,
    _sizeOf_1: i64,
    _hyg: i64,
    of: Task,
}

fn id(until: i64) -> i64 {
    let elab = until;
    let initialize = elab;
    let suffices = initialize;
    let nonrec = suffices;
    let macro_rules = nonrec;
    let simproc = macro_rules;
    simproc
}

fn cast(l: List, o: Option, s: String, t: Task, st: Stream, r: Repr) -> i64 {
    l.repeat + o.matches + s.using + t.meta + st.public + r.x
}

fn instReprTask(x: i64) -> i64 {
    x * 2
}

fn flip(x: i64) -> i64 {
    instReprTask(id(x))
}

// `r` is `let mut` around a loop that returns.
fn _unsafe_rec(n: i64) -> i64 {
    let mut r = 0;
    while r < n {
        if r == 5 {
            return 1;
        }
        r += 1;
    }
    r
}

fn _root_(_hyg: i64) -> i64 {
    let s = Signs { i64: _hyg, Task: 1, _sizeOf_1: 2, _hyg: 3, of: Task { meta: 4 } };
    let _unsafe_rec_too = _unsafe_rec(s.i64) + s._sizeOf_1;
    _unsafe_rec_too * 10 + s._hyg + s.of.meta + s.Task
}

fn guard(x: i64) -> bool {
    x > 0
}

fn modify(x: i64) -> i64 {
    if guard(x) {
        return flip(x);
    }
    cast(List { repeat: x }, Option { matches: 1 }, String { using: 2 }, Task { meta: 3 }, Stream { public: 4 }, Repr { x: 6 })
}

fn main() -> i64 {
    modify(3) + modify(0 - 5) + _root_(4) * 100 + _root_(9) * 100000
}
";

#[test]
fn names_that_lean_has_already_are_the_models_own() {
    let mut db = database(NAMES);
    let text = model(db.sync());
    if let Some(lean) = lean() {
        let runs = "import Model\nopen Rok\n\n#eval IO.println (report Model.main)\n";
        let got = check(&lean, "names", &[("Model", &text), ("Runs", runs)]);
        assert_eq!(got, "ok 3806817\n");
    }
    for want in [
        "\nnamespace Model\n",
        "\nend Model\n",
        "structure List where\n  «repeat» : i64\n",
        "structure Repr₁ where\n",
        "def main : M i64 := do",
        "let «macro_rules»",
    ] {
        assert!(text.contains(want), "{want}\n\n{text}");
    }
}

/// A local without a name in the source is called `«_2»` in the model, by its number: a variable of that name is another.
#[test]
fn a_variable_called_like_a_local_without_a_name_is_its_own() {
    let program = "
struct S { x: i64 }
fn take(s: S) -> i64 { s.x }
fn f(a: i64) -> i64 {
    let _2 = S { x: a };
    let r = take(S { x: 5 });
    r + _2.x
}
";
    let mut db = database(program);
    let text = model(db.sync());
    assert!(text.contains("let «_2» : S := { x := 5 }"), "the program has no such clash any more:\n{text}");
    let Some(lean) = lean() else { return };
    let runs = "import Model\nopen Rok\n\n#eval IO.println (report (Model.f 100))\n";
    assert_eq!(check(&lean, "numbered", &[("Model", &text), ("Runs", runs)]), "ok 105\n", "{text}");
}

/// A function whose name is written `«by»` is as much taken as another, so a variable `by` can't hide it.
#[test]
fn a_variable_called_like_a_function_has_a_number() {
    let program = "
fn by(x: i64) -> i64 { x * 2 }
fn plain(x: i64) -> i64 { x * 3 }
fn f(a: i64) -> i64 {
    let twice = by(a);
    let by = twice + 1;
    let plain = plain(by);
    plain + by
}
";
    let mut db = database(program);
    let text = model(db.sync());
    for want in ["let twice : i64 ← «by» a\n", "let «by₁» : i64 ← twice.add 1\n", "let plain₁ : i64 ← plain «by₁»\n"] {
        assert!(text.contains(want), "{want}\n\n{text}");
    }
    let Some(lean) = lean() else { return };
    let runs = "import Model\nopen Rok\n\n#eval IO.println (report (Model.f 4))\n";
    assert_eq!(check(&lean, "hides", &[("Model", &text), ("Runs", runs)]), "ok 36\n", "{text}");
}

/// Prints each word that Lean reads as a keyword in a file that imports the prelude, as an exported one does.
const TOKENS: &str = r"
import Lean
open Lean

unsafe def main : IO Unit := do
  enableInitializersExecution
  initSearchPath (← findSysroot (← IO.appPath).toString)
  let env ← importModules #[{module := `Rok}] {} (loadExts := true)
  for t in (Parser.getTokenTable env).values do
    if t.all fun c => c.isAlphanum || c == '_' then IO.println t

#eval main
";

/// Lean's words: those that are always keywords, by its own table, and those that are only in some places, which are in no
/// table but in the source of its parser, which each toolchain has.
fn leans_words(lean: &Path) -> (BTreeSet<String>, BTreeSet<String>) {
    let printed = check(lean, "tokens", &[("Tokens", TOKENS)]);
    // `_` is no name in rok either.
    let always: BTreeSet<String> = printed.lines().filter(|w| *w != "_").map(str::to_owned).collect();
    let prefix = Command::new(lean).arg("--print-prefix").output().unwrap().stdout;
    let parser = Path::new(String::from_utf8(prefix).unwrap().trim()).join("src/lean/Lean/Parser");
    let mut sometimes = BTreeSet::new();
    for file in std::fs::read_dir(&parser).unwrap_or_else(|e| panic!("{}: {e}", parser.display())) {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "lean") {
            let text = std::fs::read_to_string(&path).unwrap();
            let after = text.split("nonReservedSymbol \"").skip(1);
            sometimes.extend(after.filter_map(|rest| rest.split('"').next()).map(|word| word.trim().to_owned()));
        }
    }
    for (words, some) in [(&always, ["if", "dbg_trace", "nat_lit"]), (&sometimes, ["assert", "rec", "erased"])] {
        assert!(some.iter().all(|w| words.contains(*w)), "not all of Lean's words were found: {words:?}");
    }
    (always, sometimes)
}

/// Names from the source, but `w3` is the word 3.
struct Words<'a> {
    source: SourceNames<'a>,
    words: Vec<&'a String>,
}

impl Words<'_> {
    fn word(&self, name: String) -> String {
        let nth = name.strip_prefix('w').and_then(|n| n.parse::<usize>().ok());
        nth.map_or(name, |n| self.words[n].clone())
    }
}

impl Names for Words<'_> {
    fn def(&self, def: DefId) -> String {
        self.word(self.source.def(def))
    }

    fn field(&self, of: DefId, i: u32) -> Option<String> {
        self.source.field(of, i).map(|name| self.word(name))
    }

    fn local(&self, def: DefId, local: LocalId) -> Option<String> {
        self.source.local(def, local).map(|name| self.word(name))
    }
}

/// A word `W` in each place where the export writes a name: a function, called as a statement, with a loop, and a field;
/// a struct; a parameter, and variables that are set once and more often.
const PLACES: [(&str, &str); 3] = [
    (
        "Functions",
        "
struct SN { W: i64 }
fn W(a: i64) { let mut i = a; while i < 3 { i += 1; } }
fn setN(s: &mut SN) { s.W += 1; }
fn callN(a: i64) -> i64 { W(a); let mut s = SN { W: a }; setN(&mut s); s.W + a }
",
    ),
    ("Structs", "struct W { x: i64 }\nfn getN(s: W) -> i64 { let mut t = s; t.x += 1; t.x }\nfn madeN(a: i64) -> W { W { x: a } }\n"),
    (
        "Locals",
        "
fn paramN(W: i64) -> i64 { W * W }
fn onceN(a: i64) -> i64 { let W = a + 1; W * W }
fn oftenN(a: i64) -> i64 { let mut W = a; while W < 9 { W += 1; } W = W * a; W }
",
    ),
];

/// Names that Lean, the prelude or the export gives a meaning, that they use for something of their own, or that a type has.
const AWKWARD: &str = "r out e v x n s f0 result carried state loop brk cont ret exit1 Out loop0 loop1 _0 _2 _9 _3x i8 i64 u8 u64 bool Bool \
    Unit Nat Int Vector Array Word Flow M Rok Model Stop Elems default pure throw load store len alloc report unreachable val ge lt add sub \
    bounds convert wrap toArray size get set mk rec recOn casesOn below noConfusion ctorIdx toCtorIdx sizeOf injEq _root_ _hyg _hygCtx \
    _unsafe_rec _private _impl _uniq _x _x_1 _f _f_1 _a _y _alt _jp _lam_0 _lam _boxed _spec _redArg _unary _mutual _eq_1 _inst _main __do_jp \
    __do_lift __r __s __x __ ___ _override _sunfold _init_ _closed_0 _sizeOf_1 _elam _cstage1 _cstage2 _rarg _inaccessible _match_1 match_1 \
    eq_1 eq_def fix_eq induct partial_correctness if by end do let rec assert theorem at from show fun match with return mut true false \
    decide instRepr instReprPoint Repr Inhabited DecidableEq not and or xor id main Eq List String Option some none";

/// How many programs get names from it.
const PROGRAMS: usize = 25;

/// One program with every name that a program can choose, `w0` to `w21`, and `entry`, which calls the others.
const NAMED: &str = "
struct w0 { w1: i64, w2: bool, w3: i64 }
struct w4 { w5: i64, w6: w0, w7: [i64; 2], w8: w0 }

fn w9(w10: i64) -> i64 {
    let mut w11 = 0;
    while w11 < w10 {
        if w11 == 5 { return 0 - 1; }
        w11 += 1;
    }
    w11 * 3
}

fn w12(w13: &mut w4, w14: i64) -> i64 {
    let mut w15 = 0;
    loop {
        if w15 == w14 { return w13.w5; }
        if w15 > 3 { break; }
        let mut w16 = w15;
        while w16 < 6 {
            if w16 == 4 { w13.w8.w1 += 1; break; }
            if w14 == 9 { return w16; }
            w16 += 1;
        }
        w13.w7[w15 & 1] += w14;
        w15 += 1;
    }
    w13.w6.w3 -= w14;
    if w13.w6.w2 { w13.w5 = w9(w14) + 2; }
    w15 + w13.w7[0]
}

fn entry(w17: i64, w18: i64) -> i64 {
    let w19 = w0 { w1: w17, w2: w17 > w18, w3: w18 };
    let mut w20 = w4 { w5: 7, w6: w19, w7: [w17, w18], w8: w0 { w1: 1, w2: true, w3: 2 } };
    let w21 = w12(&mut w20, w18);
    w9(w17) * 1000 + w21 * 100 + w20.w5 * 10 + w20.w6.w3 + w20.w7[1] - w20.w8.w1
}
";

/// One program under random names, the same word for several of them too: Lean accepts each model, and it gives what the program
/// does, so no name hides another.
#[test]
fn programs_with_awkward_names_run_in_lean_as_in_the_interpreter() {
    let mut rng = Rng(173);
    let mut db = database(NAMED);
    let view = db.sync();
    let entry = functions(view).into_iter().find(|(name, _)| name == "entry").unwrap().1;
    let inputs: Vec<[i64; 2]> = (0..12).map(|_| [(rng.next() % 9).cast_signed() - 1, (rng.next() % 11).cast_signed() - 1]).collect();
    let want: Vec<String> = inputs.iter().map(|args| interpreted(&view, entry, args)).collect();
    assert!(want.iter().collect::<BTreeSet<_>>().len() > 6, "{want:?}");
    let all: Vec<String> = AWKWARD.split_whitespace().map(str::to_owned).collect();
    let (mut text, mut runs) = (String::new(), String::from("import Model\nopen Rok\n"));
    for nth in 0..PROGRAMS {
        let words = (0..22).map(|_| &all[usize::try_from(rng.next()).unwrap() % all.len()]).collect();
        let one = model_with(view, &Words { source: SourceNames { view }, words });
        let (head, model) = one.split_once("\nnamespace Model\n").unwrap();
        if nth == 0 {
            text += head;
        }
        write!(text, "\nnamespace P{nth}\n{}end P{nth}\n", model.strip_suffix("end Model\n").unwrap()).unwrap();
        // Each by itself: Lean limits how long one may take.
        writeln!(runs, "\n#eval do\n  for args in ({inputs:?} : List (List Int)) do").unwrap();
        writeln!(runs, "    IO.println (report (P{nth}.entry (Word.wrap args[0]!) (Word.wrap args[1]!)))").unwrap();
    }
    let Some(lean) = lean() else { return };
    let got = check(&lean, "awkward", &[("Model", &text), ("Runs", &runs)]);
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got.len(), want.len() * PROGRAMS);
    for (nth, got) in got.chunks(want.len()).enumerate() {
        assert_eq!(got, want, "program {nth} of {text}");
    }
}

/// Whichever words the next version of Lean adds, this fails and names them.
#[test]
fn a_word_of_leans_can_be_any_name() {
    let Some(lean) = lean() else { return };
    let (always, sometimes) = leans_words(&lean);
    // Lean reads a keyword in `«»` as a name, so of those a few are enough to run it on; it is slow with all of them.
    let words: Vec<&String> = sometimes.iter().chain(always.difference(&sometimes)).collect();
    let few = sometimes.len() + 10;
    for (file, program) in PLACES {
        let text_of = |count: usize| {
            let all: String = (0..count).map(|n| program.replace('W', &format!("w{n}")).replace('N', &n.to_string())).collect();
            let mut db = database(&all);
            let view = db.sync();
            model_with(view, &Words { source: SourceNames { view }, words: words.clone() })
        };
        let text = text_of(words.len());
        let plain: Vec<&String> = always.iter().filter(|w| !text.contains(&format!("«{w}»"))).collect();
        assert!(plain.is_empty(), "Lean's keywords that KEYWORDS in src/verify/lean.rs doesn't have: {plain:?}");
        // If Lean refuses one of the others, it belongs in SOMETIMES there.
        check(&lean, "words", &[(file, &text_of(few))]);
    }
}

/// The calls that the export refuses, two references to one place with one of them `&mut`, are refused by borrow
/// checking first: from source, they never reach the MIR. src/verify/tests.rs has the export refuse them in MIR text.
#[test]
fn two_references_to_one_place_in_one_call_have_no_mir() {
    let callees = "
fn two(a: &mut i64, b: &mut i64) -> i64 {
    *a = 1;
    *b = 2;
    *a
}

fn one(a: &mut i64, b: &i64) -> i64 {
    *a = 1;
    *b
}
";
    for body in ["two(&mut y, &mut y)", "one(&mut y, &y)", "let r = &mut y;\none(r, &y)"] {
        let mut db = database(&format!("{callees}\nfn f(x: i64) -> i64 {{\nlet mut y = x;\n{body}\n}}\n"));
        let view = db.sync();
        let f = functions(view).into_iter().find(|(n, _)| n == "f").unwrap().1;
        assert!(view.mir(f).unwrap().body().is_none(), "{body}");
    }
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
                Why::DivideOverflow => "divideOverflow".into(),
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
        cases.extend([("added", vec![a, b]), ("zeros", vec![c % 12]), ("apart", vec![a])]);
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
    let mut checks = String::from("import Model\nopen Rok Model\n\n#eval do\n");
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
    for stop in ["overflow", "divideByZero", "divideOverflow", "shift", "conversion", "bounds", "arrayLength"] {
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
open Rok Model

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
    let mut checks = String::from("import Model\nopen Rok Model\n\n#eval do\n");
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
