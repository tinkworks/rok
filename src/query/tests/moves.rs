//! Definitions that move from file to file: their keys say nothing of files, so nothing runs again, and what has a
//! place is shown where it is now.

use super::*;
use crate::testgen::mixed;

type Files = BTreeMap<String, String>;

/// A program's items, each with what is written before it.
fn items(texts: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for text in texts {
        let tree = parse(text).unwrap();
        let mut start = 0;
        for item in tree.items() {
            let end = tree.span(item).end as usize;
            out.push(text[start..end].to_string());
            start = end;
        }
    }
    out
}

/// Every definition there is, and its file.
fn everywhere(view: View<'_>) -> impl Iterator<Item = (DefId, FileId)> {
    view.files().iter().flat_map(move |&f| view.items(f).defs.iter().map(move |&d| (d, f)))
}

/// Every definition, in the order of the keys.
fn by_key(view: View<'_>) -> Vec<DefId> {
    let mut defs: Vec<DefId> = everywhere(view).map(|d| d.0).collect();
    defs.sort_by_key(|&d| view.def_key(d));
    defs
}

fn shuffle<T>(rng: &mut Rng, all: &mut [T]) {
    for i in (1..all.len()).rev() {
        all.swap(i, rng.below(i + 1));
    }
}

/// The items in any order in up to five files, some of them empty, with other lines between them.
fn spread(rng: &mut Rng, items: &[String]) -> Files {
    let paths: Vec<String> = (0..=rng.below(5)).map(|_| format!("{}{}.rok", rng.pick(&["", "a/", "b/c/"]), rng.below(9))).collect();
    let mut files: Files = paths.iter().map(|p| (p.clone(), String::new())).collect();
    let mut items = items.to_vec();
    shuffle(rng, &mut items);
    for item in items {
        let file = files.get_mut(&paths[rng.below(paths.len())]).unwrap();
        *file = format!("{file}{}{item}\n", rng.pick(&["", "\n", "// é\n\n", "   "]));
    }
    files
}

/// Makes these the files there are, in any order, for one sync.
fn set(rng: &mut Rng, db: &mut Db, files: &Files) {
    let view = db.sync();
    let there: Vec<String> = view.files().iter().map(|&f| view.path(f).to_string()).collect();
    let gone = there.into_iter().filter(|p| !files.contains_key(p)).map(|p| (p, None));
    let mut edits: Vec<_> = files.iter().map(|(p, t)| (p.clone(), Some(t.clone()))).chain(gone).collect();
    shuffle(rng, &mut edits);
    for (path, text) in edits {
        match text {
            Some(text) => drop(db.set_source(&path, text).unwrap()),
            None => assert!(db.remove_source(&path).unwrap()),
        }
    }
}

/// The queries a build asks: all but those that only tests have, which list files.
const REAL: [QueryKind; 8] = [
    QueryKind::DefForm,
    QueryKind::DefParse,
    QueryKind::Signature,
    QueryKind::Resolve,
    QueryKind::TypeCheck,
    QueryKind::BorrowCheck,
    QueryKind::Mir,
    QueryKind::Codegen,
];

/// How many queries ran or were loaded since, by kind.
fn made(view: View<'_>, before: &Stats) -> Vec<(&'static str, u64, u64)> {
    let now = view.stats();
    let all = REAL.map(|k| (k, now.get(k) - before.get(k))).map(|(k, s)| (k.name(), s.executed, s.loaded));
    all.into_iter().filter(|a| a.1 + a.2 > 0).collect()
}

/// Everything a build says, without where it is: by key, what each query says and its results' names.
fn said(view: View<'_>) -> Vec<(String, Vec<ContentHash>)> {
    view.generate();
    let of = |d: DefId| {
        let names = [ResultKey::Resolve(d), ResultKey::TypeCheck(d)].map(|k| view.content_key(&k).unwrap());
        let code = view.result_name::<super::super::codegen::Codegen>(d).unwrap();
        REAL.iter().map(|&k| view.said(k, d)).chain(names).chain([code]).collect()
    };
    by_key(view).into_iter().map(|d| (format!("{:?}", view.def_key(d)), of(d))).collect()
}

/// The bytes of the code, function after function, and the functions' symbols, in the order of the keys.
fn code(view: View<'_>) -> Vec<(String, Vec<u8>)> {
    let object = |d: DefId| Some((symbol_name(view.def_key(d).name).into(), view.codegen(d).unwrap().0.as_ref().ok()?.bytes().to_vec()));
    by_key(view).into_iter().filter_map(object).collect()
}

fn dbs(store: &Arc<MemStore>) -> Vec<(String, Db)> {
    let make = |threads: usize, stored: bool| {
        let mut db = Db::new();
        db.set_threads(threads);
        db.patience = Duration::ZERO;
        if stored {
            db.set_store(store.clone());
        }
        (format!("{threads} threads, store: {stored}"), db)
    };
    vec![make(1, false), make(8, false), make(1, true), make(8, true)]
}

#[test]
fn moving_definitions_between_files_runs_no_query_and_gives_the_same_bytes() {
    let (mut wrong, mut functions, mut moved) = (0, 0, 0);
    for seed in 0..25 {
        let mut rng = Rng(seed);
        // Programs without an error, and with some.
        let texts = if seed % 3 == 0 { vec![mixed(seed)] } else { typed(seed).files };
        let mut items = items(&texts);
        // One definition for each name: with two, their order says which is meant.
        let mut names = std::collections::HashSet::new();
        items.retain(|i| {
            let tree = parse(i).unwrap();
            let name = |&n: &NodeId| (tree.kind(n) == Kind::Fn, tree.token_text(i, tree.token_range(n).0 + 1).to_string());
            tree.items().first().is_some_and(|n| names.insert(name(n)))
        });
        items.push("fn wrong_1(a: i64) -> i64 {\n    let unused = 1;\n    missing(a) + true\n}".into());
        items.push("fn wrong_2(a: &mut i64) { *a = 1; wrong_1(2, 3) }".into());
        let store = Arc::new(MemStore::default());
        let mut dbs = dbs(&store);
        let mut first = None;
        for step in 0..6 {
            let files = spread(&mut rng, &items);
            let want = snapshot(cold(&files).sync());
            wrong += want.values().flat_map(|f| &f.1).filter(|r| r.2.iter().any(|s| s.starts_with('R'))).count();
            for (who, db) in &mut dbs {
                let old: std::collections::HashMap<_, _> = everywhere(db.sync()).collect();
                set(&mut rng, db, &files);
                let before = db.stats();
                let view = db.sync();
                let now = (said(view), code(view));
                functions += now.1.len();
                let ran = made(view, &before);
                if step == 0 {
                    assert_ne!(ran, []);
                } else {
                    assert_eq!(ran, [], "seed {seed} step {step}, {who}: {files:?}");
                }
                moved += everywhere(view).filter(|(d, f)| old.get(d).is_some_and(|o| o != f)).count();
                assert!(*first.get_or_insert_with(|| now.clone()) == now, "seed {seed} step {step}, {who}: {files:?}");
                // With every place: errors, files, lines and columns.
                assert!(snapshot(view) == want, "seed {seed} step {step}, {who}: {files:?}");
            }
        }
    }
    assert!(wrong > 300 && functions > 1000 && moved > 2000, "{wrong} errors, {functions} functions, {moved} moves");
}

/// The same where names repeat, so that a move can change which definition one means, with edits on the way: whatever
/// ran, the results are a cold build's. In four tests, as one took 21 s of its 30 s in CI (#138). No seed shares anything with
/// another.
#[test]
fn model_moves_of_names_that_repeat_give_what_a_cold_build_gives_1() {
    moves_of_names_that_repeat_give_what_a_cold_build_gives(0..15);
}

#[test]
fn model_moves_of_names_that_repeat_give_what_a_cold_build_gives_2() {
    moves_of_names_that_repeat_give_what_a_cold_build_gives(15..30);
}

#[test]
fn model_moves_of_names_that_repeat_give_what_a_cold_build_gives_3() {
    moves_of_names_that_repeat_give_what_a_cold_build_gives(30..45);
}

#[test]
fn model_moves_of_names_that_repeat_give_what_a_cold_build_gives_4() {
    moves_of_names_that_repeat_give_what_a_cold_build_gives(45..60);
}

fn moves_of_names_that_repeat_give_what_a_cold_build_gives(seeds: std::ops::Range<u64>) {
    let mut twice = 0;
    for seed in seeds {
        let mut rng = Rng(seed);
        let mut items: Vec<String> = Vec::new();
        for _ in 0..3 {
            items.extend(self::items(&[random_program(&mut rng)]));
        }
        items.push("fn ".into());
        let store = Arc::new(MemStore::default());
        let mut dbs = dbs(&store);
        let mut files = spread(&mut rng, &items);
        for step in 0..10 {
            match rng.below(4) {
                0 => files = spread(&mut rng, &items),
                // One file alone, so that the others' definitions get other numbers.
                1 => drop(files.pop_first()),
                2 => drop(files.insert(format!("{}.rok", rng.below(9)), random_program(&mut rng))),
                _ => files.values_mut().for_each(|t| *t = edit(&mut rng, t)),
            }
            let want = snapshot(cold(&files).sync());
            twice += want.values().flat_map(|f| &f.1).filter(|r| r.0.contains("nth: 1")).count();
            for (who, db) in &mut dbs {
                set(&mut rng, db, &files);
                if step % 3 == 2 {
                    continue;
                }
                ask_all(db.sync(), 2, &mut rng);
                assert!(snapshot(db.sync()) == want, "seed {seed} step {step}, {who}: {files:?}");
            }
        }
    }
    println!("{twice} definitions that aren't the first of their name");
    assert!(twice > 125, "{twice} definitions that aren't the first of their name");
}

/// The diagnostics as a user sees them, by path, line and column.
fn shown(view: View<'_>) -> Vec<String> {
    let at = |n: &Note| {
        let before = &view.parse_file(n.file).unwrap().text[..n.span.start as usize];
        let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
        format!("{}:{}:{column}: {}", view.path(n.file), before.matches('\n').count() + 1, n.message)
    };
    let mut out = Vec::new();
    for (def, _) in everywhere(view) {
        for d in view.borrow_check(def).unwrap().diagnostics.iter().chain(&view.type_check(def).unwrap().diagnostics) {
            let d = view.show(def, d).unwrap();
            out.push([&d.main].into_iter().chain(&d.related).map(at).collect::<Vec<_>>().join(" / "));
        }
    }
    out
}

#[test]
fn a_renamed_split_or_merged_file_runs_nothing_and_its_errors_are_where_they_are_now() {
    let point = "struct P { x: i64 }\n";
    let bad = "fn bad(p: P) -> i64 {\n    p.y\n}\n";
    let ok = "fn ok() -> i64 { bad(P { x: 1 }) }\n";
    let error = |at: &str| at.to_string() + ": ";
    let steps: [(&[(&str, String)], String); 5] = [
        (&[("a.rok", format!("{point}{bad}{ok}"))], error("a.rok:3:7")),
        (&[("src/z.rok", format!("{point}{bad}{ok}"))], error("src/z.rok:3:7")),
        (&[("src/z.rok", format!("{ok}\n{point}")), ("b.rok", format!("// moved\n\n{bad}"))], error("b.rok:4:7")),
        (&[("src/z.rok", format!("{ok}\n{bad}\n{point}"))], error("src/z.rok:4:7")),
        (&[("0.rok", bad.into()), ("1.rok", ok.into()), ("2.rok", point.into())], error("0.rok:2:7")),
    ];
    for (who, mut db) in dbs(&Arc::default()) {
        let mut rng = Rng(1);
        for (i, (files, at)) in steps.iter().enumerate() {
            let files: Files = files.iter().map(|(p, t)| ((*p).to_string(), t.clone())).collect();
            set(&mut rng, &mut db, &files);
            let before = db.stats();
            let view = db.sync();
            view.generate();
            let errors = shown(view);
            assert_eq!(errors, shown(cold(&files).sync()), "step {i}, {who}");
            assert!(errors.len() == 1 && errors[0].starts_with(at), "step {i}, {who}: {errors:?}");
            assert!(i == 0 || made(view, &before).is_empty(), "step {i}, {who}: {:?}", made(view, &before));
        }
    }
}

/// The first by path has the name, whichever came first, and the other is told so. A file that nobody edited has
/// other definitions in its list then.
#[test]
fn two_definitions_of_a_name_in_two_files_are_the_same_error_in_any_order() {
    let files = [("a.rok", "fn f() -> i64 { 1 }\n"), ("b.rok", "\nfn f() -> bool { true }\n"), ("c.rok", "fn g() -> i64 { f() }\n")];
    let want = ["b.rok:2:4: a function named `f` is defined already / a.rok:1:4: the first is here"];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        for at_once in [true, false] {
            let mut db = Db::new();
            for i in order {
                let (path, text) = files[i];
                db.set_source(path, text.into()).unwrap();
                if !at_once {
                    db.sync().generate();
                }
            }
            assert_eq!(shown(db.sync()), want, "{order:?} {at_once}");
            // Without the first, the second has the name, and its number.
            db.remove_source("a.rok").unwrap();
            let view = db.sync();
            assert_eq!(view.def_key(view.items(view.file("b.rok").unwrap()).defs[0]).nth, 0);
            assert!(shown(view)[0].starts_with("c.rok:1:"), "{:?}", shown(view));
            db.set_source("a.rok", files[0].1.into()).unwrap();
            assert_eq!(shown(db.sync()), want, "{order:?} {at_once}");
        }
    }
}

/// Another worktree with the same definitions in other files finds every result.
#[test]
fn worktrees_with_other_files_share_results() {
    for seed in 0..10 {
        let mut rng = Rng(seed);
        let items = items(&typed(seed).files);
        let store = Arc::new(MemStore::default());
        let mut first = None;
        for threads in [1, 8, 1] {
            let files = spread(&mut rng, &items);
            let mut db = cold(&files);
            db.set_threads(threads);
            db.set_store(store.clone());
            let now = said(db.sync());
            let stats = [QueryKind::Resolve, QueryKind::TypeCheck, QueryKind::Codegen].map(|k| db.stats().get(k));
            let view = db.sync();
            let none = everywhere(view).filter(|d| view.codegen(d.0).unwrap().0.is_err()).count();
            match &first {
                None => first = Some(now),
                Some(first) => {
                    assert!(*first == now, "seed {seed}");
                    let ran = stats.map(|s| s.executed);
                    // That a struct has no code isn't stored.
                    assert_eq!(ran, [0, 0, u64::try_from(none).unwrap()], "seed {seed}");
                }
            }
        }
    }
}
