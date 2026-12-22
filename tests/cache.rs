//! The cache on this machine's own file system (docs/cache.md): what another worktree and other processes find.
//! `src/cache/model.rs` has every order of steps and every fault, on one in memory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

use rok::cache::{Cache, Compiler, DEFAULT_CAP};
use rok::query::{Db, QueryKind, Stage, Store as _, hash_str};

/// An empty folder of one test.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cache").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open(root: &Path) -> Cache {
    Cache::open(root, Compiler::named("test"), DEFAULT_CAP).unwrap()
}

/// Every file under a folder.
fn files(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    entries.flat_map(|p| if p.is_dir() { files(&p) } else { vec![p] }).collect()
}

/// Checks a worktree's files with the cache, as a build would: the results, how many were made and how many found.
fn check(worktree: &Path, root: &Path) -> (Vec<Stage>, u64, u64) {
    let cache = Arc::new(open(root));
    let mut db = Db::new();
    db.set_store(cache.clone());
    for path in files(worktree) {
        let relative = path.strip_prefix(worktree).unwrap().components().map(|c| c.as_os_str().to_str().unwrap()).collect::<Vec<_>>();
        db.set_source(&relative.join("/"), fs::read_to_string(&path).unwrap()).unwrap();
    }
    let view = db.sync();
    view.check();
    let defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
    let results = defs.map(|d| *view.type_check(d).unwrap()).collect();
    cache.flush().unwrap();
    let stats = [QueryKind::Resolve, QueryKind::TypeCheck].map(|k| db.stats().get(k));
    (results, stats.iter().map(|s| s.executed).sum(), stats.iter().map(|s| s.loaded).sum())
}

/// A worktree with two files of 100 functions.
fn worktree(at: &Path, edited: bool) {
    fs::create_dir_all(at.join("src/more")).unwrap();
    for (file, x) in [("src/main.rok", 1), ("src/more/other.rok", 2)] {
        let body = |i: u32| if edited && i == 50 && x == 1 { "a + 1" } else { "a" };
        let text: Vec<String> = (0..100).map(|i| format!("fn f{x}_{i}(a: i64) -> i64 {{ {} + {i} }}\n", body(i))).collect();
        fs::write(at.join(file), text.concat()).unwrap();
    }
}

#[test]
fn a_second_worktree_makes_no_result_again_and_no_path_is_stored() {
    let dir = scratch("worktrees");
    let root = dir.join("cache");
    let [one, two, three] = ["worktree-one", "worktree-two", "worktree-three"].map(|w| dir.join(w));
    worktree(&one, false);
    worktree(&two, false);
    worktree(&three, true);
    let first = check(&one, &root);
    assert_eq!((first.1, first.2), (400, 0), "two queries for each definition");
    assert_eq!(check(&two, &root), (first.0.clone(), 0, 400));
    let edited = check(&three, &root);
    assert_eq!((edited.1, edited.2), (2, 398));
    assert_eq!(check(&three, &root), (edited.0, 0, 400));
    assert_eq!(check(&one, &root), (first.0, 0, 400));

    let cached = files(&root);
    assert!(cached.len() >= 2, "{cached:?}");
    for file in cached {
        let bytes = fs::read(&file).unwrap();
        for part in [&b"worktree-"[..], dir.to_str().unwrap().as_bytes()] {
            assert!(!bytes.windows(part.len()).any(|w| w == part), "{} has a path", file.display());
        }
    }
}

#[test]
fn runs_at_once_find_right_results_and_lose_none() {
    let root = scratch("at-once");
    let names = |by: usize| (0..400usize).map(move |n| n + by * 100);
    let entry = |n: usize| format!("result {n} ").into_bytes().repeat(20);
    let start = Barrier::new(8);
    std::thread::scope(|scope| {
        for by in 0..8 {
            let (root, start) = (&root, &start);
            scope.spawn(move || {
                for _ in 0..5 {
                    start.wait();
                    // Its own, as a process has.
                    let cache = open(root);
                    for n in names(by) {
                        let name = hash_str(&n.to_string());
                        match cache.get(name) {
                            Some(got) => assert_eq!(got, entry(n)),
                            None => cache.put(name, &entry(n)),
                        }
                    }
                    cache.flush().unwrap();
                }
            });
        }
    });
    let cache = open(&root);
    assert!((0..1100).all(|n| cache.get(hash_str(&n.to_string())) == Some(entry(n))));
    assert!(files(&root).iter().all(|f| f.extension().is_none_or(|e| e != "tmp")));
}

/// A pack this large is read in parts at first, and whole after some lookups.
#[test]
fn a_large_pack_gives_each_result_and_no_other() {
    let root = scratch("large");
    let entry = |n: usize| vec![u8::try_from(n % 251).unwrap(); n % 700];
    let cache = open(&root);
    for n in 0..5000 {
        cache.put(hash_str(&n.to_string()), &entry(n));
    }
    cache.flush().unwrap();
    for from in [0, 2500] {
        let cache = open(&root);
        for n in from..5000 {
            assert_eq!(cache.get(hash_str(&n.to_string())), Some(entry(n)), "{n}");
            assert_eq!(cache.get(hash_str(&format!("not {n}"))), None);
        }
    }
}

#[cfg(unix)]
#[test]
fn the_folder_is_this_users_alone_or_not_used() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let dir = scratch("private");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let set = |p: &Path, mode| fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    let refused = |root: &Path| Cache::open(root, Compiler::named("test"), DEFAULT_CAP).err().map(|e| e.to_string());

    let root = dir.join("new/rok");
    let cache = open(&root);
    cache.put(hash_str("a"), b"a");
    cache.flush().unwrap();
    assert_eq!([mode(&dir.join("new")), mode(&root), mode(&root.join("v1"))], [0o700; 3]);
    for file in files(&root).iter().filter(|f| f.extension().is_some_and(|e| e == "pack")) {
        assert_eq!((mode(file), mode(file.parent().unwrap())), (0o600, 0o700));
    }

    // Through a symlink of one's own.
    symlink("new", dir.join("link")).unwrap();
    assert_eq!(open(&dir.join("link/rok")).get(hash_str("a")).as_deref(), Some(&b"a"[..]));

    set(&root, 0o777);
    assert!(refused(&root).unwrap().ends_with("new/rok can be written by other users"));
    set(&root, 0o755);
    assert_eq!(refused(&root), None, "what is in it is closed");
    set(&root.join("v1"), 0o750);
    assert!(refused(&root).unwrap().contains("new/rok/v1 is open to other users"));
    fs::remove_dir_all(root.join("v1")).unwrap();
    symlink(&dir, root.join("v1")).unwrap();
    assert!(refused(&root).unwrap().contains("new/rok/v1 is not a folder"));
    fs::write(dir.join("file"), "").unwrap();
    assert!(refused(&dir.join("file")).unwrap().ends_with("file is not a folder"));
}
