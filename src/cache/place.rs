//! Where the cache is (docs/design.md: the owner's choice).

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use super::DEFAULT_CAP;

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

/// `ROK_CACHE_SIZE` says no size, and is ignored: worth a warning.
#[derive(Debug, PartialEq, Eq)]
pub struct BadSize(OsString);

impl fmt::Display for BadSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ROK_CACHE_SIZE is ignored: `{}` is no size, such as 2GiB, 500MiB, or 0 for no cache", self.0.display())
    }
}

impl std::error::Error for BadSize {}

/// The most bytes the cache may have, `ROK_CACHE_SIZE` or [`DEFAULT_CAP`]; `None` if it is 0, for no cache at all. If it
/// can't be read it is the default, and the second value says why.
pub fn cap(var: impl Fn(&str) -> Option<OsString>) -> (Option<u64>, Option<BadSize>) {
    let Some(said) = var("ROK_CACHE_SIZE").filter(|v| !v.is_empty()) else { return (Some(DEFAULT_CAP), None) };
    match said.to_str().and_then(bytes) {
        Some(n) => (Some(n).filter(|&n| n > 0), None),
        None => (Some(DEFAULT_CAP), Some(BadSize(said))),
    }
}

/// A whole number of bytes, or of a unit: `MB` is 1,000,000, `MiB` and `M` are 1,048,576, in any case.
fn bytes(said: &str) -> Option<u64> {
    let said = said.trim().to_ascii_lowercase();
    let (number, unit) = said.split_at(said.find(|c: char| !c.is_ascii_digit()).unwrap_or(said.len()));
    let unit = unit.trim_start();
    let (letters, base) = match (unit.strip_suffix("ib"), unit.strip_suffix('b')) {
        (Some(letters), _) => (letters, 1024u64),
        (None, Some(letters)) => (letters, 1000),
        (None, None) => (unit, 1024),
    };
    let power = match letters {
        "" if unit != "ib" => 0,
        "k" => 1,
        "m" => 2,
        "g" => 3,
        "t" => 4,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(base.pow(power))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn rok_cache_size_is_a_size_or_ignored_with_a_warning() {
        let of = |said: &str| cap(|name| (name == "ROK_CACHE_SIZE").then(|| said.into()));
        assert_eq!(cap(|_| None), (Some(DEFAULT_CAP), None));
        assert_eq!(of(""), (Some(DEFAULT_CAP), None));
        for (said, n) in [("1", 1), ("70b", 70), ("2GiB", 2 << 30), ("2g", 2 << 30), ("500 MB", 500_000_000), (" 3 kib ", 3072)] {
            assert_eq!(of(said), (Some(n), None), "{said}");
        }
        for off in ["0", "0GiB"] {
            assert_eq!(of(off), (None, None), "{off}");
        }
        for bad in ["-1", "1.5GiB", "big", "GiB", "5 GiBs", "5ib", "5kbb", "5é", "é", "5x", "99999999999T", "99999999999999999999"] {
            let (cap, why) = of(bad);
            assert_eq!(cap, Some(DEFAULT_CAP), "{bad}");
            assert!(why.unwrap().to_string().contains(bad), "{bad}");
        }
    }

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
