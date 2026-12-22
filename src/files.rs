//! Replacing a file's text without losing the file, its permissions or an edit made meanwhile.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How old a temporary file must be to be what a killed run left: a run has its own for milliseconds.
const LEFTOVER: Duration = Duration::from_hours(1);

/// Replaces the text of the file at `path`, which was read as `read`, with `text`. A symlink stays, and
/// the file it points to is replaced; the file keeps its permissions, not its extended attributes. Returns
/// the directory it is in.
///
/// The text goes to a new file beside it, renamed over it, so a write that fails leaves the file as it
/// was. It isn't flushed to the disk first, which would take 30 times as long (docs/fmt.md), so if the machine itself
/// stops within seconds, the file may be damaged. A read-only file is an error, and so is one that holds neither `read` nor `text`: with `text`,
/// another run was first, and there is nothing left to do.
pub fn replace(path: &Path, read: &str, text: &str) -> io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    let permissions = fs::metadata(&path)?.permissions();
    // A rename needs no leave to write the file, so ask for it. Root may write a read-only file.
    if permissions.readonly() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the file is read-only"));
    }
    OpenOptions::new().write(true).open(&path)?;
    let dir = path.parent().ok_or_else(|| io::Error::other("the file has no directory"))?;
    let (temporary, file) = create_beside(dir)?;
    let renamed = write_and_rename(file, &temporary, &path, permissions, read, text);
    if !matches!(renamed, Ok(true)) {
        let _ = fs::remove_file(&temporary);
    }
    renamed.map(|_| dir.to_path_buf())
}

/// Removes the temporary files that killed runs left in `dir`: regular files with a name `replace` gives,
/// last written over an hour ago. One that can't be removed stays; it harms nothing.
pub fn remove_leftovers(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten().filter(|e| e.file_name().to_str().is_some_and(is_temporary)) {
        // Not through a symlink: `DirEntry::metadata` is about the entry itself.
        let old = entry
            .metadata()
            .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|written| written.elapsed().is_ok_and(|age| age > LEFTOVER)));
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn temporary_name(process: u32, n: u32) -> String {
    format!(".rok-fmt-{process}-{n}.tmp")
}

/// Whether `temporary_name` gives this name.
fn is_temporary(name: &str) -> bool {
    let numbers = name.strip_prefix(".rok-fmt-").and_then(|n| n.strip_suffix(".tmp")).and_then(|n| n.split_once('-'));
    numbers.is_some_and(|(process, n)| match (process.parse(), n.parse()) {
        // Written again, so that `+1` or `01` isn't one.
        (Ok(process), Ok(n)) => n < NAMES && temporary_name(process, n) == name,
        _ => false,
    })
}

/// False if the file at `path` holds `text` already: nothing is renamed.
fn write_and_rename(
    mut file: File,
    temporary: &Path,
    path: &Path,
    permissions: fs::Permissions,
    read: &str,
    text: &str,
) -> io::Result<bool> {
    file.write_all(text.as_bytes())?;
    file.set_permissions(permissions)?;
    drop(file);
    let now = fs::read(path)?;
    if now == text.as_bytes() {
        return Ok(false);
    }
    if now != read.as_bytes() {
        return Err(io::Error::other("the file changed after it was read: left as it is now"));
    }
    fs::rename(temporary, path).map(|()| true)
}

/// How many names one process tries in a directory.
const NAMES: u32 = 100;

/// Creates a file that wasn't there, readable by nobody else: `create_new` neither opens nor follows
/// what already has the name.
fn create_beside(dir: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for n in 0..NAMES {
        let path = dir.join(temporary_name(std::process::id(), n));
        match options.open(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            opened => return opened.map(|f| (path, f)),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name for a temporary file beside it"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_names_this_tool_gives_are_temporary() {
        for name in [temporary_name(1, 0), temporary_name(u32::MAX, 99)] {
            assert!(is_temporary(&name), "{name}");
        }
        for name in [
            ".rok-fmt-1.tmp",
            ".rok-fmt-1-100.tmp",
            ".rok-fmt-01-0.tmp",
            ".rok-fmt-+1-0.tmp",
            ".rok-fmt-1-0-0.tmp",
            ".rok-fmt-a-0.tmp",
            ".rok-fmt-1-0.tmp.rok",
            "x.rok-fmt-1-0.tmp",
            "rok-fmt-1-0.tmp",
            ".rok-fmt-.tmp",
            ".rok-fmt-4294967296-0.tmp",
        ] {
            assert!(!is_temporary(name), "{name}");
        }
    }
}
