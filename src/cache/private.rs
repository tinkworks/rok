//! The cache's folder is this user's alone. Whoever can write in it decides what the compiler's output is, and
//! whoever can read it sees what was compiled.
//!
//! On Unix every folder and symlink on the way must belong to this user or root, and no folder may let others put
//! something else in its place. The cache itself is one folder further in, which only this user can enter. Access
//! control lists are not looked at. On Windows nothing is checked: `%LOCALAPPDATA%` is the user's own.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use super::files::create_private_dir;

/// The cache can't be used in this folder.
#[derive(Debug)]
pub enum Refused {
    /// Another user could read or change what is in it.
    NotPrivate {
        path: PathBuf,
        why: &'static str,
    },
    Io {
        path: PathBuf,
        error: io::Error,
    },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NotPrivate { path, why } => write!(f, "the cache isn't used: {} {why}", path.display()),
            Refused::Io { path, error } => write!(f, "the cache isn't used: {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for Refused {}

fn failed(path: &Path) -> impl FnOnce(io::Error) -> Refused {
    move |error| Refused::Io { path: path.into(), error }
}

/// Makes the folder `inner` in `root`, both if need be. The path to `inner`, without symlinks.
#[cfg(unix)]
pub(super) fn prepare(root: &Path, inner: &str) -> Result<PathBuf, Refused> {
    let me = unix::me().map_err(failed(root))?;
    let look = |path: &Path| unix::look(path);
    // First, so that nothing is made where another user's symlink leads.
    let there = unix::walk(root, me, &look)?;
    let dir = there.path.join(inner);
    if there.exists {
        // The usual case: one look.
        match unix::private(&dir, me, &look) {
            Err(Refused::Io { error, .. }) if error.kind() == io::ErrorKind::NotFound => {}
            looked => return looked.map(|()| dir),
        }
    }
    create_private_dir(&dir).map_err(failed(&dir))?;
    // Again: another user may have been faster in a folder open to all, as /tmp is.
    let dir = unix::walk(root, me, &look)?.path.join(inner);
    unix::private(&dir, me, &look).map(|()| dir)
}

#[cfg(not(unix))]
pub(super) fn prepare(root: &Path, inner: &str) -> Result<PathBuf, Refused> {
    let dir = root.join(inner);
    create_private_dir(&dir).map_err(failed(&dir)).map(|()| dir)
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::Component;

    use super::{Path, PathBuf, Refused, failed, io};

    #[derive(Clone, PartialEq, Eq)]
    pub(super) enum Kind {
        Dir,
        Link(PathBuf),
        Other,
    }

    /// What is at a path, not where a symlink leads.
    #[derive(Clone)]
    pub(super) struct Seen {
        pub(super) kind: Kind,
        pub(super) uid: u32,
        pub(super) gid: u32,
        pub(super) mode: u32,
    }

    pub(super) type Look<'a> = &'a dyn Fn(&Path) -> io::Result<Seen>;

    pub(super) fn look(path: &Path) -> io::Result<Seen> {
        let meta = fs::symlink_metadata(path)?;
        let kind = if meta.is_dir() {
            Kind::Dir
        } else if meta.is_symlink() {
            Kind::Link(fs::read_link(path)?)
        } else {
            Kind::Other
        };
        Ok(Seen { kind, uid: meta.uid(), gid: meta.gid(), mode: meta.mode() })
    }

    /// The user this process makes files as, by whose a new pipe is: the standard library doesn't say, and asking
    /// the system takes `unsafe` or a dependency.
    pub(super) fn me() -> io::Result<u32> {
        let (reader, _) = io::pipe()?;
        Ok(File::from(OwnedFd::from(reader)).metadata()?.uid())
    }

    const ROOT: u32 = 0;
    const STICKY: u32 = 0o1000;

    fn not_private<T>(path: &Path, why: &'static str) -> Result<T, Refused> {
        Err(Refused::NotPrivate { path: path.into(), why })
    }

    /// Whether others may write in it. A group with the number of its user is that user's alone, by the custom of
    /// Linux distributions whose users make folders their group may write in.
    fn open_to_others(seen: &Seen) -> bool {
        seen.mode & 0o002 != 0 || (seen.mode & 0o020 != 0 && seen.gid != seen.uid)
    }

    #[derive(Debug)]
    pub(super) struct There {
        /// Without symlinks, as far as it exists.
        pub(super) path: PathBuf,
        pub(super) exists: bool,
    }

    /// Follows a path from the root, one name at a time. The folder it leads to must be this user's.
    pub(super) fn walk(path: &Path, me: u32, look: Look<'_>) -> Result<There, Refused> {
        let mut at = PathBuf::from("/");
        let mut names: Vec<OsString> = Vec::new();
        let push = |names: &mut Vec<OsString>, path: &Path| {
            names.extend(
                path.components().rev().filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir)).map(|c| c.as_os_str().into()),
            );
        };
        push(&mut names, path);
        let mut links = 0u32;
        let mut last = look(&at).map_err(failed(&at))?;
        while let Some(name) = names.pop() {
            if name == ".." {
                // `at` has no symlink in it, and each folder above was looked at on the way here.
                at.pop();
                last = look(&at).map_err(failed(&at))?;
                continue;
            }
            let next = at.join(&name);
            let seen = match look(&next) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    names.push(name);
                    at.extend(names.into_iter().rev());
                    return Ok(There { path: at, exists: false });
                }
                seen => seen.map_err(failed(&next))?,
            };
            if seen.uid != me && seen.uid != ROOT {
                return not_private(&next, "belongs to another user");
            }
            match &seen.kind {
                Kind::Link(to) => {
                    links = links.saturating_add(1);
                    if links > 40 {
                        return not_private(&next, "is a symlink that leads nowhere");
                    }
                    if to.is_absolute() {
                        at = "/".into();
                    }
                    push(&mut names, to);
                    continue;
                }
                Kind::Other => return not_private(&next, "is not a folder"),
                // In a sticky folder others can't move what isn't theirs.
                Kind::Dir if open_to_others(&seen) && seen.mode & STICKY == 0 => {
                    return not_private(&next, "can be written by other users");
                }
                Kind::Dir => {}
            }
            (at, last) = (next, seen);
        }
        if last.uid != me {
            return not_private(&at, "belongs to another user");
        }
        if open_to_others(&last) {
            return not_private(&at, "can be written by other users");
        }
        Ok(There { path: at, exists: true })
    }

    /// Checks the folder that holds everything.
    pub(super) fn private(dir: &Path, me: u32, look: Look<'_>) -> Result<(), Refused> {
        let seen = look(dir).map_err(failed(dir))?;
        if seen.kind != Kind::Dir {
            return not_private(dir, "is not a folder");
        }
        if seen.uid != me {
            return not_private(dir, "belongs to another user");
        }
        if seen.mode & 0o077 != 0 {
            return not_private(dir, "is open to other users: remove it, or make it yours alone (chmod 700)");
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;

    use super::unix::{Kind, Seen, me, private, walk};
    use super::*;

    const ME: u32 = 501;
    const OTHER: u32 = 502;

    /// Walks a tree of `(path, uid, gid, mode, symlink's target)`.
    fn walked(path: &str, tree: &[(&str, u32, u32, u32, &str)]) -> Result<(PathBuf, bool), String> {
        let mut seen: HashMap<&Path, Seen> = HashMap::new();
        for &(path, uid, gid, mode, to) in
            [("/", 0, 0, 0o755, ""), ("/home", 0, 0, 0o755, ""), ("/tmp", 0, 0, 0o1777, "")].iter().chain(tree)
        {
            let kind = if to.is_empty() { Kind::Dir } else { Kind::Link(to.into()) };
            seen.insert(Path::new(path), Seen { kind, uid, gid, mode });
        }
        let look = |p: &Path| seen.get(p).cloned().ok_or_else(|| io::ErrorKind::NotFound.into());
        walk(Path::new(path), ME, &look).map(|t| (t.path, t.exists)).map_err(|e| match e {
            Refused::NotPrivate { path, why } => format!("{} {why}", path.display()),
            Refused::Io { .. } => e.to_string(),
        })
    }

    #[test]
    fn a_folder_of_this_user_is_fine_through_their_own_or_roots_symlinks() {
        let mine = |p| (p, ME, 20, 0o755, "");
        let ok = |p: &str, exists| Ok((PathBuf::from(p), exists));
        assert_eq!(walked("/home/me/rok", &[mine("/home/me"), mine("/home/me/rok")]), ok("/home/me/rok", true));
        assert_eq!(walked("/home/me/a/rok", &[mine("/home/me")]), ok("/home/me/a/rok", false));
        assert_eq!(walked("/tmp/rok", &[mine("/tmp/rok")]), ok("/tmp/rok", true));
        let disk =
            [mine("/home/me"), ("/home/me/c", ME, 20, 0o777, "../../disk/x/../c"), ("/disk", 0, 0, 0o777 & !0o022, ""), mine("/disk/x")];
        assert_eq!(walked("/home/me/c/rok", &disk), ok("/disk/c/rok", false));
        assert_eq!(
            walked("/var/rok", &[("/var", 0, 0, 0o777, "/private/var"), ("/private", 0, 0, 0o755, ""), ("/private/var", 0, 0, 0o755, "")]),
            ok("/private/var/rok", false)
        );
        // A group of the user's own, as Linux distributions make them.
        assert_eq!(walked("/home/me", &[("/home/me", ME, ME, 0o775, "")]), ok("/home/me", true));
    }

    #[test]
    fn a_folder_another_user_could_change_is_refused() {
        let no = |p: &str, tree: &[(&str, u32, u32, u32, &str)]| walked(p, tree).unwrap_err();
        assert_eq!(no("/tmp/rok", &[("/tmp/rok", OTHER, 20, 0o777, "/home/me")]), "/tmp/rok belongs to another user");
        assert_eq!(no("/tmp/rok", &[("/tmp/rok", OTHER, 20, 0o755, "")]), "/tmp/rok belongs to another user");
        assert_eq!(no("/tmp/x/rok", &[("/tmp/x", OTHER, 20, 0o755, "")]), "/tmp/x belongs to another user");
        assert_eq!(no("/tmp/x/rok", &[("/tmp/x", ME, 20, 0o777, "")]), "/tmp/x can be written by other users");
        assert_eq!(no("/tmp/x/rok", &[("/tmp/x", ME, 20, 0o775, "")]), "/tmp/x can be written by other users");
        assert_eq!(no("/tmp/x", &[("/tmp/x", ME, 20, 0o1777, "")]), "/tmp/x can be written by other users");
        assert_eq!(no("/tmp", &[]), "/tmp belongs to another user");
        assert_eq!(no("/tmp/l", &[("/tmp/l", ME, 20, 0o777, "l")]), "/tmp/l is a symlink that leads nowhere");
    }

    #[test]
    fn the_folder_inside_must_be_closed_to_all_others() {
        let with = |uid, mode, kind: Kind| {
            let look = |_: &Path| Ok(Seen { kind: kind.clone(), uid, gid: 20, mode });
            private(Path::new("/c/v1"), ME, &look).is_ok()
        };
        assert!(with(ME, 0o40700, Kind::Dir));
        assert!(!with(ME, 0o40750, Kind::Dir) && !with(ME, 0o40701, Kind::Dir));
        assert!(!with(OTHER, 0o40700, Kind::Dir) && !with(0, 0o40700, Kind::Dir));
        assert!(!with(ME, 0o700, Kind::Link("/x".into())) && !with(ME, 0o700, Kind::Other));
    }

    #[test]
    fn a_pipe_is_this_users() {
        use std::os::unix::fs::MetadataExt as _;
        // Cargo made the test program, or the file it was linked from, as the same user.
        let exe = std::fs::metadata(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(me().unwrap(), exe.uid());
    }
}
