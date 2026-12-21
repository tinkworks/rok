//! Puts an image on disk. A change is always a new file, renamed over the old one: macOS keeps a running
//! program's signature with its file, and kills a program started from that file once its bytes have changed.
//! The new file has its own signature, and the running program keeps the old one. See docs/link.md.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::{Image, Patch};

/// How `write_patch` made the new file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrote {
    /// A copy of the old file with only the changes written.
    Changes,
    /// All of it: the file at the path wasn't the one that was patched, or can't be copied.
    Everything,
}

/// A new file next to the one it will replace, removed if it never does.
struct Draft {
    path: PathBuf,
    done: bool,
}

impl Draft {
    fn next_to(path: &Path) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the output has no file name"))?;
        let mut draft = OsString::from(".");
        draft.push(name);
        draft.push(format!(".{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let path = path.with_file_name(draft);
        // Left by a process that had this one's number and was killed.
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(Self { path, done: false }),
        }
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

/// Writes the whole image to a new executable file and renames it to `path`. It doesn't wait for the disk:
/// after a power failure the file may be damaged, and has to be built again.
pub fn write(path: &Path, image: &Image) -> io::Result<()> {
    let draft = Draft::next_to(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
    options.open(&draft.path)?.write_all(&image.bytes)?;
    draft.rename(path)
}

/// Writes an image that was just patched to `path`, which holds it as it was before: copies that file, writes
/// the changes into the copy and renames it to `path`. If the file is another one, writes everything.
pub fn write_patch(path: &Path, image: &Image, change: &Patch) -> io::Result<Wrote> {
    let draft = Draft::next_to(path)?;
    if let Ok(true) = copy(path, &draft.path, image, change) {
        draft.rename(path)?;
        return Ok(Wrote::Changes);
    }
    drop(draft);
    write(path, image)?;
    Ok(Wrote::Everything)
}

/// Makes `to` the image from the file `from`, or says that `from` isn't what the patch applies to.
fn copy(from: &Path, to: &Path, image: &Image, change: &Patch) -> io::Result<bool> {
    // On APFS this clones the file: no data is copied.
    fs::copy(from, to)?;
    // The copy is checked, not the original, which another build may replace meanwhile.
    let mut file = OpenOptions::new().read(true).write(true).open(to)?;
    let mut uuid = [0; 16];
    file.seek(SeekFrom::Start(u64::from(image.map.signature.uuid)))?;
    file.read_exact(&mut uuid)?;
    if uuid != change.before || file.metadata()?.len() != image.bytes.len() as u64 {
        return Ok(false);
    }
    for r in &change.ranges {
        let Some(new) = image.bytes.get(r.start as usize..r.end as usize) else { return Ok(false) };
        file.seek(SeekFrom::Start(u64::from(r.start)))?;
        file.write_all(new)?;
    }
    Ok(true)
}
