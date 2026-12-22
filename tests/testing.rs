//! The property engine with its saved failures on disk, as `rok test` will drive it.

use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use rok::testing::run::{Config, Replay, Report, check};
use rok::testing::saved::{DIR, Entry, Saved, save};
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
    let saved = Saved::load(project, NAME)?;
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
    for name in ["shop.total_is_small.0123456789abcdef.txt", "shop.total_is_small.mine.txt"] {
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
        assert!(Saved::load(project, property).unwrap().entries.contains(&failure(n)), "{n}");
    }
}

/// Two properties of one module, and two writers of one of them, with some failures that both find.
const WRITERS: [(&str, Range<u32>); 3] = [("bank::a", 0..40), ("bank::b", 0..40), ("bank::b", 20..60)];

fn assert_all_are_there(project: &Path) {
    for (property, count) in [("bank::a", 40), ("bank::b", 60)] {
        let saved = Saved::load(project, property).unwrap();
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
        let (property, numbers) = WRITERS[nth.parse::<usize>().unwrap()].clone();
        return save_many(&project, property, numbers);
    }
    let project = fresh_dir("processes");
    let children: Vec<_> = (0..WRITERS.len())
        .map(|nth| {
            let mut this = Command::new(std::env::current_exe().unwrap());
            this.args(["--exact", "processes_that_save_at_once_keep_every_failure"]).env(WRITER, nth.to_string()).spawn().unwrap()
        })
        .collect();
    let ends: Vec<_> = children.into_iter().map(|mut child| child.wait().unwrap()).collect();
    assert!(ends.iter().all(std::process::ExitStatus::success), "{ends:?}");
    assert_all_are_there(&project);
}

#[test]
fn a_file_that_a_killed_run_left_is_removed_and_never_read() {
    let project = fresh_dir("killed");
    save(&project, "bank::a", &failure(1)).unwrap();
    let names = files(&project);
    let dir = project.join(DIR);
    fs::write(dir.join(format!("{}.1.0.tmp", names[0])), "rok saved fai").unwrap();
    fs::write(dir.join("README.md"), "ours").unwrap();
    assert_eq!(Saved::load(&project, "bank::a").unwrap().entries, [failure(1)]);
    assert_eq!(files(&project), ["README.md", names[0].as_str()]);
}

#[test]
fn a_comment_in_a_saved_failure_stays() {
    let project = fresh_dir("comment");
    save(&project, "p", &failure(1)).unwrap();
    let path = project.join(DIR).join(&files(&project)[0]);
    let text = format!("# See #12.\n{}", fs::read_to_string(&path).unwrap());
    fs::write(&path, &text).unwrap();
    save(&project, "p", &failure(1)).unwrap();
    assert_eq!(Saved::load(&project, "p").unwrap().entries, [failure(1)]);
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
    assert_eq!(Saved::load(&project, "p").unwrap().entries, [failure(1), failure(2), failure(7)]);
    // The same case twice is one.
    assert_eq!(files(&project).len(), 5);
    let report = rok_test(&project, 1_000, 5).unwrap();
    assert_eq!(report.saved, [Replay::Fails]);
    assert_eq!(files(&project).len(), 5);
}
