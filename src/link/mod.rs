//! rok's own linker (#7): artifacts in, a signed executable out, without the system linker, and one
//! function patched into an existing executable. `macho` writes arm64 macOS and `elf` x86-64 and arm64
//! Linux; `aarch64` fills in addresses and knows no file format. See docs/link.md.

mod aarch64;
mod bytes;
pub mod elf;
mod entitlements;
mod file;
mod libraries;
mod macho;
mod patch;
mod sign;
mod stores;

use std::fmt;
use std::time::Duration;

use crate::artifact::{ArtifactId, Artifacts, SymbolId};
use crate::target::Target;

pub use entitlements::{BadEntitlement, Entitlement, Entitlements};
pub use file::{write, write_bytes};
pub use libraries::{Import, ImportKind, Libraries, Library, LibraryError};
pub use patch::{Patch, PatchError, Relink};

/// Room for functions that outgrow their place, unless a caller asks for another size.
pub const DEFAULT_SPARE: u32 = 128 << 10;

#[derive(Clone, Copy, Debug)]
pub struct Options<'a> {
    /// The function the program starts in, by any store's id of it. On macOS it is C's `main`: it gets the arguments,
    /// and returning ends the program. In an ELF file it is where Linux jumps, with the arguments on the stack:
    /// it has no caller, so it must not return.
    pub entry: SymbolId,
    /// The name in the code signature, such as the program's. No path: it goes into the output.
    pub identifier: &'a str,
    /// Bytes kept free after the code, where a patch puts a function that no longer fits.
    pub spare: u32,
    /// How many threads hash the pages. The output doesn't depend on it.
    pub threads: usize,
}

/// What a program takes from the system besides libSystem's functions, and what it asks to be allowed.
#[derive(Clone, Debug, Default)]
pub struct System {
    /// What the libraries of its imports have. A symbol of libSystem that isn't listed is taken for a function; one of
    /// another library has to be listed.
    pub libraries: Libraries,
    pub entitlements: Entitlements,
}

/// How long each part of a link took.
#[derive(Clone, Copy, Debug, Default)]
pub struct Times {
    /// Finding which names of several stores are the same.
    pub names: Duration,
    /// Giving every artifact and import its place.
    pub layout: Duration,
    /// Copying code and data, and writing the headers and tables.
    pub contents: Duration,
    pub relocations: Duration,
    pub signing: Duration,
    /// Reading the finished file's tables back, as a patch needs them.
    pub reading: Duration,
}

/// An executable in memory: its bytes, and where the parts are that a patch changes.
#[derive(Clone, Debug)]
pub struct Image {
    bytes: Vec<u8>,
    target: Target,
    map: macho::Map,
    /// The defined symbols by name, made by the first patch.
    names: Option<crate::artifact::NameIndex>,
}

impl Image {
    /// Links the artifacts in `ids`, in that order, out of one store or several, such as one of each back-end thread.
    /// The bytes depend only on those artifacts, their order, their target and the options: not on which store
    /// holds what, on other artifacts and names, or on the order things were made in. So a caller gives the
    /// functions in the order of their definitions' keys, whatever order they were compiled in and whichever files they are in. A constant that comes up again is left out.
    pub fn link(stores: &[&Artifacts], ids: &[ArtifactId], options: &Options<'_>) -> Result<(Self, Times), LinkError> {
        Self::link_with(stores, ids, options, &System::default())
    }

    /// `link`, for a program that imports data or from other libraries, or has entitlements. The bytes depend on
    /// what it uses of `system`'s libraries, not on what else those list.
    pub fn link_with(
        stores: &[&Artifacts],
        ids: &[ArtifactId],
        options: &Options<'_>,
        system: &System,
    ) -> Result<(Self, Times), LinkError> {
        let (bytes, mut times) = macho::build(stores, ids, options, system)?;
        let start = std::time::Instant::now();
        let target = stores.first().ok_or(LinkError::NoArtifact)?.target();
        let image = Self::parse(target, bytes).map_err(LinkError::Broken)?;
        times.reading = start.elapsed();
        Ok((image, times))
    }

    /// Reads an executable that `link` made, patched or not. The bytes may be anyone's: what is not such a
    /// file is an error. It doesn't hash the pages; `verify` does.
    pub fn parse(target: &Target, bytes: Vec<u8>) -> Result<Self, Malformed> {
        let map = macho::Map::read(target, &bytes)?;
        Ok(Self { bytes, target: *target, map, names: None })
    }

    /// Checks the signature: every page against its hash, and the UUID against all of them.
    pub fn verify(&self) -> Result<(), Malformed> {
        sign::verify(&self.bytes, &self.map.signature)
    }

    /// Replaces the functions and data named by the artifacts in `ids`, all of them or none, and signs the pages that
    /// changed. An error changes nothing. After `PatchError::Relink`, link everything instead; an edit that adds
    /// a function always needs that today, and so does another entitlement, library or oldest system for an import that
    /// is in the file: a patch doesn't see those. `write` puts the result on disk.
    pub fn patch(&mut self, stores: &[&Artifacts], ids: &[ArtifactId]) -> Result<Patch, PatchError> {
        patch::patch(self, stores, ids)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Bytes left for functions that outgrow their place.
    pub fn spare(&self) -> u32 {
        self.map.spare_left()
    }
}

/// Why a file is not an executable that rok linked for this target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed(pub(crate) &'static str);

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not an executable rok linked for this target: {}", self.0)
    }
}

impl std::error::Error for Malformed {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// No writer for this target.
    Target(&'static str),
    BadIdentifier,
    /// An id isn't from these stores, or there is no store.
    NoArtifact,
    /// The entry symbol isn't a function in the artifacts.
    NoEntry(String),
    Undefined(String),
    /// Defined twice, or both by an artifact and by the system.
    Duplicate(String),
    Alignment(String),
    /// A relocation of the named artifact, at this offset in it, that can't be filled in.
    Relocation {
        of: String,
        offset: u32,
        why: &'static str,
    },
    /// The table doesn't have this import of this library.
    NotListed(String),
    /// More system libraries than the format can number: 240.
    TooManyLibraries,
    /// More than the format's 32-bit offsets hold.
    TooLarge,
    /// The file just written doesn't read back: a bug in the linker.
    Broken(Malformed),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Target(why) => write!(f, "can't link for this target: {why}"),
            Self::BadIdentifier => f.write_str("the signature's identifier is empty, longer than 255 bytes or holds a NUL"),
            Self::NoArtifact => f.write_str("an artifact is not from these stores"),
            Self::NoEntry(name) => write!(f, "the entry `{name}` is not a function"),
            Self::Undefined(name) => write!(f, "`{name}` is not defined"),
            Self::Duplicate(name) => write!(f, "`{name}` is defined twice"),
            Self::Alignment(name) => write!(f, "`{name}` asks for more alignment than a page"),
            Self::Relocation { of, offset, why } => write!(f, "relocation at byte {offset} of `{of}`: {why}"),
            Self::NotListed(name) => write!(f, "`{name}` is not in the table of libraries"),
            Self::TooManyLibraries => f.write_str("the program uses more than 240 system libraries"),
            Self::TooLarge => f.write_str("the executable is too large"),
            Self::Broken(why) => write!(f, "the linker wrote a file it can't read: {why}"),
        }
    }
}

impl std::error::Error for LinkError {}
