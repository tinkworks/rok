//! One run of a test: saved failures first, then new cases until one fails, there were enough, or the time is up.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use super::saved::{Entry as SavedFailure, Saved};
use super::shrink::Shrinker;
use super::tape::{Entry, Source};
use super::{Failure, Outcome, Test, Undrawable};

/// Below this many passed cases, skips are counted as if there were this many: a few at the start mean little.
const FIRST: u32 = 10;

#[derive(Clone, Debug)]
pub struct Config {
    /// Gives the cases: the same seed, the same cases.
    pub seed: u64,
    /// How many cases must pass.
    pub cases: u32,
    /// No case starts after this.
    pub time: Duration,
    /// How many cases may be skipped for each that passes.
    pub skips: u32,
    /// How often shrinking may run the test, and for how long.
    pub shrink_runs: u32,
    pub shrink_time: Duration,
}

/// Proposals: users see them, so the owner decides (docs/testing.md). The seed is the caller's to choose.
impl Default for Config {
    fn default() -> Self {
        Self { seed: 0, cases: 1_000, time: Duration::from_secs(5), skips: 10, shrink_runs: 10_000, shrink_time: Duration::from_secs(5) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub seed: u64,
    /// New cases, without the saved ones.
    pub passed: u32,
    pub skipped: u32,
    /// What each saved failure did, in the file's order.
    pub saved: Vec<Replay>,
    pub verdict: Verdict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replay {
    Fails,
    Passes,
    /// Its `requires` doesn't hold any more, so it says nothing.
    Skipped,
    /// The types changed and its choices now give another case, so it says nothing about the saved one.
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// All cases passed.
    Passed,
    /// The time was up before all cases ran. Those that ran passed, and there may be none.
    OutOfTime,
    Failed(Found),
    /// The case failed, and then did something else with the same choices.
    Flaky(Found),
    /// `requires` threw away too many cases: this is no pass.
    TooManySkipped,
    /// No case could be made.
    Undrawable(Undrawable),
}

/// A failing case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The values, or a model's operations.
    pub case: String,
    pub failure: Failure,
    pub tape: Vec<Entry>,
    /// Whether it is the saved failure with this index.
    pub saved: Option<usize>,
    /// How often shrinking ran the test.
    pub shrink_runs: u32,
    /// False if shrinking stopped at its limit: a simpler case may be close.
    pub shrunk: bool,
}

/// Runs `test`. `clock` gives the time since any fixed moment.
pub fn check(test: &mut dyn Test, saved: &Saved, config: &Config, clock: &dyn Fn() -> Duration) -> Report {
    let start = clock();
    let mut report = Report { seed: config.seed, passed: 0, skipped: 0, saved: Vec::new(), verdict: Verdict::Passed };
    let mut found = None;
    let mut other = None;
    for (nth, entry) in saved.entries.iter().enumerate() {
        let (replay, failure) = replay(test, entry);
        report.saved.push(replay);
        if let Some((failure, tape)) = failure {
            if replay == Replay::Fails && found.is_none() {
                found = Some(Found { case: entry.case.clone(), failure, tape, saved: Some(nth), shrink_runs: 0, shrunk: true });
            } else if replay == Replay::Stale {
                other = other.or(Some((failure, tape)));
            }
        }
    }
    if let Some(found) = found {
        report.verdict = Verdict::Failed(found);
        return report;
    }
    if let Some((failure, tape)) = other {
        report.verdict = shrink(test, failure, tape, config, clock);
        return report;
    }

    let mut undrawable = None;
    let mut case = 0;
    while report.passed < config.cases {
        if clock().saturating_sub(start) >= config.time {
            report.verdict = Verdict::OutOfTime;
            break;
        }
        // The first case is the simplest there is: a bug it finds needs no shrinking.
        let mut source = if case == 0 { Source::replay(&[]) } else { Source::random(config.seed, case) };
        match test.run(&mut source) {
            Ok(Outcome::Pass) => report.passed += 1,
            Ok(Outcome::Skip) => report.skipped += 1,
            Ok(Outcome::Fail(failure)) => {
                report.verdict = shrink(test, failure, source.into_tape(), config, clock);
                break;
            }
            Err(why) => {
                undrawable = Some(why);
                report.skipped += 1;
            }
        }
        if report.skipped >= config.skips.saturating_mul(report.passed.max(FIRST)) {
            report.verdict = match undrawable {
                Some(why) if report.passed == 0 => Verdict::Undrawable(why),
                _ => Verdict::TooManySkipped,
            };
            break;
        }
        case += 1;
    }
    report
}

/// Replays a saved failure. A case that fails comes with its failure and tape, also when it isn't the saved one: it
/// is a real failure then too.
fn replay(test: &mut dyn Test, entry: &SavedFailure) -> (Replay, Option<(Failure, Vec<Entry>)>) {
    let same = test.show(&mut Source::replay(&entry.tape)).is_ok_and(|case| case == entry.case);
    let mut source = Source::replay(&entry.tape);
    let outcome = test.run(&mut source);
    let replay = match &outcome {
        _ if !same => Replay::Stale,
        Ok(Outcome::Fail(_)) => Replay::Fails,
        Ok(Outcome::Pass) => Replay::Passes,
        Ok(Outcome::Skip) | Err(_) => Replay::Skipped,
    };
    let failure = if let Ok(Outcome::Fail(failure)) = outcome { Some((failure, source.into_tape())) } else { None };
    (replay, failure)
}

fn shrink(test: &mut dyn Test, failure: Failure, tape: Vec<Entry>, config: &Config, clock: &dyn Fn() -> Duration) -> Verdict {
    let again = test.run(&mut Source::replay(&tape));
    let flaky = !matches!(&again, Ok(Outcome::Fail(f)) if f.place == failure.place);
    let mut found = Found { case: String::new(), failure, tape, saved: None, shrink_runs: 0, shrunk: false };
    if !flaky {
        let mut shrinker = Shrinker {
            test: &mut *test,
            best: found.tape,
            failure: found.failure,
            runs: 0,
            max_runs: config.shrink_runs,
            clock,
            deadline: clock().saturating_add(config.shrink_time),
            tried: HashSet::new(),
        };
        found.shrunk = shrinker.shrink().is_ok();
        found.shrink_runs = shrinker.runs;
        found.tape = shrinker.best;
        found.failure = shrinker.failure;
    }
    found.case = test.show(&mut Source::replay(&found.tape)).unwrap_or_default();
    if flaky { Verdict::Flaky(found) } else { Verdict::Failed(found) }
}

impl Report {
    /// Whether the test counts as passed: at least one case ran, and none failed.
    pub fn is_pass(&self) -> bool {
        self.passed > 0 && matches!(self.verdict, Verdict::Passed | Verdict::OutOfTime)
    }

    /// The failure to add to the saved ones, if it is new.
    pub fn new_failure(&self) -> Option<&Found> {
        match &self.verdict {
            Verdict::Failed(found) | Verdict::Flaky(found) if found.saved.is_none() => Some(found),
            _ => None,
        }
    }
}

/// The text is a proposal, as all of `rok test`'s output is.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.verdict {
            Verdict::Passed => write!(f, "passed")?,
            Verdict::OutOfTime if self.passed == 0 => write!(f, "not tested: the time was up before a case passed")?,
            Verdict::OutOfTime => write!(f, "passed the cases there was time for")?,
            Verdict::TooManySkipped => write!(f, "not tested: `requires` threw away too many cases")?,
            Verdict::Undrawable(Undrawable::TooLarge) => write!(f, "not tested: its values are too large")?,
            Verdict::Undrawable(Undrawable::NoValue) => write!(f, "not tested: one of its types has no value")?,
            Verdict::Failed(found) | Verdict::Flaky(found) => {
                writeln!(f, "failed at {}: {}", found.failure.place, found.failure.message)?;
                write!(f, "  {}", found.case)?;
                if matches!(self.verdict, Verdict::Flaky(_)) {
                    write!(f, "\n  the same case then did something else: the test depends on more than its values")?;
                } else if let Some(nth) = found.saved {
                    write!(f, "\n  saved failure {}", nth + 1)?;
                } else if !found.shrunk {
                    write!(f, "\n  shrinking stopped at its limit: a simpler case may exist")?;
                }
            }
        }
        write!(f, "\n  {} passed, {} skipped, seed {}", self.passed, self.skipped, self.seed)?;
        for (replay, what) in [
            (Replay::Passes, "pass now"),
            (Replay::Skipped, "say nothing now: `requires` doesn't hold for them"),
            (Replay::Stale, "say nothing now: the types changed"),
        ] {
            let n = self.saved.iter().filter(|r| **r == replay).count();
            if n > 0 {
                write!(f, "\n  {n} saved failures {what}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::super::Property;
    use super::super::shape::{Bits, Param, Shape, Value};
    use super::*;

    fn fail(message: &str) -> Outcome {
        Outcome::Fail(Failure { place: "here".into(), message: message.into() })
    }

    fn property<F: FnMut(i128) -> Outcome>(shape: Shape, mut body: F) -> impl Test {
        let body = move |v: &[Value]| if let [Value::Int(n)] = v { body(*n) } else { body(0) };
        Property { params: vec![Param::new("x", shape)], body }
    }

    fn still() -> Duration {
        Duration::ZERO
    }

    fn run(test: &mut dyn Test) -> Report {
        check(test, &Saved::new("p"), &Config::default(), &still)
    }

    #[test]
    fn a_run_ends_at_its_cases() {
        let mut runs = 0;
        let report = run(&mut property(Shape::I64, |_| {
            runs += 1;
            Outcome::Pass
        }));
        assert_eq!((report.passed, report.skipped, report.verdict.clone(), runs), (1_000, 0, Verdict::Passed, 1_000));
        assert!(report.is_pass());
        assert_eq!(report.to_string(), "passed\n  1000 passed, 0 skipped, seed 0");
    }

    #[test]
    fn a_run_ends_with_its_time() {
        let now = Cell::new(Duration::ZERO);
        let clock = || now.get();
        for (each, passed, is_pass) in [(1, 5, true), (5, 1, true)] {
            let mut test = property(Shape::I64, |_| {
                now.set(now.get() + Duration::from_secs(each));
                Outcome::Pass
            });
            let report = check(&mut test, &Saved::new("p"), &Config::default(), &clock);
            assert_eq!((report.passed, report.is_pass(), report.verdict), (passed, is_pass, Verdict::OutOfTime));
        }
        let config = Config { time: Duration::ZERO, ..Config::default() };
        assert!(!check(&mut property(Shape::I64, |_| Outcome::Pass), &Saved::new("p"), &config, &clock).is_pass());
    }

    #[test]
    fn shrinking_ends_at_its_runs_and_its_time_and_says_so() {
        let now = Cell::new(Duration::ZERO);
        let clock = || now.get();
        let bug = |x| if x > 1_000 { fail("big") } else { Outcome::Pass };
        let config = Config { time: Duration::from_hours(1), ..Config::default() };
        for config in [Config { shrink_runs: 2, ..config.clone() }, Config { shrink_time: Duration::from_secs(2), ..config }] {
            let mut test = property(Shape::I64, |x| {
                now.set(now.get() + Duration::from_secs(1));
                bug(x)
            });
            let report = check(&mut test, &Saved::new("p"), &config, &clock);
            let Verdict::Failed(found) = &report.verdict else { panic!("{report}") };
            assert!(!found.shrunk && found.shrink_runs <= 2, "{report}");
            assert!(report.to_string().contains("stopped at its limit"));
        }
    }

    #[test]
    fn a_filter_that_keeps_too_little_is_no_pass() {
        let report = run(&mut property(Shape::I64, |x| if x == 123_456_789 { Outcome::Pass } else { Outcome::Skip }));
        assert_eq!((report.passed, report.skipped, report.verdict.clone()), (0, 100, Verdict::TooManySkipped));
        assert!(!report.is_pass());
        // Half of the cases is fine.
        let report = run(&mut property(Shape::I64, |x| if x >= 0 { Outcome::Pass } else { Outcome::Skip }));
        assert!(report.is_pass() && report.skipped > 100, "{report}");
    }

    #[test]
    fn types_without_values_are_no_pass() {
        let huge = Shape::Array { item: Box::new(Shape::Bool), len: 1_000_000 };
        for (shape, why) in [(huge, Undrawable::TooLarge), (Shape::Enum(vec![]), Undrawable::NoValue)] {
            let report = run(&mut property(shape, |_| Outcome::Pass));
            assert_eq!(report.verdict, Verdict::Undrawable(why));
            assert!(!report.is_pass());
        }
    }

    #[test]
    fn a_case_that_fails_only_once_is_flaky() {
        let mut runs = 0;
        let report = run(&mut property(Shape::I64, |_| {
            runs += 1;
            if runs == 10 { fail("sometimes") } else { Outcome::Pass }
        }));
        assert!(matches!(report.verdict, Verdict::Flaky(_)) && !report.is_pass(), "{report}");
    }

    #[test]
    fn shrinking_stays_at_the_bug_it_found() {
        for seed in 0..50 {
            let mut first = None;
            let mut test = property(Shape::I64, |x| {
                let place = match x {
                    1_000.. => "far",
                    5..=9 => "near",
                    _ => return Outcome::Pass,
                };
                first.get_or_insert(place);
                Outcome::Fail(Failure { place: place.into(), message: String::new() })
            });
            let report = check(&mut test, &Saved::new("p"), &Config { seed, ..Config::default() }, &still);
            drop(test);
            let Verdict::Failed(found) = report.verdict else { panic!("nothing found") };
            assert_eq!(Some(found.failure.place.as_str()), first);
            assert_eq!(found.case, if first == Some("far") { "x = 1000" } else { "x = 5" });
        }
    }

    #[test]
    fn saved_failures_run_first_and_say_what_they_mean_now() {
        let bug = |x| if x > 1_000 { fail("big") } else { Outcome::Pass };
        let mut saved = Saved::new("p");
        let report = check(&mut property(Shape::I64, bug), &saved, &Config::default(), &still);
        saved.add(report.new_failure().unwrap(), report.seed);
        assert_eq!(saved.entries[0].case, "x = 1001");

        // Still there: the first thing that runs is the saved case, and no new one does.
        let mut seen = Vec::new();
        let mut test = property(Shape::I64, |x| {
            seen.push(x);
            bug(x)
        });
        let report = check(&mut test, &saved, &Config::default(), &still);
        drop(test);
        assert_eq!((seen, report.saved.clone()), (vec![1_001], vec![Replay::Fails]));
        assert_eq!(report.new_failure(), None);
        assert!(report.to_string().contains("x = 1001\n  saved failure 1\n"), "{report}");

        // Fixed: it passes, and new cases run.
        let report = check(&mut property(Shape::I64, |_| Outcome::Pass), &saved, &Config::default(), &still);
        assert_eq!((report.saved.clone(), report.passed), (vec![Replay::Passes], 1_000));

        // `requires` got stricter.
        let picky = |x| if x < 500 { Outcome::Pass } else { Outcome::Skip };
        let report = check(&mut property(Shape::I64, picky), &saved, &Config::default(), &still);
        assert_eq!(report.saved, [Replay::Skipped]);

        // A wider type that still has the value: it counts.
        let report = check(&mut property(Shape::U64, bug), &saved, &Config::default(), &still);
        assert_eq!(report.saved, [Replay::Fails]);

        // A type that doesn't: the case that runs instead passes, and that isn't reported as fixed.
        let byte = Shape::Int { signed: false, bits: Bits::B8 };
        let report = check(&mut property(byte.clone(), bug), &saved, &Config::default(), &still);
        assert_eq!((report.saved.clone(), report.is_pass()), (vec![Replay::Stale], true));
        assert!(report.to_string().contains("1 saved failures say nothing now: the types changed"));

        // Or it fails, which is a new failure and is shrunk.
        let bug = |x| if x > 100 { fail("big") } else { Outcome::Pass };
        let report = check(&mut property(byte, bug), &saved, &Config::default(), &still);
        assert_eq!((report.saved.clone(), report.passed), (vec![Replay::Stale], 0));
        assert_eq!(report.new_failure().map(|f| f.case.as_str()), Some("x = 101"));
    }
}
