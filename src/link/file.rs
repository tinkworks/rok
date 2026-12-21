//! Puts an image on disk, always as a new file renamed over the old one: macOS keeps a running program's signature
//! with its file, and kills a program started from that file once its bytes have changed. The new file has its own
//! signature, and the running program keeps the old one. See docs/link.md.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirEntry, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use super::Image;

/// A new file next to the one it will replace, removed if it never does. Its name is `.NAME.PID-N.rok-draft`.
struct Draft {
    path: PathBuf,
    done: bool,
}

const DRAFT: &str = ".rok-draft";
/// Writing one takes milliseconds: one this old was left by a process that was killed.
const LEFT_BEHIND: Duration = Duration::from_secs(60);

impl Draft {
    fn next_to(path: &Path) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the output has no file name"))?;
        let mut start = OsString::from(".");
        start.push(name);
        start.push(".");
        remove_left_behind(path, &start);
        let mut draft = start;
        draft.push(format!("{}-{}{DRAFT}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        Ok(Self { path: path.with_file_name(draft), done: false })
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

/// Removes the drafts of this output, whose names begin with `start`, that killed processes left. Nothing depends
/// on it, so it reports no error: the write that follows meets the same folder.
fn remove_left_behind(path: &Path, start: &OsStr) {
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let now = SystemTime::now();
    let old = |entry: &DirEntry| {
        let modified = entry.metadata().and_then(|m| m.modified());
        modified.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > LEFT_BEHIND))
    };
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let rest = name.as_encoded_bytes().strip_prefix(start.as_encoded_bytes());
        let ours = rest.and_then(|r| r.strip_suffix(DRAFT.as_bytes()));
        // Only digits and a dash between: `.a.b.1-2.rok-draft` is of `a.b`, not of `a`.
        if ours.is_some_and(|r| r.iter().all(|c| c.is_ascii_digit() || *c == b'-')) && old(&entry) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Writes the image, linked or patched, to a new executable file and renames it to `path`. It doesn't wait for the
/// disk: after a power failure the file may be damaged, and has to be built again.
pub fn write(path: &Path, image: &Image) -> io::Result<()> {
    let draft = Draft::next_to(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
    options.open(&draft.path)?.write_all(&image.bytes)?;
    draft.rename(path)
}
