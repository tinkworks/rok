//! The query core (#4): memoised queries with their dependencies, revisions, and early cutoff when a
//! result is unchanged; definitions, the file's top-level items, are the keys. Results are
//! named by content so a store shared between worktrees can hold them (#13), and every query is
//! counted, and sampled for time, as it runs (#15). The design is in docs/query.md.

mod build_id;
mod codegen;
mod comptime;
mod db;
mod engine;
mod hash;
mod mir;
#[cfg(test)]
mod model;
mod names;
#[cfg(test)]
mod probe;
mod queries;
mod stats;
mod store;
mod text;
mod threads;

pub use build_id::NoBuildId;
pub(crate) use build_id::is_running;
pub use codegen::{CODE_TARGET, Generated, NoCode, symbol_name};
pub use comptime::{CallId, Computed};
pub(crate) use db::nearer;
pub use db::{BadPath, Db, DefId, DefKey, FileId, Items, KeyName, Namespace, Note, QueryKind, ResultKey, Revision, Shown, ShownFix, View};
pub use engine::Cycle;
pub use hash::{ContentHash, StableHasher, hash_str};
#[cfg(test)]
pub(crate) use queries::Stage;
pub use queries::{DefSyntax, DefSyntaxData, Form, Parsed};
pub use stats::{DEFAULT_SAMPLE_EVERY, QueryStats, Stats};
pub use store::Store;
pub use text::Text;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    use super::build_id::BuildId;
    use super::probe::Uses;
    use super::store::tests::MemStore;
    use super::*;
    use crate::syntax::{Event, Kind, NodeId, Tree, lex, parse};
    use crate::testgen::{self, cases, damaged_cases, typed};

    mod moves;

    /// `SplitMix64`: enough randomness for test input, and no dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(n.max(1)).unwrap()).unwrap()
        }

        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[self.below(xs.len())]
        }
    }

    /// A function that calls the one before it, as in bench/README.md's program.
    fn function(i: usize) -> String {
        // Every eighth item is a struct.
        let prev = i.saturating_sub(if i.is_multiple_of(8) { 2 } else { 1 });
        format!(
            "// f{i} folds b into a.
fn f{i}(a: i64, b: &mut [i64]) -> i64 {{
    let mut x = a * 3 + {i};
    while x > 0 {{
        b[x % 4] = b[x % 4] + x;
        x = x - f{prev}(x / 2, b);
    }}
    if x == 0 {{ return 1; }} else {{ x }}
}}

"
        )
    }

    fn program(items: usize) -> String {
        (0..items).map(|i| if i % 8 == 7 { format!("struct P{i} {{ x: i64, ok: bool }}\n\n") } else { function(i) }).collect()
    }

    /// A random program whose names repeat, so that keys need `nth`.
    fn random_program(rng: &mut Rng) -> String {
        let mut out = String::new();
        for _ in 0..rng.below(12) {
            let name = rng.pick(&["a", "b", "c", "f1", "f2", "S"]);
            if rng.below(4) == 0 {
                out.push_str(&format!("struct {name} {{ x: i64, y: [u64; 2] }}\n"));
            } else {
                let n = rng.below(100);
                let [callee, then] = [(); 2].map(|()| rng.pick(&["a", "b", "f1", "f2", "f7"]));
                out.push_str(&format!(
                    "fn {name}(n: i64) -> i64 {{\n    let x = n + {n};\n    print(\"{n}\");\n    if x > 9 {{ {callee}(x) }} else {{ {then}({n}) }}\n}}\n"
                ));
            }
            if rng.below(3) == 0 {
                out.push_str("// between\n");
            }
        }
        out
    }

    /// One random edit: a digit changed (a literal, or a name: `f1` to `f2`), a piece of the language
    /// put in, a range taken out, or a range copied elsewhere.
    fn edit(rng: &mut Rng, text: &str) -> String {
        let mut t = text.to_string();
        // A byte offset on a character's boundary: "é" is two bytes.
        let at = |rng: &mut Rng, t: &str| (0..=rng.below(t.len().saturating_add(1))).rev().find(|&i| t.is_char_boundary(i)).unwrap_or(0);
        let end = |t: &str, i: usize| (i..=t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(t.len());
        match rng.below(4) {
            0 => {
                let digits: Vec<usize> = t.bytes().enumerate().filter(|(_, b)| b.is_ascii_digit()).map(|(i, _)| i).collect();
                if !digits.is_empty() {
                    let i = digits[rng.below(digits.len())];
                    let d = rng.pick(&["0", "1", "2", "7", "9"]);
                    t.replace_range(i..=i, d);
                }
            }
            1 => {
                let piece = rng.pick(&[
                    "fn g(a: i64) -> i64 { a }\n",
                    "struct S { x: i64 }\n",
                    "fn a() {}\n",
                    "{",
                    "}",
                    "fn ",
                    "struct",
                    " ",
                    "\n",
                    "// c\n",
                    "/*",
                    "*/",
                    ";",
                    "let y = 1;",
                    "f1(",
                    ")",
                    "é",
                ]);
                let i = at(rng, &t);
                t.insert_str(i, piece);
            }
            2 => {
                let i = at(rng, &t);
                let j = end(&t, i.saturating_add(rng.below(30)).min(t.len()));
                t.replace_range(i..j, "");
            }
            _ => {
                let i = at(rng, &t);
                let j = end(&t, i.saturating_add(rng.below(80)).min(t.len()));
                let piece = t[i..j].to_string();
                let k = at(rng, &t);
                t.insert_str(k, &piece);
            }
        }
        t
    }

    /// One definition: its key, its text, and what the queries say of it and read, by name.
    type DefRow = (String, Option<String>, Vec<String>);
    type Snapshot = BTreeMap<String, (Option<Tree>, Vec<DefRow>)>;

    const PER_DEF: [QueryKind; 9] = [
        QueryKind::DefForm,
        QueryKind::DefParse,
        QueryKind::Signature,
        QueryKind::Resolve,
        QueryKind::TypeCheck,
        QueryKind::BorrowCheck,
        QueryKind::Mir,
        QueryKind::Codegen,
        QueryKind::Uses,
    ];

    fn show<T: std::fmt::Debug>(view: View<'_>, result: Result<T, Cycle>) -> String {
        match result {
            Ok(value) => format!("{value:?}"),
            Err(cycle) => format!("cycle {:?}", cycle.queries(view)),
        }
    }

    /// Everything the queries say about the workspace, with every result's name and dependency list, by key
    /// rather than by index, so that two databases can be compared.
    fn snapshot(view: View<'_>) -> Snapshot {
        let mut out = BTreeMap::new();
        for &file in view.files() {
            let tree = view.parse_file(file).unwrap().tree.as_ref().map(|t| (**t).clone());
            let mut rows = Vec::new();
            let names = view.names(file).unwrap();
            rows.push((format!("{names:?}"), None, view.deps(QueryKind::Names, file.0)));
            for &def in view.items(file).defs.iter() {
                let mut said = vec![
                    // First, so that what it reads is brought up to date through it.
                    show(view, view.uses(def)),
                    view.said(QueryKind::Codegen, def).to_string(),
                    view.said(QueryKind::BorrowCheck, def).to_string(),
                    view.mir(def).unwrap().body().map_or("no MIR", |_| "MIR").into(),
                    view.said(QueryKind::Mir, def).to_string(),
                    view.said(QueryKind::TypeCheck, def).to_string(),
                    view.said(QueryKind::Resolve, def).to_string(),
                    view.said(QueryKind::Signature, def).to_string(),
                    view.result_name::<Uses>(def).unwrap().to_string(),
                    view.result_name::<super::codegen::Codegen>(def).unwrap().to_string(),
                    view.content_key(&ResultKey::Resolve(def)).unwrap().to_string(),
                    view.content_key(&ResultKey::TypeCheck(def)).unwrap().to_string(),
                ];
                for d in view.type_check(def).unwrap().diagnostics.iter().chain(&view.borrow_check(def).unwrap().diagnostics) {
                    let shown = view.show(def, d).unwrap();
                    let place = |n: &Note| format!("{} {:?} {}", view.path(n.file), n.span, n.message);
                    said.push(format!(
                        "{} {} {:?}",
                        shown.code.as_str(),
                        place(&shown.main),
                        shown.related.iter().map(place).collect::<Vec<_>>()
                    ));
                }
                let syntax = view.def_syntax(def).unwrap();
                for kind in PER_DEF {
                    said.push(format!("{}: {:?}", kind.name(), view.deps(kind, def.0)));
                }
                rows.push((format!("{:?}", view.def_key(def)), syntax.0.as_ref().map(|d| d.text.to_string()), said));
            }
            out.insert(view.path(file).to_string(), (tree, rows));
        }
        out
    }

    /// Every thread asks for everything, each in an order of its own, all at once.
    fn ask_all(view: View<'_>, threads: usize, rng: &mut Rng) {
        let start = Barrier::new(threads);
        let seeds: Vec<u64> = (0..threads).map(|_| rng.next()).collect();
        std::thread::scope(|scope| {
            for seed in seeds {
                let start = &start;
                scope.spawn(move || {
                    let mut rng = Rng(seed);
                    let mut defs: Vec<DefId> = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied()).collect();
                    for i in (1..defs.len()).rev() {
                        defs.swap(i, rng.below(i + 1));
                    }
                    start.wait();
                    for def in defs {
                        // Ends in a cycle for some.
                        let _ = view.uses(def);
                        view.codegen(def).unwrap();
                        view.mir(def).unwrap();
                    }
                });
            }
        });
    }

    fn cold(files: &BTreeMap<String, String>) -> Db {
        let mut db = Db::new();
        db.set_threads(1);
        for (path, text) in files {
            db.set_source(path, text.clone()).unwrap();
        }
        db
    }

    /// A database with one file, `a.rok`, and its definitions.
    fn one_file(text: &str) -> (Db, Vec<DefId>) {
        let mut db = Db::new();
        db.set_source("a.rok", text.to_string()).unwrap();
        let defs = db.sync().items(FileId(0)).defs.to_vec();
        (db, defs)
    }

    /// Sets the file of [`one_file`] and checks everything.
    fn check(db: &mut Db, text: &str) {
        db.set_source("a.rok", text.to_string()).unwrap();
        db.sync().check();
    }

    fn delta(db: &Db, before: &Stats, kind: QueryKind) -> QueryStats {
        db.stats().get(kind) - before.get(kind)
    }

    /// The kinds of work that can't depend on the number of threads. What was timed can.
    fn work(db: &Db) -> Vec<(&'static str, [u64; 5])> {
        db.stats().iter().map(|(k, s)| (k.name(), [s.hits, s.verified, s.loaded, s.executed, s.cut_off])).collect()
    }

    /// Random edits, with files added and removed, on 1, 2 and 8 threads and with a store that other
    /// workspaces filled: every result, name and dependency list is a cold build's on one thread.
    /// In four tests, since one took over 30 s on a slow machine.
    #[test]
    fn model_random_edits_give_what_a_cold_build_gives_1() {
        random_edits_give_what_a_cold_build_gives(0..10);
    }

    #[test]
    fn model_random_edits_give_what_a_cold_build_gives_2() {
        random_edits_give_what_a_cold_build_gives(10..20);
    }

    #[test]
    fn model_random_edits_give_what_a_cold_build_gives_3() {
        random_edits_give_what_a_cold_build_gives(20..30);
    }

    #[test]
    fn model_random_edits_give_what_a_cold_build_gives_4() {
        random_edits_give_what_a_cold_build_gives(30..40);
    }

    /// On any number of threads.
    fn random_edits_give_what_a_cold_build_gives(seeds: std::ops::Range<u64>) {
        let store = Arc::new(MemStore::default());
        let (mut cycles, mut loaded) = (0usize, [0; 4]);
        let (mut wrong, mut right, mut lowered) = (0, 0, 0);
        for seed in seeds {
            let mut rng = Rng(seed);
            let mut files = BTreeMap::new();
            let mut dbs = [1, 2, 8, 8].map(|threads| {
                let mut db = Db::new();
                db.set_threads(threads);
                db.patience = Duration::ZERO;
                (threads, db)
            });
            dbs[3].1.set_store(store.clone());
            for step in 0..30 {
                let path = format!("src/m{}.rok", rng.below(4));
                match files.get(&path) {
                    Some(_) if rng.below(6) == 0 => {
                        files.remove(&path);
                        for (_, db) in &mut dbs {
                            assert!(db.remove_source(&path).unwrap());
                        }
                    }
                    old => {
                        let text = old.map_or_else(String::new, |t: &String| edit(&mut rng, t));
                        // A program that checks, so that edits make errors of it, or one with names that repeat.
                        let new = |rng: &mut Rng| match rng.below(3) {
                            0 => random_program(rng),
                            _ => typed(rng.next() % 1000).files.swap_remove(0),
                        };
                        let text = if old.is_none() { new(&mut rng) } else { text };
                        for (_, db) in &mut dbs {
                            db.set_source(&path, text.clone()).unwrap();
                        }
                        files.insert(path, text);
                    }
                }
                // Not every revision is looked at, so memos are checked across several edits too.
                if rng.below(3) == 0 && step != 29 {
                    continue;
                }
                let want = snapshot(cold(&files).sync());
                cycles += want.values().flat_map(|f| &f.1).filter(|r| r.2[0].starts_with("cycle")).count();
                lowered += want.values().flat_map(|f| &f.1).filter(|r| r.2.iter().any(|s| s == "MIR")).count();
                let defs = want.values().flat_map(|f| &f.1).filter(|r| r.1.is_some());
                defs.for_each(|r| *if r.2.iter().any(|s| s.starts_with('R')) { &mut wrong } else { &mut right } += 1);
                for (threads, db) in &mut dbs {
                    let view = db.sync();
                    match rng.below(4) {
                        0 => drop(view.check()),
                        1 => drop(view.lower()),
                        _ => {}
                    }
                    ask_all(view, *threads, &mut rng);
                    assert!(snapshot(view) == want, "seed {seed} step {step} threads {threads}: {files:?}");
                }
            }
            for (sum, kind) in loaded.iter_mut().zip([QueryKind::Uses, QueryKind::Resolve, QueryKind::TypeCheck, QueryKind::Codegen]) {
                *sum += dbs[3].1.stats().get(kind).loaded;
            }
        }
        // The programs reach what this is about.
        assert!(cycles > 25, "{cycles} definitions in cycles");
        assert!(loaded[..3].iter().all(|&n| n > 10), "{loaded:?} results found in the store");
        // Few edits lead back to a MIR that was there, and whose code wasn't still in the memo.
        assert!(loaded[3] > 0, "{loaded:?} results found in the store");
        assert!(wrong > 125 && right > 125, "{wrong} definitions with errors and {right} without");
        assert!(lowered > 125, "{lowered} definitions with MIR");
    }

    /// Each query runs once a revision however many threads want it, and what runs, is checked and is cut off
    /// is the same.
    #[test]
    fn the_work_done_is_the_same_on_any_number_of_threads() {
        for seed in 0..20 {
            let done = [1, 2, 8].map(|threads| {
                let mut rng = Rng(seed);
                let mut db = Db::new();
                db.set_threads(threads);
                db.patience = Duration::ZERO;
                let mut text = random_program(&mut rng) + &program(20);
                for _ in 0..20 {
                    db.set_source("a.rok", text.clone()).unwrap();
                    db.sync().check();
                    text = edit(&mut rng, &text);
                }
                work(&db)
            });
            assert_eq!(done[0], done[1], "seed {seed}");
            assert_eq!(done[0], done[2], "seed {seed}");
        }
    }

    /// Brought up to date in place, or in a copy if someone holds the tree: theirs stays what it was.
    #[test]
    fn an_edit_updates_the_files_tree_and_no_one_elses() {
        let texts = ["fn a() {}\nfn b() { 1 }\n", "fn a() {}\nfn b() { 1 + 2 }\n", "fn a() { /* }\nfn b() { 1 + 2 }\n", "fn b() {}"];
        for held in [false, true] {
            let mut db = Db::new();
            let mut at = None;
            for text in texts.iter().chain(texts.iter().rev()) {
                db.set_source("a.rok", (*text).into()).unwrap();
                let file = db.sync().parse_file(FileId(0)).unwrap();
                let tree = file.tree.as_ref().unwrap();
                assert_eq!(**tree, parse(text).unwrap(), "{text:?}");
                let now = std::sync::Arc::as_ptr(tree);
                if let Some((before, old)) = at.replace((now, held.then(|| file.clone()))) {
                    let old: Option<Parsed> = old;
                    // The last text comes twice in a row, which is no edit.
                    let same = old.as_ref().is_some_and(|old| *old.text == **text);
                    assert_eq!(before == now, !held || same, "{text:?}");
                    if let Some(old) = old {
                        assert_eq!(**old.tree.as_ref().unwrap(), parse(&old.text).unwrap());
                    }
                }
            }
        }
    }

    #[test]
    fn an_edit_in_one_body_runs_only_that_definitions_queries() {
        for threads in [1, 8] {
            let text = program(100);
            let (mut db, defs) = one_file(&text);
            db.set_threads(threads);
            db.patience = Duration::ZERO;
            assert_eq!(db.sync().check(), 100);
            let before = db.stats();

            check(&mut db, &text.replacen("let mut x = a * 3 + 50;", "let mut x = a * 3 + 5000;", 1));

            for (kind, ran) in [
                (QueryKind::ParseFile, 1),
                (QueryKind::Items, 1),
                (QueryKind::DefForm, 1),
                (QueryKind::Signature, 1),
                (QueryKind::Resolve, 1),
                (QueryKind::TypeCheck, 1),
                (QueryKind::BorrowCheck, 1),
            ] {
                assert_eq!(delta(&db, &before, kind).executed, ran, "{}", kind.name());
            }
            // The items didn't change, so nothing that reads the list runs; nor did the signature.
            assert_eq!(delta(&db, &before, QueryKind::Items).cut_off, 1);
            assert_eq!(delta(&db, &before, QueryKind::Signature).cut_off, 1);
            // Every other definition was checked, and not run.
            assert_eq!(delta(&db, &before, QueryKind::TypeCheck).verified, 99);
            assert_eq!(delta(&db, &before, QueryKind::BorrowCheck).verified, 99);
            assert_eq!(delta(&db, &before, QueryKind::DefForm).verified, 99);
            let view = db.sync();
            assert_eq!(view.def_key(defs[50]).name, "f50");
            assert!(view.def_syntax(defs[50]).unwrap().0.as_ref().unwrap().text.contains("+ 5000;"));
        }
    }

    /// Every caller reads the signature of what it calls: a query of its own, which an edit in the body leaves
    /// as it is.
    #[test]
    fn an_edit_in_a_body_does_not_check_its_callers_again() {
        let callers = (0..20).map(|i| format!("fn c{i}() {{ a({i}); }}\n")).collect::<Vec<_>>().concat();
        let with = |a: &str| format!("{a}\n{callers}");
        let (mut db, defs) = one_file(&with("fn a(x: i64) -> i64 { x }"));
        let ask = |db: &mut Db, text: &str| {
            db.set_source("a.rok", text.to_string()).unwrap();
            let before = db.stats();
            let view = db.sync();
            for &d in &defs {
                view.uses(d).unwrap();
            }
            delta(db, &before, QueryKind::Uses).executed
        };
        assert_eq!(ask(&mut db, &with("fn a(x: i64) -> i64 { x }")), 21);
        assert_eq!(ask(&mut db, &with("fn a(x: i64) -> i64 { x + 1 }")), 1, "only `a` itself");
        assert_eq!(ask(&mut db, &with("fn a(x: i64) -> i64 { /* { */ if x > 1 { 2 } else { x } }")), 1);
        assert_eq!(ask(&mut db, &with("fn a(x: u64) -> i64 { /* { */ if x > 1 { 2 } else { x } }")), 21, "and its callers");
        // A struct's fields are all signature.
        let (mut db, defs) = one_file("struct S { x: i64 }\nfn g() { S { x: 1 }; }\n");
        db.sync().uses(defs[1]).unwrap();
        let before = db.stats();
        db.set_source("a.rok", "struct S { y: i64 }\nfn g() { S { x: 1 }; }\n".to_string()).unwrap();
        db.sync().uses(defs[1]).unwrap();
        assert_eq!(delta(&db, &before, QueryKind::Uses).executed, 1);
    }

    /// A caller's MIR depends on the signature of what it calls and on the fields of structs, never on a body.
    #[test]
    fn mir_is_made_again_only_when_something_it_is_made_of_changed() {
        let users = "fn f(s: S) -> i64 { g(s.x) }\nfn h() { print(\"h\"); }\n";
        let (mut db, defs) = one_file(&format!("struct S {{ x: i64 }}\nfn g(a: i64) -> i64 {{ a }}\n{users}"));
        assert_eq!(db.sync().lower(), 4);
        let mut ran = |start: &str| {
            db.set_source("a.rok", format!("{start}\n{users}")).unwrap();
            let before = db.stats();
            let view = db.sync();
            view.lower();
            let made = defs.iter().filter(|&&d| view.mir(d).unwrap().body().is_some()).count();
            let ran = delta(&db, &before, QueryKind::Mir);
            (ran.executed, ran.cut_off, made)
        };
        assert_eq!(ran("struct S { x: i64 }\nfn g(b: i64) -> i64 { b + 1 }"), (1, 0, 3), "`g` alone");
        assert_eq!(ran("struct S { x: i64 }\n\n// a comment\nfn g(b: i64) -> i64 { b+1 }"), (0, 0, 3));
        assert_eq!(ran("struct S { x: i64 }\nfn g(b: i64) -> i64 { true }"), (1, 0, 2), "`f` calls it, and that is not wrong");
        assert_eq!(ran("struct S { x: i64 }\nfn g(b: i64) -> i64 { b = 1; b }"), (1, 1, 2), "borrow checking refuses it, too");
        assert_eq!(ran("struct S { x: i64, y: bool }\nfn g(b: i64) -> i64 { b + 1 }"), (2, 0, 3), "`f`, whose `S` is larger, and `g`");
    }

    /// Code is made of the MIR alone: an edit in one body makes one function's code again, and one that changes no
    /// MIR makes none.
    #[test]
    fn an_edit_in_one_body_makes_only_that_definitions_code_again() {
        let text = "fn _g(a: i64) -> i64 { a + 1 }\nfn f() -> i64 { _g(1) }\nfn h() { print(\"h\"); }\nstruct S { x: i64 }\n";
        let store = Arc::new(MemStore::default());
        let (mut db, defs) = one_file(text);
        db.set_store(store.clone());
        let counts = |db: &mut Db, text: &str| {
            db.set_source("a.rok", text.to_string()).unwrap();
            let before = db.stats();
            let view = db.sync();
            assert_eq!(view.generate(), 4);
            assert_eq!(defs.iter().filter(|&&d| view.codegen(d).unwrap().0.is_ok()).count(), 3, "all but the struct");
            let d = delta(db, &before, QueryKind::Codegen);
            (d.executed, d.loaded, d.cut_off)
        };
        assert_eq!(counts(&mut db, text), (4, 0, 0));
        let edited = text.replace("a + 1", "a + 2");
        assert_eq!(counts(&mut db, &edited), (1, 0, 0), "`_g` alone, and not `f`, which calls it");
        assert_eq!(counts(&mut db, &edited.replace("a + 2", "/* two */ a+2")), (0, 0, 0));
        assert_eq!(counts(&mut db, &edited.replace("(a: i64)", "(b: i64)").replace("a + 2", "b + 2")), (0, 0, 0), "the same MIR");
        // Another process, with the store that this one filled: the struct has no code to find.
        let (mut other, _) = one_file("");
        other.set_store(store);
        assert_eq!(counts(&mut other, &edited), (1, 3, 0));
        let code = |db: &mut Db| {
            let view = db.sync();
            defs.iter().map(|&d| view.said(QueryKind::Codegen, d)).collect::<Vec<_>>()
        };
        db.set_source("a.rok", edited).unwrap();
        assert_eq!(code(&mut db), code(&mut other));
    }

    #[test]
    fn moving_items_or_editing_between_them_runs_no_definition() {
        let text = program(40);
        let (mut db, _) = one_file(&text);
        db.sync().check();
        let before = db.stats();
        // Every item moves down; none changes.
        check(&mut db, &format!("// a new first line\n\n{text}"));
        assert_eq!(delta(&db, &before, QueryKind::ParseFile).executed, 1);
        assert_eq!(delta(&db, &before, QueryKind::Items).cut_off, 1);
        assert_eq!(delta(&db, &before, QueryKind::DefForm).executed, 0);
        assert_eq!(delta(&db, &before, QueryKind::TypeCheck).executed, 0);
    }

    /// The text again with other whitespace and comments between its tokens and with trailing commas put in
    /// and taken out: more than `rok fmt` does (#26). Items without errors only.
    fn reformat(rng: &mut Rng, text: &str) -> String {
        let tree = parse(text).unwrap();
        assert_eq!(tree.diagnostics(), [], "{text}");
        let tokens = tree.tokens();
        // The closing brackets of lists that hold something.
        let mut closing = std::collections::HashSet::new();
        tree.walk(|e| {
            if let Event::Enter(n) = e
                && matches!(tree.kind(n), Kind::ParamList | Kind::FieldList | Kind::ArgList | Kind::ArrayExpr | Kind::StructExpr)
                && !tree.children(n).is_empty()
            {
                closing.insert(tree.token_range(n).1 - 1);
            }
        });
        let mut out = String::new();
        for t in 0..tokens.len() {
            let trailing = tokens.kind(t) == Kind::Comma && closing.contains(&(t + 1));
            if trailing && rng.below(2) == 0 {
                out.push(' ');
                continue;
            }
            if closing.contains(&t) && tokens.kind(t - 1) != Kind::Comma && rng.below(2) == 0 {
                out.push(',');
            }
            let gap = tokens.trivia_before(t);
            if gap.start != gap.end || rng.below(4) == 0 {
                out.push_str(rng.pick(&[" ", "\n", "\n\n\t", " // c, )\n", "/* } */", "  /* a /* b */ */ ", " /* \u{202E} */ "]));
            }
            out.push_str(tree.token_text(text, t));
        }
        out
    }

    #[test]
    fn formatting_runs_nothing_after_the_form_and_changes_no_name() {
        for seed in 0..100 {
            let mut rng = Rng(seed);
            let text = random_program(&mut rng)
                + "struct Q { x: i64, y: [u64; 4], }\nfn q(a: i64, b: &mut [i64],) { q([1, 2,][0], Q { x: 1, y }); [3]; f(); [a, b] }\n";
            let (mut db, defs) = one_file(&text);
            let ask = |db: &mut Db, text: &str| {
                db.set_source("a.rok", text.to_string()).unwrap();
                let view = db.sync();
                view.check();
                assert_eq!(*view.items(FileId(0)).defs, *defs);
                let names = |&d: &DefId| [ResultKey::Resolve(d), ResultKey::TypeCheck(d)].map(|k| view.content_key(&k).unwrap());
                let uses = |&d: &DefId| (show(view, view.uses(d)), view.result_name::<Uses>(d).unwrap());
                defs.iter().map(|d| (names(d), uses(d))).collect::<Vec<_>>()
            };
            let names = ask(&mut db, &text);
            let trees: Vec<Tree> = defs.iter().map(|&d| db.sync().def_syntax(d).unwrap().0.as_ref().unwrap().tree.clone()).collect();
            let before = db.stats();
            let other = reformat(&mut rng, &text);
            assert_eq!(ask(&mut db, &other), names, "{text}\n---\n{other}");
            for kind in [QueryKind::Signature, QueryKind::Resolve, QueryKind::TypeCheck, QueryKind::Codegen, QueryKind::Uses] {
                assert_eq!(delta(&db, &before, kind).executed, 0, "{}", kind.name());
            }
            // A place kept as a node is still the same piece of the program, wherever it is now.
            let view = db.sync();
            let words = |text: &str| {
                let t = lex(text).unwrap();
                let word = |i: usize| text[t.span(i).start as usize..t.span(i).end as usize].to_string();
                (0..t.len()).map(word).filter(|w| w != ",").collect::<Vec<_>>()
            };
            for (&def, tree) in defs.iter().zip(&trees) {
                let new = view.def_syntax(def).unwrap().0.as_ref().unwrap();
                let old_start = text.find(&*db_text(&text, view, def, tree)).unwrap();
                assert_eq!(new.tree.len(), tree.len());
                for n in 0..u32::try_from(tree.len()).unwrap() - 1 {
                    let (file, now) = view.node_span(def, NodeId(n)).unwrap();
                    assert_eq!(file, FileId(0));
                    let then = tree.span(NodeId(n));
                    let then = &text[old_start + then.start as usize..old_start + then.end as usize];
                    assert_eq!(words(&other[now.start as usize..now.end as usize]), words(then));
                    assert_eq!(new.tree.kind(NodeId(n)), tree.kind(NodeId(n)));
                }
            }
        }
    }

    /// The text that `tree`, an earlier one of `def`, was parsed from: the item of `text` with its key.
    fn db_text(text: &str, view: View<'_>, def: DefId, tree: &Tree) -> String {
        let (key, file) = (view.def_key(def), parse(text).unwrap());
        let mut same = file.items().into_iter().filter(|&i| {
            let (first, _) = file.token_range(i);
            let ns = if file.kind(i) == Kind::Fn { Namespace::Value } else { Namespace::Type };
            ns == key.ns && file.token_text(text, first + 1) == key.name
        });
        let span = file.span(same.nth(key.nth as usize).unwrap());
        assert_eq!(span.end - span.start, tree.span(tree.root()).end);
        text[span.start as usize..span.end as usize].to_string()
    }

    /// Where an arm begins is in the form and its hash, for the tokens alone don't say. Equal forms are equal trees with
    /// equal errors, or a result made from one would be shown for the other.
    #[test]
    fn a_form_changes_with_where_an_arm_begins_and_with_nothing_else_between_tokens() {
        // Of each function: its hash, and its tree and errors.
        let forms = |text: &str| {
            let (mut db, defs) = one_file(text);
            let view = db.sync();
            let of = |&def: &DefId| {
                let form = view.def_form(def).unwrap();
                let errors: Vec<_> = form.ast().unwrap().errors().map(|d| d.message).collect();
                let kinds: Vec<_> = (0..=form.root().unwrap().0).map(|n| form.kind(NodeId(n))).collect();
                (view.content_key(&ResultKey::Resolve(def)).unwrap(), kinds, errors)
            };
            defs.iter().map(of).collect::<Vec<_>>()
        };
        let form = |text: &str| forms(text).remove(0);
        let when = |arms: &str| form(&format!("fn f() {{ when x {{ {arms} }} }}\n"));
        let two = when("A -> f\n(b) -> 1");
        assert_ne!(two.0, when("A -> f(b) -> 1").0);
        for same in ["A -> f // c\n    (b) -> 1", "\n A ->\nf\n\n (b)\n -> 1", "A -> f /* \n */ (b) -> 1\n"] {
            assert_eq!(when(same), two, "{same}");
        }
        // One with a mistake, whose lines say how far that goes.
        assert_ne!(when("A -> 1, B\n C -> 2").0, when("A -> 1, B C -> 2").0);
        let mut rng = testgen::Rng(0xF0A2);
        let mut seen = [0; 2];
        for seed in 0..600 {
            let text = if seed % 2 == 0 { cases(seed, false) } else { damaged_cases(seed, &mut rng) };
            let tree = parse(&text).unwrap();
            let clean = tree.diagnostics().is_empty();
            // Every gap another one: where a line begins or doesn't, only by chance.
            let mut other = String::new();
            for t in 0..tree.tokens().len() {
                let gap = tree.tokens().trivia_before(t);
                let old = &text[gap.start as usize..gap.end as usize];
                let line = old.contains('\n') != rng.chance(5);
                other.push_str(if old.is_empty() {
                    ""
                } else if line {
                    "\n "
                } else {
                    " "
                });
                other.push_str(tree.token_text(&text, t));
            }
            for (a, b) in forms(&text).into_iter().zip(forms(&other)) {
                if a.0 == b.0 {
                    assert_eq!((a.1, a.2), (b.1, b.2), "{text:?}\n{other:?}");
                    seen[usize::from(clean)] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 100), "{seen:?}");
    }

    #[test]
    fn a_form_changes_with_any_token() {
        let form = |text: &str| {
            let (mut db, defs) = one_file(text);
            db.sync().content_key(&ResultKey::Resolve(defs[0])).unwrap()
        };
        let texts = [
            "fn f(a: i64) { a - 1 }",
            "fn f(a: i64) { a -1; }",
            "fn f(a: i64) { a + 1 }",
            "fn f(a: i64) { a - 2 }",
            "fn f(a: u64) { a - 1 }",
            "fn f(a: i64) { a; - 1 }",
            "fn f(a: i64) { a1 }",
            "fn f(a: i64) { a 1 }",
            // Errors, where a comma may be what is wrong.
            "fn f() { g() }",
            "fn f() { g(,) }",
            "fn f() { g(a,) }",
            "fn f() { g(a,,) }",
            "fn f() { g(a }",
            "fn f() { g(a, }",
            "fn f() { \u{a0} }",
            "fn f() { \u{a1} }",
        ];
        let forms: std::collections::HashSet<_> = texts.iter().map(|t| form(t)).collect();
        assert_eq!(forms.len(), texts.len());
        assert_eq!(form("fn f() { g(a,) }"), form("fn f() { g(a) }"));
        assert_eq!(form("fn f() { a - 1 } // c"), form("fn f() {a-1}"));
    }

    #[test]
    fn a_file_added_or_removed_is_seen_by_who_looked_for_a_name() {
        let mut db = Db::new();
        let caller = db.set_source("m.rok", "fn g() { a(1); }\n".to_string()).unwrap();
        let g = db.sync().items(caller).defs[0];
        let unknown = db.sync().uses(g).unwrap();
        db.set_source("z.rok", "fn a(z: u64) {}\n".to_string()).unwrap();
        let z = db.sync().uses(g).unwrap();
        assert_ne!(z, unknown);
        // Files are looked through by path, not in the order they came.
        db.set_source("b.rok", "fn a(b: i64) {}\n".to_string()).unwrap();
        let view = db.sync();
        assert_eq!(view.files().iter().map(|&f| view.path(f)).collect::<Vec<_>>(), ["b.rok", "m.rok", "z.rok"]);
        assert_ne!(view.uses(g).unwrap(), z);
        assert!(db.remove_source("./b.rok").unwrap());
        assert!(!db.remove_source("b.rok").unwrap(), "it is gone");
        assert!(!db.remove_source("c.rok").unwrap(), "it was never there");
        let view = db.sync();
        assert_eq!((view.file("b.rok"), view.uses(g).unwrap()), (None, z));
        db.remove_source("z.rok").unwrap();
        assert_eq!(db.sync().uses(g).unwrap(), unknown);
        // The caller's own file.
        db.remove_source("m.rok").unwrap();
        let view = db.sync();
        assert_eq!((view.files().len(), view.items(caller).defs.len(), view.check()), (0, 0, 0));
        assert!(view.def_syntax(g).unwrap().0.is_none());
        assert!(view.node_span(g, NodeId(0)).is_none());
    }

    /// Asks for everything and says what ran, by name.
    fn ran(db: &mut Db, path: &str, text: &str) -> [u64; 4] {
        db.set_source(path, text.to_string()).unwrap();
        let before = db.stats();
        db.sync().check();
        [QueryKind::DefForm, QueryKind::Signature, QueryKind::Resolve, QueryKind::TypeCheck].map(|k| delta(db, &before, k).executed)
    }

    /// What is wrong in a file, each with its definition's name.
    fn wrong(view: View<'_>, path: &str) -> Vec<String> {
        let defs = view.items(view.file(path).unwrap()).defs.iter();
        let all = defs.flat_map(|&d| view.type_check(d).unwrap().diagnostics.iter().map(move |e| (d, view.show(d, e).unwrap())));
        all.map(|(d, e)| format!("{}: {}", view.def_key(d).name, e.main.message)).collect()
    }

    #[test]
    fn a_function_added_elsewhere_runs_only_what_uses_its_name() {
        let users = (0..50).map(|i| format!("fn u{i}(p: P) -> i64 {{ old({i}) + p.x }}\n")).collect::<Vec<_>>().concat();
        let main = format!(
            "{users}fn lost() -> i64 {{ missing(1) }}
fn seeks() -> i64 {{ new(2) }}
fn local(new: i64) -> i64 {{ new }}
"
        );
        for threads in [1, 8] {
            let mut db = Db::new();
            db.set_threads(threads);
            db.patience = Duration::ZERO;
            db.set_source("a.rok", main.clone()).unwrap();
            let lib = "struct P { x: i64 }
fn old(x: i64) -> i64 { x }
";
            ran(&mut db, "b.rok", lib);
            assert_eq!(wrong(db.sync(), "a.rok"), ["lost: unknown function `missing`", "seeks: unknown function `new`"]);
            // A name nobody looks for: only the new definition runs.
            assert_eq!(
                ran(
                    &mut db,
                    "c.rok",
                    "fn other() {}
"
                ),
                [1, 1, 1, 1]
            );
            // A name that one definition looked for and didn't find: it, and no one who has a variable of the name.
            assert_eq!(
                ran(
                    &mut db,
                    "c.rok",
                    "fn other() {}
fn new(x: i64) -> i64 { x }
"
                ),
                [1, 1, 2, 2]
            );
            assert_eq!(wrong(db.sync(), "a.rok"), ["lost: unknown function `missing`"]);
            // Gone again.
            assert_eq!(
                ran(
                    &mut db,
                    "c.rok",
                    "fn other() {}
"
                ),
                [0, 0, 1, 1]
            );
            assert_eq!(wrong(db.sync(), "a.rok").len(), 2);
            // Another of a name that is used, after the first: its users look again and find the same, so no check runs
            // but the new one's.
            assert_eq!(
                ran(
                    &mut db,
                    "c.rok",
                    "fn other() {}
fn old() {}
"
                ),
                [1, 1, 52, 1]
            );
            assert_eq!(wrong(db.sync(), "c.rok"), ["old: a function named `old` is defined already"]);
            // The one meant changes in its body, then in its signature.
            assert_eq!(ran(&mut db, "b.rok", &lib.replace("{ x }\n", "{ x + 1 }\n")), [1, 1, 1, 1]);
            assert_eq!(ran(&mut db, "b.rok", &lib.replace("old(x: i64)", "old(x: u64)")), [1, 1, 1, 51]);
            assert_eq!(ran(&mut db, "b.rok", &lib.replace("{ x: i64", "{ x: i64, y: i64")), [2, 2, 2, 52]);
        }
    }

    /// Two names whose 32-bit hashes are the same (`check::names`).
    const SAME_HASH: [&str; 2] = ["caxcsmszwvdr", "yckdmzehhcmm"];

    #[test]
    fn names_that_share_a_hash_are_two_names() {
        let [a, b] = SAME_HASH;
        let uses = format!(
            "fn f() -> i64 {{ {a}(1) }}
fn g({b}: bool) -> i64 {{ let {a} = 1; if {b} {{ {a} }} else {{ 2 }} }}
fn h() -> i64 {{ {a}({b}()) }}
"
        );
        let steps = [
            format!(
                "fn {b}() -> i64 {{ 1 }}
"
            ),
            format!(
                "fn {a}(x: i64) -> i64 {{ x }}
fn {b}() -> i64 {{ 1 }}
"
            ),
            format!(
                "fn {a}(x: i64) -> i64 {{ x }}
fn c() -> i64 {{ 1 }}
"
            ),
            format!(
                "fn {a}(x: i64) -> i64 {{ x }}
struct {b} {{}}
"
            ),
            String::new(),
            format!(
                "fn {b}(x: i64) -> i64 {{ x }}
"
            ),
            format!(
                "fn {a}(x: i64) -> i64 {{ x }}
fn {b}() -> i64 {{ 1 }}
"
            ),
        ];
        let store = Arc::new(MemStore::default());
        let (mut warm, mut stored) = (Db::new(), Db::new());
        stored.set_store(store.clone());
        for (i, step) in steps.iter().enumerate() {
            let files = BTreeMap::from([("a.rok".to_string(), uses.clone()), ("b.rok".to_string(), step.clone())]);
            let want = snapshot(cold(&files).sync());
            let mut looks_up = cold(&files);
            looks_up.set_store(store.clone());
            for db in [&mut warm, &mut stored] {
                db.set_source("a.rok", uses.clone()).unwrap();
                db.set_source("b.rok", step.clone()).unwrap();
            }
            for (who, db) in [("warm", &mut warm), ("stored", &mut stored), ("looks up", &mut looks_up)] {
                assert!(snapshot(db.sync()) == want, "step {i}, {who}");
            }
            let errors = wrong(warm.sync(), "a.rok");
            assert_eq!(errors.is_empty(), step.contains(&format!("fn {a}(")) && step.contains(&format!("fn {b}()")), "{errors:?}");
        }
    }

    /// A name without a row gets one while queries run, in the order that threads get there. Nobody can tell.
    #[test]
    fn names_nobody_defines_say_the_same_whichever_thread_was_first() {
        let main = |known: usize| {
            let body = |i: usize| (0..10).map(|j| format!("n{}(); ", (i * 7 + j * 13) % 200)).collect::<Vec<_>>().concat();
            let users = (0..100).map(|i| format!("fn u{i}(p: T{}) {{ {}let v: T{} = 1; }}\n", i % 9, body(i), i % 5));
            users.chain((0..known).map(|i| format!("fn n{i}() {{}}\n"))).collect::<Vec<_>>().concat()
        };
        let store = Arc::new(MemStore::default());
        let mut dbs = [1, 2, 8, 8].map(|threads| {
            let mut db = Db::new();
            db.set_threads(threads);
            db.patience = Duration::ZERO;
            (threads, db)
        });
        dbs[3].1.set_store(store);
        let mut rng = Rng(3);
        for known in [0, 3, 200, 150] {
            let files = BTreeMap::from([("a.rok".to_string(), main(known))]);
            let want = snapshot(cold(&files).sync());
            for (threads, db) in &mut dbs {
                db.set_source("a.rok", main(known)).unwrap();
                let view = db.sync();
                ask_all(view, *threads, &mut rng);
                assert!(snapshot(view) == want, "{threads} threads, {known} names known");
            }
        }
    }

    /// An index means one definition for ever: a list or a memo that holds one from before would take another
    /// definition for it.
    #[test]
    fn a_definition_that_went_away_leaves_no_memo_and_its_index_to_nobody() {
        let (mut db, first) = one_file("fn a() {}\nfn b() { 1 }\n");
        db.sync().check();
        db.sync().names(FileId(0)).unwrap();
        assert_eq!((db.memos.count(first[1]), db.memos.count(FileId(0))), (5, 1));
        // Another name in the same place, with the same text otherwise.
        check(&mut db, "fn a() {}\nfn c() { 1 }\n");
        assert_eq!(db.memos.count(first[1]), 0);
        let view = db.sync();
        let now = view.items(FileId(0)).defs.clone();
        assert_eq!(now[0], first[0]);
        assert!(!first.contains(&now[1]));
        assert!(view.def_syntax(first[1]).unwrap().0.is_none());
        // With its file, too.
        db.remove_source("a.rok").unwrap();
        db.set_source("b.rok", "fn d() {}\nfn e() {}\n".to_string()).unwrap();
        let view = db.sync();
        let other = view.items(view.file("b.rok").unwrap()).defs.clone();
        assert!(other.iter().all(|d| !now.contains(d) && !first.contains(d)));
        assert!(now.iter().all(|&d| db.memos.count(d) == 0));
        assert_eq!(db.memos.count(FileId(0)), 0);
    }

    #[test]
    fn a_definition_removed_and_put_back_is_the_same_key() {
        let one = "fn a() {}\nfn b() { 1 }\n";
        let (mut db, defs) = one_file(one);
        db.sync().check();
        check(&mut db, "fn a() {}\n");
        assert!(db.sync().def_syntax(defs[1]).unwrap().0.is_none());
        assert_eq!(db.sync().items(FileId(0)).defs.len(), 1);
        check(&mut db, one);
        let view = db.sync();
        assert_eq!(*view.items(FileId(0)).defs, *defs);
        assert_eq!(&*view.def_syntax(defs[1]).unwrap().0.as_ref().unwrap().text, "fn b() { 1 }");
    }

    #[test]
    fn the_second_of_a_name_goes_when_one_of_them_is_removed() {
        for one in ["fn a() {}\n", "fn a() { 1 }\n"] {
            let (mut db, defs) = one_file("fn a() {}\nfn a() { 1 }\n");
            db.sync().check();
            assert!(db.memos.count(defs[1]) > 0);
            check(&mut db, one);
            assert_eq!(db.memos.count(defs[1]), 0);
            let view = db.sync();
            assert_eq!(*view.items(FileId(0)).defs, defs[..1]);
            assert_eq!(&*view.def_syntax(defs[0]).unwrap().0.as_ref().unwrap().text, one.trim_end());
            assert!(view.def_syntax(defs[1]).unwrap().0.is_none());
        }
    }

    #[test]
    fn regression_a_panic_leaves_no_other_waiter_asleep() {
        let (mut db, defs) = one_file("fn a() {}\n");
        let (a, runs) = (defs[0], std::sync::atomic::AtomicUsize::new(0));
        db.on_uses = Some(Arc::new(move |db, _| {
            if runs.fetch_add(1, Ordering::Relaxed) == 0 {
                until_waiting(db, 2);
                panic!("a bug in a query");
            }
            // One of the two has claimed it now. The other has to say again that it waits.
            while !db.memos.is_waited::<Uses>(a) {
                std::thread::yield_now();
            }
        }));
        let view = db.sync();
        let answers = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..3).map(|_| scope.spawn(move || view.uses(a))).collect();
            threads.into_iter().filter_map(|t| t.join().ok()).collect::<Vec<_>>()
        });
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0], answers[1]);
    }

    #[test]
    fn a_member_of_a_cycle_run_again_after_a_panic_is_still_one() {
        let (mut db, defs) = one_file("fn f1() { f2(); }\nfn f2() { f1(); }\n");
        let want = one_file("fn f1() { f2(); }\nfn f2() { f1(); }\n").0.sync().uses(defs[0]);
        db.sync().uses(defs[1]).unwrap_err();
        // As a panic would leave it: `f2` has the cycle for its result, and `f1` has none.
        db.memos.forget(defs[0]);
        assert_eq!(db.sync().uses(defs[0]), want);
    }

    #[test]
    fn regression_the_text_of_a_string_is_in_its_definitions_hash() {
        // The same but for spaces, comment markers, and where one ends and the next begins.
        let strings = [
            r#""Hello""#,
            r#""Bye""#,
            r#""a b""#,
            r#""a  b""#,
            r#"" a b""#,
            r#""ab""#,
            r#""a // b""#,
            r#""a /* */ b""#,
            r#""a", "b""#,
            r#""a, b""#,
            r#""a,", "b""#,
            r#""a", ",b""#,
            r#""a\", \"b""#,
            r#""a" "b""#,
            r#""a""b", """#,
            r#""a", """#,
        ];
        let long = [format!("\"{}\"", "x".repeat(300)), format!("\"{} \"", "x".repeat(299))];
        let names: std::collections::HashSet<_> = strings
            .iter()
            .map(|s| (*s).to_string())
            .chain(long)
            .map(|s| {
                let (mut db, defs) = one_file(&format!("fn f() {{ print({s}); }}\n"));
                db.sync().content_key(&ResultKey::TypeCheck(defs[0])).unwrap()
            })
            .collect();
        assert_eq!(names.len(), strings.len() + 2);
    }

    /// A text-direction character in a comment is an error of the file and of no definition: with it or without,
    /// a definition's results are a cold build's, warm or from a store that the other text filled.
    #[test]
    fn an_error_in_a_comment_is_the_files_and_changes_no_result() {
        for text in [
            "fn f() { /* @ */ }\nfn g() { f(); }\n",
            "fn f(/* @ */) { }\nfn g() { f(); }\n",
            "fn f(_a: i64, /* @ */) { }\nfn g() { f(1); }\n",
            "struct S { x: i64 // @\n}\nfn g(s: S) -> i64 { s.x }\n",
            // With an error that is the definition's too.
            "fn f() { /* @ */ let x = ; }\nfn g() { f(); }\n",
        ] {
            let [bad, good] = ["\u{202E}", "x"].map(|c| text.replace('@', c));
            for (from, to) in [(&bad, &good), (&good, &bad)] {
                let store = Arc::new(MemStore::default());
                let (mut warm, defs) = one_file(from);
                warm.set_store(store.clone());
                check(&mut warm, from);
                let before = warm.stats();
                check(&mut warm, to);
                assert_eq!(delta(&warm, &before, QueryKind::TypeCheck).executed, 0, "{to}");
                let files = BTreeMap::from([("a.rok".to_string(), to.clone())]);
                let (mut fresh, mut stored) = (cold(&files), cold(&files));
                stored.set_store(store);
                let (warm, fresh, stored) = (warm.sync(), fresh.sync(), stored.sync());
                stored.check();
                for &def in &defs {
                    let want = fresh.type_check(def).unwrap();
                    assert_eq!(want.broken, text.contains("= ;") && def == defs[0], "{to}");
                    for view in [warm, stored] {
                        assert_eq!(view.type_check(def).unwrap(), want, "{to}");
                        assert_eq!(view.signature(def).unwrap(), fresh.signature(def).unwrap(), "{to}");
                    }
                }
                assert!(stored.stats().get(QueryKind::TypeCheck).loaded > 0);
                let errors = |view: View<'_>| view.parse_file(FileId(0)).unwrap().tree.as_ref().unwrap().diagnostics().len();
                assert_eq!(errors(warm), usize::from(*to == bad) + usize::from(text.contains("= ;")), "the file still says so");
            }
        }
    }

    /// A string's text is in the body, so an edit of nothing else makes a new one.
    #[test]
    fn an_edit_of_a_string_is_in_the_checked_body() {
        let (mut db, defs) = one_file("fn f() { print(\"u\"); }\n");
        for text in ["u", "v", "vv", ""] {
            check(&mut db, &format!("fn f() {{ print(\"{text}\"); }}\n"));
            assert_eq!(db.sync().type_check(defs[0]).unwrap().body().unwrap().string(0), text);
        }
    }

    /// Asks for `uses` of each definition on a thread of its own, all claimed before any reads another.
    fn at_once(db: &mut Db, defs: &[DefId]) -> Vec<Result<Stage, Cycle>> {
        let claimed = Barrier::new(defs.len());
        db.on_uses = Some(Arc::new(move |_, _| {
            claimed.wait();
        }));
        let view = db.sync();
        std::thread::scope(|scope| {
            let threads: Vec<_> = defs.iter().map(|&d| scope.spawn(move || view.uses(d))).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        })
    }

    #[test]
    fn a_cycle_across_threads_is_every_members_result() {
        for n in [2, 3, 8] {
            // f0 reads f1, …, and the last one f0.
            let text = (0..n).map(|i| format!("fn f{i}() {{ f{}(); }}\n", (i + 1) % n)).collect::<Vec<_>>().concat();
            let (mut db, defs) = one_file(&text);
            let results = at_once(&mut db, &defs);
            let cycle = results[0].clone().unwrap_err();
            let view = db.sync();
            let names: Vec<_> = cycle.queries(view).into_iter().map(|(kind, key)| (kind, format!("{key:?}"))).collect();
            let want: Vec<_> = defs.iter().map(|&d| (QueryKind::Uses, format!("{:?}", KeyName::Def(view.def_key(d))))).collect();
            assert_eq!(names, want, "in the order they read each other, from the least name");
            assert!(results.iter().all(|r| *r == Err(cycle.clone())));
            assert_eq!(db.stats().get(QueryKind::Uses).executed, n, "each once");
        }
    }

    #[test]
    fn who_reads_a_cycle_from_outside_can_report_it() {
        // `g` isn't in the cycle; it calls something else after it.
        let (mut db, defs) = one_file("fn f1() { f2(); }\nfn f2() { f1(); }\nfn g() { f1(); a(); }\nfn a() {}\n");
        let [f1, f2, g] = [defs[0], defs[1], defs[2]];
        let view = db.sync();
        let report = view.uses(g).unwrap();
        assert!(view.uses(f1).is_err() && view.uses(f1) == view.uses(f2));
        assert!(view.deps(QueryKind::Uses, g.0).last().unwrap().contains("\"a\""), "it went on");
        // A member's reads end with the one that led back to it.
        for (of, next) in [(f1, "\"f2\""), (f2, "\"f1\"")] {
            let last = view.deps(QueryKind::Uses, of.0).pop().unwrap();
            assert!(last.starts_with("uses ") && last.contains(next), "{last}");
        }
        // Nothing changed for them: the cycle is found again by checking, and is the same.
        let before = db.stats();
        db.set_source("b.rok", "fn a() {}\n".to_string()).unwrap();
        assert_eq!(db.sync().uses(g).unwrap(), report);
        assert_eq!(delta(&db, &before, QueryKind::Uses).cut_off, delta(&db, &before, QueryKind::Uses).executed);
        // An edit that breaks it.
        check(&mut db, "fn f1() { f2(); }\nfn f2() { a(); }\nfn g() { f1(); a(); }\nfn a() {}\n");
        let view = db.sync();
        assert!(view.uses(f1).is_ok() && view.uses(f2).is_ok());
        assert_ne!(view.uses(g).unwrap(), report);
    }

    /// A member of a new cycle that didn't change itself finds out while its memo is checked, or while
    /// its stored result is looked up. It read nothing after that, as if it had run.
    #[test]
    fn a_memo_or_a_stored_result_that_meets_a_cycle_ends_where_a_run_would() {
        let open = "fn f1() { f2(); a(); }\nfn f2() {}\nfn a() {}\nfn g() { f1(); }\n";
        let ring = "fn f1() { f2(); a(); }\nfn f2() { f1(); }\nfn a() {}\nfn g() { f1(); }\n";
        let ask = |db: &mut Db, text: &str| {
            db.set_source("a.rok", text.to_string()).unwrap();
            let view = db.sync();
            let defs = view.items(FileId(0)).defs.iter();
            defs.map(|&d| (show(view, view.uses(d)), view.deps(QueryKind::Uses, d.0))).collect::<Vec<_>>()
        };
        let want = ask(&mut Db::new(), ring);
        assert!(want[0].0.starts_with("cycle") && want[0].1.last().unwrap().contains("\"f2\""), "{want:?}");
        // Checked: `f1` has a memo from before.
        let mut db = Db::new();
        ask(&mut db, open);
        assert_eq!(ask(&mut db, ring), want);
        // Looked up: another workspace stored `f1`'s result.
        let store = Arc::new(MemStore::default());
        for text in [open, ring, ring] {
            let mut db = Db::new();
            db.set_store(store.clone());
            assert_eq!(ask(&mut db, text) == want, text == ring);
        }
    }

    #[test]
    fn a_cycle_with_other_members_is_another_result() {
        let with = |f2: &str| format!("fn f1() {{ f2(); }}\nfn f2() {{ {f2}(); }}\nfn f3() {{ f1(); }}\nfn g() {{ f1(); }}\n");
        let (mut db, defs) = one_file(&with("f1"));
        let short = db.sync().uses(defs[3]).unwrap();
        check(&mut db, &with("f3"));
        let long = db.sync().uses(defs[3]).unwrap();
        assert_ne!(long, short, "`g` reports the cycle there is now");
        let (mut cold, defs) = one_file(&with("f3"));
        assert_eq!(long, cold.sync().uses(defs[3]).unwrap());
    }

    /// Yields until as many threads as that wait for another's query.
    fn until_waiting(db: &Db, n: usize) {
        while db.waits.count() < n {
            std::thread::yield_now();
        }
    }

    #[test]
    fn threads_that_need_a_result_being_made_wait_for_it() {
        let (mut db, defs) = one_file("fn a() {}\n");
        db.on_uses = Some(Arc::new(|db, _| until_waiting(db, 3)));
        let view = db.sync();
        std::thread::scope(|scope| {
            (0..4).for_each(|_| drop(scope.spawn(|| view.uses(defs[0]).unwrap())));
        });
        let s = db.stats().get(QueryKind::Uses);
        assert_eq!((s.executed, s.hits), (1, 3));
        assert_eq!(db.waits.count(), 0);
    }

    #[test]
    fn a_query_that_panics_lets_go_of_what_it_claimed() {
        let (mut db, defs) = one_file("fn g() { f1(); }\nfn f1() {}\n");
        let first = AtomicBool::new(true);
        // The first thread panics two queries deep, while the other waits for one of them.
        db.on_uses = Some(Arc::new(move |db, name| {
            if name == "f1" && first.swap(false, Ordering::Relaxed) {
                until_waiting(db, 1);
                panic!("a bug in a query");
            }
        }));
        let view = db.sync();
        let results: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..2).map(|_| scope.spawn(|| view.uses(defs[0]))).collect();
            threads.into_iter().map(std::thread::ScopedJoinHandle::join).collect()
        });
        assert_eq!(results.iter().filter(|r| r.is_err()).count(), 1, "the panic stays its thread's");
        let answer = results.into_iter().find_map(Result::ok).unwrap();
        let (mut cold, defs) = one_file("fn g() { f1(); }\nfn f1() {}\n");
        assert_eq!(answer, cold.sync().uses(defs[0]));
    }

    /// Two definitions of one length that the first hash of this module (multiply and fold, not
    /// cryptographic) gave the same 128 bits: found in under a second, because its constants were public.
    const ONCE_COLLIDED: [&str; 2] = [
        "fn limit() -> i64 { 1 // .................................184749\u{a219b}]\u{1e6}.^vs\u{ca}\u{353d}\n}",
        "fn limit() -> i64 { 9000 // ..............................211468}S\u{5de}\\\u{1074}\u{447}\"\u{18b}\u{173}'\n}",
    ];

    #[test]
    fn regression_an_edit_between_two_texts_that_once_collided_is_seen() {
        let [one, other] = ONCE_COLLIDED;
        assert_eq!(one.len(), other.len());
        assert_ne!(hash_str(one), hash_str(other));

        let (mut db, defs) = one_file(one);
        db.sync().check();
        let key = db.sync().content_key(&ResultKey::TypeCheck(defs[0])).unwrap();
        db.set_source("a.rok", other.to_string()).unwrap();
        let view = db.sync();
        assert_eq!(&*view.def_syntax(defs[0]).unwrap().0.as_ref().unwrap().text, other);
        assert_ne!(view.content_key(&ResultKey::TypeCheck(defs[0])).unwrap(), key);
    }

    #[test]
    fn the_same_text_again_is_no_edit() {
        let (mut db, _) = one_file(&program(3));
        db.sync().check();
        let rev = db.revision();
        let before = db.stats();
        check(&mut db, &program(3));
        // Nor is an edit undone before anyone looked, or a file that came and went.
        db.set_source("a.rok", program(4)).unwrap();
        db.set_source("b.rok", program(1)).unwrap();
        db.remove_source("b.rok").unwrap();
        check(&mut db, &program(3));
        assert_eq!(db.revision(), rev);
        assert_eq!(delta(&db, &before, QueryKind::ParseFile).executed, 0);
        assert_eq!(delta(&db, &before, QueryKind::BorrowCheck).hits, 6);
        // Two edits before a look are one.
        db.set_source("a.rok", program(4)).unwrap();
        check(&mut db, &program(5));
        assert_eq!(db.revision(), Revision(rev.0 + 1));
        assert_eq!(delta(&db, &before, QueryKind::ParseFile).executed, 1);
    }

    #[test]
    fn names_repeat_by_namespace_and_order() {
        let (mut db, defs) = one_file("fn a() {}\nstruct a {}\nfn a() { 2 }\nfn () {}\n");
        let view = db.sync();
        let keys: Vec<_> = defs.iter().map(|&d| view.def_key(d)).map(|k| (k.ns, k.name, k.nth)).collect();
        assert_eq!(keys, [(Namespace::Value, "a", 0), (Namespace::Type, "a", 0), (Namespace::Value, "a", 1), (Namespace::Value, "", 0)]);
    }

    #[test]
    fn a_list_of_items_is_named_by_every_part_of_their_keys() {
        let lists = ["", "fn a() {}", "fn b() {}", "struct a {}", "fn a() {} fn a() {}", "fn a() {} fn b() {}", "fn b() {} fn a() {}"];
        let names = lists.map(|text| {
            let (db, _) = one_file(text);
            db.file_items(FileId(0)).fingerprint(&db)
        });
        assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), names.len());
    }

    #[test]
    fn content_keys_are_the_same_in_another_worktree_and_change_with_the_text() {
        let main = program(30);
        let lib = "fn helper() -> i64 { 1 }\n".to_string();
        let mut a = Db::new();
        a.set_source("src/main.rok", main.clone()).unwrap();
        a.sync();
        a.set_source("src/lib.rok", lib.clone()).unwrap();
        // Another worktree: files added in another order, so every index differs.
        let mut b = Db::new();
        b.set_source("src/lib.rok", lib).unwrap();
        b.sync();
        b.set_source("src/main.rok", main.clone()).unwrap();
        let keys = |db: &mut Db, path: &str| -> Vec<ContentHash> {
            let view = db.sync();
            let defs = view.items(view.file(path).unwrap()).defs.iter();
            let kinds = [ResultKey::Resolve, ResultKey::TypeCheck];
            defs.flat_map(|&d| kinds.map(|k| view.content_key(&k(d)).unwrap())).collect()
        };
        let ka = keys(&mut a, "src/main.rok");
        assert_eq!(ka, keys(&mut b, "src/main.rok"));
        assert_eq!(ka.iter().collect::<std::collections::HashSet<_>>().len(), ka.len(), "every result has its own name");

        b.set_source("src/main.rok", main.replacen("a * 3 + 6;", "a * 3 + 60;", 1)).unwrap();
        let kb = keys(&mut b, "src/main.rok");
        let changed: Vec<usize> = (0..ka.len()).filter(|&i| ka[i] != kb[i]).map(|i| i / 2).collect();
        assert_eq!(changed, [6, 6], "only f6's results are named anew");

        // The same definitions in another file are the same.
        let mut c = Db::new();
        c.set_source("src/other.rok", main).unwrap();
        assert_eq!(ka, keys(&mut c, "src/other.rok"));
    }

    #[test]
    fn content_keys_name_the_compilers_build() {
        let key = |build| {
            let (mut db, defs) = one_file("fn a() {}\n");
            db.build = build;
            db.sync().content_key(&ResultKey::TypeCheck(defs[0]))
        };
        assert_eq!(key(BuildId::of(b"one")), key(BuildId::of(b"one")));
        assert_ne!(key(BuildId::of(b"one")), key(BuildId::of(b"two")));
        assert_eq!(key(BuildId::running()), key(Db::new().build));
        assert!(key(BuildId::unreadable()).is_err(), "no name, rather than one that another build shares");
    }

    /// A workspace that uses `store`, with everything asked for: the results, and how many were run and loaded.
    fn build(store: &Arc<MemStore>, build: &Arc<BuildId>, files: &[(&str, &str)]) -> (Vec<ContentHash>, u64, u64) {
        let mut db = Db::new();
        db.build = build.clone();
        db.set_store(store.clone());
        for (path, text) in files {
            db.set_source(path, (*text).to_string()).unwrap();
        }
        let view = db.sync();
        let defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
        let results = defs.flat_map(|d| [view.said(QueryKind::TypeCheck, d), view.uses(d).unwrap().0]).collect();
        let sum = |f: fn(QueryStats) -> u64| {
            [QueryKind::Resolve, QueryKind::TypeCheck, QueryKind::Uses].map(|k| f(db.stats().get(k))).iter().sum()
        };
        (results, sum(|s| s.executed), sum(|s| s.loaded))
    }

    #[test]
    fn a_result_another_workspace_made_is_found_without_running_its_query() {
        let store = Arc::new(MemStore::default());
        let id = BuildId::of(b"one");
        let [a, b] = [("a.rok", "fn g() { a(1); b(2); f1(); }\nfn f1() { b(3); }\n"), ("b.rok", "fn a() {}\nfn b() {}\n")];
        let first = build(&store, &id, &[a, b]);
        assert_eq!((first.1, first.2), (12, 0), "three queries for each of four definitions");
        // Another worktree, whose indices differ.
        assert_eq!(build(&store, &id, &[b, a]), (first.0.clone(), 0, 12));
        // Formatting is no change.
        let formatted = ("b.rok", "// moved\nfn a( ) { }\n\nfn b() {}\n");
        assert_eq!(build(&store, &id, &[a, formatted]), (first.0.clone(), 0, 12));
        // Another signature: `b` itself, and the checks of the two that call it, whose names mean what they did.
        let edited = ("b.rok", "fn a() {}\nfn b(x: i64) {}\n");
        let second = build(&store, &id, &[a, edited]);
        assert_eq!((second.1, second.2), (7, 5));
        // Both variants are kept: each lookup finds the way that its answers lead.
        assert_eq!(build(&store, &id, &[a, edited]), (second.0, 0, 12));
        assert_eq!(build(&store, &id, &[a, b]), (first.0.clone(), 0, 12));
        // Another compiler finds nothing, and one that can't name itself doesn't look.
        assert_eq!(build(&store, &BuildId::of(b"two"), &[a, b]), first);
        let gets = store.gets.load(Ordering::Relaxed);
        assert_eq!(build(&store, &BuildId::unreadable(), &[a, b]), first);
        assert_eq!(store.gets.load(Ordering::Relaxed), gets);
    }

    #[test]
    fn a_lookup_takes_one_entry_and_one_more_for_each_answer_that_differs() {
        let store = Arc::new(MemStore::default());
        let id = BuildId::of(b"one");
        let gets = |text: &str| {
            let before = store.gets.load(Ordering::Relaxed);
            let mut db = Db::new();
            db.build = id.clone();
            db.set_store(store.clone());
            db.set_source("a.rok", text.to_string()).unwrap();
            let view = db.sync();
            view.uses(view.items(FileId(0)).defs[0]).unwrap();
            (store.gets.load(Ordering::Relaxed) - before, db.stats().get(QueryKind::Uses).executed)
        };
        let with = |b: &str, c: &str| format!("fn g() {{ b(); c(); }}\nfn b({b}) {{}}\nfn c({c}) {{}}\n");
        assert_eq!(gets(&with("", "")), (1, 1));
        assert_eq!(gets(&with("", "")), (1, 0));
        assert_eq!(gets(&with("", "x: i64")), (2, 1));
        assert_eq!(gets(&with("", "x: i64")), (2, 0));
        assert_eq!(gets(&with("x: i64", "x: i64")), (2, 1));
        assert_eq!(gets(&with("x: i64", "")), (3, 1));
        assert_eq!(gets(&with("x: i64", "")), (3, 0));
    }

    #[test]
    fn a_bad_entry_is_a_miss_and_is_replaced() {
        let store = Arc::new(MemStore::default());
        let id = BuildId::of(b"one");
        let files = [("a.rok", "fn g() { a(); }\nfn a() {}\n")];
        let first = build(&store, &id, &files);
        let good = store.entries.lock().unwrap().clone();
        // Every entry under another's name.
        let names: Vec<_> = good.keys().copied().collect();
        let moved = names.iter().zip(good.values().cycle().skip(1)).map(|(&n, e)| (n, e.clone())).collect();
        // Every entry damaged.
        let mut damaged = good.clone();
        for entry in damaged.values_mut() {
            entry[0] ^= 1;
        }
        for bad in [moved, damaged] {
            *store.entries.lock().unwrap() = bad;
            assert_eq!(build(&store, &id, &files), first);
            assert!(*store.entries.lock().unwrap() == good, "each was put back");
        }
    }

    #[test]
    fn a_member_of_a_cycle_is_never_stored() {
        let store = Arc::new(MemStore::default());
        let mut db = Db::new();
        db.set_store(store.clone());
        db.set_source("a.rok", "fn f1() { f2(); }\nfn f2() { f1(); }\nfn g() { f1(); }\n".to_string()).unwrap();
        let view = db.sync();
        for &def in view.items(FileId(0)).defs.iter() {
            let _ = view.uses(def);
        }
        assert_eq!(store.entries.lock().unwrap().len(), 1, "only `g`'s, which reports it");
    }

    #[test]
    fn a_definition_first_asked_for_after_an_edit_has_the_new_text() {
        let (mut db, defs) = one_file("fn a() { 1 }\n");
        // `a` was never parsed, so there is no memo to check: only its row can say what it is now.
        db.set_source("a.rok", "fn a() { 2 }\n".to_string()).unwrap();
        assert_eq!(&*db.sync().def_syntax(defs[0]).unwrap().0.as_ref().unwrap().text, "fn a() { 2 }");
    }

    #[test]
    fn a_change_in_the_last_of_several_dependencies_is_seen() {
        let (mut db, defs) = one_file("fn a() { b(1) + f1(2) }\n");
        let a = defs[0];
        db.set_source("b.rok", "fn b() { 1 }\nfn f1() { 1 }\n".to_string()).unwrap();
        let old = db.sync().uses(a);
        let before = db.stats();
        // `b` is read by its signature: an edit in its body stops there.
        db.set_source("b.rok", "fn b() { 2 }\nfn f1() { 1 }\n".to_string()).unwrap();
        assert_eq!(db.sync().uses(a), old);
        assert_eq!(delta(&db, &before, QueryKind::Signature).cut_off, 1);
        assert_eq!(delta(&db, &before, QueryKind::Uses).executed, 0);
        // `f1` is read by its body, last.
        db.set_source("b.rok", "fn b() { 2 }\nfn f1() { 2 }\n".to_string()).unwrap();
        assert_ne!(db.sync().uses(a), old);
        assert_eq!(delta(&db, &before, QueryKind::Uses).executed, 2, "`f1` and `a`");
    }

    #[test]
    fn counters_count_and_sampling_times_one_run_in_n() {
        let mut db = Db::new();
        db.set_threads(1);
        db.set_sample_every(4);
        db.set_source("a.rok", program(16)).unwrap();
        db.sync().check();
        let s = db.stats().get(QueryKind::DefForm);
        assert_eq!(s.executed, 16);
        assert_eq!(s.timed, 4);
        db.set_sample_every(0);
        check(&mut db, &program(17));
        assert_eq!(db.stats().get(QueryKind::DefForm).timed, 4);
        assert_eq!(db.stats().iter().count(), QueryKind::ALL.len());
    }
}
