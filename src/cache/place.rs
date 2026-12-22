//! Where the cache is (docs/design.md: the owner's choice).

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// No folder for the cache can be named.
#[derive(Debug, PartialEq, Eq)]
pub enum NoPlace {
    /// `ROK_CACHE` is relative: it would be another folder in every worktree.
    Relative(PathBuf),
    /// Neither it nor what the system's own folder is found with is set.
    Unset,
}

impl fmt::Display for NoPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoPlace::Relative(path) => write!(f, "ROK_CACHE must be an absolute path, and is {}", path.display()),
            NoPlace::Unset => write!(f, "no folder for the cache: set ROK_CACHE"),
        }
    }
}

impl std::error::Error for NoPlace {}

/// `ROK_CACHE`, or the system's folder for caches: `~/Library/Caches/rok`, `%LOCALAPPDATA%\rok`, and
/// `$XDG_CACHE_HOME/rok` or `~/.cache/rok` elsewhere. `var` gives a variable of the environment.
pub fn place(var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, NoPlace> {
    place_on(std::env::consts::OS, var)
}

fn place_on(os: &str, var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, NoPlace> {
    let set = |name| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(path) = set("ROK_CACHE") {
        return if path.is_absolute() { Ok(path) } else { Err(NoPlace::Relative(path)) };
    }
    let absolute = |name| set(name).filter(|p| p.is_absolute());
    let folder = match os {
        "macos" => absolute("HOME").map(|home| home.join("Library/Caches")),
        "windows" => absolute("LOCALAPPDATA"),
        // A relative one is to be ignored, says the XDG specification.
        _ => absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache"))),
    };
    folder.map(|f| f.join("rok")).ok_or(NoPlace::Unset)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn each_system_has_its_place_and_rok_cache_moves_it() {
        let at = |os, vars: &[(&str, &str)]| place_on(os, |name| vars.iter().find(|v| v.0 == name).map(|v| v.1.into()));
        let home = ("HOME", "/h");
        assert_eq!(at("macos", &[home, ("XDG_CACHE_HOME", "/x")]), Ok("/h/Library/Caches/rok".into()));
        assert_eq!(at("linux", &[home]), Ok("/h/.cache/rok".into()));
        assert_eq!(at("linux", &[home, ("XDG_CACHE_HOME", "/x")]), Ok("/x/rok".into()));
        assert_eq!(at("linux", &[home, ("XDG_CACHE_HOME", "x")]), Ok("/h/.cache/rok".into()));
        assert_eq!(at("windows", &[home, ("LOCALAPPDATA", "/l")]), Ok("/l/rok".into()));
        for os in ["macos", "linux", "windows"] {
            assert_eq!(at(os, &[home, ("ROK_CACHE", "/r")]), Ok("/r".into()));
            assert_eq!(at(os, &[home, ("ROK_CACHE", "r")]), Err(NoPlace::Relative("r".into())));
            assert_eq!(at(os, &[("ROK_CACHE", ""), ("HOME", "")]), Err(NoPlace::Unset));
        }
    }
}
