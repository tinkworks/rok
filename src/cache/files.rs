//! What the cache asks of a file system, so that a test can put another behind it (`model.rs`).

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use super::{VERSION, private, size};

/// Something in a folder.
pub(super) struct Found {
    pub(super) name: String,
    /// Not a folder, nor a symlink to a file.
    pub(super) is_file: bool,
    pub(super) len: u64,
    /// When it was written, or last said to be used.
    pub(super) used: SystemTime,
}

/// A file open for reading. It stays readable when its name is removed or given to another.
pub(super) trait Open: Send + Sync {
    fn len(&self) -> u64;
    /// Fills `out` with the bytes from `at` on; an error if there are fewer.
    fn read_at(&self, out: &mut [u8], at: u64) -> io::Result<()>;
}

pub(super) trait Files: Send + Sync {
    /// Makes the cache's folder if it is gone, and sees that it still is this user's alone.
    fn prepare(&self) -> io::Result<()>;
    /// What is in a folder. What goes away meanwhile, or has a name that isn't UTF-8, is left out.
    fn list(&self, dir: &Path) -> io::Result<Vec<Found>>;
    /// Makes a folder that only this user can enter; fine if it is there.
    fn create_dir(&self, dir: &Path) -> io::Result<()>;
    fn open(&self, path: &Path) -> io::Result<Box<dyn Open>>;
    /// Makes a file that wasn't there. After an error or a crash it may hold a part of the bytes.
    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// In one step, in place of what had the name.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    /// Only an empty one.
    fn remove_dir(&self, dir: &Path) -> io::Result<()>;
    fn touch(&self, path: &Path, now: SystemTime) -> io::Result<()>;
    fn now(&self) -> SystemTime;
}

/// The real one, for the cache in the folder `root`.
pub(super) struct Disk {
    pub(super) root: PathBuf,
    /// Where [`private::prepare`] found it.
    pub(super) all: PathBuf,
}

/// A file that is opened for each read, so that a cache of many packs doesn't use up the open files a process may
/// have. Once its name is gone it can't be read.
pub(super) struct Reopened {
    pub(super) files: Arc<dyn Files>,
    pub(super) path: PathBuf,
    pub(super) len: u64,
}

impl Open for Reopened {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, out: &mut [u8], at: u64) -> io::Result<()> {
        let file = self.files.open(&self.path)?;
        // Another file with the same results may have the name by now.
        if file.len() == self.len { file.read_at(out, at) } else { Err(io::ErrorKind::NotFound.into()) }
    }
}

struct OnDisk {
    file: File,
    len: u64,
}

impl Open for OnDisk {
    fn len(&self) -> u64 {
        self.len
    }

    #[cfg(unix)]
    fn read_at(&self, out: &mut [u8], at: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(&self.file, out, at)
    }

    #[cfg(windows)]
    fn read_at(&self, mut out: &mut [u8], mut at: u64) -> io::Result<()> {
        while !out.is_empty() {
            let n = std::os::windows::fs::FileExt::seek_read(&self.file, out, at)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            out = out.get_mut(n..).unwrap_or_default();
            at = at.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        }
        Ok(())
    }
}

impl Files for Disk {
    fn prepare(&self) -> io::Result<()> {
        let all = private::prepare(&self.root, VERSION).map_err(|e| io::Error::other(e.to_string()))?;
        if all == self.all { Ok(()) } else { Err(io::Error::other("the cache's folder is another one now")) }
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<Found>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            // About the entry itself, not what a symlink leads to.
            let (Ok(name), Ok(meta)) = (entry.file_name().into_string(), entry.metadata()) else { continue };
            let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            found.push(Found { name, is_file: meta.is_file(), len: meta.len(), used });
        }
        Ok(found)
    }

    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        // Not made anew where another user could have put something since.
        self.prepare()?;
        create_private_dir(dir)
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn Open>> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Box::new(OnDisk { file, len }))
    }

    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        // Beyond it the system would end the process (SIGXFSZ), not fail the write.
        if size(bytes) > largest_file() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // Not synced: after a power cut a pack may hold less than was written, which its checks see.
        options.open(path)?.write_all(bytes)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn remove_dir(&self, dir: &Path) -> io::Result<()> {
        fs::remove_dir(dir)
    }

    fn touch(&self, path: &Path, now: SystemTime) -> io::Result<()> {
        OpenOptions::new().write(true).open(path)?.set_modified(now)
    }

    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// The largest file this process may write, by its limit (`ulimit -f`), which is read anew each time: the process may
/// change it.
#[cfg(unix)]
pub(super) fn largest_file() -> u64 {
    rustix::process::getrlimit(rustix::process::Resource::Fsize).current.unwrap_or(u64::MAX)
}

#[cfg(not(unix))]
pub(super) fn largest_file() -> u64 {
    u64::MAX
}

/// Makes a folder and those it is in, each for this user only. Fine if it is there.
pub(super) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}
