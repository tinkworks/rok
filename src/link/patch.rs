//! Replaces functions in an image. Each stays at its home if it fits there. If not, it goes to the room for
//! growth and its home becomes a branch to it. Every reference keeps using the home, so no caller changes.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use super::aarch64::{Failed, Refused, branch, relocate};
use super::bytes::{round_up, slice_mut};
use super::macho::{Entry, PLACE, explain};
use super::{Image, LinkError, Malformed, sign};
use crate::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, SymbolId, hash_name};

/// What a patch did to an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patch {
    /// How many of the functions are not at their homes now.
    pub moved: usize,
    /// How many of the signature's pages were hashed again.
    pub pages: usize,
}

/// Why a patch can't be made in place. Linking everything again does it, if anything can.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relink {
    /// The symbol, an artifact's own or one it uses, isn't in the executable: a new function or constant, or an
    /// import nothing used before.
    NewSymbol(String),
    /// A function outgrew its home, and the room for growth is too small for it.
    NoRoom,
    /// Data outgrew its place, and nothing at its address could lead to another.
    DataGrew,
    /// Data asks for more alignment than its place has.
    Alignment,
    /// It was a function and is data now, or the other way round.
    OtherKind,
    /// The function's new place is too far from something it uses.
    TooFar(String),
    /// The artifacts are for another target than the executable.
    OtherTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchError {
    Relink(Relink),
    /// An artifact can't be linked at all.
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
            Self::Relink(Relink::TooFar(name)) => write!(f, "`{name}` would be too far from what it uses"),
            Self::Relink(Relink::OtherTarget) => f.write_str("the artifacts are for another target"),
            Self::Link(e) => e.fmt(f),
            Self::Malformed(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for PatchError {}

const BROKEN: PatchError = PatchError::Malformed(Malformed("a part lies outside the file"));

/// What to write, and where, to patch in everything so far.
struct Changes {
    writes: Vec<(u32, Vec<u8>)>,
    /// Where the free part of the room for growth starts after them.
    free: u32,
    moved: usize,
}

/// Where the new bytes go, and the symbol's entry after that.
struct Plan {
    place: Range<u32>,
    entry: Entry,
}

impl Changes {
    fn choose(&mut self, image: &Image, old: Entry, a: &Artifact<'_>) -> Result<Plan, PatchError> {
        let relink = |why| Err(PatchError::Relink(why));
        let size = u32::try_from(a.bytes.len()).map_err(|_| PatchError::Link(LinkError::TooLarge))?;
        let fits = |r: &Range<u32>| size <= r.end.saturating_sub(r.start) && r.start.is_multiple_of(a.align);
        if fits(&old.home) {
            return Ok(Plan { place: old.home.clone(), entry: old });
        }
        if a.kind == ArtifactKind::ReadOnlyData {
            return relink(if old.home.start.is_multiple_of(a.align) { Relink::DataGrew } else { Relink::Alignment });
        }
        if !old.moved.is_empty() && fits(&old.moved) {
            return Ok(Plan { place: old.moved.clone(), entry: old });
        }
        // A quarter more than it needs, as a function that grew once may again, or else just enough.
        let Some(start) = round_up(self.free, a.align.max(PLACE)) else { return relink(Relink::NoRoom) };
        for wanted in [size.saturating_add(size / 4), size] {
            if let Some(end) = round_up(wanted, PLACE).and_then(|s| start.checked_add(s)).filter(|end| *end <= image.map.text.end) {
                self.free = end;
                return Ok(Plan { place: start..end, entry: Entry { home: old.home, moved: start..end } });
            }
        }
        relink(Relink::NoRoom)
    }

    /// Adds one artifact, whose symbol is number `index` in the file. References go to homes, which no patch
    /// changes, so the order doesn't matter to what they call.
    fn add(
        &mut self,
        image: &Image,
        store: &Artifacts,
        a: &Artifact<'_>,
        index: u32,
        find: impl Fn(SymbolId) -> Option<u32>,
    ) -> Result<(), PatchError> {
        let name = |id| store.name(id).to_string();
        if a.align > image.target.page_size {
            return Err(PatchError::Link(LinkError::Alignment(name(a.symbol))));
        }
        if image.map.is_code(&image.bytes, index).ok_or(BROKEN)? != (a.kind == ArtifactKind::Code) {
            return Err(PatchError::Relink(Relink::OtherKind));
        }
        let plan = self.choose(image, image.map.entry(&image.bytes, index).ok_or(BROKEN)?, a)?;
        let failed = |e| match e {
            Failed::Undefined(_, id) | Failed::NoPointer(_, id) if find(id).is_none() => PatchError::Relink(Relink::NewSymbol(name(id))),
            Failed::At(_, Refused::Far(_)) => PatchError::Relink(Relink::TooFar(name(a.symbol))),
            e => PatchError::Link(explain(e, store, name(a.symbol))),
        };

        // The whole place: what is left of an older, longer function becomes zeros, which trap.
        let mut code = a.bytes.to_vec();
        let address = |id| image.map.address(&image.bytes, find(id)?);
        let pointer = |id| image.map.pointer(find(id)?);
        relocate(&mut code, plan.place.start, a.relocs, image.map.data(), address, pointer).map_err(failed)?;
        code.resize(plan.place.len(), 0);
        self.writes.push((plan.place.start, code));
        if plan.place != plan.entry.home {
            self.moved = self.moved.saturating_add(1);
            let branch = branch(plan.entry.home.start, plan.place.start).map_err(|why| failed(Failed::At(0, why)))?;
            let mut home = branch.to_le_bytes().to_vec();
            home.resize(plan.entry.home.len(), 0);
            self.writes.push((plan.entry.home.start, home));
        }
        let Entry { home, moved } = &plan.entry;
        let words = [home.start, home.end.saturating_sub(home.start), moved.start, moved.end.saturating_sub(moved.start)];
        self.writes.push((image.map.entry_at(index).ok_or(BROKEN)?, words.iter().flat_map(|w| w.to_le_bytes()).collect()));
        let (at, value) = image.map.value(index, plan.place.start).ok_or(BROKEN)?;
        self.writes.push((at, value.to_vec()));
        Ok(())
    }
}

pub(super) fn patch(image: &mut Image, stores: &[&Artifacts], ids: &[ArtifactId]) -> Result<Patch, PatchError> {
    if stores.iter().any(|store| *store.target() != image.target) {
        return Err(PatchError::Relink(Relink::OtherTarget));
    }
    if image.names.is_none() {
        image.names = Some(image.map.names(&image.bytes).map_err(PatchError::Malformed)?);
    }
    let find = |store: &Artifacts, id: SymbolId| {
        let name = store.name(id).as_bytes();
        let i = image.names.as_ref()?.find(hash_name(name), |i| image.map.name(&image.bytes, i) == Some(name))?;
        (store.origin(id) == Some(image.map.origin(i))).then_some(i)
    };
    let mut changes = Changes { writes: Vec::new(), free: image.map.free, moved: 0 };
    let mut seen: HashMap<u32, Artifact<'_>> = HashMap::new();
    for id in ids {
        let store = stores.iter().find(|store| store.number() == id.store());
        let found = store.and_then(|store| Some((*store, store.get(*id)?)));
        let (store, a) = found.ok_or(PatchError::Link(LinkError::NoArtifact))?;
        let name = || store.name(a.symbol).to_string();
        let index = find(store, a.symbol).ok_or_else(|| PatchError::Relink(Relink::NewSymbol(name())))?;
        if let Some(before) = seen.insert(index, a) {
            // A constant may come up twice, as in a link.
            let data = a.kind == ArtifactKind::ReadOnlyData && before.kind == a.kind;
            if data && (a.bytes, a.align) == (before.bytes, before.align) {
                continue;
            }
            return Err(PatchError::Link(LinkError::Duplicate(name())));
        }
        changes.add(image, store, &a, index, |id| find(store, id))?;
    }
    changes.writes.push((image.map.free_at().ok_or(BROKEN)?, changes.free.to_le_bytes().to_vec()));
    apply(image, &changes).ok_or(BROKEN)
}

/// Writes what differs, and signs those pages again. `Map::read` checked that every place is in the signed
/// part of the file, so it doesn't stop half-way.
fn apply(image: &mut Image, changes: &Changes) -> Option<Patch> {
    // The first page holds the UUID.
    let mut pages = vec![0];
    for (at, new) in &changes.writes {
        let size = u32::try_from(new.len()).ok()?;
        let old = slice_mut(&mut image.bytes, *at, size)?;
        if old == new.as_slice() {
            continue;
        }
        old.copy_from_slice(new);
        pages.extend(at / sign::PAGE..=at.checked_add(size)?.checked_sub(1)? / sign::PAGE);
    }
    image.map.free = changes.free;
    pages.sort_unstable();
    pages.dedup();
    sign::update(&mut image.bytes, &image.map.signature, &pages)?;
    Some(Patch { moved: changes.moved, pages: pages.len() })
}
