//! Results on disk, shared by every worktree of one user (#13): the store behind
//! [`query::Store`](crate::query::Store). See docs/cache.md.
//!
//! Results are small and many, so they are kept in packs: files of many results that are written once, whole,
//! and never changed. A run opens the packs there are, keeps what it adds in memory, and writes it as one
//! pack at the end ([`Cache::flush`]), merging small ones into it. Nobody takes a lock: a pack appears by a rename,
//! goes away by a remove, and either way a reader has what it opened. Whatever goes wrong is a miss.

mod compiler;
mod files;
#[cfg(test)]
mod model;
mod pack;
mod place;
mod private;
mod sweep;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

pub use compiler::{Compiler, UnknownCompiler};
pub use place::{BadSize, NoPlace, cap, place};
pub use private::Refused;

use crate::query::{ContentHash, Store};
use files::{Disk, Files};
use pack::Pack;

/// The size a sweep brings the cache down to, unless told otherwise.
pub const DEFAULT_CAP: u64 = 5 << 30;

/// The layout and the pack format. Another version is another folder, so two versions of rok never read each
/// other's files.
const VERSION: &str = "v1";

/// How long a pack's time of last use may be out of date, which saves a write in nearly every run.
const USE_NOTED: Duration = Duration::from_hours(1);

/// So many packs that would merge into one are merged by a run that has nothing to write, too.
const PILE: usize = 8;

#[derive(Clone, Copy)]
struct Limits {
    /// The size of all packs together, of every compiler.
    cap: u64,
    /// A new pack takes in every pack up to this size, whatever its own.
    small: u64,
    /// No merge makes a pack larger than this.
    pack: u64,
    /// Results in memory before they are written without being asked.
    pending: u64,
    /// How many packs keep their file open, the largest. macOS lets a process have 256 files unless told otherwise.
    held: usize,
}

/// One compiler's results on disk.
pub struct Cache {
    files: Arc<dyn Files>,
    /// Holds a folder for each compiler.
    all: PathBuf,
    /// This compiler's.
    dir: PathBuf,
    compiler: Compiler,
    limits: Limits,
    /// The largest first: most results are in it.
    packs: RwLock<Vec<Arc<Pack>>>,
    /// What was put and isn't written yet, spread by name so that threads seldom wait for each other.
    pending: [Mutex<Entries>; SHARDS],
    pending_bytes: AtomicU64,
    /// The disk has no room, so this run writes nothing more.
    full: AtomicBool,
    /// Held while this process writes. Other processes don't see it.
    flushing: Mutex<()>,
}

type Entries = HashMap<ContentHash, Vec<u8>>;

const SHARDS: usize = 64;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn size(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

impl Cache {
    /// Opens the cache in the folder `root` ([`place`]), and makes the folder if it isn't there. An error if
    /// another user could read or change what is in it. A sweep keeps all packs together under `cap` bytes.
    pub fn open(root: &Path, compiler: Compiler, cap: u64) -> Result<Self, Refused> {
        let all = private::prepare(root, VERSION)?;
        // Half the largest file the process may write leaves room for a pack's index, which grows with its rows.
        let pack = (64 << 20).min(files::largest_file() / 2);
        let limits = Limits { cap, small: 64 << 10, pack, pending: 16 << 20, held: 64 };
        let disk = Disk { root: root.into(), all: all.clone() };
        Ok(Self::with(Arc::new(disk), all, compiler, limits))
    }

    fn with(files: Arc<dyn Files>, all: PathBuf, compiler: Compiler, limits: Limits) -> Self {
        let dir = all.join(compiler.folder());
        let packs = open_packs(&files, &dir, compiler, limits.held, &[]);
        Cache {
            files,
            all,
            dir,
            compiler,
            limits,
            packs: RwLock::new(packs),
            pending: std::array::from_fn(|_| Mutex::default()),
            pending_bytes: AtomicU64::new(0),
            full: AtomicBool::new(false),
            flushing: Mutex::default(),
        }
    }

    fn pending(&self, name: ContentHash) -> MutexGuard<'_, Entries> {
        let [first, ..] = name.0;
        lock(&self.pending[usize::from(first) % SHARDS])
    }

    fn packs(&self) -> Vec<Arc<Pack>> {
        self.packs.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Writes what was put since the last call, notes which packs were used, and sweeps if nobody did for an
    /// hour. To be called at the end of a run, also of one that only read. After an error, results put
    /// since the last call may be lost, which costs only the time to make them again.
    pub fn flush(&self) -> io::Result<()> {
        let _one = lock(&self.flushing);
        self.pending_bytes.store(0, Ordering::Relaxed);
        let new: Vec<_> = self.pending.iter().flat_map(|shard| std::mem::take(&mut *lock(shard))).collect();
        let packs = self.packs();
        let write = !new.is_empty() || packs.iter().any(|p| p.is_damaged()) || self.mergeable(&packs, 0) >= PILE;
        let now = self.files.now();
        let used = |p: &&Arc<Pack>| p.take_used() && now.duration_since(p.stamp()).is_ok_and(|age| age > USE_NOTED);
        let used: Vec<_> = packs.iter().filter(used).collect();
        if !write && used.is_empty() {
            return Ok(());
        }
        // Something may have removed the folder since, and another user may have made it anew.
        self.files.prepare()?;
        let written = if write { self.write(new) } else { Ok(()) };
        for p in used {
            // Gone if it was merged.
            let _ = self.files.touch(&self.dir.join(p.file_name()), now);
        }
        if written.as_ref().is_err_and(|e| matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)) {
            self.full.store(true, Ordering::Relaxed);
            sweep::make_room(&*self.files, &self.all);
        } else {
            sweep::if_due(&*self.files, &self.all, self.limits.cap);
        }
        written
    }

    /// How many of the packs, from the smallest, are worth merging with `total` new bytes; if there are none, with
    /// the first of them.
    ///
    /// Each is at most four times what is merged before it. So the sizes of the packs that stay grow by more than
    /// that from one to the next, there are few, and a result is copied few times in its life.
    fn mergeable(&self, packs: &[Arc<Pack>], mut total: u64) -> usize {
        let worth = |p: &&Arc<Pack>| {
            let most = if total == 0 { u64::MAX } else { self.limits.small.max(total.saturating_mul(4)) };
            total = total.saturating_add(p.len());
            p.len() <= most && total <= self.limits.pack
        };
        packs.iter().rev().take_while(worth).count()
    }

    fn write(&self, mut new: Vec<(ContentHash, Vec<u8>)>) -> io::Result<()> {
        // Those that others wrote or merged since are seen here.
        let mut packs = open_packs(&self.files, &self.dir, self.compiler, self.limits.held, &self.packs());
        let mut written = Ok(());
        loop {
            let mut bytes = 0u64;
            let fits = new.iter().take_while(|(_, e)| {
                bytes = bytes.saturating_add(pack::cost(e));
                bytes <= self.limits.pack
            });
            // One that is as large as a pack has one of its own.
            let rest = new.split_off(fits.count().max(1).min(new.len()));
            written = written.and(self.write_pack(&new, &mut packs));
            if rest.is_empty() || new.is_empty() {
                break;
            }
            new = rest;
        }
        *self.packs.write().unwrap_or_else(PoisonError::into_inner) = packs;
        written
    }

    /// Writes one pack of `new` and of the packs worth merging with it, and removes those, and damaged ones.
    fn write_pack(&self, new: &[(ContentHash, Vec<u8>)], packs: &mut Vec<Arc<Pack>>) -> io::Result<()> {
        let mut total = new.iter().fold(0u64, |n, (_, e)| n.saturating_add(pack::cost(e)));
        let (damaged, mut stay): (Vec<_>, Vec<_>) = packs.drain(..).partition(|p| p.is_damaged());
        // What is whole in a damaged pack is kept if there is room. Nothing says how large such a file may be, so one
        // that doesn't fit goes without being read.
        let (mut old, dropped): (Vec<_>, Vec<_>) = damaged.into_iter().partition(|p| {
            let after = total.saturating_add(p.len());
            let fits = after <= self.limits.pack;
            total = if fits { after } else { total };
            fits
        });
        old.extend(stay.split_off(stay.len() - self.mergeable(&stay, total)));
        let mut entries: Vec<(ContentHash, &[u8])> = new.iter().map(|(n, e)| (*n, &**e)).collect();
        let (old, unread): (Vec<_>, Vec<_>) = old.iter().partition(|p| p.entries(&mut entries) || p.is_damaged());
        // Stable, so of two with one name the new one stays.
        entries.sort_by_key(|e| e.0);
        entries.dedup_by_key(|e| e.0);
        let name = pack::file_name(&entries);
        if !entries.is_empty() {
            // With nothing new, a merge can come to what is there. With something new, one that has this name should have
            // given it and didn't, or another process was as fast: it is replaced.
            if !new.is_empty() || !old.iter().any(|p| p.file_name() == name && !p.is_damaged()) {
                let written = self.write_file(&name, &pack::build(self.compiler, &entries));
                if let Err(e) = written {
                    // All stay as they were.
                    stay.extend(old.into_iter().chain(unread).chain(&dropped).cloned());
                    *packs = largest_first(stay);
                    return Err(e);
                }
            }
            // Gone if another process merged it already.
            let held = stay.iter().filter(|p| p.is_held()).count() < self.limits.held;
            stay.extend(Pack::open(&self.files, &self.dir, &name, self.files.now(), self.compiler, held).map(Arc::new));
        }
        // Only now that what they held is in the new one.
        for p in old.into_iter().chain(&dropped).filter(|p| p.file_name() != name) {
            let _ = self.files.remove(&self.dir.join(p.file_name()));
        }
        stay.extend(unread.into_iter().cloned());
        *packs = largest_first(stay);
        Ok(())
    }

    /// Writes a file under another name and renames it, so that nobody sees half of one.
    fn write_file(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        // Beyond it the system would end the process (SIGXFSZ), not fail the write. The limit may be lower than when the
        // cache was opened. Refused before a temporary name is tried: one that is there is another process's.
        if size(bytes) > files::largest_file() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let write = || {
            // Not only this process's names: another container may have the same process number.
            let mut names = (0..100u32).map(|n| self.dir.join(pack::temporary_name(std::process::id(), n)));
            let temporary = loop {
                let Some(path) = names.next() else { return Err(io::ErrorKind::AlreadyExists.into()) };
                match self.files.write_new(&path, bytes) {
                    Ok(()) => break path,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => {
                        // Not if the folder isn't there: nothing was made.
                        if e.kind() != io::ErrorKind::NotFound {
                            let _ = self.files.remove(&path);
                        }
                        return Err(e);
                    }
                }
            };
            self.files.rename(&temporary, &self.dir.join(name)).inspect_err(|_| _ = self.files.remove(&temporary))
        };
        // The folder isn't there before the first pack, and a sweep removes an empty one.
        let mut tries = 0..3;
        loop {
            match write() {
                Err(e) if e.kind() == io::ErrorKind::NotFound && tries.next().is_some() => self.files.create_dir(&self.dir)?,
                done => return done,
            }
        }
    }
}

impl Store for Cache {
    fn get(&self, name: ContentHash) -> Option<Vec<u8>> {
        if self.pending_bytes.load(Ordering::Relaxed) > 0
            && let Some(entry) = self.pending(name).get(&name)
        {
            return Some(entry.clone());
        }
        self.packs.read().unwrap_or_else(PoisonError::into_inner).iter().find_map(|p| p.get(name))
    }

    fn put(&self, name: ContentHash, entry: &[u8]) {
        let bytes = size(entry);
        if bytes > self.limits.pack || self.full.load(Ordering::Relaxed) {
            return;
        }
        let entry = entry.to_vec();
        self.pending(name).insert(name, entry);
        // One that a flush takes before it is counted makes the next one early, no more.
        let before = self.pending_bytes.fetch_add(bytes, Ordering::Relaxed);
        if before.saturating_add(bytes) >= self.limits.pending {
            // What can't be written is made again another time.
            let _ = self.flush();
        }
    }
}

/// The packs in a folder, the largest first, of which `held` keep their file open. One of `known` isn't opened again.
fn open_packs(files: &Arc<dyn Files>, dir: &Path, compiler: Compiler, held: usize, known: &[Arc<Pack>]) -> Vec<Arc<Pack>> {
    let mut packs = Vec::new();
    // One that went away between the listing and its opening was merged into one that wasn't listed yet.
    for _ in 0..4 {
        packs.clear();
        let mut gone = false;
        let mut listed = files.list(dir).unwrap_or_default();
        listed.sort_by_key(|f| std::cmp::Reverse(f.len));
        let mut open = known.iter().filter(|p| p.is_held()).count();
        for found in listed {
            if !found.is_file || !pack::is_file_name(&found.name) {
                continue;
            }
            if let Some(p) = known.iter().find(|p| p.file_name() == found.name && !p.is_damaged()) {
                packs.push(p.clone());
                continue;
            }
            match Pack::open(files, dir, &found.name, found.used, compiler, open < held) {
                Ok(p) => {
                    open += usize::from(p.is_held());
                    packs.push(Arc::new(p));
                }
                Err(e) => gone |= e.kind() == io::ErrorKind::NotFound,
            }
        }
        if !gone {
            break;
        }
    }
    largest_first(packs)
}

fn largest_first(mut packs: Vec<Arc<Pack>>) -> Vec<Arc<Pack>> {
    packs.sort_by_key(|p| std::cmp::Reverse(p.len()));
    packs
}
