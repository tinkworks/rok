//! Which compiler made a result: a hash of its own executable, so any change to its code, its
//! dependencies, its features or how it was built is another compiler. The version number is not one:
//! every development build has the same.
//!
//! On macOS a process knows its executable only by the path it was started by, and another build can be there by
//! now: a version manager moves a symlink, or renames a folder. So the program carries a mark of what it was built
//! from (build.rs), and a file without that mark is another build's.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::sync::{Arc, LazyLock, OnceLock};

use super::hash::{ContentHash, StableHasher};

/// The compiler's executable can't be read, so its results can't be named, and none can be shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoBuildId(String);

impl fmt::Display for NoBuildId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "can't read the compiler's own executable to name its results: {}", self.0)
    }
}

impl std::error::Error for NoBuildId {}

/// The running compiler's identity. The executable is opened when the first [`Db`](super::Db) is made
/// and read when a name is first asked for: a rebuild in between puts another file at the path, and
/// the open one is still what runs. One put there before that is refused, by its mark.
#[derive(Debug)]
pub(super) struct BuildId {
    exe: Result<File, NoBuildId>,
    hash: OnceLock<Result<ContentHash, NoBuildId>>,
}

/// In the running program and in its executable. It is aligned, so that it is at a multiple of its size in the file.
#[repr(align(64))]
struct Mark([u8; 64]);

static MARK: Mark = Mark(*concat!("rok, a compiler built from this:", env!("ROK_BUILD")).as_bytes().as_array().expect("64 bytes"));

/// Whether an executable was built from what the running program was. Two that were hold the same compiler, but for a
/// source that was edited in the middle of a build.
pub(crate) fn is_running(code: &[u8]) -> bool {
    // Read from memory, so that the program has it in one piece.
    let mark = std::hint::black_box(&MARK);
    code.as_chunks::<64>().0.contains(&mark.0)
}

static RUNNING: LazyLock<Arc<BuildId>> = LazyLock::new(|| {
    let exe = std::env::current_exe().and_then(File::open).map_err(|e| NoBuildId(e.to_string()));
    Arc::new(BuildId { exe, hash: OnceLock::new() })
});

impl BuildId {
    pub(super) fn running() -> Arc<BuildId> {
        RUNNING.clone()
    }

    pub(super) fn get(&self) -> Result<ContentHash, NoBuildId> {
        let read = || {
            let mut code = Vec::new();
            self.exe.as_ref().map_err(Clone::clone)?.read_to_end(&mut code).map_err(|e| NoBuildId(e.to_string()))?;
            if is_running(&code) { of_code(&code) } else { Err(NoBuildId("another build is in its place".into())) }
        };
        self.hash.get_or_init(read).clone()
    }

    /// A compiler whose executable is `code`.
    #[cfg(test)]
    pub(super) fn of(code: &[u8]) -> Arc<BuildId> {
        Arc::new(BuildId { exe: Err(NoBuildId("a test".into())), hash: OnceLock::from(of_code(code)) })
    }

    #[cfg(test)]
    pub(super) fn unreadable() -> Arc<BuildId> {
        Arc::new(BuildId { exe: Err(NoBuildId("a test".into())), hash: OnceLock::new() })
    }
}

fn of_code(code: &[u8]) -> Result<ContentHash, NoBuildId> {
    if code.is_empty() {
        return Err(NoBuildId("it is empty".into()));
    }
    Ok(StableHasher::new("compiler").write_bytes(code).finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_compiler_is_named_by_its_executables_bytes() {
        let mut code = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let id = BuildId::running().get().unwrap();
        assert_eq!(id, of_code(&code).unwrap());
        assert_eq!(id, BuildId::running().get().unwrap(), "read once");
        let mid = code.len() / 2;
        code[mid] ^= 1;
        assert_ne!(id, of_code(&code).unwrap(), "one bit of code is another compiler");
    }

    #[test]
    fn another_builds_executable_in_its_place_is_refused() {
        let exe = std::env::current_exe().unwrap();
        let mut code = std::fs::read(&exe).unwrap();
        assert!(is_running(&code));
        let marks: Vec<_> = (0..code.len() / 64).map(|n| n * 64).filter(|&at| code[at..].starts_with(&MARK.0)).collect();
        for at in marks {
            code[at + 40] ^= 1;
        }
        assert!(!is_running(&code));
        let path = exe.with_file_name(format!("another-build-{}", std::process::id()));
        std::fs::write(&path, &code).unwrap();
        let there = BuildId { exe: Ok(File::open(&path).unwrap()), hash: OnceLock::new() };
        std::fs::remove_file(&path).unwrap();
        assert!(there.get().is_err());
    }

    #[test]
    fn an_executable_that_cannot_be_read_has_no_identity() {
        assert!(BuildId::unreadable().get().is_err());
        assert!(of_code(&[]).is_err());
    }
}
