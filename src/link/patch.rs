//! Replaces one function in an image. It stays at its home if it fits there. If not, it goes to the room for
//! growth and its home becomes a branch to it. Every reference keeps using the home, so no caller changes.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::fmt;
use std::ops::Range;

use super::bytes::{array, round_up, slice_mut};
use super::macho::{Entry, PLACE, explain};
use super::{Image, LinkError, Malformed, aarch64, sign};
use crate::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, SymbolId, Symbols, hash_name};

/// What a patch did to an image.
#[derive(Clone, Debug)]
pub struct Patch {
    /// The bytes that changed, the signature's included.
    pub(super) ranges: Vec<Range<u32>>,
    /// The UUID before it: which file it applies to.
    pub(super) before: [u8; 16],
    /// The code is not at its home now.
    pub moved: bool,
    /// How many of the signature's pages were hashed again.
    pub pages: usize,
}

/// Why a patch can't be made in place. Linking everything again does it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relink {
    /// The symbol, the artifact's own or one it uses, isn't in the executable.
    NewSymbol(String),
    /// The function outgrew its home, and the room for growth is too small for it.
    NoRoom,
    /// Data outgrew its place, and nothing at its address could lead to another.
    DataGrew,
    /// Data asks for more alignment than its place has.
    Alignment,
    /// It was a function and is data now, or the other way round.
    OtherKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchError {
    Relink(Relink),
    /// The artifact can't be linked at all.
    Link(LinkError),
    Malformed(Malformed),
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("can't patch: ")?;
        match self {
            Self::Relink(Relink::NewSymbol(name)) => write!(f, "`{name}` is not in the executable"),
            Self::Relink(Relink::NoRoom) => f.write_str("the room for growth has run out"),
            Self::Relink(Relink::DataGrew) => f.write_str("constant data outgrew its place"),
            Self::Relink(Relink::Alignment) => f.write_str("its place is not aligned enough"),
            Self::Relink(Relink::OtherKind) => f.write_str("a function became data, or data a function"),
            Self::Link(e) => e.fmt(f),
            Self::Malformed(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for PatchError {}

const BROKEN: PatchError = PatchError::Malformed(Malformed("a part lies outside the file"));

/// Where the new bytes go, the symbol's entry after that, and where the free room starts then.
struct Plan {
    place: Range<u32>,
    entry: Entry,
    free: u32,
}

fn choose(image: &Image, old: Entry, a: &Artifact<'_>) -> Result<Plan, PatchError> {
    let relink = |why| Err(PatchError::Relink(why));
    let map = &image.map;
    let size = u32::try_from(a.bytes.len()).map_err(|_| PatchError::Link(LinkError::TooLarge))?;
    let fits = |r: &Range<u32>| size <= r.end.saturating_sub(r.start) && r.start.is_multiple_of(a.align);
    if fits(&old.home) {
        return Ok(Plan { place: old.home.clone(), entry: old, free: map.free });
    }
    if a.kind == ArtifactKind::ReadOnlyData {
        return relink(if old.home.start.is_multiple_of(a.align) { Relink::DataGrew } else { Relink::Alignment });
    }
    if !old.moved.is_empty() && fits(&old.moved) {
        return Ok(Plan { place: old.moved.clone(), entry: old, free: map.free });
    }
    // A quarter more than it needs, as a function that grew once may again, or else just enough.
    let Some(start) = round_up(map.free, a.align.max(PLACE)) else { return relink(Relink::NoRoom) };
    for wanted in [size.saturating_add(size / 4), size] {
        if let Some(end) = round_up(wanted, PLACE).and_then(|s| start.checked_add(s)).filter(|end| *end <= map.text.end) {
            return Ok(Plan { place: start..end, entry: Entry { home: old.home, moved: start..end }, free: end });
        }
    }
    relink(Relink::NoRoom)
}

pub(super) fn patch(image: &mut Image, symbols: &Symbols, artifacts: &Artifacts, id: ArtifactId) -> Result<Patch, PatchError> {
    let a = artifacts.get(id).ok_or_else(|| PatchError::Link(LinkError::Undefined("?".to_string())))?;
    if image.names.is_none() {
        image.names = Some(image.map.names(&image.bytes).map_err(PatchError::Malformed)?);
    }
    let find = |id: SymbolId| {
        let name = symbols.name(id).as_bytes();
        let i = image.names.as_ref()?.find(hash_name(name), |i| image.map.name(&image.bytes, i) == Some(name))?;
        (symbols.origin(id) == Some(image.map.origin(i))).then_some(i)
    };
    let new_symbol = |id| PatchError::Relink(Relink::NewSymbol(symbols.name(id).to_string()));

    let index = find(a.symbol).ok_or_else(|| new_symbol(a.symbol))?;
    let old = image.map.entry(&image.bytes, index).ok_or(BROKEN)?;
    if image.map.is_code(&old) != (a.kind == ArtifactKind::Code) {
        return Err(PatchError::Relink(Relink::OtherKind));
    }
    let plan = choose(image, old, &a)?;
    let moved = plan.place != plan.entry.home;

    // The whole place: what is left of an older, longer function becomes zeros, which trap.
    let mut code = a.bytes.to_vec();
    aarch64::relocate(&mut code, plan.place.start, a.relocs, |id| image.map.address(&image.bytes, find(id)?)).map_err(|e| match e {
        aarch64::Failed::Undefined(id) => new_symbol(id),
        at @ aarch64::Failed::At(..) => PatchError::Link(explain(at, symbols, a.symbol)),
    })?;
    code.resize(plan.place.len(), 0);
    let mut writes = vec![(plan.place.start, code)];
    if moved {
        let branch = aarch64::branch(plan.entry.home.start, plan.place.start);
        let branch = branch.map_err(|why| PatchError::Link(explain(aarch64::Failed::At(0, why), symbols, a.symbol)))?;
        let mut home = branch.to_le_bytes().to_vec();
        home.resize(plan.entry.home.len(), 0);
        writes.push((plan.entry.home.start, home));
    }
    let Entry { home, moved: other } = &plan.entry;
    let words = [home.start, home.end.saturating_sub(home.start), other.start, other.end.saturating_sub(other.start)];
    writes.push((image.map.entry_at(index).ok_or(BROKEN)?, words.iter().flat_map(|w| w.to_le_bytes()).collect()));
    writes.push((image.map.free_at().ok_or(BROKEN)?, plan.free.to_le_bytes().to_vec()));
    let (at, value) = image.map.value(index, plan.place.start).ok_or(BROKEN)?;
    writes.push((at, value.to_vec()));
    apply(image, &writes, plan.free, moved).ok_or(BROKEN)
}

/// Writes what differs, and signs those pages again. `Map::read` checked that every place is in the signed
/// part of the file, so it doesn't stop half-way.
fn apply(image: &mut Image, writes: &[(u32, Vec<u8>)], free: u32, moved: bool) -> Option<Patch> {
    let sign = image.map.signature;
    let before = array(&image.bytes, sign.uuid)?;
    // The first page holds the UUID.
    let (mut ranges, mut pages) = (Vec::new(), vec![0]);
    ranges.push(sign.uuid..sign.uuid.checked_add(16)?);
    for (at, new) in writes {
        let size = u32::try_from(new.len()).ok()?;
        let old = slice_mut(&mut image.bytes, *at, size)?;
        if old == new.as_slice() {
            continue;
        }
        old.copy_from_slice(new);
        let end = at.checked_add(size)?;
        ranges.push(*at..end);
        pages.extend(at / sign::PAGE..=end.checked_sub(1)? / sign::PAGE);
    }
    image.map.free = free;
    pages.sort_unstable();
    pages.dedup();
    sign::update(&mut image.bytes, &sign, &pages)?;
    for &page in &pages {
        let slot = sign::slot(&sign, page)?;
        ranges.push(slot..slot.checked_add(sign::HASH)?);
    }
    Some(Patch { ranges, before, moved, pages: pages.len() })
}
