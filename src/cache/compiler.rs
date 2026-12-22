//! Which compiler's results these are. Each has a folder of its own.

use std::fmt;
use std::fs::{File, Metadata};
use std::io::{self, Read as _};
use std::time::{Duration, SystemTime};

use super::size;
use crate::query::{ContentHash, StableHasher, is_running};

/// A build of the compiler. Two that could give different results are never the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compiler(pub(super) ContentHash);

/// The running compiler can't be told from another, so it shares nothing.
#[derive(Debug)]
pub struct UnknownCompiler(String);

impl fmt::Display for UnknownCompiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "can't tell which build of the compiler this is: {}", self.0)
    }
}

impl std::error::Error for UnknownCompiler {}

impl From<io::Error> for UnknownCompiler {
    fn from(e: io::Error) -> Self {
        UnknownCompiler(format!("its executable: {e}"))
    }
}

/// How long before the process started its executable must have been left alone. Starting takes a few milliseconds before
/// `main`, and some file systems give a write a time up to 10 ms in the past.
const SETTLED: Duration = Duration::from_millis(100);

impl Compiler {
    /// The compiler whose own executable is running, by a hash of the file. Only for the `rok` program itself, which
    /// passes the time at the start of `main`.
    ///
    /// The file at the program's path must be a build of the same sources as what runs, which a mark in both says: a
    /// symlink or folder that leads to another version by now is an error. So is a file that was changed since shortly
    /// before the process started, and a compiler run just after it was built shares nothing that once.
    pub fn of_this_program(started: SystemTime) -> Result<Self, UnknownCompiler> {
        identify(&File::open(std::env::current_exe()?)?, started, |mut file| {
            let mut code = Vec::new();
            file.read_to_end(&mut code)?;
            if is_running(&code) { Ok(code) } else { Err(io::Error::other("another build is in its place")) }
        })
    }

    /// For a program that has rok as a library, whose executable says nothing about rok when rok is loaded at run
    /// time. `build` must differ between any two builds of rok it was ever made with: a commit, say, not a version.
    pub fn named(build: &str) -> Self {
        Compiler(StableHasher::new("compiler named by its host").write_str(build).finish())
    }

    pub(super) fn folder(self) -> String {
        let mut name = self.0.to_string();
        name.truncate(32);
        name
    }
}

/// When a file was last changed, by any means: on Unix a time that no program can set.
#[cfg(unix)]
fn changed(meta: &Metadata) -> io::Result<SystemTime> {
    use std::os::unix::fs::MetadataExt as _;
    let since = u64::try_from(meta.ctime()).ok().zip(u32::try_from(meta.ctime_nsec()).ok()).map(|(s, n)| Duration::new(s, n));
    since.and_then(|d| SystemTime::UNIX_EPOCH.checked_add(d)).ok_or_else(|| io::Error::other("its time is before 1970"))
}

#[cfg(not(unix))]
fn changed(meta: &Metadata) -> io::Result<SystemTime> {
    meta.modified()
}

fn identify(file: &File, started: SystemTime, read: impl FnOnce(&File) -> io::Result<Vec<u8>>) -> Result<Compiler, UnknownCompiler> {
    let stamp = || -> io::Result<_> {
        let meta = file.metadata()?;
        Ok((meta.len(), changed(&meta)?))
    };
    let before = stamp()?;
    if before.1.checked_add(SETTLED).is_none_or(|settled| settled > started) {
        return Err(UnknownCompiler("its executable was changed just before it started, or since".into()));
    }
    let code = read(file)?;
    if stamp()? != before || size(&code) != before.0 || code.is_empty() {
        return Err(UnknownCompiler("its executable changed while it was read".into()));
    }
    Ok(Compiler(StableHasher::new("compiler").write_bytes(&code).finish()))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn a_library_names_the_build_itself() {
        assert_eq!(Compiler::named("a"), Compiler::named("a"));
        assert_ne!(Compiler::named("a"), Compiler::named("b"));
        assert_eq!(Compiler::named("a").folder().len(), 32);
    }

    #[test]
    fn the_test_program_has_an_identity_once_it_is_settled() {
        let later = SystemTime::now() + SETTLED * 2;
        let id = Compiler::of_this_program(later).unwrap();
        assert_eq!(id, Compiler::of_this_program(later).unwrap());
        assert!(Compiler::of_this_program(SystemTime::UNIX_EPOCH).is_err(), "written after it started");
    }

    /// An anonymous file can't be had without a path, so these use the one place a unit test may write.
    fn scratch(name: &str) -> (std::path::PathBuf, File) {
        let dir = std::env::current_exe().unwrap().parent().unwrap().join("compiler-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}-{name}", std::process::id()));
        std::fs::write(&path, b"old code").unwrap();
        let file = File::open(&path).unwrap();
        (path, file)
    }

    #[test]
    fn an_executable_overwritten_in_place_is_refused_whenever_it_happened() {
        let (path, file) = scratch("overwritten");
        let read = |mut f: &File| {
            let mut code = Vec::new();
            io::Seek::rewind(&mut f)?;
            f.read_to_end(&mut code).map(|_| code)
        };
        let overwrite = |code: &[u8]| std::fs::OpenOptions::new().write(true).open(&path)?.write_all(code);
        let settled = changed(&file.metadata().unwrap()).unwrap() + SETTLED;
        let id = identify(&file, settled, read).unwrap();
        assert!(identify(&file, settled - Duration::from_millis(1), read).is_err(), "before it was read");
        assert!(identify(&file, settled, |f| overwrite(b"new code, longer").and_then(|()| read(f))).is_err(), "just before");
        std::fs::write(&path, b"old code").unwrap();
        let settled = changed(&file.metadata().unwrap()).unwrap() + SETTLED;
        assert_eq!(identify(&file, settled, read).unwrap(), id, "the code is what counts");
        assert!(
            identify(&file, settled, |f| read(f).and_then(|code| overwrite(b"new code, longer").map(|()| code))).is_err(),
            "just after"
        );
        std::fs::remove_file(path).unwrap();
    }
}
