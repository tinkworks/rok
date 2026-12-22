//! The cache on a file system in memory, on which several processes take turns: one step is one operation on
//! files, and any step can fail, stop its process for good, or leave half of what it wrote. The code that runs
//! is the real one, down to `Files`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use super::files::{Files, Found, Open};
use super::{Cache, Compiler, Limits, lock, pack, size};
use crate::query::{ContentHash, Store as _, hash_str};

const ALL: &str = "/v1";
const HOUR: Duration = Duration::from_hours(1);
const LIMITS: Limits = Limits { cap: 1 << 40, small: 64 << 10, pack: 64 << 20, pending: 16 << 20, held: 64 };

struct File {
    bytes: Arc<Vec<u8>>,
    used: SystemTime,
}

/// What survives every process.
struct Disk {
    files: BTreeMap<PathBuf, File>,
    dirs: BTreeSet<PathBuf>,
    now: SystemTime,
    /// How many bytes were read.
    read: u64,
    /// As on Windows for some programs: a file that is open can't be removed or replaced.
    strict: bool,
}

impl Disk {
    fn is_open(&self, path: &Path) -> bool {
        self.strict && self.files.get(path).is_some_and(|f| Arc::strong_count(&f.bytes) > 1)
    }

    fn packs(&self) -> Vec<&Path> {
        self.files.keys().filter(|p| p.extension().is_some_and(|e| e == "pack")).map(PathBuf::as_path).collect()
    }
}

/// Which process takes the next step. It is chosen when all that are alive wait, so a run depends on nothing else.
struct Turns {
    state: Mutex<TurnState>,
    wake: Condvar,
}

type Choose = dyn FnMut(&BTreeSet<usize>) -> usize + Send;

struct TurnState {
    alive: usize,
    waiting: BTreeSet<usize>,
    turn: Option<usize>,
    /// Chooses among those that wait.
    next: Box<Choose>,
}

impl TurnState {
    fn choose(&mut self) {
        if self.waiting.len() == self.alive && self.alive > 0 && self.turn.is_none() {
            self.turn = Some((self.next)(&self.waiting));
        }
    }
}

impl Turns {
    fn wait(&self, process: usize) {
        let mut state = lock(&self.state);
        state.waiting.insert(process);
        state.choose();
        self.wake.notify_all();
        while state.turn != Some(process) {
            state = self.wake.wait(state).unwrap();
        }
        state.turn = None;
        state.waiting.remove(&process);
    }

    fn leave(&self) {
        let mut state = lock(&self.state);
        state.alive -= 1;
        state.choose();
        self.wake.notify_all();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    /// The operation fails; a write leaves half its file.
    Fail,
    /// The process stops in the middle of it: nothing it does from then on happens.
    Stop,
    /// The disk or the user's quota is full from then on, which this error says: a write leaves half its file.
    Full(io::ErrorKind),
}

/// One process's view of the disk.
struct Process {
    disk: Arc<Mutex<Disk>>,
    turns: Option<(usize, Arc<Turns>)>,
    /// How many operations it did.
    steps: Arc<Mutex<usize>>,
    fault: Option<(usize, Fault)>,
}

impl Process {
    /// Takes a step. `half` is what the operation leaves behind when it is cut short.
    fn step<T>(&self, run: impl FnOnce(&mut Disk) -> io::Result<T>, half: impl FnOnce(&mut Disk)) -> io::Result<T> {
        if let Some((process, turns)) = &self.turns {
            turns.wait(*process);
        }
        let n = std::mem::replace(&mut *lock(&self.steps), 0);
        *lock(&self.steps) = n + 1;
        let mut disk = lock(&self.disk);
        disk.now += Duration::from_millis(1);
        match self.fault {
            Some((at, Fault::Fail | Fault::Stop)) if at == n => {
                half(&mut disk);
                Err(io::Error::other("this step fails"))
            }
            Some((at, Fault::Stop)) if at < n => Err(io::Error::other("stopped")),
            _ => run(&mut disk),
        }
    }
}

struct OpenFile {
    bytes: Arc<Vec<u8>>,
    process: Process,
}

impl Open for OpenFile {
    fn len(&self) -> u64 {
        size(&self.bytes)
    }

    fn read_at(&self, out: &mut [u8], at: u64) -> io::Result<()> {
        let at = usize::try_from(at).unwrap();
        let from = self.bytes.get(at..at + out.len()).ok_or(io::ErrorKind::UnexpectedEof)?;
        out.copy_from_slice(from);
        let read = |disk: &mut Disk| {
            disk.read += size(out);
            Ok(())
        };
        self.process.step(read, |_| {})
    }
}

fn gone<T>(found: Option<T>) -> io::Result<T> {
    found.ok_or_else(|| io::ErrorKind::NotFound.into())
}

impl Files for Process {
    fn prepare(&self) -> io::Result<()> {
        self.step(|disk| Ok(_ = disk.dirs.insert(ALL.into())), |_| {})
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<Found>> {
        self.step(
            |disk| {
                gone(disk.dirs.get(dir))?;
                let name = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_string();
                let files = disk.files.iter().filter(|(p, _)| p.parent() == Some(dir));
                let files = files.map(|(p, f)| Found { name: name(p), is_file: true, len: size(&f.bytes), used: f.used });
                let dirs = disk.dirs.iter().filter(|p| p.parent() == Some(dir));
                Ok(files.chain(dirs.map(|p| Found { name: name(p), is_file: false, len: 0, used: disk.now })).collect())
            },
            |_| {},
        )
    }

    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        self.step(|disk| Ok(_ = disk.dirs.insert(dir.into())), |_| {})
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn Open>> {
        let bytes = self.step(|disk| gone(disk.files.get(path).map(|f| f.bytes.clone())), |_| {})?;
        let process = Process { disk: self.disk.clone(), turns: self.turns.clone(), steps: self.steps.clone(), fault: self.fault };
        Ok(Box::new(OpenFile { bytes, process }))
    }

    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let write = |disk: &mut Disk, bytes: &[u8]| {
            gone(disk.dirs.get(path.parent().unwrap()))?;
            if disk.files.contains_key(path) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            disk.files.insert(path.into(), File { bytes: Arc::new(bytes.to_vec()), used: disk.now });
            Ok(())
        };
        let half = &bytes[..bytes.len() / 2];
        if let Some((at, Fault::Full(full))) = self.fault
            && at <= *lock(&self.steps)
        {
            return self.step(|disk| write(disk, half).and(Err(full.into())), |_| {});
        }
        self.step(|disk| write(disk, bytes), |disk| _ = write(disk, half))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let run = |disk: &mut Disk| {
            if disk.is_open(to) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let file = gone(disk.files.remove(from))?;
            disk.files.insert(to.into(), file);
            Ok(())
        };
        // Cut short, it may have happened all the same.
        self.step(run, |disk| _ = run(disk))
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        let run = |disk: &mut Disk| {
            if disk.is_open(path) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            gone(disk.files.remove(path)).map(drop)
        };
        self.step(run, |_| {})
    }

    fn remove_dir(&self, dir: &Path) -> io::Result<()> {
        let run = |disk: &mut Disk| {
            if disk.files.keys().any(|p| p.parent() == Some(dir)) {
                return Err(io::ErrorKind::DirectoryNotEmpty.into());
            }
            Ok(_ = disk.dirs.remove(dir))
        };
        self.step(run, |_| {})
    }

    fn touch(&self, path: &Path, now: SystemTime) -> io::Result<()> {
        self.step(|disk| gone(disk.files.get_mut(path)).map(|f| f.used = now), |_| {})
    }

    fn now(&self) -> SystemTime {
        lock(&self.disk).now
    }
}

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((z ^ (z >> 31)) % u64::try_from(n).unwrap()).unwrap()
    }
}

fn disk() -> Arc<Mutex<Disk>> {
    let now = SystemTime::UNIX_EPOCH + HOUR * 1000;
    Arc::new(Mutex::new(Disk { files: BTreeMap::new(), dirs: BTreeSet::from([ALL.into()]), now, read: 0, strict: false }))
}

fn name(n: usize) -> ContentHash {
    hash_str(&n.to_string())
}

/// A result under name `n`; from 100 on, one too large for its pack to be read whole at once. Two processes may write
/// different ones, and both are right.
fn result(n: usize, by: usize) -> Vec<u8> {
    format!("{n}:{by}:").into_bytes().repeat(if n < 100 { 1 + n % 5 } else { 20_000 })
}

fn is_right(n: usize, got: &[u8]) -> bool {
    (0..10).any(|by| got == result(n, by))
}

fn process(disk: &Arc<Mutex<Disk>>) -> Process {
    Process { disk: disk.clone(), turns: None, steps: Arc::default(), fault: None }
}

fn open(process: Process, limits: Limits) -> Cache {
    Cache::with(Arc::new(process), ALL.into(), Compiler::named("a"), limits)
}

/// One run of a compiler that wants these results: what isn't there it makes and puts. Whether it was all written.
fn run(process: Process, by: usize, limits: Limits, wants: &[usize]) -> bool {
    run_and_count(process, by, limits, wants).0
}

/// [`run`], and what it had to make.
fn run_and_count(process: Process, by: usize, limits: Limits, wants: &[usize]) -> (bool, Vec<usize>) {
    let mut made = Vec::new();
    let cache = open(process, limits);
    for &n in wants {
        if let Some(got) = cache.get(name(n)) {
            assert!(is_right(n, &got), "{n} is {:?}", String::from_utf8_lossy(&got));
        } else {
            cache.put(name(n), &result(n, by));
            made.push(n);
        }
    }
    (cache.flush().is_ok(), made)
}

/// What a new process finds of these.
fn missing(disk: &Arc<Mutex<Disk>>, of: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let cache = open(process(disk), LIMITS);
    of.into_iter().filter(|&n| cache.get(name(n)).is_none_or(|got| !is_right(n, &got))).collect()
}

struct Plan {
    limits: Limits,
    wants: Vec<usize>,
    fault: Option<(usize, Fault)>,
}

/// What came of a process: whether all was written, what it had to make, and its steps.
type Done = (bool, Vec<usize>, usize);

/// Runs processes at once, in an order `next` chooses.
fn together(disk: &Arc<Mutex<Disk>>, plans: &[Plan], next: impl FnMut(&BTreeSet<usize>) -> usize + Send + 'static) -> Vec<Done> {
    struct Leave(Arc<Turns>);
    impl Drop for Leave {
        fn drop(&mut self) {
            self.0.leave();
        }
    }
    let state = TurnState { alive: plans.len(), waiting: BTreeSet::new(), turn: None, next: Box::new(next) };
    let turns = Arc::new(Turns { state: Mutex::new(state), wake: Condvar::new() });
    std::thread::scope(|scope| {
        let runs: Vec<_> = (0..)
            .zip(plans)
            .map(|(i, plan)| {
                let steps = Arc::new(Mutex::new(0));
                let process = Process { disk: disk.clone(), turns: Some((i, turns.clone())), steps: steps.clone(), fault: plan.fault };
                let leave = Leave(turns.clone());
                scope.spawn(move || {
                    let _leave = leave;
                    let (written, made) = run_and_count(process, i, plan.limits, &plan.wants);
                    (written, made, *lock(&steps))
                })
            })
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    })
}

/// Two processes, with the turn changing hands at any two steps: nothing that was written gets lost, though both
/// merge the same packs.
#[test]
fn model_two_writers_lose_nothing_whenever_the_turn_changes() {
    let mut orders = 0;
    for strict in [false, true] {
        for first in [0, 1] {
            'one: for i in 0.. {
                for j in 0.. {
                    let disk = disk();
                    lock(&disk).strict = strict;
                    for n in 0..2 {
                        // Two packs to merge: too large for the second run to take the first in.
                        assert!(run(process(&disk), 9, Limits { small: 0, pack: 1, ..LIMITS }, &[]));
                        let alone = Limits { small: 0, pack: 20, ..LIMITS };
                        assert!(run(process(&disk), 9, alone, &[n * 4 + 3]));
                    }
                    assert_eq!(lock(&disk).packs().len(), 2);
                    let plan = |wants: &[usize]| Plan { limits: LIMITS, wants: wants.to_vec(), fault: None };
                    let mut step = 0;
                    let reached = Arc::new(Mutex::new((false, false)));
                    let seen = reached.clone();
                    let done = together(&disk, &[plan(&[1, 2, 3, 7]), plan(&[2, 3, 4, 7])], move |waiting| {
                        // `first` for i steps, the other for j, then `first` to its end.
                        let want = if step >= i && step < i + j { 1 - first } else { first };
                        let mut seen = lock(&seen);
                        seen.0 |= step > i && want == first && waiting.contains(&first);
                        seen.1 |= step >= i && waiting.contains(&first);
                        step += 1;
                        if waiting.contains(&want) { want } else { 1 - want }
                    });
                    orders += 1;
                    assert!(done.iter().all(|d| d.0) || strict, "nothing failed");
                    let found = done.iter().all(|d| !d.1.contains(&3) && !d.1.contains(&7));
                    assert!(found, "a merge hid what was there: first {first}, {i} steps, then {j}: {done:?}");
                    if done.iter().all(|d| d.0) {
                        assert_eq!(missing(&disk, [1, 2, 3, 4, 7]), [0; 0], "first {first}, {i} steps, then {j}");
                    }
                    let (more_j, more_i) = *lock(&reached);
                    if !more_i {
                        break 'one;
                    }
                    if !more_j {
                        break;
                    }
                }
            }
        }
    }
    assert!(orders > 500, "{orders}");
}

/// Readers, writers and sweepers in random orders, some of which fail or stop at a random step.
#[test]
fn model_any_order_with_crashes_gives_right_results_or_none() {
    let (mut kept, mut swept, mut stopped) = (0, 0, 0);
    for seed in 0..1000 {
        let mut rng = Rng(seed);
        let disk = disk();
        lock(&disk).strict = rng.below(3) == 0;
        let sweeps = rng.below(2) == 0;
        let mut written = BTreeSet::new();
        for _ in 0..3 {
            let plans: Vec<Plan> = (0..=rng.below(3))
                .map(|_| Plan {
                    limits: Limits {
                        cap: if sweeps { 700 } else { LIMITS.cap },
                        small: [0, 300, 1 << 16][rng.below(3)],
                        pack: [100, 1 << 20][rng.below(2)],
                        pending: [60, 1 << 20][rng.below(2)],
                        held: [1, 64][rng.below(2)],
                    },
                    wants: (0..rng.below(8)).map(|_| rng.below(12)).collect(),
                    fault: (rng.below(3) == 0).then(|| (rng.below(40), [Fault::Fail, Fault::Stop][rng.below(2)])),
                })
                .collect();
            let mut order = Rng(seed ^ 0xABCD);
            let done = together(&disk, &plans, move |waiting| *waiting.iter().nth(order.below(waiting.len())).unwrap());
            for (plan, (ok, _, steps)) in plans.iter().zip(done) {
                let fault = plan.fault.is_some_and(|f| f.0 < steps);
                stopped += usize::from(fault);
                // A flush in the middle doesn't say that it failed.
                if ok && !fault {
                    written.extend(plan.wants.iter().copied());
                }
            }
            // Others may sweep now, and what a killed run left is old.
            lock(&disk).now += HOUR * 2;
            let left = missing(&disk, 0..12);
            swept += usize::from(sweeps && !left.is_empty());
            if !sweeps && !lock(&disk).strict {
                assert!(left.iter().all(|n| !written.contains(n)), "seed {seed}: lost {left:?} of {written:?}");
                kept += written.len();
            }
        }
        // One more run cleans up.
        lock(&disk).strict = false;
        assert!(run(process(&disk), 0, Limits { cap: 0, ..LIMITS }, &[99]));
        let disk = lock(&disk);
        assert_eq!(disk.files.keys().filter(|p| !p.ends_with("swept")).count(), 0, "seed {seed}: {:?}", disk.files.keys());
    }
    assert!(kept > 1000 && swept > 100 && stopped > 200, "{kept} {swept} {stopped}");
}

/// Whatever step of a run fails or is its last, what was there before is still found, and the next run is as good.
#[test]
fn model_a_run_that_fails_or_stops_at_any_step_harms_nothing() {
    let limits = Limits { small: 1 << 20, ..LIMITS };
    for fault in [Fault::Fail, Fault::Stop] {
        for at in 0.. {
            let disk = disk();
            assert!(run(process(&disk), 0, limits, &[1, 2, 3, 100]));
            let steps = Arc::default();
            let failing = Process { steps: Arc::clone(&steps), fault: Some((at, fault)), ..process(&disk) };
            run(failing, 1, limits, &[2, 3, 4, 5]);
            assert_eq!(missing(&disk, [1, 2, 3, 100]), [0; 0], "{fault:?} at {at}");
            assert!(run(process(&disk), 2, limits, &[1, 2, 3, 4, 5]));
            assert_eq!(missing(&disk, [1, 2, 3, 4, 5, 100]), [0; 0], "{fault:?} at {at}");
            if *lock(&steps) <= at {
                assert!(at > 8, "a run has more steps than {at}");
                break;
            }
        }
    }
}

fn change(disk: &Arc<Mutex<Disk>>, how: impl Fn(&mut Vec<u8>)) {
    for (_, f) in lock(disk).files.iter_mut().filter(|(p, _)| p.extension().is_some_and(|e| e == "pack")) {
        let mut bytes = f.bytes.to_vec();
        how(&mut bytes);
        f.bytes = Arc::new(bytes);
    }
}

/// A pack that was damaged in any way gives right results or none, and the next run puts right what is missing.
#[test]
fn a_damaged_pack_gives_no_wrong_result_and_is_healed() {
    let wants: Vec<usize> = (0..40).collect();
    let whole = {
        let disk = disk();
        assert!(run(process(&disk), 0, LIMITS, &wants));
        size(&lock(&disk).files.values().next().unwrap().bytes)
    };
    let whole = usize::try_from(whole).unwrap();
    let heals = |what: &str, how: &dyn Fn(&mut Vec<u8>)| {
        let disk = disk();
        assert!(run(process(&disk), 0, LIMITS, &wants));
        change(&disk, how);
        // `run` checks what it gets.
        assert!(run(process(&disk), 1, LIMITS, &wants), "{what}");
        assert_eq!(missing(&disk, wants.iter().copied()), [0; 0], "{what}");
        assert_eq!(lock(&disk).packs().len(), 1, "{what}: the damaged one is gone");
    };
    for i in 0..whole {
        heals(&format!("byte {i} changed"), &|b| b[i] ^= 1 << (i % 8));
        heals(&format!("cut to {i}"), &|b| b.truncate(i));
        heals(&format!("zeros from {i}"), &|b| b[i..].fill(0));
    }
    heals("longer", &|b| b.push(0));
    heals("a file of something else", &|b| *b = b"#!/bin/sh\n".repeat(50));
    // Another compiler's, in this one's folder.
    heals("foreign", &|b| {
        let (n, r) = (name(1), result(2, 0));
        *b = pack::build(Compiler::named("b"), &[(n, &r)]);
    });
}

#[test]
fn compilers_do_not_see_each_others_results() {
    let disk = disk();
    assert!(run(process(&disk), 0, LIMITS, &[1]));
    let other = Cache::with(Arc::new(process(&disk)), ALL.into(), Compiler::named("b"), LIMITS);
    assert_eq!(other.get(name(1)), None);
}

#[test]
fn packs_stay_few_however_many_runs_add_a_little() {
    let disk = disk();
    let limits = Limits { small: 200, ..LIMITS };
    let mut most = 0;
    for n in 0..500 {
        assert!(run(process(&disk), 0, limits, &[n]));
        most = most.max(lock(&disk).packs().len());
    }
    assert!(most <= 6, "{most} packs");
    assert_eq!(missing(&disk, 0..500), [0; 0]);
}

/// Sweeping takes the packs used longest ago, and one in use was used now. A reader still reads what it opened.
#[test]
fn a_sweep_takes_what_was_used_longest_ago_and_breaks_no_reader() {
    let disk = disk();
    // One pack each.
    // So that a run writes one pack and merges none.
    let alone = Limits { small: 0, pack: 250, ..LIMITS };
    for n in 10..20 {
        assert!(run(process(&disk), 0, alone, &[n, n + 10, n + 20]));
        lock(&disk).now += HOUR * 2;
    }
    let packs = lock(&disk).packs().len();
    assert!(packs >= 10, "{packs}");
    // The oldest one is used again, by a run that writes nothing.
    assert!(run(process(&disk), 0, alone, &[10]));
    let reader = open(process(&disk), LIMITS);
    let total: u64 = lock(&disk).files.values().map(|f| size(&f.bytes)).sum();
    lock(&disk).now += HOUR * 2;
    assert!(run(process(&disk), 0, Limits { cap: total / 2, ..alone }, &[99]));
    let left = missing(&disk, 10..20);
    assert!(left.len() >= 4 && left.iter().copied().eq(11..11 + left.len()), "{left:?}");
    assert!((10..20).all(|n| reader.get(name(n)).is_some_and(|got| is_right(n, &got))));
    // Not again within the hour.
    let before = lock(&disk).packs().len();
    assert!(run(process(&disk), 0, Limits { cap: 0, ..alone }, &[98]));
    assert!(lock(&disk).packs().len() >= before);
}

/// The names of `n` results of `len` bytes in packs of `each`, written by as many runs.
fn fill(disk: &Arc<Mutex<Disk>>, packs: usize, each: usize, len: usize) -> Vec<ContentHash> {
    let alone = Limits { small: 0, pack: size(&vec![0; each * (len + 60)]), ..LIMITS };
    let names = |pack: usize| (0..each).map(move |n| name(pack * each + n));
    for pack in 0..packs {
        let cache = open(process(disk), alone);
        names(pack).for_each(|n| cache.put(n, &vec![1; len]));
        cache.flush().unwrap();
    }
    assert_eq!(lock(disk).packs().len(), packs);
    (0..packs).flat_map(names).collect()
}

fn in_memory(cache: &Cache) -> u64 {
    cache.packs().iter().map(|p| p.in_memory()).sum()
}

#[test]
fn regression_misses_never_read_the_results_into_memory() {
    let disk = disk();
    let names = fill(&disk, 4, 500, 10_000);
    let cache = open(process(&disk), LIMITS);
    for n in 0..5000 {
        assert_eq!(cache.get(hash_str(&format!("not {n}"))), None);
    }
    let index = in_memory(&cache);
    assert!(index > 0 && index < 4 * 500 * 8, "{index} bytes, of 20 MB");
    // Found, a result costs at most its own reads.
    for (n, name) in (1..).zip(&names[..100]) {
        assert!(cache.get(*name).is_some());
        assert!(in_memory(&cache) - index <= n * 2 * (16 << 10), "after {n}");
    }
    // Many of one pack are read at once, and nothing of the others.
    assert!(names[..500].iter().all(|n| cache.get(*n).is_some()));
    let one = in_memory(&cache) - index;
    assert!(one > 5_000_000 && one < 5_100_000, "{one}");
}

#[test]
fn only_so_many_packs_keep_their_file_open_and_all_are_found() {
    let disk = disk();
    let names = fill(&disk, 10, 100, 1000);
    let cache = open(process(&disk), Limits { held: 3, ..LIMITS });
    assert_eq!(cache.packs().iter().filter(|p| p.is_held()).count(), 3);
    let open_now = || lock(&disk).files.values().filter(|f| Arc::strong_count(&f.bytes) > 1).count();
    assert_eq!(open_now(), 3);
    assert!(names.iter().all(|n| cache.get(*n).is_some()));
    assert_eq!(open_now(), 3);
    // Without its name, one that isn't held is a miss.
    let cache = open(process(&disk), Limits { held: 3, ..LIMITS });
    lock(&disk).files.clear();
    assert_eq!(names.iter().filter(|n| cache.get(**n).is_some()).count(), 300);
    assert!(cache.packs().iter().all(|p| !p.is_damaged()));
}

#[test]
fn runs_that_only_read_merge_a_pile_and_sweep_once_an_hour() {
    let disk = disk();
    let names = fill(&disk, 9, 10, 1000);
    // As writers at once leave it: nobody saw the others' packs.
    let read = |limits| {
        let cache = open(process(&disk), limits);
        assert!(cache.get(names[0]).is_some());
        cache.flush().unwrap();
    };
    read(LIMITS);
    assert_eq!(lock(&disk).packs().len(), 1);
    let cache = open(process(&disk), LIMITS);
    assert!(names.iter().all(|n| cache.get(*n).is_some()));
    drop(cache);
    // The limit was lowered: the next sweep heeds it.
    read(Limits { cap: 1, ..LIMITS });
    assert_eq!(lock(&disk).packs().len(), 1, "not within the hour");
    lock(&disk).now += HOUR * 2;
    read(Limits { cap: 1, ..LIMITS });
    assert_eq!(lock(&disk).packs().len(), 0);
}

#[test]
fn a_failed_write_leaves_the_packs_in_order() {
    let disk = disk();
    for n in [100, 101] {
        assert!(run(process(&disk), 0, Limits { small: 0, pack: 120_000, ..LIMITS }, &[n, n - 90]));
    }
    let cache =
        open(Process { fault: Some((0, Fault::Full(io::ErrorKind::StorageFull))), ..process(&disk) }, Limits { small: 1 << 20, ..LIMITS });
    cache.put(name(1), b"1:0:");
    assert_eq!(cache.flush().unwrap_err().kind(), io::ErrorKind::StorageFull);
    assert_eq!(cache.packs().len(), 3);
    assert!(cache.packs().is_sorted_by_key(|p| std::cmp::Reverse(p.len())));
}

/// A full disk or quota: this run writes no more, half the cache goes, and nothing half-written stays.
#[test]
fn a_full_disk_gets_room_and_no_more_writes() {
    for full in [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded] {
        let disk = disk();
        fill(&disk, 6, 10, 1000);
        let cache = open(Process { fault: Some((0, Fault::Full(full))), ..process(&disk) }, LIMITS);
        cache.put(name(1000), b"new");
        assert_eq!(cache.flush().unwrap_err().kind(), full);
        // It would be an hour until the next sweep.
        assert_eq!(lock(&disk).packs().len(), 3, "{full:?}");
        assert!(lock(&disk).files.keys().all(|p| p.extension().is_none_or(|e| e != "tmp")));
        cache.put(name(1001), b"new");
        cache.flush().unwrap();
        assert_eq!(cache.get(name(1001)), None);
    }
}

/// A damaged file may have any size.
#[test]
fn a_damaged_pack_too_large_for_a_merge_goes_without_being_read() {
    let disk = disk();
    fill(&disk, 2, 100, 1000);
    change(&disk, |b| b[0] ^= 1);
    let cache = open(process(&disk), Limits { pack: 150_000, ..LIMITS });
    lock(&disk).read = 0;
    cache.flush().unwrap();
    assert_eq!(lock(&disk).packs().len(), 0);
    let read = lock(&disk).read;
    assert!(read > 100_000 && read < 110_000, "one fitted, two didn't: {read}");
}

/// Buckets that say they are empty give misses at first, until the index is read whole.
#[test]
fn a_pack_with_an_emptied_index_is_healed() {
    let disk = disk();
    let names = fill(&disk, 1, 500, 1000);
    change(&disk, |b| b[72..200].fill(0));
    let cache = open(process(&disk), LIMITS);
    assert!(names.iter().filter(|n| cache.get(**n).is_none()).count() > 0);
    cache.flush().unwrap();
    let cache = open(process(&disk), LIMITS);
    assert!(names.iter().all(|n| cache.get(*n).is_some()));
}

/// Many rows that lead to one large result don't take many times its memory.
#[test]
fn rows_that_share_a_result_are_not_added_up() {
    let large = vec![7; 100_000];
    let mut names: Vec<_> = (0..1000).map(name).collect();
    names.sort();
    let entries: Vec<_> = names.iter().map(|n| (*n, &large[..0])).collect();
    let mut bytes = pack::build(Compiler::named("a"), &entries);
    let rows = bytes.len() - 1000 * 52;
    let at = size(&bytes);
    for (row, name) in bytes[rows..].as_chunks_mut::<52>().0.iter_mut().zip(&names) {
        row[32..40].copy_from_slice(&at.to_le_bytes());
        row[40..44].copy_from_slice(&100_000u32.to_le_bytes());
        row[44..].copy_from_slice(&pack::check(&name.0, &large).to_le_bytes());
    }
    bytes.extend_from_slice(&large);
    pack::set_len(&mut bytes);
    let disk = disk();
    let dir = PathBuf::from(ALL).join(Compiler::named("a").folder());
    let now = lock(&disk).now;
    lock(&disk).files.insert(dir.join(pack::file_name(&entries)), File { bytes: Arc::new(bytes), used: now });
    lock(&disk).dirs.insert(dir);
    let cache = open(process(&disk), LIMITS);
    assert_eq!(cache.get(names[0]).as_ref(), Some(&large), "each is right by itself");
    let mut entries = Vec::new();
    let packs = cache.packs();
    assert!(packs[0].entries(&mut entries));
    assert_eq!(entries.len(), 1);
}
