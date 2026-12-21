//! Replacing a file's text without losing the file, its permissions or an edit made meanwhile.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// Replaces the text of the file at `path`, which was read as `read`, with `text`. A symlink stays, and
/// the file it points to is replaced; the file keeps its permissions.
///
/// The text goes to a new file beside it, renamed over it, so a write that fails leaves the file as it
/// was. A read-only file is an error, and so is one that no longer holds `read`.
pub fn replace(path: &Path, read: &str, text: &str) -> io::Result<()> {
    let path = fs::canonicalize(path)?;
    let permissions = fs::metadata(&path)?.permissions();
    // A rename needs no leave to write the file, so ask for it. Root may write a read-only file.
    if permissions.readonly() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the file is read-only"));
    }
    OpenOptions::new().write(true).open(&path)?;
    let dir = path.parent().ok_or_else(|| io::Error::other("the file has no directory"))?;
    let (temporary, file) = create_beside(dir)?;
    write_and_rename(file, &temporary, &path, permissions, read, text).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

fn write_and_rename(mut file: File, temporary: &Path, path: &Path, permissions: fs::Permissions, read: &str, text: &str) -> io::Result<()> {
    file.write_all(text.as_bytes())?;
    file.set_permissions(permissions)?;
    drop(file);
    if fs::read(path)? != read.as_bytes() {
        return Err(io::Error::other("the file changed while it was being formatted: left as it is now"));
    }
    fs::rename(temporary, path)
}

/// Creates a file that wasn't there, readable by nobody else: `create_new` neither opens nor follows
/// what already has the name.
fn create_beside(dir: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for n in 0..100 {
        let path = dir.join(format!(".rok-fmt-{}-{n}.tmp", std::process::id()));
        match options.open(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            opened => return opened.map(|f| (path, f)),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name for a temporary file beside it"))
}
