//! The property engine with its saved failures on disk, as `rok test` will drive it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use rok::testing::run::{Config, Replay, Report, check};
use rok::testing::saved::Saved;
use rok::testing::shape::{Param, Shape, Value};
use rok::testing::{Failure, Outcome, Property};

const NAME: &str = "shop::total_is_small";

fn fresh_dir(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("testing").join(test);
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// One `rok test` of a property that fails when a list's sum is above `limit`.
fn rok_test(path: &Path, limit: i128) -> io::Result<Report> {
    let body = |values: &[Value]| {
        let [Value::Many(prices)] = values else { panic!("{values:?}") };
        let total: i128 = prices.iter().map(|p| if let Value::Int(n) = p { *n } else { 0 }).sum();
        if total <= limit {
            return Outcome::Pass;
        }
        Outcome::Fail(Failure { place: "shop.rok:3".into(), message: format!("the total is {total}") })
    };
    let mut test = Property { params: vec![Param::new("prices", Shape::Slice(Box::new(Shape::I64)))], body };
    let mut saved = Saved::load(NAME, path)?;
    let report = check(&mut test, &saved, &Config::default(), &|| Duration::ZERO);
    if let Some(found) = report.new_failure() {
        saved.add(found);
        saved.store(path)?;
    }
    Ok(report)
}

#[test]
fn a_failure_is_saved_and_runs_first_until_it_is_fixed() {
    let path = Saved::path(&fresh_dir("saved"), NAME);
    let report = rok_test(&path, 1_000).unwrap();
    assert!(!report.is_pass() && report.saved.is_empty(), "{report}");
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        "rok saved failures 1\nproperty shop::total_is_small\n\ncase prices = [1001]\nfailed the total is 1001\n\
         at shop.rok:3\nchoices ([1 (1001 0)] [0])\nhash 3ea939534009ff0d\n"
    );

    let report = rok_test(&path, 1_000).unwrap();
    assert_eq!((report.saved.clone(), report.passed, report.is_pass()), (vec![Replay::Fails], 0, false));
    let report = rok_test(&path, i128::MAX).unwrap();
    assert_eq!((report.saved.clone(), report.is_pass()), (vec![Replay::Passes], true));
    assert_eq!(fs::read_to_string(&path).unwrap(), text, "a fixed failure stays, to be replayed");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "a temporary file is left");
}

#[test]
fn a_file_that_cannot_be_read_is_an_error() {
    let dir = fresh_dir("unreadable");
    fs::create_dir_all(dir.join("rok-failures")).unwrap();
    let path = Saved::path(&dir, NAME);
    fs::write(&path, "x").unwrap();
    assert_eq!(rok_test(&path, 0).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read_to_string(&path).unwrap(), "x");
}

/// What `property` has saved after a run for each of `numbers`, in which it failed for that number only.
fn failures(property: &str, numbers: &[i128]) -> Saved {
    let mut saved = Saved::new(property);
    for number in numbers {
        let body = |v: &[Value]| {
            if v[0] == Value::Int(*number) {
                return Outcome::Fail(Failure { place: "p.rok:1".into(), message: String::new() });
            }
            Outcome::Pass
        };
        let mut test = Property { params: vec![Param::new("x", Shape::U64)], body };
        let report = check(&mut test, &Saved::new(property), &Config::default(), &|| Duration::ZERO);
        saved.add(report.new_failure().unwrap());
    }
    saved
}

/// Saves the failures of one property many times. Each time, the file is whole and this property's.
fn save_often(project: &Path, property: &str) {
    let path = Saved::path(project, property);
    let saved = failures(property, &[1, 2, 3]);
    for _ in 0..200 {
        saved.store(&path).unwrap();
        assert_eq!(Saved::load(property, &path).unwrap().to_text(), saved.to_text());
    }
}

fn assert_only_these_are_there(project: &Path, properties: &[&str]) {
    for property in properties {
        assert_eq!(Saved::load(property, &Saved::path(project, property)).unwrap().entries.len(), 3);
    }
    assert_eq!(fs::read_dir(project.join("rok-failures")).unwrap().count(), properties.len(), "a temporary file is left");
}

#[test]
fn threads_that_save_at_once_keep_every_failure() {
    let project = fresh_dir("threads");
    std::thread::scope(|s| {
        // Two properties of one module, and one property twice.
        for property in ["bank::a", "bank::b", "bank::b"] {
            let project = &project;
            s.spawn(move || save_often(project, property));
        }
    });
    assert_only_these_are_there(&project, &["bank::a", "bank::b"]);
}

#[test]
fn processes_that_save_at_once_keep_every_failure() {
    const PROPERTY: &str = "ROK_TEST_SAVES_PROPERTY";
    if let Ok(property) = std::env::var(PROPERTY) {
        let project = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("testing").join("processes");
        return save_often(&project, &property);
    }
    let project = fresh_dir("processes");
    let children: Vec<_> = ["bank::a", "bank::b", "bank::b"]
        .into_iter()
        .map(|property| {
            let mut this = Command::new(std::env::current_exe().unwrap());
            this.args(["--exact", "processes_that_save_at_once_keep_every_failure"]).env(PROPERTY, property).spawn().unwrap()
        })
        .collect();
    let ends: Vec<_> = children.into_iter().map(|mut child| child.wait().unwrap()).collect();
    assert!(ends.iter().all(std::process::ExitStatus::success), "{ends:?}");
    assert_only_these_are_there(&project, &["bank::a", "bank::b"]);
}

#[test]
fn another_writers_temporary_file_is_left_alone() {
    let path = Saved::path(&fresh_dir("temporary"), "p");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // As from a process with the same number in another container. Other tests here may have used the first names.
    let theirs: Vec<PathBuf> = (0..2_000).map(|nth| path.with_extension(format!("txt.{}.{nth}.tmp", std::process::id()))).collect();
    for file in &theirs {
        fs::write(file, "theirs").unwrap();
    }
    Saved::new("p").store(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), Saved::new("p").to_text());
    assert!(theirs.iter().all(|file| fs::read_to_string(file).is_ok_and(|text| text == "theirs")));
}

/// Merges two versions of a file as Git does. Gives whether that was without a conflict, and the text.
fn merge(options: &[&str], ours: &str, base: &str, theirs: &str) -> (bool, String) {
    let dir = fresh_dir("merge");
    fs::create_dir_all(&dir).unwrap();
    for (name, text) in [("ours", ours), ("base", base), ("theirs", theirs)] {
        fs::write(dir.join(name), text).unwrap();
    }
    let mut git = Command::new("git");
    let out = git.current_dir(&dir).args(["merge-file", "-p"]).args(options).args(["ours", "base", "theirs"]).output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn failures_found_on_two_branches_merge() {
    let text = |numbers: &[i128]| failures("p", numbers).to_text();
    let has = |merged: &str, numbers: &[i128]| {
        let saved = Saved::from_text("p", merged).unwrap_or_else(|e| panic!("{e:?} in {merged}"));
        let mut cases: Vec<String> = saved.entries.into_iter().map(|e| e.case).collect();
        cases.sort();
        assert_eq!(cases, numbers.iter().map(|n| format!("x = {n}")).collect::<Vec<_>>(), "{merged}");
    };
    // The same one, and two with others between them.
    assert_eq!(merge(&[], &text(&[1, 2]), &text(&[1]), &text(&[1, 2])), (true, text(&[1, 2])));
    assert_eq!(merge(&[], &text(&[1, 3, 5]), &text(&[3, 5]), &text(&[3, 5, 7])), (true, text(&[1, 3, 5, 7])));
    // At one place Git asks, and keeping both is right.
    let (clean, conflict) = merge(&[], &text(&[1, 2]), &text(&[1]), &text(&[1, 3]));
    assert!(!clean && Saved::from_text("p", &conflict).is_err());
    let marker = |line: &&str| ["<<<<<<<", "=======", ">>>>>>>"].iter().any(|m| line.starts_with(m));
    has(&conflict.lines().filter(|l| !marker(l)).collect::<Vec<_>>().join("\n"), &[1, 2, 3]);
    // `merge=union` does that by itself, also for two new files.
    has(&merge(&["--union"], &text(&[1, 2]), &text(&[1]), &text(&[1, 3])).1, &[1, 2, 3]);
    has(&merge(&["--union"], &text(&[1, 2]), "", &text(&[3])).1, &[1, 2, 3]);
}
