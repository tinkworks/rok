//! The property engine with its saved failures on disk, as `rok test` will drive it.

use std::fs;
use std::io::{self, Read as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use rok::testing::run::{Config, Replay, Report, check};
use rok::testing::saved::{DIR, Entry, Folder, Saved, save};
use rok::testing::shape::{Param, Shape, Value};
use rok::testing::tape;
use rok::testing::{Failure, Outcome, Property};

const NAME: &str = "shop::total_is_small";

fn fresh_dir(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("testing").join(test);
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// The names of the files with saved failures, sorted.
fn files(project: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(project.join(DIR)).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// The saved failures of `property`, as a run of it alone reads them.
fn load(project: &Path, property: &str) -> io::Result<Saved> {
    Folder::open(project)?.of(property)
}

/// One `rok test` of a property that fails when a list's sum is above `limit`, with the check in line `line`.
fn rok_test(project: &Path, limit: i128, line: u32) -> io::Result<Report> {
    let body = |values: &[Value]| {
        let [Value::Many(prices)] = values else { panic!("{values:?}") };
        let total: i128 = prices.iter().map(|p| if let Value::Int(n) = p { *n } else { 0 }).sum();
        if total <= limit {
            return Outcome::Pass;
        }
        Outcome::Fail(Failure { place: format!("shop.rok:{line}"), message: format!("the total is {total}") })
    };
    let mut test = Property { params: vec![Param::new("prices", Shape::Slice(Box::new(Shape::I64)))], body };
    let saved = load(project, NAME)?;
    let report = check(&mut test, &saved, &Config::default(), &|| Duration::ZERO);
    if let Some(found) = report.new_failure() {
        save(project, NAME, &found.into())?;
    }
    Ok(report)
}

#[test]
fn a_failure_is_saved_and_runs_first_until_it_is_fixed() {
    let project = fresh_dir("saved");
    let report = rok_test(&project, 1_000, 3).unwrap();
    assert!(!report.is_pass() && report.saved.is_empty(), "{report}");
    let names = files(&project);
    assert_eq!(names, ["shop.total_is_small.cc91d2e3ea85438c.txt"]);
    let read = || fs::read_to_string(project.join(DIR).join(&names[0])).unwrap();
    assert_eq!(
        read(),
        "rok saved failure 1\nproperty shop::total_is_small\ncase prices = [1001]\nfailed the total is 1001\n\
         at shop.rok:3\nchoices ([1 (1001 0)] [0])\nhash 3ea939534009ff0d\n"
    );
    let text = read();

    let report = rok_test(&project, 1_000, 3).unwrap();
    assert_eq!((report.saved.clone(), report.passed, report.is_pass()), (vec![Replay::Fails], 0, false));
    let report = rok_test(&project, i128::MAX, 3).unwrap();
    assert_eq!((report.saved.clone(), report.is_pass()), (vec![Replay::Passes], true));
    assert_eq!((files(&project), read()), (names.clone(), text), "a fixed failure stays, to be replayed");
}

#[test]
fn a_file_that_cannot_be_read_is_an_error() {
    // Also one that was renamed, or put there by hand.
    for name in ["shop.total_is_small.0123456789abcdef.txt", "shop.total_is_small.mine.txt", "Shop.total_is_small.TXT"] {
        let project = fresh_dir("unreadable");
        fs::create_dir_all(project.join(DIR)).unwrap();
        let path = project.join(DIR).join(name);
        fs::write(&path, "x").unwrap();
        let error = rok_test(&project, 0, 3).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(name), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "x");
    }
}

/// A failure of a property of one integer.
fn failure(n: u32) -> Entry {
    let failure = Failure { place: "p.rok:1".into(), message: String::new() };
    Entry { case: format!("x = {n}"), failure, tape: tape::from_text(&format!("({n})")).unwrap() }
}

/// Saves failures of a property as runs do that all started before any of them saved one, while others start.
fn save_many(project: &Path, property: &str, numbers: Range<u32>) {
    for n in numbers {
        save(project, property, &failure(n)).unwrap();
        // It is whole, and what others do at once is too.
        assert!(load(project, property).unwrap().entries.contains(&failure(n)), "{n}");
    }
}

/// Two properties of one module, and two writers of one of them, with some failures that both find.
const WRITERS: [(&str, Range<u32>); 3] = [("bank::a", 0..40), ("bank::b", 0..40), ("bank::b", 20..60)];

fn assert_all_are_there(project: &Path) {
    for (property, count) in [("bank::a", 40), ("bank::b", 60)] {
        let saved = load(project, property).unwrap();
        assert_eq!(saved.entries.len(), count, "{property}");
        assert!((0..60).take(count).all(|n| saved.entries.contains(&failure(n))), "{property}");
    }
    assert_eq!(files(project).len(), 100, "a temporary file is left");
}

#[test]
fn threads_that_save_at_once_keep_every_failure() {
    let project = fresh_dir("threads");
    std::thread::scope(|s| {
        for (property, numbers) in WRITERS {
            let project = &project;
            s.spawn(move || save_many(project, property, numbers));
        }
    });
    assert_all_are_there(&project);
}

#[test]
fn processes_that_save_at_once_keep_every_failure() {
    const WRITER: &str = "ROK_TEST_SAVES_AS";
    if let Ok(nth) = std::env::var(WRITER) {
        let project = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("testing").join("processes");
        if nth == "loader" {
            // Never pauses, and ends with the test, however that ends: its input is a pipe from there.
            let ended = AtomicBool::new(false);
            std::thread::scope(|s| {
                s.spawn(|| {
                    let _ = io::stdin().read(&mut [0]);
                    ended.store(true, Ordering::Relaxed);
                });
                while !ended.load(Ordering::Relaxed) {
                    let folder = Folder::open(&project).unwrap();
                    assert!(folder.of("bank::a").is_ok() && folder.unused(&["bank::a", "bank::b"]).is_empty());
                }
            });
            return;
        }
        let (property, numbers) = WRITERS[nth.parse::<usize>().unwrap()].clone();
        return save_many(&project, property, numbers);
    }
    let project = fresh_dir("processes");
    let start = |role: String| {
        let mut this = Command::new(std::env::current_exe().unwrap());
        this.args(["--exact", "processes_that_save_at_once_keep_every_failure"]).env(WRITER, role).stdin(Stdio::piped()).spawn().unwrap()
    };
    let loaders: Vec<_> = (0..2).map(|_| start("loader".to_owned())).collect();
    let writers: Vec<_> = (0..WRITERS.len()).map(|nth| start(nth.to_string())).collect();
    // `wait` closes a child's input first, which ends a loader.
    let ends: Vec<_> = writers.into_iter().chain(loaders).map(|mut child| child.wait().unwrap()).collect();
    assert!(ends.iter().all(std::process::ExitStatus::success), "{ends:?}");
    assert_all_are_there(&project);
}

/// Sets the time a file was written to `seconds` ago.
fn make_older(path: &Path, seconds: u64) {
    let then = SystemTime::now().checked_sub(Duration::from_secs(seconds)).unwrap();
    fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
}

#[test]
fn a_file_that_a_killed_run_left_is_removed_and_never_read() {
    let project = fresh_dir("killed");
    save(&project, "bank::a", &failure(1)).unwrap();
    let names = files(&project);
    let dir = project.join(DIR);
    let [old, new] = ["0123456789abcdef", "fedcba9876543210"].map(|unique| format!("{}.{unique}.tmp", names[0]));
    for name in [&old, &new, "README.md", "ours.tmp"] {
        fs::write(dir.join(name), "rok saved fai").unwrap();
        make_older(&dir.join(name), if name == new { 30 } else { 90 });
    }
    // The new one may be of a run that is saving, and of another property's run too.
    assert_eq!(load(&project, "bank::b").unwrap().entries, []);
    assert_eq!(files(&project), ["README.md", names[0].as_str(), new.as_str(), "ours.tmp"]);
    assert_eq!(load(&project, "bank::a").unwrap().entries, [failure(1)]);
    make_older(&dir.join(&new), 90);
    let folder = Folder::open(&project).unwrap();
    assert_eq!(folder.unused(&["bank::a"]), [""; 0], "the project's own files are its own");
    assert_eq!(files(&project), ["README.md", names[0].as_str(), "ours.tmp"]);
    // From the future, as when the clock was set back while a run saves: how old it is can't be told, so it stays.
    fs::write(dir.join(&new), "rok saved fai").unwrap();
    let then = SystemTime::now() + Duration::from_hours(1);
    fs::File::options().write(true).open(dir.join(&new)).unwrap().set_modified(then).unwrap();
    assert_eq!(load(&project, "bank::a").unwrap().entries, [failure(1)]);
    assert_eq!(files(&project), ["README.md", names[0].as_str(), new.as_str(), "ours.tmp"]);
}

#[test]
fn a_renamed_file_runs_or_is_named() {
    let project = fresh_dir("renamed");
    let dir = project.join(DIR);
    let properties = ["p::q", "p::q::bug", "p::r"];
    save(&project, "p::q::bug", &failure(1)).unwrap();
    let saved = dir.join(&files(&project)[0]);
    let text = fs::read_to_string(&saved).unwrap();
    let only = |name: &str, text: &str| {
        fs::remove_dir_all(&dir).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(name), text).unwrap();
        Folder::open(&project).unwrap()
    };
    // The name still starts with the property's, so there is no doubt whose it is.
    for name in ["p.q.bug.2.txt", "p.q.bug.0123456789abcdef.TXT", "P.Q.bug.txt", "p.q.bug.0123456789abcdef.txt.txt"] {
        let folder = only(name, &text);
        assert_eq!(folder.of("p::q::bug").unwrap().entries, [failure(1)], "{name}");
        assert_eq!(folder.of("p::q").unwrap().entries, [], "{name}");
        assert_eq!(folder.unused(&properties), [""; 0], "{name}");
        // Nor is it lost when the property is.
        let unused = folder.unused(&["p::q"]);
        assert!(matches!(&unused[..], [why] if why.contains(name) && why.contains("belongs to no property")), "{unused:?}");
    }
    // The name says another property, or none, than the file does.
    let error = |folder: &Folder, property: &str| folder.of(property).unwrap_err().to_string();
    let folder = only("p.r.2.txt", &text);
    assert!(error(&folder, "p::r").contains("p.r.2.txt: line 2: the failure of another property"));
    assert!(error(&folder, "p::q::bug").contains("p.r.2.txt: has a failure of `p::q::bug`, so its name has to start with `p.q.bug.`"));
    assert_eq!(folder.of("p::q").unwrap().entries, []);
    assert!(error(&only("bug 2.txt", &text), "p::q::bug").contains("bug 2.txt: has a failure"));
    let folder = only("p.r.0123456789abcdef.txt", &text);
    assert!(error(&folder, "p::r").contains("the failure of another property"));
    // One that is damaged may be of either.
    let folder = only("p.q.bug.2.txt", "<<<<<<< ours");
    assert!(["p::q", "p::q::bug"].iter().all(|p| error(&folder, p).contains("p.q.bug.2.txt: line 1")));
    assert_eq!(folder.of("p::r").unwrap().entries, []);
    // What rok doesn't read at all.
    for (name, text, why) in [
        ("p.q.bug.0123456789abcdef.txt.orig", &*text, "a saved failure that didn't run"),
        ("p.q.bug.0123456789abcdef", &text, "a saved failure that didn't run"),
        ("gone.0123456789abcdef.txt", &text, "belongs to no property"),
        ("notes.txt", "ours", "belongs to no property"),
    ] {
        let unused = only(name, text).unused(&properties);
        assert!(matches!(&unused[..], [line] if line.starts_with(&format!("{DIR}/{name}: ")) && line.contains(why)), "{unused:?}");
    }
    let folder = only(".gitattributes", "* text");
    assert_eq!(folder.unused(&properties), [""; 0]);
    fs::create_dir(dir.join("old")).unwrap();
    assert_eq!(Folder::open(&project).unwrap().unused(&properties), [format!("{DIR}/old: not a file")]);
}

#[test]
fn a_property_with_a_long_name_has_files_of_its_own() {
    let project = fresh_dir("long");
    let long = |end: &str| format!("{}::{}{end}", "Module".repeat(20), "é_long_Name".repeat(30));
    let names = [long("a"), long("b"), "x".repeat(150), "x".repeat(151), "x".repeat(300), "X".repeat(300)];
    for (n, name) in (0..).zip(&names) {
        save(&project, name, &failure(n)).unwrap();
    }
    let folder = Folder::open(&project).unwrap();
    for (n, name) in (0..).zip(&names) {
        assert_eq!(folder.of(name).unwrap().entries, [failure(n)], "{name}");
    }
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(folder.unused(&all), [""; 0]);
    assert_eq!(folder.unused(&all[1..]).len(), 1);
    assert!(files(&project).iter().all(|name| name.len() <= 171), "{:?}", files(&project));
}

/// Before long names were cut, a file had all of the property's name. What it says is still whose failure it is.
#[test]
fn a_file_of_a_long_name_from_before_is_an_error_of_its_property() {
    let project = fresh_dir("long-before");
    let [property, other] = ["x".repeat(151), "x".repeat(152)];
    save(&project, &property, &failure(1)).unwrap();
    let dir = project.join(DIR);
    let now = files(&project).remove(0);
    let before = format!("{property}.{}", now.rsplitn(3, '.').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("."));
    fs::rename(dir.join(&now), dir.join(&before)).unwrap();
    let folder = Folder::open(&project).unwrap();
    let error = folder.of(&property).unwrap_err().to_string();
    let start = now.split('.').next().unwrap();
    assert!(error.contains(&before) && error.contains(&format!("its name has to start with `{start}.`")), "{error}");
    assert_eq!(folder.unused(&[&property, &other]), [""; 0], "it is the property's");
    assert_eq!(folder.of(&other).unwrap().entries, []);
    // With the name that the error asks for, it runs.
    fs::rename(dir.join(&before), dir.join(format!("{start}.2.txt"))).unwrap();
    assert_eq!(load(&project, &property).unwrap().entries, [failure(1)]);
}

#[test]
fn a_failure_is_not_called_saved_when_its_file_has_something_else() {
    let project = fresh_dir("taken");
    save(&project, "p", &failure(1)).unwrap();
    let path = project.join(DIR).join(&files(&project)[0]);
    let text = fs::read_to_string(&path).unwrap();
    for (text, why) in [(&text[..40], "line"), (&failure(2).to_text("p"), "has another failure"), (&failure(1).to_text("q"), "line 2")] {
        fs::write(&path, text).unwrap();
        let error = save(&project, "p", &failure(1)).unwrap_err().to_string();
        assert!(error.contains(why) && error.contains(DIR), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "what someone wrote stays");
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_nothing_is_an_error_and_a_deleted_file_is_not() {
    let project = fresh_dir("link");
    save(&project, "p", &failure(1)).unwrap();
    let path = project.join(DIR).join(&files(&project)[0]);
    let folder = Folder::open(&project).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(folder.of("p").unwrap().entries, []);
    std::os::unix::fs::symlink("nowhere", &path).unwrap();
    assert!(folder.of("p").is_err());
    assert!(save(&project, "p", &failure(1)).is_err());
    // So is the folder as one, as when it is on a disk that isn't there; no folder is no error.
    let dir = project.join(DIR);
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(load(&project, "p").unwrap().entries, []);
    std::os::unix::fs::symlink("nowhere", &dir).unwrap();
    assert!(load(&project, "p").unwrap_err().to_string().contains(DIR));
}

#[test]
fn a_comment_in_a_saved_failure_stays() {
    let project = fresh_dir("comment");
    save(&project, "p", &failure(1)).unwrap();
    let path = project.join(DIR).join(&files(&project)[0]);
    let text = format!("# See #12.\n{}", fs::read_to_string(&path).unwrap());
    fs::write(&path, &text).unwrap();
    save(&project, "p", &failure(1)).unwrap();
    assert_eq!(load(&project, "p").unwrap().entries, [failure(1)]);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

fn git(project: &Path, args: &[&str]) {
    let mut git = Command::new("git");
    // Not what a hook or the machine's settings say.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        git.env_remove(name);
    }
    git.env("GIT_CONFIG_GLOBAL", project.join("none")).env("GIT_CONFIG_NOSYSTEM", "1");
    let out = git.current_dir(project).args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn failures_found_on_two_branches_merge_without_a_conflict() {
    let project = fresh_dir("merge");
    fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    let commit = || {
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "a"]);
    };
    commit();
    // Each branch finds the same case, with the check in another line, one that both have, and one of its own.
    for (branch, line, own) in [("ours", 3, 1), ("theirs", 5, 2)] {
        git(&project, &["checkout", "-q", "-b", branch, "main"]);
        assert!(!rok_test(&project, 1_000, line).unwrap().is_pass());
        save(&project, "p", &failure(7)).unwrap();
        save(&project, "p", &failure(own)).unwrap();
        commit();
    }
    git(&project, &["merge", "-q", "--no-edit", "ours"]);
    assert_eq!(load(&project, "p").unwrap().entries, [failure(1), failure(2), failure(7)]);
    // The same case twice is one.
    assert_eq!(files(&project).len(), 5);
    let report = rok_test(&project, 1_000, 5).unwrap();
    assert_eq!(report.saved, [Replay::Fails]);
    assert_eq!(files(&project).len(), 5);
}
