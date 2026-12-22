//! The table that says which system library or framework a symbol comes from, and what a link takes from it.
//! See docs/link.md.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::HashMap;
use std::fmt;

use super::LinkError;
use crate::target::Version;

/// Every program loads it first, and a function that the table doesn't have comes from it.
const LIB_SYSTEM: &str = "/usr/lib/libSystem.B.dylib";
/// The loader reads a library's number from one byte, and gives those above another meaning.
const MOST: usize = 240;

const ONE: Version = Version { major: 1, minor: 0, patch: 0 };

/// A library as an executable names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Library<'a> {
    /// Its install name: `/System/Library/Frameworks/Metal.framework/Versions/A/Metal`. The file needn't exist
    /// where the program is linked, and on macOS it doesn't: the system keeps its libraries in one cache.
    pub path: &'a str,
    /// The oldest version of the library that will do, and the one the program was made for: both from the SDK.
    pub compatibility: Version,
    pub current: Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Function,
    /// A variable. Code reaches it only through its pointer (`RelocKind::PointerPage`).
    Data,
}

/// A symbol that a library has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Import<'a> {
    /// As the library lists it: C's `write` is `_write`.
    pub name: &'a str,
    pub kind: ImportKind,
    /// The first version of the system that has it. If that is later than the target's oldest, the program starts
    /// without the symbol too, and its pointer is 0 then.
    pub since: Version,
}

#[derive(Clone, Debug)]
struct Known {
    path: String,
    compatibility: Version,
    current: Version,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    library: usize,
    kind: ImportKind,
    since: Version,
}

/// Which library each symbol comes from. It may list far more than a program uses: a link looks up only the
/// imports in use, and only they and their libraries reach the file.
#[derive(Clone, Debug)]
pub struct Libraries {
    /// libSystem first.
    known: Vec<Known>,
    symbols: HashMap<Vec<u8>, Row>,
}

impl Default for Libraries {
    /// libSystem's functions, and nothing else.
    fn default() -> Self {
        Self { known: vec![Known { path: LIB_SYSTEM.to_string(), compatibility: ONE, current: ONE }], symbols: HashMap::new() }
    }
}

impl Libraries {
    /// Adds symbols of a library, all of them or none. More of the same library may follow. libSystem can be
    /// listed, for its data and for symbols that came later. Its versions are always written as 1.0.0.
    pub fn add(&mut self, library: &Library<'_>, imports: &[Import<'_>]) -> Result<(), LibraryError> {
        let Library { path, compatibility, current } = *library;
        if !path.starts_with('/') || path.contains('\0') || path.len() > 1023 {
            return Err(LibraryError::BadPath(path.to_string()));
        }
        let known = self.known.iter().position(|known| known.path == path);
        let versions = known.and_then(|i| self.known.get(i)).map(|known| (known.compatibility, known.current));
        if path != LIB_SYSTEM && versions.is_some_and(|versions| versions != (compatibility, current)) {
            return Err(LibraryError::OtherVersion(path.to_string()));
        }
        let mut new = HashMap::with_capacity(imports.len());
        for import in imports {
            let name = import.name.as_bytes();
            if name.is_empty() || name.contains(&0) {
                return Err(LibraryError::BadName);
            }
            let row = Row { library: known.unwrap_or(self.known.len()), kind: import.kind, since: import.since };
            if self.symbols.contains_key(name) || new.insert(name.to_vec(), row).is_some() {
                return Err(LibraryError::Twice(import.name.to_string()));
            }
        }
        if known.is_none() {
            self.known.push(Known { path: path.to_string(), compatibility, current });
        }
        self.symbols.extend(new);
        Ok(())
    }
}

/// Why the table refuses a library or a symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryError {
    /// The path isn't absolute, holds a NUL or is too long.
    BadPath(String),
    /// The library is listed with other versions.
    OtherVersion(String),
    BadName,
    /// The symbol is listed already, from this library or another.
    Twice(String),
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadPath(path) => write!(f, "`{path}` is not a library's absolute path"),
            Self::OtherVersion(path) => write!(f, "`{path}` is listed with two versions"),
            Self::BadName => f.write_str("an import's name is empty or holds a NUL"),
            Self::Twice(name) => write!(f, "`{name}` is imported twice"),
        }
    }
}

impl std::error::Error for LibraryError {}

/// A library that a program loads.
pub(super) struct Loaded<'a> {
    pub(super) path: &'a str,
    pub(super) compatibility: Version,
    pub(super) current: Version,
    /// Every symbol of it may be missing, so the library may too.
    pub(super) weak: bool,
}

/// A symbol that a program uses.
pub(super) struct Used<'a> {
    /// As `Stores` numbers it.
    pub(super) symbol: u32,
    pub(super) name: &'a [u8],
    /// Its library's number in the file, from 1.
    pub(super) library: u8,
    pub(super) weak: bool,
}

/// What a program takes from the table.
#[derive(Default)]
pub(super) struct Uses<'a> {
    /// libSystem, then the others in the order of their paths: the table's order changes nothing.
    pub(super) libraries: Vec<Loaded<'a>>,
    /// The functions, which have stubs, then the data; each in the order given.
    pub(super) imports: Vec<Used<'a>>,
    pub(super) functions: usize,
    /// Each symbol and its place in `imports`, in order of the symbol.
    by_symbol: Vec<(u32, u32)>,
}

impl<'a> Uses<'a> {
    /// Looks up the symbols a program for `min_os` and later uses.
    pub(super) fn new(table: &'a Libraries, symbols: Vec<(u32, &'a [u8])>, min_os: Version) -> Result<Self, LinkError> {
        // For each library of the table: a strong symbol of it is used, or only weak ones, or none.
        let mut strong: Vec<Option<bool>> = vec![None; table.known.len()];
        if let Some(system) = strong.first_mut() {
            *system = Some(true);
        }
        let default = Row { library: 0, kind: ImportKind::Function, since: min_os };
        let rows: Vec<_> =
            symbols.into_iter().map(|(symbol, name)| (symbol, name, table.symbols.get(name).copied().unwrap_or(default))).collect();
        for (_, _, row) in &rows {
            if let Some(strong) = strong.get_mut(row.library) {
                *strong = Some(strong.unwrap_or(false) || row.since <= min_os);
            }
        }
        let mut loaded: Vec<_> = table.known.iter().zip(strong).enumerate().filter_map(|(i, (k, s))| Some((i, k, s?))).collect();
        loaded.sort_unstable_by_key(|(i, known, _)| (*i != 0, known.path.as_str()));
        if loaded.len() > MOST {
            return Err(LinkError::TooManyLibraries);
        }
        let mut numbers = vec![0u8; table.known.len()];
        for (number, (i, ..)) in (1u8..).zip(&loaded) {
            if let Some(to) = numbers.get_mut(*i) {
                *to = number;
            }
        }

        let used = |kind| {
            let numbers = &numbers;
            rows.iter().filter(move |(_, _, row)| row.kind == kind).map(move |(symbol, name, row)| Used {
                symbol: *symbol,
                name,
                library: numbers.get(row.library).copied().unwrap_or(0),
                weak: row.since > min_os,
            })
        };
        let mut imports: Vec<_> = used(ImportKind::Function).collect();
        let functions = imports.len();
        imports.extend(used(ImportKind::Data));
        let mut by_symbol: Vec<_> = imports.iter().map(|import| import.symbol).zip(0u32..).collect();
        by_symbol.sort_unstable();
        let library = |(_, known, strong): (usize, &'a Known, bool)| Loaded {
            path: &known.path,
            compatibility: known.compatibility,
            current: known.current,
            weak: !strong,
        };
        Ok(Self { libraries: loaded.into_iter().map(library).collect(), imports, functions, by_symbol })
    }

    /// The place of a symbol in `imports`.
    pub(super) fn find(&self, symbol: u32) -> Option<u32> {
        let i = self.by_symbol.binary_search_by_key(&symbol, |(symbol, _)| *symbol).ok()?;
        self.by_symbol.get(i).map(|(_, place)| *place)
    }
}
