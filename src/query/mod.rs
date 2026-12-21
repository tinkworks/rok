//! The query core (#4): memoised queries with their dependencies, revisions, and early cutoff when a
//! result is unchanged; definitions, the file's top-level items, are the keys. Results are
//! named by content so a store shared between worktrees can hold them (#13), and every query is
//! counted, and sampled for time, as it runs (#15). The design is in docs/query.md.

mod build_id;
mod db;
mod hash;
#[cfg(test)]
mod probe;
mod queries;
mod stats;
mod text;

pub use build_id::NoBuildId;
pub use db::{BadPath, Db, DefId, DefKey, FileId, Namespace, QueryKind, ResultKey, Revision};
pub use hash::{ContentHash, StableHasher, hash_str};
pub use queries::{DefSyntax, DefSyntaxData, Items, Parsed, Persist, Stage};
pub use stats::{DEFAULT_SAMPLE_EVERY, QueryStats, Stats};
pub use text::Text;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::build_id::BuildId;
    use super::db::Value as _;
    use super::probe::Uses;
    use super::*;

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
        let prev = i.saturating_sub(1);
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
                let callee = rng.pick(&["a", "b", "f1", "f2", "f7"]);
                out.push_str(&format!(
                    "fn {name}(n: i64) -> i64 {{\n    let x = n + {n};\n    if x > 9 {{ {callee}(x) }} else {{ {n} }}\n}}\n"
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

    type DefRow = (Namespace, String, u32, Option<String>, [ContentHash; 8]);

    /// Everything the queries say about the workspace, by key rather than by index, so that two
    /// databases can be compared.
    fn snapshot(db: &mut Db) -> BTreeMap<String, (Option<crate::syntax::Tree>, Vec<DefRow>)> {
        let mut out = BTreeMap::new();
        for file in db.files().collect::<Vec<_>>() {
            let tree = db.parse_file(file).tree.map(|t| (*t).clone());
            let mut rows = Vec::new();
            for &def in db.items(file).defs.iter() {
                let syntax = db.def_syntax(def);
                let k = db.def_key(def);
                let (ns, name, nth) = (k.ns, k.name.to_string(), k.nth);
                rows.push((
                    ns,
                    name,
                    nth,
                    syntax.0.as_ref().map(|d| d.text.to_string()),
                    [
                        // First, so that what it reads is brought up to date through it.
                        db.uses(def).0,
                        db.def_result_key::<Uses>(def).unwrap(),
                        syntax.fingerprint(db),
                        db.resolve(def).0,
                        db.type_check(def).0,
                        db.codegen(def).0,
                        db.content_key(&ResultKey::DefSyntax(def)).unwrap(),
                        db.content_key(&ResultKey::TypeCheck(def)).unwrap(),
                    ],
                ));
            }
            out.insert(db.path(file).to_string(), (tree, rows));
        }
        out
    }

    fn cold(files: &[(String, String)]) -> Db {
        let mut db = Db::new();
        for (path, text) in files {
            db.set_source(path, text.clone()).unwrap();
        }
        db
    }

    fn delta(db: &Db, before: &Stats, kind: QueryKind) -> QueryStats {
        db.stats().get(kind) - before.get(kind)
    }

    #[test]
    fn model_random_edits_give_what_a_cold_build_gives() {
        for seed in 0..200 {
            let mut rng = Rng(seed);
            let mut files: Vec<(String, String)> =
                (0..=rng.below(3)).map(|i| (format!("src/m{i}.rok"), random_program(&mut rng))).collect();
            let mut db = cold(&files);
            for step in 0..30 {
                let f = rng.below(files.len());
                files[f].1 = edit(&mut rng, &files[f].1);
                db.set_source(&files[f].0, files[f].1.clone()).unwrap();
                // Not every revision is looked at, so memos are checked across several edits too.
                if rng.below(3) != 0 || step == 29 {
                    let incremental = snapshot(&mut db);
                    let fresh = snapshot(&mut cold(&files));
                    assert!(incremental == fresh, "seed {seed} step {step}: {files:?}");
                }
            }
        }
    }

    #[test]
    fn an_edit_in_one_body_runs_only_that_definitions_queries() {
        let mut text = program(100);
        let mut db = Db::new();
        db.set_source("src/main.rok", text.clone()).unwrap();
        let n = db.check();
        assert_eq!(n, 100);
        let before = db.stats().clone();

        text = text.replacen("let mut x = a * 3 + 50;", "let mut x = a * 3 + 5000;", 1);
        db.set_source("src/main.rok", text).unwrap();
        db.check();

        for (kind, ran) in [
            (QueryKind::ParseFile, 1),
            (QueryKind::Items, 1),
            (QueryKind::DefParse, 1),
            (QueryKind::Resolve, 1),
            (QueryKind::TypeCheck, 1),
            (QueryKind::Codegen, 1),
        ] {
            assert_eq!(delta(&db, &before, kind).executed, ran, "{}", kind.name());
        }
        // The file's parse changed; its items didn't, so nothing that reads the list runs.
        assert_eq!(delta(&db, &before, QueryKind::ParseFile).cut_off, 0);
        assert_eq!(delta(&db, &before, QueryKind::Items).cut_off, 1);
        // Every other definition was checked, and not run.
        assert_eq!(delta(&db, &before, QueryKind::Codegen).verified, 99);
        assert_eq!(delta(&db, &before, QueryKind::DefParse).verified, 99);
        let edited = db.items(FileId(0)).defs[50];
        assert_eq!(db.def_key(edited).name, "f50");
        assert!(db.def_syntax(edited).0.unwrap().text.contains("+ 5000;"));
    }

    #[test]
    fn moving_items_or_editing_between_them_runs_no_definition() {
        let text = program(40);
        let mut db = Db::new();
        db.set_source("src/main.rok", text.clone()).unwrap();
        db.check();
        let before = db.stats().clone();
        // Every item moves down; none changes.
        db.set_source("src/main.rok", format!("// a new first line\n\n{text}")).unwrap();
        db.check();
        assert_eq!(delta(&db, &before, QueryKind::ParseFile).executed, 1);
        assert_eq!(delta(&db, &before, QueryKind::Items).cut_off, 1);
        assert_eq!(delta(&db, &before, QueryKind::DefParse).executed, 0);
        assert_eq!(delta(&db, &before, QueryKind::Codegen).executed, 0);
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

        let mut db = Db::new();
        db.set_source("a.rok", one.to_string()).unwrap();
        db.check();
        let def = db.items(FileId(0)).defs[0];
        let key = db.content_key(&ResultKey::TypeCheck(def)).unwrap();
        db.set_source("a.rok", other.to_string()).unwrap();
        assert_eq!(&*db.def_syntax(def).0.unwrap().text, other);
        assert_ne!(db.content_key(&ResultKey::TypeCheck(def)).unwrap(), key);
    }

    #[test]
    fn the_same_text_again_is_no_edit() {
        let mut db = Db::new();
        db.set_source("a.rok", program(3)).unwrap();
        db.check();
        let rev = db.revision();
        let before = db.stats().clone();
        db.set_source("a.rok", program(3)).unwrap();
        db.check();
        assert_eq!(db.revision(), rev);
        assert_eq!(delta(&db, &before, QueryKind::ParseFile).executed, 0);
        assert_eq!(delta(&db, &before, QueryKind::Codegen).hits, 3);
    }

    #[test]
    fn a_definition_removed_and_put_back_is_the_same_key() {
        let mut db = Db::new();
        let one = "fn a() {}\nfn b() { 1 }\n";
        db.set_source("a.rok", one.to_string()).unwrap();
        db.check();
        let b = db.items(FileId(0)).defs[1];
        db.set_source("a.rok", "fn a() {}\n".to_string()).unwrap();
        assert!(db.def_syntax(b).0.is_none());
        assert_eq!(db.items(FileId(0)).defs.len(), 1);
        db.set_source("a.rok", one.to_string()).unwrap();
        assert_eq!(db.items(FileId(0)).defs[1], b);
        assert_eq!(&*db.def_syntax(b).0.unwrap().text, "fn b() { 1 }");
    }

    #[test]
    fn names_repeat_by_namespace_and_order() {
        let mut db = Db::new();
        db.set_source("a.rok", "fn a() {}\nstruct a {}\nfn a() { 2 }\nfn () {}\n".to_string()).unwrap();
        let defs = db.items(FileId(0)).defs;
        let keys: Vec<_> = defs.iter().map(|&d| db.def_key(d)).map(|k| (k.ns, k.name.to_string(), k.nth)).collect();
        assert_eq!(
            keys,
            [
                (Namespace::Value, "a".to_string(), 0),
                (Namespace::Type, "a".to_string(), 0),
                (Namespace::Value, "a".to_string(), 1),
                (Namespace::Value, String::new(), 0)
            ]
        );
    }

    #[test]
    fn content_keys_are_the_same_in_another_worktree_and_change_with_the_text() {
        let main = program(30);
        let lib = "fn helper() -> i64 { 1 }\n".to_string();
        let mut a = Db::new();
        a.set_source("src/main.rok", main.clone()).unwrap();
        a.set_source("src/lib.rok", lib.clone()).unwrap();
        // Another worktree: files added in another order, so every index differs.
        let mut b = Db::new();
        b.set_source("src/lib.rok", lib).unwrap();
        b.set_source("src/main.rok", main.clone()).unwrap();
        let keys = |db: &mut Db, path: &str| -> Vec<ContentHash> {
            let file = db.file(path).unwrap();
            let defs = db.items(file).defs;
            let kinds = [ResultKey::DefSyntax, ResultKey::Resolve, ResultKey::TypeCheck];
            defs.iter().flat_map(|&d| kinds.map(|k| db.content_key(&k(d)).unwrap())).collect()
        };
        let ka = keys(&mut a, "src/main.rok");
        assert_eq!(ka, keys(&mut b, "src/main.rok"));
        assert_eq!(ka.iter().collect::<std::collections::HashSet<_>>().len(), ka.len(), "every result has its own name");

        b.set_source("src/main.rok", main.replacen("a * 3 + 6;", "a * 3 + 60;", 1)).unwrap();
        let kb = keys(&mut b, "src/main.rok");
        let changed: Vec<usize> = (0..ka.len()).filter(|&i| ka[i] != kb[i]).map(|i| i / 3).collect();
        assert_eq!(changed, [6, 6, 6], "only f6's results are named anew");

        // The same text under another path is another definition: a result may name its file.
        let mut c = Db::new();
        c.set_source("src/other.rok", main).unwrap();
        let kc = keys(&mut c, "src/other.rok");
        assert!(ka.iter().zip(&kc).all(|(a, c)| a != c));
    }

    #[test]
    fn content_keys_name_the_compilers_build() {
        let key = |build| {
            let mut db = Db::new();
            db.build = build;
            db.set_source("a.rok", "fn a() {}\n".to_string()).unwrap();
            let def = db.items(FileId(0)).defs[0];
            db.content_key(&ResultKey::TypeCheck(def))
        };
        assert_eq!(key(BuildId::of(b"one")), key(BuildId::of(b"one")));
        assert_ne!(key(BuildId::of(b"one")), key(BuildId::of(b"two")));
        assert_eq!(key(BuildId::running()), key(Db::new().build));
        assert!(key(BuildId::unreadable()).is_err(), "no name, rather than one that another build shares");
    }

    #[test]
    fn a_definition_first_asked_for_after_an_edit_has_the_new_text() {
        let mut db = Db::new();
        db.set_source("a.rok", "fn a() { 1 }\n".to_string()).unwrap();
        let a = db.items(FileId(0)).defs[0];
        // `a` was never parsed, so there is no memo to check: only its row can say what it is now.
        db.set_source("a.rok", "fn a() { 2 }\n".to_string()).unwrap();
        assert_eq!(&*db.def_syntax(a).0.unwrap().text, "fn a() { 2 }");
    }

    #[test]
    fn a_change_in_the_last_of_several_dependencies_is_seen() {
        let mut db = Db::new();
        db.set_source("a.rok", "fn a() { b(1) + f1(2) }\n".to_string()).unwrap();
        db.set_source("b.rok", "fn b() { 1 }\nfn f1() { 1 }\n".to_string()).unwrap();
        let a = db.items(FileId(0)).defs[0];
        let old = db.uses(a);
        let before = db.stats().clone();
        // `b` is read by its signature: an edit in its body stops there.
        db.set_source("b.rok", "fn b() { 2 }\nfn f1() { 1 }\n".to_string()).unwrap();
        assert_eq!(db.uses(a), old);
        assert_eq!(delta(&db, &before, QueryKind::Signature).cut_off, 1);
        assert_eq!(delta(&db, &before, QueryKind::Uses).executed, 0);
        // `f1` is read by its body, last.
        db.set_source("b.rok", "fn b() { 2 }\nfn f1() { 2 }\n".to_string()).unwrap();
        assert_ne!(db.uses(a), old);
        assert_eq!(delta(&db, &before, QueryKind::Uses).executed, 1);
    }

    #[test]
    fn results_round_trip_through_bytes() {
        let mut db = Db::new();
        db.set_source("a.rok", program(9)).unwrap();
        for &def in db.items(FileId(0)).defs.iter() {
            let s = db.def_syntax(def).0.unwrap();
            let back = DefSyntax::decode(&DefSyntax(Some(s.clone())).encode()).unwrap().0.unwrap();
            assert_eq!((&back.text, &back.tree), (&s.text, &s.tree));
            let c = db.codegen(def);
            assert_eq!(Stage::decode(&c.encode()), Some(c));
        }
        assert!(DefSyntax::decode(&DefSyntax(None).encode()).unwrap().0.is_none());
    }

    /// Every way to cut an entry short, one byte more, and every flipped bit.
    fn damaged(entry: &[u8]) -> Vec<Vec<u8>> {
        let cut = (0..entry.len()).map(|n| entry[..n].to_vec());
        let longer = (0..=u8::MAX).map(|b| [entry, &[b]].concat());
        let flipped = (0..entry.len() * 8).map(|bit| {
            let mut e = entry.to_vec();
            e[bit / 8] ^= 1 << (bit % 8);
            e
        });
        cut.chain(longer).chain(flipped).collect()
    }

    #[test]
    fn a_damaged_entry_is_refused() {
        let mut db = Db::new();
        db.set_source("a.rok", "fn a() -> i64 { 12 }\n".to_string()).unwrap();
        let def = db.items(FileId(0)).defs[0];
        for entry in [db.def_syntax(def).encode(), DefSyntax(None).encode()] {
            assert!(damaged(&entry).iter().all(|e| DefSyntax::decode(e).is_none()));
        }
        // These bytes would be a definition's text too, but the entry says they are a stage's.
        let stage = Stage(ContentHash([1; 32])).encode();
        assert!(Stage::decode(&stage).is_some());
        assert!(DefSyntax::decode(&stage).is_none(), "another kind's entry");
        assert!(damaged(&db.codegen(def).encode()).iter().all(|e| Stage::decode(e).is_none()));
    }

    #[test]
    fn counters_count_and_sampling_times_one_run_in_n() {
        let mut db = Db::new();
        db.set_sample_every(4);
        db.set_source("a.rok", program(16)).unwrap();
        db.check();
        let s = db.stats().get(QueryKind::DefParse);
        assert_eq!(s.executed, 16);
        assert_eq!(s.timed, 4);
        db.set_sample_every(0);
        db.set_source("a.rok", program(17)).unwrap();
        db.check();
        assert_eq!(db.stats().get(QueryKind::DefParse).timed, 4);
        assert_eq!(db.stats().iter().count(), QueryKind::ALL.len());
    }
}
