//! rok's own linker (#7): artifacts in, a signed executable out, without the system linker, and one
//! function patched into an existing executable. `macho` is the only writer so far; `aarch64` fills in
//! addresses and knows no file format. See docs/link.md.

mod aarch64;
mod bytes;
mod file;
mod macho;
mod patch;
mod sign;

use std::fmt;
use std::time::Duration;

use crate::artifact::{ArtifactId, Artifacts, SymbolId, Symbols};
use crate::target::Target;

pub use file::{Wrote, write, write_patch};
pub use patch::{Patch, PatchError, Relink};

/// Room for functions that outgrow their place, unless a caller asks for another size.
pub const DEFAULT_SPARE: u32 = 128 << 10;

#[derive(Clone, Copy, Debug)]
pub struct Options<'a> {
    /// The function the program starts in: C's `main`, with its arguments. Returning exits.
    pub entry: SymbolId,
    /// The name in the code signature, such as the program's. No path: it goes into the output.
    pub identifier: &'a str,
    /// Bytes kept free after the code, where a patch puts a function that no longer fits.
    pub spare: u32,
    /// How many threads hash the pages. The output doesn't depend on it.
    pub threads: usize,
}

/// How long each part of a link took.
#[derive(Clone, Copy, Debug, Default)]
pub struct Times {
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
    map: macho::Map,
    /// The defined symbols by name, made by the first patch.
    names: Option<crate::artifact::NameIndex>,
}

impl Image {
    /// Links every artifact, in the order they were pushed. The same input gives the same bytes.
    pub fn link(target: &Target, symbols: &Symbols, artifacts: &Artifacts, options: &Options<'_>) -> Result<(Self, Times), LinkError> {
        let (bytes, mut times) = macho::build(target, symbols, artifacts, options)?;
        let start = std::time::Instant::now();
        let map = macho::Map::read(target, &bytes).map_err(LinkError::Broken)?;
        times.reading = start.elapsed();
        Ok((Self { bytes, map, names: None }, times))
    }

    /// Reads an executable that `link` made, patched or not. The bytes may be anyone's: what is not such a
    /// file is an error. It doesn't hash the pages; `verify` does.
    pub fn parse(target: &Target, bytes: Vec<u8>) -> Result<Self, Malformed> {
        let map = macho::Map::read(target, &bytes)?;
        Ok(Self { bytes, map, names: None })
    }

    /// Checks the signature: every page against its hash, and the UUID against all of them.
    pub fn verify(&self) -> Result<(), Malformed> {
        sign::verify(&self.bytes, &self.map.signature)
    }

    /// Replaces the function or data of `id`'s name, and signs the pages that changed. An error changes
    /// nothing; after `PatchError::Relink`, link everything instead.
    pub fn patch(&mut self, symbols: &Symbols, artifacts: &Artifacts, id: ArtifactId) -> Result<Patch, PatchError> {
        patch::patch(self, symbols, artifacts, id)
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
            Self::NoEntry(name) => write!(f, "the entry `{name}` is not a function"),
            Self::Undefined(name) => write!(f, "`{name}` is not defined"),
            Self::Duplicate(name) => write!(f, "`{name}` is defined twice"),
            Self::Alignment(name) => write!(f, "`{name}` asks for more alignment than a page"),
            Self::Relocation { of, offset, why } => write!(f, "relocation at byte {offset} of `{of}`: {why}"),
            Self::TooLarge => f.write_str("the executable is too large"),
            Self::Broken(why) => write!(f, "the linker wrote a file it can't read: {why}"),
        }
    }
}

impl std::error::Error for LinkError {}
