//! Where `rok build` puts the program.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// The build folder, in the folder rok runs in. It holds finished programs only: never the cache, nor
/// anything of `rok run`. The one place that says its name: it may change once there is a project file.
pub const BUILD_FOLDER: &str = "build";

const IGNORE: &str = ".gitignore";

/// The program to write for the rok files at `paths`, when rok runs in `folder`: `output` if it is given, else
/// one named after the first path, in the build folder, which is created if it isn't there. Paths are
/// relative to `folder`.
///
/// A build folder that is a symlink is an error, wherever it leads, so that no program lands outside
/// `folder` unasked. Only a build folder made here gets a `.gitignore`: one that was there may hold someone's own
/// files, which git would then silently ignore.
pub fn program(folder: &Path, paths: &[PathBuf], output: Option<&Path>) -> io::Result<PathBuf> {
    let planned = planned(folder, paths, output)?;
    if output.is_some() {
        return Ok(planned);
    }
    let build = folder.join(BUILD_FOLDER);
    let wrong = |what: &str| io::Error::other(format!("{}: {what}: name the program with --output", build.display()));
    match fs::create_dir(&build) {
        Ok(()) => {
            OpenOptions::new().write(true).create_new(true).open(build.join(IGNORE))?.write_all(b"*\n")?;
            return Ok(planned);
        }
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(io::Error::new(e.kind(), format!("{}: {e}", build.display()))),
        Err(_) => {}
    }
    // About the name itself, not what a symlink points to.
    let there = fs::symlink_metadata(&build)?;
    if there.is_symlink() {
        return Err(wrong("the build folder is a symlink"));
    }
    if !there.is_dir() {
        return Err(wrong("the build folder is a file"));
    }
    Ok(planned)
}

/// The same, but nothing is made or looked for yet. The error is of the kind `InvalidInput` if the command line names no
/// program.
pub(super) fn planned(folder: &Path, paths: &[PathBuf], output: Option<&Path>) -> io::Result<PathBuf> {
    match output {
        Some(output) if output.file_name().is_none() => {
            Err(io::Error::new(io::ErrorKind::InvalidInput, format!("--output {}: that names no file", output.display())))
        }
        Some(output) => Ok(folder.join(output)),
        None => Ok(folder.join(BUILD_FOLDER).join(name(folder, paths)?)),
    }
}

/// The first path's name: a file's without its extension, a directory's whole.
pub(super) fn name(folder: &Path, paths: &[PathBuf]) -> io::Result<PathBuf> {
    let unnamed = || io::Error::new(io::ErrorKind::InvalidInput, "no name for the program: give one with --output");
    let first = folder.join(paths.first().ok_or_else(unnamed)?);
    // `.` and `..` have no name of their own.
    let first = if first.file_name().is_none() || first.ends_with(".") { first.canonicalize()? } else { first };
    let name = if first.is_dir() { first.file_name() } else { first.file_stem() };
    // On a disk that ignores case, `.GitIgnore` is the same file. `..rok` without its extension is a folder's name.
    let name = name.filter(|name| ![IGNORE, ".", ".."].iter().any(|no| name.eq_ignore_ascii_case(OsStr::new(no)))).ok_or_else(unnamed)?;
    Ok(name.into())
}
