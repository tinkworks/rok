//! The cache on this machine's own file system (docs/cache.md): what another worktree and other processes find.
//! `src/cache/model.rs` has every order of steps and every fault, on one in memory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::{Duration, SystemTime};

use rok::cache::{Cache, Compiler, DEFAULT_CAP};
use rok::check::Checked;
use rok::query::{Db, QueryKind, ResultKey, Store as _, hash_str};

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
fn check(worktree: &Path, root: &Path) -> (Vec<Checked>, u64, u64) {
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
    let results = defs.map(|d| view.type_check(d).unwrap().clone()).collect();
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

/// A worktree whose functions are in other files finds what the first one made, on one thread or several, and shows an
/// error where it is there.
#[test]
fn a_worktree_with_other_files_makes_no_result_again() {
    let dir = scratch("layouts");
    let root = dir.join("cache");
    let functions: Vec<String> = (0..60).map(|i| format!("fn f{i}(a: i64) -> i64 {{ f{}(a) + {i} }}\n", (i + 7) % 60)).collect();
    let wrong = "fn wrong() -> i64 {\n    f1(true)\n}\n".to_string();
    let mut made = Vec::new();
    // How many files, and on how many threads.
    for (n, threads) in [(1, 1), (7, 1), (7, 8), (3, 8), (1, 8)] {
        let cache = Arc::new(open(&root));
        let mut db = Db::new();
        db.set_threads(threads);
        db.set_store(cache.clone());
        for file in 0..n {
            let own = functions.iter().skip(file).step_by(n).cloned().collect::<String>();
            let last = if file == n - 1 { wrong.as_str() } else { "" };
            db.set_source(&format!("{n}/{file}.rok"), own + last).unwrap();
        }
        let view = db.sync();
        view.check();
        let file = *view.files().last().unwrap();
        let def = *view.items(file).defs.last().unwrap();
        let shown = view.show(def, &view.type_check(def).unwrap().diagnostics[0]).unwrap();
        let start = shown.main.span.start as usize;
        assert_eq!((shown.main.file, &view.parse_file(file).unwrap().text[start..start + 4]), (file, "true"));
        cache.flush().unwrap();
        let stats = [QueryKind::Resolve, QueryKind::TypeCheck].map(|k| view.stats().get(k));
        made.push((stats.iter().map(|s| s.executed).sum::<u64>(), stats.iter().map(|s| s.loaded).sum::<u64>()));
    }
    assert_eq!(made, [(122, 0), (0, 122), (0, 122), (0, 122), (0, 122)]);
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

/// A pack this large is read in parts at first, and whole after many lookups.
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

/// A folder that went away in the middle of a run, and is there again but open to others, isn't written in.
#[cfg(unix)]
#[test]
fn a_folder_that_was_made_anew_during_a_run_is_checked_again() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = scratch("anew").join("rok");
    let cache = open(&root);
    cache.put(hash_str("a"), b"a");
    fs::remove_dir_all(&root).unwrap();
    cache.flush().unwrap();
    assert_eq!(open(&root).get(hash_str("a")).as_deref(), Some(&b"a"[..]), "only gone: it is made again");

    let folder = fs::read_dir(root.join("v1")).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).unwrap();
    fs::remove_dir_all(&root).unwrap();
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(root.join("v1"), fs::Permissions::from_mode(0o777)).unwrap();
    cache.put(hash_str("b"), b"b");
    assert!(cache.flush().unwrap_err().to_string().contains("is open to other users"));
    assert_eq!(files(&root).len(), 0);
}

/// Not a test of its own: the program that [`a_running_compiler_never_takes_another_builds_identity`] starts. It says who it is
/// once its input ends.
#[test]
#[ignore = "started by another test"]
fn says_which_compiler_it_is() {
    println!("started");
    std::io::stdin().read_line(&mut String::new()).unwrap();
    // The file is older than this, so only what is in it can tell.
    let later = SystemTime::now() + Duration::from_hours(1);
    let folder = Compiler::of_this_program(later).map(|c| format!("{c:?}"));
    let mut db = Db::new();
    db.set_source("a.rok", "fn a() {}\n".into()).unwrap();
    let view = db.sync();
    let key = view.content_key(&ResultKey::Resolve(view.items(view.files()[0]).defs[0]));
    println!("folder: {}", folder.unwrap_or_else(|e| format!("none, {e}")));
    println!("engine: {}", key.map_or_else(|e| format!("none, {e}"), |k| k.to_string()));
}

/// The path a compiler was started by leads to another build while it runs, as when a version manager switches.
#[cfg(unix)]
#[test]
fn a_running_compiler_never_takes_another_builds_identity() {
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::os::unix::fs::symlink;
    use std::process::{Command, Stdio};

    let dir = scratch("switched");
    let exe = std::env::current_exe().unwrap();
    let mut other = fs::read(&exe).unwrap();
    let mark = b"rok, a compiler built from this:";
    let marks: Vec<_> = other.windows(mark.len()).enumerate().filter(|(_, w)| w == mark).map(|(at, _)| at).collect();
    assert_ne!(marks.len(), 0);
    for at in marks {
        other[at + mark.len()] ^= 1;
    }
    let said = |by: &str, switch: &dyn Fn(&Path)| {
        let at = dir.join(by);
        for (version, code) in [("v1", None), ("v2", Some(&other))] {
            fs::create_dir_all(at.join(version)).unwrap();
            match code {
                None => _ = fs::copy(&exe, at.join(version).join("rok")).unwrap(),
                Some(code) => fs::write(at.join(version).join("rok"), code).unwrap(),
            }
        }
        symlink("v1", at.join("now")).unwrap();
        symlink("v1/rok", at.join("rok")).unwrap();
        let path = match by {
            "folder link" => "now/rok",
            "file link" => "rok",
            _ => "v1/rok",
        };
        let mut child = Command::new(at.join(path))
            .args(["--ignored", "--exact", "--nocapture", "says_which_compiler_it_is"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("started") {
            line.clear();
            assert_ne!(out.read_line(&mut line).unwrap(), 0, "it starts");
        }
        switch(&at);
        drop(child.stdin.take());
        let mut rest = String::new();
        out.read_to_string(&mut rest).unwrap();
        assert!(child.wait().unwrap().success(), "{rest}");
        ["folder: ", "engine: "].map(|part| rest.lines().find_map(|l| l.strip_prefix(part)).unwrap().to_string())
    };
    let link = |to: &str, at: PathBuf| {
        fs::remove_file(&at).unwrap();
        symlink(to, at).unwrap();
    };
    let right = said("nothing", &|_| {});
    assert!(right.iter().all(|r| !r.starts_with("none")), "{right:?}");
    for (by, switch) in [
        ("folder link", &(|at: &Path| link("v2", at.join("now"))) as &dyn Fn(&Path)),
        ("file link", &|at| link("v2/rok", at.join("rok"))),
        ("renamed", &|at| {
            fs::rename(at.join("v1"), at.join("old")).unwrap();
            fs::rename(at.join("v2"), at.join("v1")).unwrap();
        }),
    ] {
        for (got, right) in said(by, switch).iter().zip(&right) {
            // Linux still knows the file that runs.
            assert!(got == right || got.starts_with("none, "), "{by}: {got}, not {right}");
            assert!(!cfg!(target_os = "macos") || got.contains("another build is in its place"), "{by}: {got}");
        }
    }
}
