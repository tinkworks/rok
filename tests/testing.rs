//! The property engine with its saved failures on disk, as `rok test` will drive it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rok::testing::run::{Config, Replay, Report, check};
use rok::testing::saved::{Saved, file_stem};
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
        saved.add(found, report.seed);
        saved.store(path)?;
    }
    Ok(report)
}

#[test]
fn a_failure_is_saved_and_runs_first_until_it_is_fixed() {
    let path = fresh_dir("saved").join("deep").join(file_stem(NAME));
    let report = rok_test(&path, 1_000).unwrap();
    assert!(!report.is_pass() && report.saved.is_empty(), "{report}");
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        "rok saved failures 1\nproperty shop::total_is_small\n\ncase prices = [1001]\nfailed the total is 1001\n\
         at shop.rok:3\nseed 0\nchoices ([1 (1001 0)] [0])\n"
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
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(file_stem(NAME));
    fs::write(&path, "x").unwrap();
    assert_eq!(rok_test(&path, 0).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read_to_string(&path).unwrap(), "x");
}
