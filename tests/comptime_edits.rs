//! Calls run while compiling (docs/comptime.md), asked again after random edits: of a database that is kept, of one that several
//! threads ask with the cache on disk, and of a second one on the same cache at the same time. Each has to say what a new
//! compiler says, though files of the cache are cut and changed on the way.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[expect(dead_code, reason = "written for the linker's tests, which use the rest")]
mod program;

use program::Rng;
use rok::cache::{Cache, Compiler, DEFAULT_CAP};
use rok::comptime::{Call, LIMITS, Limits, Value};
use rok::query::{CallId, Computed, Db, DefId, Namespace, QueryKind, View};
use rok::target::Target;

const SMALL: Limits = Limits { steps: 20_000, memory: 1 << 20, depth: 60 };
const _: () = assert!(SMALL.steps < LIMITS.steps);

const NAMES: [&str; 3] = ["a.rok", "m/b.rok", "z.rok"];
type Files = [String; 3];

/// How many functions there are at most, each with a second one of its name at times.
const FUNCTIONS: usize = 6;

/// Each form of the struct, with a value of it made of `n`.
const STRUCTS: [(&str, &str); 6] = [
    ("a: i64, b: bool", "a: n, b: n > 2"),
    ("b: bool, a: i64", "a: n, b: n > 1"),
    ("a: i64, b: bool, c: u64", "a: n, b: true, c: 7"),
    ("a: i64, b: i64", "a: n, b: 5"),
    ("a: i64, b: [i64; 3]", "a: n, b: [n, 1, 2]"),
    ("b: i64, a: i64", "a: 1, b: n"),
];

/// What a function can be: `@` a value of the struct, `C` a small number, and `f?` one of the functions.
const BODIES: [&str; 16] = [
    "(n: i64) -> i64 { n + C }",
    "(n: i64) -> i64 { if n > C { f?(n - 1) } else { f?(n) + C } }",
    "(n: i64) -> i64 { f?(n) * C }",
    "(n: i64) -> i64 { C / (n - C) }",
    "(n: i64) -> i64 { [1, 2, 3][n] + C }",
    "(n: i64) -> i64 { let s = @; f?(s) }",
    "(n: i64) -> i64 { if n > 100 { print_i64(n); } n }",
    "(n: i64) -> i64 { true }",
    "(n: i64) -> i64 { let s = @; s.a + C }",
    "(s: S) -> i64 { s.a * C }",
    "(s: S) -> S { s }",
    "(n: i64) -> S { @ }",
    "(n: i64) -> [S; 2] { [@, @] }",
    "(n: i64) -> i64 { let mut i = 0; while i < n { i += f?(i) + 1; } i }",
    "(n: i64) -> i64 { f?(n).a }",
    "(s: S) -> i64 { let n = s.a; f?(n) + C }",
];

#[derive(Clone)]
struct Function {
    file: usize,
    /// All but `fn` and its name.
    text: String,
    /// So many comments before it, and other spaces in it if that is odd.
    pad: usize,
}

struct World {
    /// By their number and whether it is the second of that name.
    functions: BTreeMap<(usize, bool), Function>,
    form: usize,
    struct_file: usize,
    has_struct: bool,
}

fn function(rng: &mut Rng) -> Function {
    // The plain ones more often.
    let n = BODIES.len() + 4;
    let mut text = String::new();
    for part in BODIES[rng.below(n) % BODIES.len()].split_inclusive(['?', 'C']) {
        let last = part.len() - 1;
        match &part[last..] {
            "?" => text += &format!("{}{}", &part[..last], rng.below(FUNCTIONS)),
            "C" => text += &format!("{}{}", &part[..last], rng.below(4)),
            _ => text += part,
        }
    }
    Function { file: rng.below(3), text, pad: 0 }
}

impl World {
    fn new(rng: &mut Rng) -> World {
        let functions = (0..FUNCTIONS).map(|k| ((k, false), function(rng))).collect();
        World { functions, form: 0, struct_file: 0, has_struct: true }
    }

    fn edit(&mut self, rng: &mut Rng) {
        let key = (rng.below(FUNCTIONS), false);
        match rng.below(14) {
            0..=4 => drop(self.functions.insert(key, function(rng))),
            5 | 6 => self.functions.entry(key).and_modify(|f| f.file = rng.below(3)).or_insert_with(|| function(rng)).pad = 0,
            7 => drop(self.functions.remove(&key)),
            8 => {
                // Two trade their names.
                let other = (rng.below(FUNCTIONS), false);
                if let (Some(a), Some(b)) = (self.functions.get(&key).cloned(), self.functions.get(&other).cloned()) {
                    self.functions.insert(key, b);
                    self.functions.insert(other, a);
                }
            }
            9 => self.form = rng.below(STRUCTS.len()),
            10 => self.struct_file = rng.below(3),
            11 => drop(self.functions.entry(key).and_modify(|f| f.pad += 1)),
            12 => {
                let second = (key.0, true);
                if self.functions.remove(&second).is_none() {
                    self.functions.insert(second, function(rng));
                }
            }
            _ => self.has_struct = !self.has_struct || rng.below(3) > 0,
        }
    }

    fn files(&self) -> Files {
        let (fields, value) = STRUCTS[self.form];
        let mut files = Files::default();
        if self.has_struct {
            files[self.struct_file] += &format!("struct S {{ {fields} }}\n");
        }
        for ((k, _), f) in &self.functions {
            let text = f.text.replace('@', &format!("S {{ {value} }}"));
            let text = if f.pad % 2 == 1 { text.replace(" + ", "  +  ") } else { text };
            files[f.file] += &format!("{}fn f{k}{text}\n", "// pad\n".repeat(f.pad));
        }
        files
    }
}

fn find(view: View<'_>, ns: Namespace, name: &str, nth: u32) -> Option<DefId> {
    let mut defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
    defs.find(|&d| {
        let key = view.def_key(d);
        (key.ns, key.name, key.nth) == (ns, name, nth)
    })
}

/// The arguments that each function is called with: numbers, and structs that fit some of the forms.
fn arguments(s: Option<DefId>) -> Vec<Value> {
    let n = Value::i64;
    let mut all = vec![n(0), n(3), n(150)];
    if let Some(s) = s {
        for fields in [[n(2), Value::bool(true)], [Value::bool(true), n(2)], [n(4), n(9)]] {
            all.push(Value::record(s, &fields).unwrap());
        }
    }
    all
}

/// All that a user sees of a call: its value and that one's bytes, or the error with every place.
fn said(view: View<'_>, id: CallId) -> Result<String, String> {
    let Computed(result) = view.comptime(id).unwrap();
    let name = |d: DefId| view.def_key(d).name;
    match result {
        Ok(v) => Ok(format!("{} {:?}", view.show_value(v, 500), v.bytes())),
        Err(f) => {
            let place = |(def, node, what)| (view.node_span(def, node).map(|(f, s)| (view.path(f).to_string(), s)), what);
            Err(format!("{} {:?}", f.message(&name), f.notes(&name).into_iter().map(place).collect::<Vec<_>>()))
        }
    }
}

/// A function's number, whether it is the first or second of its name, and the number of the argument.
type Key = (usize, u32, usize);
type Answers = BTreeMap<Key, Result<String, String>>;

struct Kept {
    db: Db,
    ids: BTreeMap<Key, CallId>,
    cache: Option<Arc<Cache>>,
    threads: usize,
}

impl Kept {
    fn new(threads: usize, folder: Option<&Path>) -> Kept {
        let mut db = Db::new();
        db.set_threads(threads);
        let cache = folder.map(|f| Arc::new(Cache::open(f, Compiler::named("edits"), DEFAULT_CAP).unwrap()));
        if let Some(cache) = &cache {
            db.set_store(cache.clone());
        }
        Kept { db, ids: BTreeMap::new(), cache, threads }
    }

    /// What it says of every call that there ever was, once the files are these.
    fn answers(&mut self, files: &Files) -> Answers {
        for (name, text) in NAMES.iter().zip(files) {
            if text.is_empty() {
                let _ = self.db.remove_source(name);
            } else {
                self.db.set_source(name, text.clone()).unwrap();
            }
        }
        let view = self.db.sync();
        let args = arguments(find(view, Namespace::Type, "S", 0));
        let mut new = Vec::new();
        for (k, nth) in (0..FUNCTIONS).flat_map(|k| [(k, 0), (k, 1)]) {
            let Some(def) = find(view, Namespace::Value, &format!("f{k}"), nth) else { continue };
            for (a, arg) in args.iter().enumerate().filter(|(a, _)| !self.ids.contains_key(&(k, nth, *a))) {
                new.push(((k, nth, a), Call { def, args: vec![arg.clone()], target: Target::AARCH64_MACOS, limits: SMALL }));
            }
        }
        for (key, call) in new {
            let id = self.db.call(call);
            self.ids.insert(key, id);
        }
        let view = self.db.sync();
        let ids: Vec<_> = self.ids.values().copied().collect();
        if self.threads > 1 {
            std::thread::scope(|scope| {
                for t in 0..self.threads {
                    let ids = &ids;
                    scope.spawn(move || (0..ids.len()).for_each(|i| drop(view.comptime(ids[(i + t * 7) % ids.len()]).map(|_| ()))));
                }
            });
        }
        self.ids.iter().map(|(&key, &id)| (key, said(view, id))).collect()
    }

    /// Writes what it has to disk. How many values it had from there.
    fn close(&self) -> u64 {
        self.cache.as_ref().unwrap().flush().unwrap();
        self.db.stats().get(QueryKind::Comptime).loaded
    }
}

fn all_files(folder: &Path) -> Vec<PathBuf> {
    let paths = fs::read_dir(folder).unwrap().map(|e| e.unwrap().path());
    let mut all: Vec<_> = paths.flat_map(|p| if p.is_dir() { all_files(&p) } else { vec![p] }).collect();
    all.sort();
    all
}

/// Cuts off some of the cache's files, and changes some bits in others.
fn damage(folder: &Path, rng: &mut Rng) -> usize {
    let mut damaged = 0;
    for path in all_files(folder) {
        let mut bytes = fs::read(&path).unwrap();
        if bytes.is_empty() || rng.below(2) == 0 {
            continue;
        }
        if rng.below(2) == 0 {
            bytes.truncate(rng.below(bytes.len()));
        } else {
            for _ in 0..5 {
                let i = rng.below(bytes.len());
                bytes[i] ^= 1 << rng.below(8);
            }
        }
        fs::write(&path, bytes).unwrap();
        damaged += 1;
    }
    damaged
}

/// How many programs it edits 30 times each, 6 or `ROK_COMPTIME_EDITS`: for a longer search, `ROK_COMPTIME_EDITS=300 cargo test
/// --release --test comptime_edits`.
#[test]
fn a_call_says_after_any_edit_what_a_new_compiler_says() {
    let count = std::env::var("ROK_COMPTIME_EDITS").ok().and_then(|n| n.parse().ok()).unwrap_or(6);
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("comptime-edits");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let (mut values, mut errors, mut loaded, mut damaged) = (0, 0, 0, 0);
    for seed in 0..count {
        let mut rng = Rng(seed * 7919 + 1);
        let mut world = World::new(&mut rng);
        let open = || [Kept::new(4, Some(&folder)), Kept::new(1, Some(&folder))];
        let mut plain = Kept::new(1, None);
        let mut on_disk = open();
        for step in 0..30 {
            let files = world.files();
            let [one, other] = &mut on_disk;
            let (one, other) = std::thread::scope(|scope| {
                let one = scope.spawn(|| one.answers(&files));
                let other = other.answers(&files);
                (one.join().unwrap(), other)
            });
            let expected = Kept::new(1, None).answers(&files);
            for (name, got) in [("kept", plain.answers(&files)), ("on threads", one), ("on the same cache", other)] {
                for (key, said) in &got {
                    let place = || format!("{name}, seed {seed}, step {step}, {key:?}\n{}", files.join("--\n"));
                    match expected.get(key) {
                        Some(right) => assert_eq!(said, right, "{}", place()),
                        // The function or the struct is gone since.
                        None => assert!(said.is_err(), "{said:?} {}", place()),
                    }
                }
                assert!(expected.keys().all(|k| got.contains_key(k)));
            }
            let right = expected.values().filter(|s| s.is_ok()).count();
            values += right;
            errors += expected.len() - right;
            (0..=rng.below(3)).for_each(|_| world.edit(&mut rng));
            if step % 7 == 6 {
                loaded += on_disk.iter().map(Kept::close).sum::<u64>();
                if rng.below(3) == 0 {
                    damaged += damage(&folder, &mut rng);
                }
                on_disk = open();
            }
        }
    }
    println!("{values} values, {errors} errors, {loaded} values from the cache, {damaged} of its files damaged");
    assert!(values > 1000 && errors > 1000 && loaded > 20 && damaged > 0, "{values}, {errors}, {loaded}, {damaged}");
    fs::remove_dir_all(&folder).unwrap();
}
