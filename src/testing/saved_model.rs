//! Runs that save and list at once, on a file system in memory: every order of their steps with few switches from one
//! run to another. The code is `saved.rs`'s own, and each step is one thing it asks of the file system.
//! `tests/testing.rs` does the same with real processes.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::saved::{DIR, Entry, Files, Folder, save_on};
use super::{Failure, tape};
use Run::{Killed, Load, Minute, Save};

const NAME: &str = "bank::a";
const MINUTE: u64 = 60;
/// The number of the run that looks when all others have ended: it waits for no turn.
const LAST: usize = 9;

struct File {
    text: String,
    made: u64,
    written: u64,
}

#[derive(Default)]
struct World {
    /// Each name's file: two names never have the same one, but a file that is still written to can get another name.
    names: BTreeMap<PathBuf, usize>,
    /// Every file there ever was.
    files: Vec<File>,
    folder: bool,
    now: u64,
    /// The run whose step is next, and those that wait for theirs.
    turn: Option<usize>,
    waiting: BTreeSet<usize>,
    ended: usize,
    /// What went wrong, though each run got an answer it could go on with.
    faults: Vec<String>,
}

struct Shared {
    world: Mutex<World>,
    /// Wakes the one that gives the turns.
    waits: Condvar,
    /// Wakes one run each: waking all of them for each step takes several times as long.
    turns: Vec<Condvar>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the turn of `run` and does one step.
    fn step<T>(&self, run: usize, step: impl FnOnce(&mut World) -> T) -> T {
        let mut world = self.lock();
        if run == LAST {
            return step(&mut world);
        }
        world.waiting.insert(run);
        self.waits.notify_one();
        while world.turn != Some(run) {
            world = self.turns[run].wait(world).unwrap_or_else(PoisonError::into_inner);
        }
        world.waiting.remove(&run);
        world.turn = None;
        step(&mut world)
    }
}

/// The file system as one run sees it.
struct Seen<'a> {
    shared: &'a Shared,
    run: usize,
    /// How many steps are left before the run is killed: later ones do nothing.
    left: std::cell::Cell<usize>,
    made: std::cell::Cell<u64>,
}

impl Seen<'_> {
    fn step<T>(&self, step: impl FnOnce(&mut World) -> io::Result<T>) -> io::Result<T> {
        let Some(left) = self.left.get().checked_sub(1) else { return Err(io::Error::other("killed")) };
        self.left.set(left);
        self.shared.step(self.run, step)
    }
}

fn gone() -> io::Error {
    io::ErrorKind::NotFound.into()
}

impl Files for Seen<'_> {
    fn create_dir(&self, _: &Path) -> io::Result<()> {
        self.step(|w| {
            w.folder = true;
            Ok(())
        })
    }

    fn names(&self, _: &Path) -> io::Result<Vec<OsString>> {
        self.step(|w| {
            let names = w.names.keys().filter_map(|p| p.file_name()).map(OsString::from).collect();
            if w.folder { Ok(names) } else { Err(gone()) }
        })
    }

    fn read(&self, path: &Path) -> io::Result<Option<String>> {
        self.step(|w| Ok(w.names.get(path).map(|&file| w.files[file].text.clone())))
    }

    fn start(&self, path: &Path) -> io::Result<Option<String>> {
        self.read(path)
    }

    fn age(&self, path: &Path) -> io::Result<Duration> {
        self.step(|w| w.names.get(path).map(|&file| Duration::from_secs(w.now - w.files[file].written)).ok_or_else(gone))
    }

    fn write_new(&self, path: &Path, text: &str) -> io::Result<()> {
        let file = self.step(|w| {
            if w.names.contains_key(path) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            w.files.push(File { text: String::new(), made: w.now, written: w.now });
            w.names.insert(path.to_owned(), w.files.len() - 1);
            Ok(w.files.len() - 1)
        })?;
        // In two parts: another run may look in between.
        let (first, rest) = text.split_at(text.len() / 2);
        for part in [first, rest] {
            self.step(|w| {
                w.files[file].text += part;
                w.files[file].written = w.now;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.step(|w| {
            let file = w.names.remove(from).ok_or_else(gone)?;
            w.names.insert(to.to_owned(), file);
            Ok(())
        })
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        self.step(|w| {
            let file = w.names.remove(path).ok_or_else(gone)?;
            if w.files[file].made + MINUTE > w.now {
                w.faults.push(format!("{} was removed while it was new", path.display()));
            }
            Ok(())
        })
    }

    fn unique(&self) -> u64 {
        self.made.set(self.made.get() + 1);
        self.run as u64 * 100 + self.made.get()
    }
}

#[derive(Clone, Copy, Debug)]
enum Run {
    /// Saves the failure of this number.
    Save(u32),
    /// Saves it, but is killed after so many steps.
    Killed(u32, usize),
    /// Lists the folder and reads the property's failures.
    Load,
    /// No run: a minute passes, as when the others are stopped for so long.
    Minute,
}

fn failure(n: u32) -> Entry {
    let failure = Failure { place: "p.rok:1".into(), message: String::new() };
    Entry { case: format!("x = {n}"), failure, tape: tape::from_text(&format!("({n})")).unwrap() }
}

fn load(files: &dyn Files) -> io::Result<Vec<Entry>> {
    Ok(Folder::open_on(files, Path::new(""))?.of_on(files, NAME)?.entries)
}

/// Does `runs` at once. `order` says which run goes on at each step, and the first one that can does after its end.
/// Which could have gone on at each step, and which did.
fn once(runs: &[Run], order: &[usize]) -> Result<Vec<(Vec<usize>, usize)>, String> {
    let shared = Shared { world: Mutex::default(), waits: Condvar::new(), turns: runs.iter().map(|_| Condvar::new()).collect() };
    let mut steps: Vec<(Vec<usize>, usize)> = Vec::new();
    std::thread::scope(|s| {
        for (nth, &run) in runs.iter().enumerate() {
            let shared = &shared;
            s.spawn(move || {
                let left = if let Run::Killed(_, steps) = run { steps } else { usize::MAX };
                let files = Seen { shared, run: nth, left: left.into(), made: 0.into() };
                let done = match run {
                    Run::Save(n) => save_on(&files, Path::new(""), NAME, &failure(n)),
                    Run::Killed(n, _) => save_on(&files, Path::new(""), NAME, &failure(n)).or(Ok(())),
                    Run::Load => load(&files).map(drop),
                    Run::Minute => files.step(|w| {
                        w.now += MINUTE;
                        Ok(())
                    }),
                };
                let mut world = shared.lock();
                world.ended += 1;
                if let Err(e) = done {
                    world.faults.push(format!("{run:?}: {e}"));
                }
                shared.waits.notify_one();
            });
        }
        let mut world = shared.lock();
        loop {
            // Until each run that goes on waits for its next step, there is no choice yet.
            while world.turn.is_some() || world.waiting.len() + world.ended < runs.len() {
                world = shared.waits.wait(world).unwrap_or_else(PoisonError::into_inner);
            }
            if world.waiting.is_empty() {
                return;
            }
            let could: Vec<usize> = world.waiting.iter().copied().collect();
            let before = steps.last().map(|&(_, run)| run).filter(|run| could.contains(run));
            let next = order.get(steps.len()).copied().or(before).unwrap_or(could[0]);
            steps.push((could, next));
            world.turn = Some(next);
            shared.turns[next].notify_one();
        }
    });
    // A last run, alone and a minute later, finds every failure that was saved, and leaves no temporary file.
    let mut world = shared.lock();
    world.now += MINUTE;
    let mut faults = std::mem::take(&mut world.faults);
    drop(world);
    match load(&Seen { shared: &shared, run: LAST, left: usize::MAX.into(), made: 0.into() }) {
        Ok(found) => {
            for run in runs {
                if let Run::Save(n) = run
                    && !found.contains(&failure(*n))
                {
                    faults.push(format!("{run:?} is lost"));
                }
            }
        }
        Err(e) => faults.push(format!("the last run: {e}")),
    }
    let world = shared.lock();
    faults.extend(world.names.keys().filter(|p| p.extension().is_some_and(|e| e == "tmp")).map(|p| format!("{} is left", p.display())));
    assert!(world.names.keys().all(|p| p.starts_with(DIR)));
    if faults.is_empty() { Ok(steps) } else { Err(format!("{faults:?} in the order {:?}", steps.iter().map(|s| s.1).collect::<Vec<_>>())) }
}

/// Every order of `runs` that leaves a run which could go on at most `switches` times. How many there are.
fn all_orders(runs: &[Run], switches: usize) -> usize {
    let mut todo = vec![Vec::new()];
    let mut tried = 0;
    while let Some(order) = todo.pop() {
        let steps = once(runs, &order).unwrap_or_else(|e| panic!("{runs:?}: {e}"));
        tried += 1;
        let left = |at: usize, next: usize| at > 0 && steps[at - 1].1 != next && steps[at].0.contains(&steps[at - 1].1);
        let mut used = (0..order.len()).filter(|&at| left(at, steps[at].1)).count();
        for at in order.len()..steps.len() {
            for &other in steps[at].0.iter().filter(|&&run| run != steps[at].1) {
                if used + usize::from(left(at, other)) <= switches {
                    todo.push(steps[..at].iter().map(|s| s.1).chain([other]).collect());
                }
            }
            used += usize::from(left(at, steps[at].1));
        }
    }
    tried
}

/// `all_orders` of each, with the number of orders that there are, so that none gets lost without a word.
fn no_order_loses_a_failure_or_shows_half_of_one(all: &[(&[Run], usize, usize)]) {
    for &(runs, switches, orders) in all {
        assert_eq!(all_orders(runs, switches), orders, "{runs:?}");
    }
}

// Several tests, because each has 30 s, and CI's machines take ten times as long as a desktop to change between threads.

#[test]
fn no_order_of_two_runs_loses_a_failure() {
    no_order_loses_a_failure_or_shows_half_of_one(&[(&[Save(1), Load], 9, 13), (&[Save(1), Save(1)], 4, 362)]);
}

#[test]
fn no_order_of_two_that_save_and_one_that_reads_loses_a_failure() {
    no_order_loses_a_failure_or_shows_half_of_one(&[(&[Save(1), Save(2), Load], 2, 474)]);
}

/// Stopped for a minute, so that a run that starts takes its temporary file away.
#[test]
fn no_order_with_a_run_that_was_stopped_for_long_loses_a_failure() {
    no_order_loses_a_failure_or_shows_half_of_one(&[(&[Save(1), Minute, Load], 3, 114), (&[Save(1), Load, Minute, Load], 2, 806)]);
}

#[test]
fn no_order_with_two_runs_that_were_stopped_for_long_loses_a_failure() {
    no_order_loses_a_failure_or_shows_half_of_one(&[(&[Save(1), Save(1), Minute, Load], 2, 3_108)]);
}

#[test]
fn no_order_with_a_run_that_is_killed_loses_a_failure() {
    let orders: Vec<usize> = (0..8).map(|steps| all_orders(&[Killed(1, steps), Save(1), Load], 1)).collect();
    assert_eq!(orders, [7, 37, 43, 49, 54, 59, 60, 60]);
}
