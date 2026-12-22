//! A file per process in a folder only its user can open: the process writes it, anyone of the same user reads it.
//! See docs/monitor.md for why it is a file.
//!
//! The writer holds a lock on its file, which the system ends with the process however it ends. So a file that can
//! be locked is a dead process's, and the process id alone, which is given out again, decides nothing.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read as _};
use std::os::unix::fs::{DirBuilderExt as _, FileExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use super::snapshot::{HEADER, Malformed, SLOT, Snapshot, header, slot_at};

/// How many files one process may have, and how often a reader looks again at one that is being written.
const TRIES: u32 = 100;

/// Where the processes of this user publish: `live` in the user's cache folder for rok (docs/design.md). None when
/// the environment names no such folder.
pub fn default_folder() -> Option<PathBuf> {
    folder_from(cfg!(target_os = "macos"), |name| std::env::var_os(name))
}

fn folder_from(macos: bool, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // A relative path would name another folder in each process.
    let path = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = path("ROK_CACHE").or_else(|| {
        if macos {
            return Some(path("HOME")?.join("Library/Caches/rok"));
        }
        Some(path("XDG_CACHE_HOME").or_else(|| Some(path("HOME")?.join(".cache")))?.join("rok"))
    })?;
    Some(cache.join("live"))
}

fn refused(why: &str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, why)
}

/// Whether only its owner can do anything with it: the six lowest bits are the group's and everyone's.
fn is_private(m: &Metadata) -> bool {
    m.mode().trailing_zeros() >= 6
}

/// Whether a file with this owner, in a folder with that one, was made by the folder's own user. Only root can meet
/// another user's: nobody else can open their folder.
fn is_ours(folder: &Metadata, owner: u32) -> bool {
    folder.uid() == owner
}

/// Whether root would leave a folder of its own in another user's, who could then never publish.
fn root_as_guest(parent: u32, made: u32) -> bool {
    made == 0 && parent != 0
}

/// The folder itself, not what a link of its name leads to.
fn private_folder(folder: &Path) -> io::Result<Metadata> {
    let m = fs::symlink_metadata(folder)?;
    if !m.is_dir() || !is_private(&m) {
        return Err(refused("not a folder that only its owner can open"));
    }
    Ok(m)
}

fn create_folder(folder: &Path) -> io::Result<()> {
    if fs::symlink_metadata(folder).is_ok() {
        return Ok(());
    }
    let parent = folder.parent().ok_or_else(|| refused("no folder to make it in"))?;
    create_folder(parent)?;
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(()),
        made => made?,
    }
    if root_as_guest(fs::metadata(parent)?.uid(), fs::symlink_metadata(folder)?.uid()) {
        fs::remove_dir(folder)?;
        return Err(refused("root doesn't make folders in another user's"));
    }
    Ok(())
}

fn file_name(pid: u32, n: u32) -> String {
    format!("{pid}-{n}.live")
}

/// The process id in a name that `file_name` gives.
fn pid_in(name: &str) -> Option<u32> {
    let (pid, n) = name.strip_suffix(".live")?.split_once('-')?;
    let (pid, n) = (pid.parse().ok()?, n.parse().ok()?);
    (file_name(pid, n) == name).then_some(pid)
}

/// The files in the folder with a name that `file_name` gives, and the process ids in them.
fn files(folder: &Path) -> io::Result<Vec<(u32, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Some(pid) = entry.file_name().to_str().and_then(pid_in) {
            found.push((pid, entry.path()));
        }
    }
    found.sort();
    Ok(found)
}

/// Whether `path` is this very file, and not another that took its name.
fn is_at(file: &File, path: &Path) -> bool {
    let id = |m: &Metadata| (m.dev(), m.ino());
    matches!((file.metadata(), fs::symlink_metadata(path)), (Ok(a), Ok(b)) if id(&a) == id(&b))
}

/// One process's file. Dropping it removes the file; if the process dies first, the next one to publish or list does.
#[derive(Debug)]
pub struct Publisher {
    path: PathBuf,
    file: File,
    sequence: u64,
    slot: Vec<u8>,
}

impl Publisher {
    /// Makes this process's file, and the folder if it isn't there, and removes what dead processes left. An error
    /// if others could open the folder: nothing is published there.
    pub fn open(folder: &Path) -> io::Result<Self> {
        create_folder(folder)?;
        let owner = private_folder(folder)?;
        for (_, path) in files(folder)? {
            // One that can't be looked at is a reader's to report.
            let _ = open_live(&owner, &path);
        }
        for n in 0..TRIES {
            let path = folder.join(file_name(std::process::id(), n));
            let file = match OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                file => file?,
            };
            match file.try_lock() {
                // A reader took it for a dead process's before it was locked, and removes it.
                Err(TryLockError::WouldBlock) => continue,
                Ok(()) if !is_at(&file, &path) => continue,
                Ok(()) => {}
                Err(TryLockError::Error(e)) => {
                    let _ = fs::remove_file(&path);
                    return Err(e);
                }
            }
            let publisher = Self { path, file, sequence: 0, slot: Vec::new() };
            if !is_ours(&owner, publisher.file.metadata()?.uid()) {
                return Err(refused("the folder is another user's"));
            }
            publisher.file.write_all_at(&header(), 0)?;
            return Ok(publisher);
        }
        Err(io::Error::new(ErrorKind::AlreadyExists, "every name for this process's file is taken"))
    }

    /// Replaces what readers see, with one write. The snapshot before stays whole until the next call.
    pub fn publish(&mut self, snapshot: &Snapshot) -> io::Result<()> {
        snapshot.encode(std::process::id(), self.sequence, &mut self.slot);
        self.file.write_all_at(&self.slot, slot_at(self.sequence) as u64)?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(())
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        // If the folder was deleted meanwhile, a later file of this process may have the name. One that can't be
        // removed is found again as a dead process's.
        if is_at(&self.file, &self.path) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Why a process can't be read.
#[derive(Debug)]
pub enum ReadError {
    /// No running process with this id publishes here.
    Nobody,
    /// The folder or the file is open to others, another user's, or not a plain file.
    NotPrivate,
    Malformed(Malformed),
    Io(io::Error),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Nobody => write!(f, "no running rok process with this id"),
            ReadError::NotPrivate => write!(f, "not private to this user"),
            ReadError::Malformed(m) => m.fmt(f),
            ReadError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            ErrorKind::PermissionDenied => ReadError::NotPrivate,
            _ => ReadError::Io(e),
        }
    }
}

/// Every rok process of this user that publishes in a folder.
#[derive(Debug, Default)]
pub struct Listing {
    /// By process id.
    pub running: Vec<Snapshot>,
    /// Files of running processes that can't be read, with the process id in their name. To be reported: a list
    /// without them isn't whole.
    pub unreadable: Vec<(u32, ReadError)>,
}

/// Lists the running processes and removes what dead ones left. It reads files and asks no process for anything, so
/// it neither stops nor slows one. A folder that isn't there is one where nobody has published.
pub fn list(folder: &Path) -> Result<Listing, ReadError> {
    let mut listing = Listing::default();
    let owner = match private_folder(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(listing),
        owner => owner?,
    };
    for (pid, path) in files(folder)? {
        match read_file(&owner, pid, &path) {
            Ok(Some(snapshot)) => listing.running.push(snapshot),
            Ok(None) => {}
            Err(e) => listing.unreadable.push((pid, e)),
        }
    }
    Ok(listing)
}

/// Reads one process.
pub fn read(folder: &Path, pid: u32) -> Result<Snapshot, ReadError> {
    let owner = match private_folder(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(ReadError::Nobody),
        owner => owner?,
    };
    let mut why = ReadError::Nobody;
    for (_, path) in files(folder)?.iter().filter(|(p, _)| *p == pid) {
        match read_file(&owner, pid, path) {
            Ok(Some(snapshot)) => return Ok(snapshot),
            Ok(None) => {}
            Err(e) => why = e,
        }
    }
    Err(why)
}

/// Opens the file of a running process. None if the process is gone, and then its file is too.
fn open_live(folder: &Metadata, path: &Path) -> Result<Option<File>, ReadError> {
    let gone = |e: io::Error| if e.kind() == ErrorKind::NotFound { Ok(None) } else { Err(e.into()) };
    // Looked at before it is opened: opening a pipe would wait for a writer, and a link may lead anywhere.
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return gone(e),
    };
    if !m.is_file() || !is_private(&m) || !is_ours(folder, m.uid()) {
        return Err(ReadError::NotPrivate);
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) => return gone(e),
    };
    // Shared, so that only the writer's lock is in the way: another reader's must not pass for a living process.
    match file.try_lock_shared() {
        Err(TryLockError::WouldBlock) => Ok(Some(file)),
        // Without locks nobody can tell a dead process's file, so it is reported and stays.
        Err(TryLockError::Error(e)) => Err(ReadError::Io(e)),
        Ok(()) => {
            // Another reader may remove it first. A new file of this name needs the dead process's id given out again,
            // so none comes between the look and the removal.
            if is_at(&file, path) {
                match fs::remove_file(path) {
                    Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
            Ok(None)
        }
    }
}

fn read_file(folder: &Metadata, pid: u32, path: &Path) -> Result<Option<Snapshot>, ReadError> {
    let mut found = Err(Malformed::Empty);
    for _ in 0..TRIES {
        // Opened anew each time: it may have ended meanwhile.
        let Some(file) = open_live(folder, path)? else { return Ok(None) };
        let mut bytes = Vec::with_capacity(HEADER + 2 * SLOT);
        file.take((HEADER + 2 * SLOT) as u64).read_to_end(&mut bytes)?;
        found = Snapshot::decode(&bytes);
        match &found {
            // Torn: two were written while this read it, or the first isn't there yet.
            Err(Malformed::Damaged | Malformed::Empty) => std::thread::yield_now(),
            _ => break,
        }
    }
    match found {
        Ok(snapshot) if snapshot.pid == pid => Ok(Some(snapshot)),
        Ok(_) => Err(ReadError::Malformed(Malformed::Damaged)),
        Err(e) => Err(ReadError::Malformed(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_follows_the_environment() {
        let folder = |macos, vars: &[(&str, &str)]| {
            folder_from(macos, |name| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into())).map(|p| p.display().to_string())
        };
        let home = ("HOME", "/h");
        assert_eq!(folder(true, &[home, ("XDG_CACHE_HOME", "/x")]).unwrap(), "/h/Library/Caches/rok/live");
        assert_eq!(folder(false, &[home]).unwrap(), "/h/.cache/rok/live");
        assert_eq!(folder(false, &[home, ("XDG_CACHE_HOME", "/x")]).unwrap(), "/x/rok/live");
        assert_eq!(folder(false, &[home, ("XDG_CACHE_HOME", "x")]).unwrap(), "/h/.cache/rok/live", "relative");
        assert_eq!(folder(true, &[home, ("ROK_CACHE", "/r")]).unwrap(), "/r/live");
        assert_eq!(folder(true, &[]), None);
        assert_eq!(folder(false, &[("HOME", "")]), None);
    }

    #[test]
    fn only_the_names_it_gives_are_its_files() {
        assert_eq!(pid_in(&file_name(12, 3)), Some(12));
        for name in ["12.live", "012-3.live", "12-+3.live", "12-3.live.x", "x-3.live", "12-3", "-3.live", ".live"] {
            assert_eq!(pid_in(name), None, "{name}");
        }
    }

    #[test]
    fn another_users_files_are_not_ours() {
        let folder = fs::metadata(env!("CARGO_MANIFEST_DIR")).unwrap();
        assert!(is_ours(&folder, folder.uid()));
        assert!(!is_ours(&folder, folder.uid() + 1));
        assert!(root_as_guest(501, 0));
        assert!(!root_as_guest(0, 0) && !root_as_guest(0, 501) && !root_as_guest(501, 501));
    }
}
