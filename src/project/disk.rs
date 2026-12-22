//! What a project needs from the file system, so that tests can have one that lists in any order, minds letter case or not, and
//! fails where they want.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read as _};
use std::path::Path;

use super::code::Code;
use super::{PROJECT_FILE, Problem};

/// What a name stands for, itself and not what a symlink leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Folder,
    Link,
    /// A pipe, a socket, a device.
    Other,
}

pub(super) struct Entry {
    pub(super) name: OsString,
    pub(super) kind: Kind,
}

pub(super) trait Disk: Sync {
    /// The entries of a folder, in any order.
    fn entries(&self, folder: &Path) -> io::Result<Vec<io::Result<Entry>>>;

    /// `None` if there is nothing.
    fn kind(&self, path: &Path) -> io::Result<Option<Kind>>;

    /// The last part of a path as the disk has it: `Src` for `src` where letter case doesn't matter.
    fn name(&self, path: &Path) -> io::Result<OsString>;

    /// At most `limit` bytes of a file.
    fn read(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>>;
}

pub(super) struct Real;

impl From<fs::FileType> for Kind {
    fn from(kind: fs::FileType) -> Kind {
        if kind.is_file() {
            Kind::File
        } else if kind.is_dir() {
            Kind::Folder
        } else if kind.is_symlink() {
            Kind::Link
        } else {
            Kind::Other
        }
    }
}

impl Disk for Real {
    fn entries(&self, folder: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        // `DirEntry::file_type` is about the entry itself, and mostly asks the system nothing.
        let entry = |e: fs::DirEntry| Ok(Entry { kind: e.file_type()?.into(), name: e.file_name() });
        Ok(fs::read_dir(folder)?.map(|e| e.and_then(entry)).collect())
    }

    fn kind(&self, path: &Path) -> io::Result<Option<Kind>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(Some(meta.file_type().into())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn name(&self, path: &Path) -> io::Result<OsString> {
        Ok(path.canonicalize()?.file_name().unwrap_or_default().to_os_string())
    }

    fn read(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// All of the `rok.toml` at `path`, if it is a file of that very name and has at most `largest` bytes. Nothing else is opened:
/// opening a pipe would wait for ever.
pub(super) fn whole_file(disk: &impl Disk, path: &Path, largest: u64) -> Result<Vec<u8>, Problem> {
    let failed = |e: io::Error| Problem::unread(path, e.to_string());
    let wrong = |what: &str| Err(Problem::unread(path, format!("`{PROJECT_FILE}` has to be a file, and this is {what}")));
    match disk.kind(path).map_err(failed)? {
        Some(Kind::File) => {}
        Some(Kind::Folder) => return wrong("a folder"),
        Some(Kind::Link) => return wrong("a symbolic link"),
        Some(Kind::Other) => return wrong("something else"),
        None => return Err(Problem::unread(path, format!("there is no `{PROJECT_FILE}`"))),
    }
    let name = disk.name(path).map_err(failed)?;
    if name != PROJECT_FILE {
        return Err(misnamed(path.with_file_name(&name).as_path(), PROJECT_FILE));
    }
    let bytes = disk.read(path, largest.saturating_add(1)).map_err(failed)?;
    if u64::try_from(bytes.len()).is_ok_and(|len| len <= largest) {
        Ok(bytes)
    } else {
        Err(Problem::unread(path, format!("larger than {} KiB, the most that rok reads of a `{PROJECT_FILE}`", largest >> 10)))
    }
}

/// A file or folder whose name differs from the right one in letter case: only some disks find it under that.
pub(super) fn misnamed(path: &Path, right: &str) -> Problem {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Problem::new(Code::LetterCase, path, format!("`{name}` has to be named `{right}`: many disks take the two for different names"))
}
