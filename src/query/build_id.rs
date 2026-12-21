//! Which compiler made a result: a hash of its own executable, so any change to its code, its
//! dependencies, its features or how it was built is another compiler. The version number is not one:
//! every development build has the same.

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
/// the open one is still what runs.
#[derive(Debug)]
pub(super) struct BuildId {
    exe: Result<File, NoBuildId>,
    hash: OnceLock<Result<ContentHash, NoBuildId>>,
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
        self.hash.get_or_init(|| of_code(self.exe.as_ref().map_err(Clone::clone)?)).clone()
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

fn of_code(mut exe: impl Read) -> Result<ContentHash, NoBuildId> {
    let mut code = Vec::new();
    exe.read_to_end(&mut code).map_err(|e| NoBuildId(e.to_string()))?;
    if code.is_empty() {
        return Err(NoBuildId("it is empty".into()));
    }
    Ok(StableHasher::new("compiler").write_bytes(&code).finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_compiler_is_named_by_its_executables_bytes() {
        let mut code = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let id = BuildId::running().get().unwrap();
        assert_eq!(id, of_code(&code[..]).unwrap());
        assert_eq!(id, BuildId::running().get().unwrap(), "read once");
        let mid = code.len() / 2;
        code[mid] ^= 1;
        assert_ne!(id, of_code(&code[..]).unwrap(), "one bit of code is another compiler");
    }

    #[test]
    fn an_executable_that_cannot_be_read_has_no_identity() {
        assert!(BuildId::unreadable().get().is_err());
        assert!(of_code(&[][..]).is_err());
    }
}
