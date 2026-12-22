//! Puts an image on disk, always as a new file renamed over the old one: macOS keeps a running program's signature
//! with its file, and kills a program started from that file once its bytes have changed. The new file has its own
//! signature, and the running program keeps the old one. See docs/link.md.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use super::Image;

/// A new file next to the one it will replace, removed if it never does.
///
/// Its name is `.NAME.N.rok-draft`, for the first `N` that nobody uses, so what killed writers left is found by trying a few
/// names, however full the folder is. A writer holds a lock on its draft, which ends with the process: a draft
/// that can be locked was left behind. It is removed only under that lock, so no writer loses a live one.
struct Draft {
    path: PathBuf,
    /// Open, for the lock, until the draft has its last name.
    file: File,
    done: bool,
}

/// How many drafts to look at for ones left behind. More writers than this at once is unusual.
const SWEPT: u32 = 8;
/// How many names to try. Someone took all of them on purpose.
const NAMES: u32 = 1000;

impl Draft {
    fn next_to(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "the output has no file name"))?;
        let draft = |n: u32| {
            let mut draft = OsString::from(".");
            draft.push(name);
            draft.push(format!(".{n}.rok-draft"));
            path.with_file_name(draft)
        };
        (0..SWEPT).for_each(|n| remove_if_left(&draft(n)));
        for path in (0..NAMES).map(draft) {
            let mut options = OpenOptions::new();
            // Never a file that is there, nor what a link of that name leads to.
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
            let file = match options.open(&path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                file => file?,
            };
            // Another writer may have taken it for one left behind, before it was locked. A file system without locks
            // has no such writers.
            if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) || !is_at(&file, &path) {
                continue;
            }
            return Ok(Self { path, file, done: false });
        }
        Err(io::Error::new(ErrorKind::AlreadyExists, "every name for a draft of the output is taken"))
    }

    fn rename(mut self, to: &Path) -> io::Result<()> {
        fs::rename(&self.path, to)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if !self.done {
            // Nothing more can be done about a draft that can't be removed.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes a draft that a killed writer left. Nothing depends on it, so it reports no error: a draft that stays is
/// a name that is taken.
fn remove_if_left(path: &Path) {
    // A link isn't a draft, and is never followed on purpose. Opened to read, whatever is there stays as it is.
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && let Ok(file) = File::open(path)
        && file.try_lock().is_ok()
        && is_at(&file, path)
    {
        let _ = fs::remove_file(path);
    }
}

/// Whether `path` is this very file, and not another that took its name.
#[cfg(unix)]
fn is_at(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |m: &fs::Metadata| (m.dev(), m.ino());
    matches!((file.metadata(), fs::symlink_metadata(path)), (Ok(a), Ok(b)) if id(&a) == id(&b))
}

/// Without a way to tell files apart, no draft is removed, and none is lost.
#[cfg(not(unix))]
fn is_at(_: &File, path: &Path) -> bool {
    path.exists()
}

/// Writes the image, linked or patched, to a new executable file and renames it to `path`. It doesn't wait for the
/// disk: after a power failure the file may be damaged, and has to be built again.
pub fn write(path: &Path, image: &Image) -> io::Result<()> {
    write_bytes(path, &image.bytes)
}

/// `write` for any executable's bytes, such as an ELF file's, which isn't an `Image`.
pub fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut draft = Draft::next_to(path)?;
    draft.file.write_all(bytes)?;
    draft.rename(path)
}
