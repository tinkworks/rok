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

mod processes {
    //! Processes of their own on one cache, as worktrees that build at once have: each is this test program, started
    //! with `worker`. Those here take seconds; `stress` runs for as long as it is told, with its seed printed.

    use std::collections::BTreeSet;
    use std::fs;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::{Duration, Instant, SystemTime};

    use rok::cache::{Cache, Compiler, DEFAULT_CAP};
    use rok::check::Checked;
    use rok::query::{ContentHash, Db, Store as _, hash_str};

    use super::{files, scratch};

    /// In the folder that holds a cache of these tests, so that a worker is never pointed at a real one.
    const MADE_HERE: &str = "made-by-rok-cache-tests";
    /// How long a worker may say nothing: generous, as a loaded machine is slow, but less than the 30 s after which nextest
    /// ends a test (.config/nextest.toml).
    const LIMIT: Duration = Duration::from_secs(20);
    const HOUR: Duration = Duration::from_hours(1);

    /// `SplitMix64`.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) % n
        }
    }

    fn name(n: u64) -> ContentHash {
        hash_str(&format!("process {n}"))
    }

    /// The one right result under a name, as the engine's are: every tenth is too large for its pack to be read whole.
    fn entry(n: u64) -> Vec<u8> {
        format!("{n}:").into_bytes().repeat(if n.is_multiple_of(10) { 5000 } else { usize::try_from(1 + n % 7).unwrap() })
    }

    /// A worktree's sources: most are the same in all, a few differ, and one has an error in some.
    fn sources(worktree: u64) -> Vec<(String, String)> {
        let shared: Vec<String> = (0..40).map(|i| format!("fn f{i}(a: i64) -> i64 {{ a * {i} + {} }}\n", (i + 3) % 40)).collect();
        let own: Vec<String> = (0..5).map(|i| format!("fn g{i}(a: i64) -> i64 {{ f{i}(a) + {} }}\n", worktree % 3)).collect();
        let mut own = own.concat();
        if worktree % 3 == 2 {
            own.push_str("fn wrong() -> i64 {\n    f1(true)\n}\n");
        }
        vec![("src/main.rok".into(), shared.concat()), (format!("src/w{}.rok", worktree % 3), own)]
    }

    fn checked(sources: &[(String, String)], cache: Option<Arc<Cache>>) -> Vec<Checked> {
        let mut db = Db::new();
        db.set_threads(2);
        if let Some(cache) = cache {
            db.set_store(cache);
        }
        for (path, text) in sources {
            db.set_source(path, text.clone()).unwrap();
        }
        let view = db.sync();
        view.check();
        let defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
        defs.map(|d| view.type_check(d).unwrap().clone()).collect()
    }

    /// Sets a file's time of last change back by two hours, as if a run had left it long ago.
    fn age(path: &Path) {
        let then = SystemTime::now() - HOUR * 2;
        fs::OpenOptions::new().write(true).open(path).and_then(|f| f.set_modified(then)).unwrap();
    }

    fn var(name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn number(name: &str) -> Option<u64> {
        var(name).map(|v| v.parse().unwrap_or_else(|_| panic!("{name} is no number: {v}")))
    }

    /// Not a test of its own: the process that the others start. It opens the cache, says `ready`, and once its input
    /// ends gets or puts every result its worktree wants, checks its sources with and without the cache, and flushes.
    /// It says what it wrote, and fails on a wrong result.
    #[test]
    #[ignore = "started by other tests"]
    fn worker() {
        let root = PathBuf::from(var("ROK_TEST_CACHE").expect("ROK_TEST_CACHE: this is started by another test"));
        assert!(root.parent().is_some_and(|p| p.join(MADE_HERE).is_file()), "{} isn't a folder of these tests", root.display());
        let (seed, worktree) = (number("ROK_TEST_SEED").unwrap_or(0), number("ROK_TEST_WORKTREE").unwrap_or(0));
        let limit_files = |var: &str| {
            #[cfg(unix)]
            if let Some(limit) = number(var) {
                use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
                setrlimit(Resource::Fsize, Rlimit { current: Some(limit), maximum: getrlimit(Resource::Fsize).maximum }).unwrap();
            }
            #[cfg(not(unix))]
            assert!(number(var).is_none(), "{var}: this system has no such limit");
        };
        limit_files("ROK_TEST_FILE_LIMIT");
        let say = |what: &str| println!("rok-worker: {what}");
        let cache = Arc::new(Cache::open(&root, Compiler::named("test"), number("ROK_TEST_CAP").unwrap_or(DEFAULT_CAP)).unwrap());
        say("ready");
        std::io::stdin().read_line(&mut String::new()).unwrap();
        limit_files("ROK_TEST_LATER_FILE_LIMIT");

        let mut rng = Rng(seed);
        let from = worktree * 100;
        let wants: Vec<u64> = (from..from + 300).chain((0..20).map(|_| rng.below(1000))).collect();
        let mut put = BTreeSet::new();
        for (i, &n) in wants.iter().enumerate() {
            if i % 40 == 0 {
                say("step");
            }
            if let Some(got) = cache.get(name(n)) {
                assert!(got == entry(n), "{n} is wrong: {} bytes", got.len());
            } else {
                cache.put(name(n), &entry(n));
                put.insert(n);
            }
        }
        let sources = sources(worktree);
        assert!(checked(&sources, Some(cache.clone())) == checked(&sources, None), "the cache changed what a check says");
        if var("ROK_TEST_SWEEP").is_some() {
            // Due now.
            let mark = fs::read_dir(&root).unwrap().map(|e| e.unwrap().path().join("swept")).find(|p| p.is_file());
            if let Some(mark) = mark {
                age(&mark);
            }
        }
        say("flushing");
        match cache.flush() {
            Ok(()) => say(&format!("flushed {}", put.iter().map(u64::to_string).collect::<Vec<_>>().join(","))),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded) => say(&format!("full: {e}")),
            Err(e) => say(&format!("not written: {e}")),
        }
    }

    /// A worker that is killed and waited for however its test ends.
    struct Running {
        child: Child,
        go: Option<ChildStdin>,
        lines: Receiver<String>,
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// What a worker said within a time.
    enum Said {
        Line(String),
        Ended,
        Nothing,
    }

    /// How a worker ended.
    #[derive(Debug, Default)]
    struct Done {
        /// What it put, if it says its flush wrote it.
        flushed: Option<Vec<u64>>,
        /// Why its flush failed.
        failed: Option<String>,
        /// That it ended well. If not, it was killed: `finish` fails for one that failed by itself.
        ok: bool,
    }

    impl Running {
        fn start(root: &Path, vars: &[(&str, String)]) -> Running {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "--nocapture", "processes::worker"])
                .env("ROK_TEST_CACHE", root)
                .envs(vars.iter().map(|(k, v)| (k, v)))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let out = child.stdout.take().unwrap();
            let (send, lines) = channel();
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if let Some(said) = line.strip_prefix("rok-worker: ")
                        && send.send(said.to_string()).is_err()
                    {
                        break;
                    }
                }
            });
            let go = child.stdin.take();
            let running = Running { child, go, lines };
            assert_eq!(running.next().as_deref(), Some("ready"));
            running
        }

        /// What it says next; `None` once it ended.
        fn next(&self) -> Option<String> {
            match self.next_within(LIMIT) {
                Said::Line(line) => Some(line),
                Said::Ended => None,
                Said::Nothing => panic!("a worker said nothing for {LIMIT:?}"),
            }
        }

        fn next_within(&self, limit: Duration) -> Said {
            match self.lines.recv_timeout(limit) {
                Ok(line) => Said::Line(line),
                Err(RecvTimeoutError::Disconnected) => Said::Ended,
                Err(RecvTimeoutError::Timeout) => Said::Nothing,
            }
        }

        fn go(&mut self) {
            let mut go = self.go.take().unwrap();
            go.write_all(b"go\n").unwrap();
        }

        /// Waits for it to end, or kills it after so many lines, `None` for never: `delay` later, or at its next line if
        /// that comes first.
        fn finish(mut self, kill_after: Option<usize>, delay: Duration) -> Done {
            let mut done = Done::default();
            let mut seen = 0;
            let mut kill_at: Option<Instant> = None;
            loop {
                let line = match kill_at {
                    None => self.next(),
                    Some(at) => match self.next_within(at.saturating_duration_since(Instant::now())) {
                        Said::Line(line) => Some(line),
                        Said::Ended => None,
                        // The moment came first.
                        Said::Nothing => Some(String::new()),
                    },
                };
                if kill_at.take().is_some() {
                    // It may have ended already.
                    let _ = self.child.kill();
                }
                let Some(line) = line else { break };
                if let Some(names) = line.strip_prefix("flushed ") {
                    done.flushed = Some(names.split(',').filter(|n| !n.is_empty()).map(|n| n.parse().unwrap()).collect());
                } else if line.starts_with("full: ") || line.starts_with("not written: ") {
                    done.failed = Some(line);
                }
                seen += 1;
                if kill_after == Some(seen) {
                    kill_at = Some(Instant::now() + delay);
                }
            }
            // Its output ended: it is ending, or was killed.
            let status = self.child.wait().unwrap();
            done.ok = status.success();
            #[cfg(unix)]
            let killed = std::os::unix::process::ExitStatusExt::signal(&status) == Some(9);
            #[cfg(not(unix))]
            let killed = status.code() == Some(1);
            // A worker says that a result is wrong by failing, which must not pass for the kill that was to come.
            assert!(done.ok || (kill_after.is_some() && killed), "a worker failed by itself: {status}, {done:?}");
            done
        }
    }

    /// A worker's environment.
    type Vars = Vec<(&'static str, String)>;

    /// Starts workers, lets them go at once, and waits for all, killing each after the lines it says.
    fn round(root: &Path, jobs: Vec<(Vars, Option<usize>)>) -> Vec<Done> {
        round_with_delays(root, jobs.into_iter().map(|(vars, kill)| (vars, kill, Duration::ZERO)).collect())
    }

    /// [`round`], each killed only after its delay too.
    fn round_with_delays(root: &Path, jobs: Vec<(Vars, Option<usize>, Duration)>) -> Vec<Done> {
        let mut started: Vec<_> = jobs.iter().map(|(vars, _, _)| Running::start(root, vars)).collect();
        started.iter_mut().for_each(Running::go);
        let ends = jobs.iter().map(|j| (j.1, j.2));
        std::thread::scope(|scope| {
            let waits: Vec<_> =
                started.into_iter().zip(ends).map(|(w, (kill, delay))| scope.spawn(move || w.finish(kill, delay))).collect();
            waits.into_iter().map(|w| w.join().unwrap()).collect()
        })
    }

    fn job(seed: u64, worktree: u64) -> Vars {
        vec![("ROK_TEST_SEED", seed.to_string()), ("ROK_TEST_WORKTREE", worktree.to_string())]
    }

    /// A folder for a cache of these tests.
    fn folder(name: &str) -> (PathBuf, PathBuf) {
        let dir = scratch(name);
        fs::write(dir.join(MADE_HERE), "").unwrap();
        let root = dir.join("rok");
        (dir, root)
    }

    /// Whether a new process finds each of these, and right.
    fn missing(root: &Path, written: &BTreeSet<u64>) -> Vec<u64> {
        let cache = Cache::open(root, Compiler::named("test"), DEFAULT_CAP).unwrap();
        written.iter().copied().filter(|&n| cache.get(name(n)) != Some(entry(n))).collect()
    }

    fn temporary(root: &Path) -> Vec<PathBuf> {
        files(root).into_iter().filter(|f| f.extension().is_some_and(|e| e == "tmp")).collect()
    }

    #[test]
    fn processes_at_once_find_right_results_and_lose_none() {
        let (_dir, root) = folder("processes");
        let mut written = BTreeSet::new();
        for r in 0..3 {
            for done in round(&root, (0..8).map(|i| (job(r * 8 + i, i % 3), None)).collect()) {
                assert!(done.ok && done.failed.is_none(), "{done:?}");
                written.extend(done.flushed.unwrap());
            }
        }
        assert!(written.len() > 500, "{}", written.len());
        assert_eq!(missing(&root, &written), [0; 0]);
        assert_eq!(temporary(&root), Vec::<PathBuf>::new());
    }

    /// Workers killed at any of their steps: the next ones find right results, nothing written goes missing, and what
    /// was being written goes once it is an hour old.
    #[test]
    fn killed_processes_harm_nothing_and_their_leftovers_go() {
        let (_dir, root) = folder("killed");
        let mut rng = Rng(7);
        let mut written = BTreeSet::new();
        let mut killed = 0;
        for r in 0..4 {
            // Lines: ready is read at the start; then 8 steps, flushing and flushed.
            let jobs = (0..6).map(|i| (job(r * 6 + i, i % 4), (i % 3 != 0).then(|| 1 + usize::try_from(rng.below(11)).unwrap())));
            for done in round(&root, jobs.collect()) {
                killed += usize::from(!done.ok);
                assert!(done.failed.is_none(), "{done:?}");
                written.extend(done.flushed.into_iter().flatten());
            }
        }
        assert!(killed > 8, "{killed}");
        assert_eq!(missing(&root, &written), [0; 0]);

        // One that is being written now stays, one from an hour ago goes, with the next sweep.
        let folder = fs::read_dir(root.join("v1")).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).unwrap();
        let (fresh, old) = (folder.join("4000000000-0.tmp"), folder.join("4000000001-0.tmp"));
        fs::write(&fresh, "half").unwrap();
        fs::write(&old, "half").unwrap();
        temporary(&root).iter().filter(|t| **t != fresh).for_each(|t| age(t));
        // Results nobody has written: only a run that writes, or is the first in an hour to use a pack, sweeps.
        let done = round(&root, vec![([job(99, 20), vec![("ROK_TEST_SWEEP", "1".into())]].concat(), None)]);
        assert!(done[0].ok && done[0].flushed.is_some(), "{done:?}");
        assert_eq!(temporary(&root), [fresh]);
        assert_eq!(missing(&root, &written), [0; 0], "a sweep under the cap removes no pack");
    }

    /// Past the limit `ulimit -f` sets, a write would end the process. It writes smaller packs instead.
    #[cfg(unix)]
    #[test]
    fn a_limit_on_the_size_of_files_ends_no_run() {
        let (_dir, root) = folder("file-limit");
        let limit = 64 << 10;
        let done = round(&root, vec![([job(1, 0), vec![("ROK_TEST_FILE_LIMIT", limit.to_string())]].concat(), None)]);
        assert!(done[0].ok, "{done:?}");
        let written = done[0].flushed.clone().unwrap().into_iter().collect();
        assert_eq!(missing(&root, &written), [0; 0]);
        assert!(files(&root).iter().all(|f| fs::metadata(f).unwrap().len() <= limit));
    }

    /// The limit is lowered once the cache is open, so its packs are too large: the flush says so, and the run goes on. A
    /// temporary file with this process's number may be that of one in another container, and stays.
    #[cfg(unix)]
    #[test]
    fn a_limit_lowered_later_fails_the_flush_and_removes_nothing() {
        let (_dir, root) = folder("later-file-limit");
        let first = round(&root, vec![(job(1, 0), None)]);
        assert!(first[0].flushed.is_some(), "{first:?}");
        let folder = fs::read_dir(root.join("v1")).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).unwrap();
        let before = files(&folder);

        let mut worker = Running::start(&root, &[job(2, 5), vec![("ROK_TEST_LATER_FILE_LIMIT", "4096".into())]].concat());
        let other = folder.join(format!("{}-0.tmp", worker.child.id()));
        fs::write(&other, "half").unwrap();
        worker.go();
        let done = worker.finish(None, Duration::ZERO);
        assert!(done.failed.as_ref().is_some_and(|f| f.contains("too large")), "{done:?}");
        assert_eq!(fs::read(&other).unwrap(), b"half");
        fs::remove_file(&other).unwrap();
        assert_eq!(files(&folder), before);
    }

    /// The cache's folder is removed while workers run, as a cleaner may: they make it again, and what they wrote is found.
    #[test]
    fn a_folder_removed_while_processes_run_is_made_again() {
        let (_dir, root) = folder("vanished");
        let mut started: Vec<_> = (0..4).map(|i| Running::start(&root, &job(i, i))).collect();
        fs::remove_dir_all(&root).unwrap();
        started.iter_mut().for_each(Running::go);
        let mut written = BTreeSet::new();
        for done in started.into_iter().map(|w| w.finish(None, Duration::ZERO)) {
            assert!(done.ok, "{done:?}");
            written.extend(done.flushed.unwrap());
        }
        assert_eq!(missing(&root, &written), [0; 0]);
    }

    /// A folder this user can't write in: right results, an error from the flush, and nothing left in it.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_gives_right_results_and_an_error() {
        use std::os::unix::fs::PermissionsExt as _;

        let (_dir, root) = folder("read-only");
        let first = round(&root, vec![(job(1, 0), None)]);
        assert!(first[0].ok && first[0].flushed.is_some(), "{first:?}");
        let folder = fs::read_dir(root.join("v1")).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).unwrap();
        let before = files(&folder);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
        // Root may write all the same.
        let privileged = fs::write(folder.join("probe"), "").and_then(|()| fs::remove_file(folder.join("probe"))).is_ok();
        let done = round(&root, vec![(job(2, 1), None)]);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(done[0].ok, "{done:?}");
        if !privileged {
            assert!(done[0].failed.as_ref().is_some_and(|f| f.contains("ermission denied")), "{done:?}");
            assert_eq!(files(&folder), before);
        }
    }

    /// `ROK_STRESS_SEED=<n> ROK_STRESS_ROUNDS=<n> ROK_STRESS_PROCESSES=<n> ROK_STRESS_DIR=<folder> cargo test --test cache --
    /// --ignored --exact processes::stress --nocapture`: rounds of workers at once from six worktrees, some killed at
    /// random moments, some with a small cap and a sweep due. The folder (by default one of the tests) gets a new folder of
    /// its own, removed at the end; a small file system there gives a full disk.
    #[test]
    #[ignore = "a long run, by hand: see docs/cache.md"]
    fn stress() {
        let seed = number("ROK_STRESS_SEED").unwrap_or_else(|| SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs());
        let rounds = number("ROK_STRESS_ROUNDS").unwrap_or(20);
        let processes = number("ROK_STRESS_PROCESSES").unwrap_or(16);
        let base = var("ROK_STRESS_DIR").map_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).to_path_buf(), PathBuf::from);
        println!("stress: seed {seed}, {rounds} rounds of {processes} processes, in {}", base.display());
        let dir = base.join(format!("rok-cache-stress-{seed}"));
        fs::create_dir(&dir).expect("a new folder for this seed");
        fs::write(dir.join(MADE_HERE), "").unwrap();
        let root = dir.join("rok");
        let mut rng = Rng(seed);
        let mut written = BTreeSet::new();
        let (mut killed, mut flushed, mut full, mut failed, mut leftovers, mut swept, mut verified) = (0, 0, 0, 0, 0, 0, 0);
        for r in 0..rounds {
            // A quarter of the rounds have a worker with a small cap, whose sweep is due.
            let mut sweeps = rng.below(4) == 0;
            let sweeper = rng.below(processes);
            let jobs: Vec<_> = (0..processes)
                .map(|i| {
                    let mut vars = job(seed ^ (r * 1000 + i), rng.below(6));
                    if sweeps && i == sweeper {
                        vars.push(("ROK_TEST_CAP", ((1 + rng.below(4)) << 20).to_string()));
                        vars.push(("ROK_TEST_SWEEP", "1".into()));
                    }
                    let kill = (rng.below(3) == 0).then(|| 1 + usize::try_from(rng.below(10)).unwrap());
                    (vars, kill, Duration::from_micros(rng.below(3000)))
                })
                .collect();
            for done in round_with_delays(&root, jobs) {
                killed += usize::from(!done.ok);
                flushed += usize::from(done.flushed.is_some());
                match &done.failed {
                    Some(f) if f.starts_with("full: ") => {
                        full += 1;
                        sweeps = true;
                    }
                    Some(f) => {
                        failed += 1;
                        println!("stress: round {r}: {f}");
                    }
                    None => {}
                }
                written.extend(done.flushed.into_iter().flatten());
            }
            leftovers += temporary(&root).len();
            if sweeps {
                // Some may be gone, and rightly.
                swept += 1;
                written.clear();
            } else {
                let lost = missing(&root, &written);
                assert!(lost.is_empty(), "seed {seed}, round {r}: lost {lost:?}");
                verified += written.len();
            }
        }
        // Then one run, an hour later, leaves no temporary file.
        for t in temporary(&root) {
            age(&t);
        }
        // It has results nobody wrote, so that it sweeps.
        let done = round(&root, vec![([job(seed, 20), vec![("ROK_TEST_SWEEP", "1".into())]].concat(), None)]);
        let left = temporary(&root);
        println!(
            "stress: seed {seed}: {} runs, {killed} killed, {flushed} wrote, {full} found the disk full, {failed} failed otherwise, \
             {swept} rounds swept, {verified} results written found again, temporary files seen after a round {leftovers}, after the last {}; {} files, {} bytes",
            rounds * processes,
            left.len(),
            files(&root).len(),
            files(&root).iter().map(|f| fs::metadata(f).map_or(0, |m| m.len())).sum::<u64>(),
        );
        assert!(done[0].ok, "seed {seed}: {done:?}");
        assert!(left.is_empty(), "seed {seed}: {left:?}");
        if dir.join(MADE_HERE).is_file() {
            fs::remove_dir_all(&dir).unwrap();
        }
    }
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
        // As cargo puts a new build in place: the old file's name is removed.
        ("replaced", &|at| {
            fs::remove_file(at.join("v1/rok")).unwrap();
            fs::copy(at.join("v2/rok"), at.join("v1/rok")).unwrap();
        }),
    ] {
        for (got, right) in said(by, switch).iter().zip(&right) {
            assert!(got == right || got.starts_with("none, "), "{by}: {got}, not {right}");
            assert!(!cfg!(target_os = "macos") || got.contains("another build is in its place"), "{by}: {got}");
            // Linux knows the file that runs, by any name it has now, and that it has none once it was removed.
            if cfg!(target_os = "linux") {
                assert!(if by == "replaced" { got.starts_with("none, ") } else { got == right }, "{by}: {got}, not {right}");
            }
        }
    }
}
